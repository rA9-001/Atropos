//! Reads all processes with a single call to the kernel, without opening any.

use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::slice;

use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;
use windows_sys::Win32::Foundation::{STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

use crate::tasks::{Id, Name, Process, Processes};

const SYSTEM_PROCESS_INFORMATION_CLASS: i32 = 5;
/// The kernel itself. Its children, such as the registry, are no programs either.
const SYSTEM: u32 = 4;

/// Enough for about 500 processes; Windows only provides what is written to.
const FIRST_SIZE: usize = 2 << 20;
/// Room for what starts between two attempts.
const RESERVE: usize = 256 << 10;

/// The part of the kernel's answer that is used here. The threads follow it.
#[repr(C)]
struct Entry {
    next: u32,
    threads: u32,
    private_working_set: u64,
    hard_faults: u32,
    most_threads: u32,
    cycles: u64,
    created: u64,
    user_time: u64,
    kernel_time: u64,
    name: UNICODE_STRING,
    priority: i32,
    pid: usize,
    parent: usize,
}

pub struct Snapshot {
    buffer: *mut c_void,
    size: usize,
}

impl Snapshot {
    pub const fn new() -> Self {
        Self {
            buffer: null_mut(),
            size: 0,
        }
    }

    /// Fills `processes`. Returns false, and leaves it as it was, if the system
    /// did not answer.
    pub fn read(&mut self, processes: &mut Processes) -> bool {
        if !self.query() {
            return false;
        }
        let own = unsafe { GetCurrentProcessId() };
        processes.clear();
        let mut at: *const u8 = self.buffer.cast();
        loop {
            // SAFETY: the kernel aligns its entries and chains them within the buffer.
            let entry = unsafe { &*at.cast::<Entry>() };
            let (pid, parent) = (entry.pid as u32, entry.parent as u32);
            // Without threads it has ended, and only a handle keeps it in the list.
            let ended = entry.threads == 0;
            if pid != 0 && pid != SYSTEM && parent != SYSTEM && pid != own && !ended {
                let id = Id {
                    pid,
                    started: entry.created,
                };
                let busy = entry.user_time + entry.kernel_time;
                let memory = entry.private_working_set;
                processes.push(Process::new(id, parent, name(&entry.name), memory, busy));
            }
            if entry.next == 0 {
                return true;
            }
            at = unsafe { at.add(entry.next as usize) };
        }
    }

    fn query(&mut self) -> bool {
        let mut size = self.size.max(FIRST_SIZE);
        // More processes can start between two attempts, but not forever.
        for _ in 0..8 {
            if size > self.size && !self.grow(size) {
                return false;
            }
            let mut needed = 0;
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_PROCESS_INFORMATION_CLASS,
                    self.buffer,
                    self.size as u32,
                    &mut needed,
                )
            };
            if status != STATUS_INFO_LENGTH_MISMATCH {
                return status >= 0;
            }
            size = (needed as usize).max(self.size) + RESERVE;
        }
        false
    }

    /// Keeps the old buffer if there is no memory for a larger one.
    fn grow(&mut self, size: usize) -> bool {
        unsafe {
            let buffer = VirtualAlloc(null(), size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            if buffer.is_null() {
                return false;
            }
            if !self.buffer.is_null() {
                VirtualFree(self.buffer, 0, MEM_RELEASE);
            }
            self.buffer = buffer;
            self.size = size;
            true
        }
    }
}

fn name(name: &UNICODE_STRING) -> Name {
    if name.Buffer.is_null() {
        return Name::EMPTY;
    }
    // SAFETY: points into the same buffer; the length is in bytes.
    let units = unsafe { slice::from_raw_parts(name.Buffer, name.Length as usize / 2) };
    Name::new(units.iter().copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::tests::snapshot;

    #[test]
    fn finds_a_real_child_process_and_notices_its_end() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let (own, pid) = (std::process::id(), child.id());
        let mut reader = Snapshot::new();
        let mut processes = snapshot(&[]);
        let find = |processes: &Processes| {
            let mut list = processes.list().iter();
            list.find(|process| process.id.pid == pid).copied()
        };

        assert!(reader.read(&mut processes));
        let found = find(&processes).unwrap();
        assert_eq!(found.parent, own);
        let expected = "ping.exe".encode_utf16().collect::<Vec<_>>();
        assert_eq!(found.name.units().to_ascii_lowercase_units(), expected);
        assert!(found.id.started > 0 && found.memory > 0);
        assert!(processes.list().iter().all(|process| process.id.pid != own));

        child.kill().unwrap();
        child.wait().unwrap();
        // `child` still holds a handle, which must not make it look alive.
        assert!(reader.read(&mut processes));
        assert!(find(&processes).is_none());
    }

    trait Lower {
        fn to_ascii_lowercase_units(&self) -> Vec<u16>;
    }

    impl Lower for [u16] {
        fn to_ascii_lowercase_units(&self) -> Vec<u16> {
            let text = String::from_utf16(self).unwrap();
            text.to_ascii_lowercase().encode_utf16().collect()
        }
    }
}
