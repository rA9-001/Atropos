//! Starting again as administrator, to end what a normal user may not. Only
//! ever happens after a click on the shield.

use core::mem::{size_of, transmute, zeroed};
use core::ptr::null_mut;
use core::slice;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Environment::GetCommandLineW;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_sys::core::BOOL;
use windows_sys::{s, w};

use crate::tasks::Id;
use crate::text::Text;

const SE_DEBUG_PRIVILEGE: u32 = 20;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn RtlAdjustPrivilege(privilege: u32, enable: u8, thread: u8, was: *mut u8) -> i32;
}

/// Only administrators have this privilege. It lets them end services as well.
/// Returns whether this process has it now.
pub fn use_rights() -> bool {
    let mut was = 0;
    unsafe { RtlAdjustPrivilege(SE_DEBUG_PRIVILEGE, 1, 0, &mut was) == 0 }
}

/// The task an instance without administrator rights passed on to this one.
pub fn passed_on() -> Option<Id> {
    let line = unsafe {
        let line = GetCommandLineW();
        let length = (0..).take_while(|&i| *line.add(i) != 0).count();
        slice::from_raw_parts(line, length)
    };
    parse(line)
}

/// Reads `/end <process number> <start time>` from the end of a command line.
fn parse(line: &[u16]) -> Option<Id> {
    let mut words = line
        .rsplit(|&unit| unit == u16::from(b' '))
        .filter(|word| !word.is_empty());
    let started = number(words.next()?)?;
    let pid = number(words.next()?)?.try_into().ok()?;
    let is_end = words.next()?.iter().copied().eq("/end".encode_utf16());
    is_end.then_some(Id { pid, started })
}

fn number(word: &[u16]) -> Option<u64> {
    word.iter().try_fold(0u64, |number, &unit| {
        let digit = u64::from(unit).checked_sub(u64::from(b'0'))?;
        let number = number.checked_mul(10)?.checked_add(digit)?;
        (digit <= 9).then_some(number)
    })
}

/// Asks for administrator rights and, if granted, starts a second instance,
/// which then closes this one and ends the task.
pub fn restart(window: HWND, id: Id) {
    type Execute = unsafe extern "system" fn(*mut SHELLEXECUTEINFOW) -> BOOL;
    unsafe {
        let mut path = [0; 520];
        let length = GetModuleFileNameW(null_mut(), path.as_mut_ptr(), path.len() as u32);
        if !(1..path.len()).contains(&(length as usize)) {
            return;
        }
        // Loaded only now because it would slow down every start.
        let library = LoadLibraryExW(w!("shell32.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        let Some(function) = GetProcAddress(library, s!("ShellExecuteExW")) else {
            return;
        };
        let execute: Execute = transmute(function);

        let mut arguments = Text::new();
        arguments.push("/end ").push_number(id.pid.into());
        arguments.push(" ").push_number(id.started);
        let mut info: SHELLEXECUTEINFOW = zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_FLAG_NO_UI;
        info.hwnd = window;
        info.lpVerb = w!("runas");
        info.lpFile = path.as_ptr();
        info.lpParameters = arguments.units().as_ptr();
        info.nShow = SW_SHOWNORMAL;
        execute(&mut info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_request_counts() {
        let parse = |text: &str| parse(&text.encode_utf16().collect::<Vec<_>>());
        let id = Some(Id {
            pid: 12,
            started: 345,
        });
        assert_eq!(parse(r#""C:\a b\atropos.exe" /end 12 345"#), id);
        assert_eq!(parse("atropos.exe  /end  12 345 "), id);
        assert_eq!(parse(r#""C:\a b\atropos.exe""#), None);
        assert_eq!(parse("atropos.exe /end 12"), None);
        assert_eq!(parse("atropos.exe /end 12 x"), None);
        assert_eq!(parse("atropos.exe /end 4294967308 345"), None);
        assert_eq!(parse("atropos.exe 12 345"), None);
        assert_eq!(parse(""), None);
    }
}
