//! Ends processes by force.

use core::mem::zeroed;
use core::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
use windows_sys::w;

use crate::ending::{Member, Phase};
use crate::tasks::Id;

/// Exit code of everything that is ended here, the same that `taskkill` uses.
const EXIT_CODE: u32 = 1;

const SE_DEBUG_PRIVILEGE: u32 = 20;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn RtlAdjustPrivilege(privilege: u32, enable: u8, thread: u8, was: *mut u8) -> i32;
}

/// Only administrators have this privilege. Without it, not even they can end
/// services. Returns whether this process has it now.
pub fn use_rights() -> bool {
    let mut was = 0;
    unsafe { RtlAdjustPrivilege(SE_DEBUG_PRIVILEGE, 1, 0, &mut was) == 0 }
}

/// What came of opening a process.
enum Process {
    Open(HANDLE),
    /// Already gone, or its number now belongs to another process.
    Gone,
    Denied,
}

fn open(id: Id) -> Process {
    let rights = PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    unsafe {
        let process = OpenProcess(rights, 0, id.pid);
        if process.is_null() {
            return match GetLastError() {
                ERROR_INVALID_PARAMETER => Process::Gone,
                _ => Process::Denied,
            };
        }
        // As long as the handle is open, the number cannot be reused.
        let [mut created, mut exited, mut kernel, mut user]: [FILETIME; 4] = zeroed();
        GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        let started = u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime);
        if started != id.started {
            CloseHandle(process);
            return Process::Gone;
        }
        Process::Open(process)
    }
}

/// Whether Windows stops with a blue screen when this process ends. If Windows
/// does not say, better be wrong than sorry.
fn is_critical(process: HANDLE) -> bool {
    let mut critical = 0;
    let known = unsafe { IsProcessCritical(process, &mut critical) } != 0;
    critical != 0 || !known
}

/// Ends every member that has not been ended yet, or none if one of them must
/// not end. Returns the phase that follows from that.
pub fn cut(members: &mut [Member]) -> Phase {
    // Look first: a task is not to be left half ended.
    for member in members.iter().filter(|member| !member.cut) {
        if let Process::Open(process) = open(member.id) {
            let critical = is_critical(process);
            unsafe { CloseHandle(process) };
            if critical {
                return Phase::Critical;
            }
        }
    }

    let mut phase = Phase::Ending;
    for member in members.iter_mut().filter(|member| !member.cut) {
        match open(member.id) {
            Process::Open(process) => unsafe {
                // Fails as well if the process is already on its way out.
                member.cut = TerminateProcess(process, EXIT_CODE) != 0
                    || WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
                CloseHandle(process);
            },
            Process::Gone => member.cut = true,
            Process::Denied => {}
        }
        if !member.cut {
            phase = Phase::Denied;
        }
    }
    phase
}

/// The process that draws the desktop and the taskbar, zero if there is none.
pub fn desktop() -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut pid) };
    pid
}

/// Brings the desktop and the taskbar back after they were ended. Explorer
/// notices by itself that it was started as administrator and gives that up.
pub fn start_desktop() {
    unsafe {
        let mut path = [0; 260];
        let pattern = w!(r"%SystemRoot%\explorer.exe");
        ExpandEnvironmentStringsW(pattern, path.as_mut_ptr(), path.len() as u32);
        let mut startup: STARTUPINFOW = zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        let mut started: PROCESS_INFORMATION = zeroed();
        let done = CreateProcessW(
            path.as_ptr(),
            null_mut(),
            null(),
            null(),
            0,
            // Not the high priority of this process.
            NORMAL_PRIORITY_CLASS,
            null(),
            null(),
            &startup,
            &mut started,
        );
        if done != 0 {
            CloseHandle(started.hThread);
            CloseHandle(started.hProcess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::snapshot::Snapshot;
    use super::*;
    use crate::tasks::Name;
    use crate::tasks::tests::snapshot;
    use std::process::{Child, Command, Stdio};

    /// A program without a window that would run for half a minute.
    fn victim() -> (Child, Member) {
        let child = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let started = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            let [mut created, mut a, mut b, mut c]: [FILETIME; 4] = zeroed();
            GetProcessTimes(process, &mut created, &mut a, &mut b, &mut c);
            CloseHandle(process);
            u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime)
        };
        let id = Id { pid, started };
        (child, Member { id, cut: false })
    }

    #[test]
    fn ends_exactly_what_it_is_given() {
        let (mut first, member) = victim();
        let (mut second, _) = victim();
        let mut members = [member];
        assert_eq!(cut(&mut members), Phase::Ending);
        assert!(members[0].cut);
        assert_eq!(first.wait().unwrap().code(), Some(EXIT_CODE as i32));
        assert!(second.try_wait().unwrap().is_none());
        second.kill().unwrap();
        // Once more, with a process that is gone: nothing to complain about.
        members[0].cut = false;
        assert_eq!(cut(&mut members), Phase::Ending);
    }

    /// Only looks. Normal users may not even do that, so this needs an
    /// administrator, as on GitHub's machines, to say anything.
    #[test]
    fn knows_which_processes_windows_cannot_run_without() {
        let look = |pid| unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            (!process.is_null()).then(|| {
                let critical = is_critical(process);
                CloseHandle(process);
                critical
            })
        };
        let (mut child, _) = victim();
        assert_eq!(look(child.id()), Some(false));
        child.kill().unwrap();
        assert!(is_critical(null_mut()));

        if !use_rights() {
            let ci = std::env::var_os("CI").is_some();
            assert!(!ci, "GitHub's machines are expected to be administrators");
            return eprintln!("not an administrator, so only half of this was tested");
        }
        let mut processes = snapshot(&[]);
        assert!(Snapshot::new().read(&mut processes));
        for name in ["csrss.exe", "wininit.exe", "services.exe"] {
            let name = Name::new(name.encode_utf16());
            let mut found = processes.list().iter().filter(|p| p.name == name);
            let found = found.next().expect("runs on every Windows");
            assert_eq!(look(found.id.pid), Some(true));
        }
    }

    #[test]
    fn spares_a_process_that_only_has_the_same_number() {
        let (mut child, mut member) = victim();
        member.id.started -= 1;
        assert_eq!(cut(&mut [member]), Phase::Ending);
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
    }
}
