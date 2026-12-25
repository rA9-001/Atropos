//! Reads processes from /proc and ends them with signals.

use std::fs;
use std::io::{Error, Read};

use crate::ending::{Member, Phase};
use crate::tasks::{Id, Name, Process, Processes};

/// Its children are threads of the kernel, not programs.
const KTHREADD: u32 = 2;
const INIT: u32 = 1;

/// Fills `processes`. Returns false, and leaves it as it was, without /proc.
pub fn read(processes: &mut Processes) -> bool {
    let Ok(directory) = fs::read_dir("/proc") else {
        return false;
    };
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    let own = std::process::id();
    processes.clear();
    let mut buffer = Vec::with_capacity(1024);
    for entry in directory.flatten() {
        let number = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok());
        let Some(pid) = number.filter(|&pid: &u32| pid != own && pid != KTHREADD) else {
            continue;
        };
        // One that ended in the meantime can no longer be read.
        let Some(stat) = read_stat(pid, &mut buffer) else {
            continue;
        };
        // A zombie has ended; only its parent has not noticed yet.
        if stat.parent == KTHREADD || matches!(stat.state, b'Z' | b'X') {
            continue;
        }
        let id = Id {
            pid,
            started: stat.started,
        };
        let memory = stat.pages * page;
        processes.push(Process::new(
            id,
            stat.parent,
            name(pid, stat.name),
            memory,
            stat.busy,
        ));
    }
    true
}

/// The file name of the program. The kernel's own name for the process is
/// shorter and can be anything, but is there for processes of other users too.
fn name(pid: u32, short: &[u8]) -> Name {
    let path = fs::read_link(format!("/proc/{pid}/exe")).ok();
    let file = path.as_ref().and_then(|path| path.file_name()?.to_str());
    match file {
        // The kernel adds this after an update replaced the file.
        Some(file) => Name::new(file.trim_end_matches(" (deleted)").encode_utf16()),
        None => Name::new(String::from_utf8_lossy(short).encode_utf16()),
    }
}

struct Stat<'a> {
    name: &'a [u8],
    state: u8,
    parent: u32,
    /// In clock ticks, like `started`.
    busy: u64,
    started: u64,
    pages: u64,
}

fn read_stat(pid: u32, buffer: &mut Vec<u8>) -> Option<Stat<'_>> {
    buffer.clear();
    let mut file = fs::File::open(format!("/proc/{pid}/stat")).ok()?;
    file.read_to_end(buffer).ok()?;
    parse_stat(buffer)
}

/// See proc_pid_stat(5). The name can contain spaces and parentheses itself.
fn parse_stat(line: &[u8]) -> Option<Stat<'_>> {
    let start = line.iter().position(|&byte| byte == b'(')? + 1;
    let end = line.iter().rposition(|&byte| byte == b')')?;
    let rest = std::str::from_utf8(line.get(end + 2..)?).ok()?;
    let fields: Vec<_> = rest.split_ascii_whitespace().collect();
    // The manual counts from 1, and the first two are the number and the name.
    let number = |field: usize| fields.get(field - 3)?.parse::<u64>().ok();
    Some(Stat {
        name: line.get(start..end)?,
        state: *fields.first()?.as_bytes().first()?,
        parent: number(4)? as u32,
        busy: number(14)? + number(15)?,
        started: number(22)?,
        pages: number(24)?,
    })
}

/// Asks every member to close.
pub fn ask(members: &mut [Member]) -> Phase {
    for member in members {
        let phase = signal(member.id, libc::SIGTERM);
        if phase != Phase::Closing {
            return phase;
        }
    }
    Phase::Closing
}

/// Ends every member that has not been ended yet, and returns the phase that
/// follows from that.
pub fn cut(members: &mut [Member]) -> Phase {
    for member in members.iter_mut().filter(|member| !member.cut) {
        let phase = signal(member.id, libc::SIGKILL);
        if phase != Phase::Closing {
            return phase;
        }
        member.cut = true;
    }
    Phase::Ending
}

fn signal(id: Id, signal: i32) -> Phase {
    if id.pid == INIT {
        return Phase::Critical;
    }
    let stat = read_stat(id.pid, &mut Vec::new()).map(|stat| stat.started);
    // Gone, or its number now belongs to another process.
    if stat != Some(id.started) {
        return Phase::Closing;
    }
    let failed = unsafe { libc::kill(id.pid as i32, signal) } != 0;
    if failed && Error::last_os_error().raw_os_error() == Some(libc::EPERM) {
        return Phase::Denied;
    }
    Phase::Closing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::tests::snapshot;
    use std::process::Command;

    #[test]
    fn names_can_contain_anything() {
        let line = b"42 (a) b (c) S 7 1 1 0 -1 0 0 0 0 0 30 12 0 0 20 0 1 0 999 4096 25 0\n";
        let stat = parse_stat(line).unwrap();
        assert_eq!(stat.name, b"a) b (c");
        assert_eq!((stat.state, stat.parent), (b'S', 7));
        assert_eq!((stat.busy, stat.started, stat.pages), (42, 999, 25));
        assert!(parse_stat(b"42 (a) S 7").is_none());
        assert!(parse_stat(b"").is_none());
    }

    #[test]
    fn finds_and_ends_a_real_child_process() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let mut processes = snapshot(&[]);
        assert!(read(&mut processes));
        let find = |processes: &Processes, pid| {
            let mut list = processes.list().iter();
            list.find(|process| process.id.pid == pid).copied()
        };
        let found = find(&processes, child.id()).unwrap();
        assert_eq!(found.parent, std::process::id());

        // Another process with the same number is none of our business.
        let mut other = found.id;
        other.started += 1;
        let member = |id| Member { id, cut: false };
        assert_eq!(cut(&mut [member(other)]), Phase::Ending);
        assert!(child.try_wait().unwrap().is_none());

        assert_eq!(cut(&mut [member(found.id)]), Phase::Ending);
        // Not waited for yet, so this looks at a zombie.
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(read(&mut processes));
        assert!(find(&processes, child.id()).is_none());
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn the_first_process_is_never_ended() {
        let id = Id { pid: 1, started: 0 };
        assert_eq!(cut(&mut [Member { id, cut: false }]), Phase::Critical);
    }
}
