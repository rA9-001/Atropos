//! Processes and the tasks they form, independent of how they are found.
//!
//! Everything lives in tables of a fixed size: with no memory left on the PC,
//! there is nothing here that could fail.

use core::cmp::Ordering;

/// More processes than this are not listed.
pub const MAX: usize = 4096;

/// Systems reuse process numbers, but not at the same start time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Id {
    pub pid: u32,
    pub started: u64,
}

const NAME_SIZE: usize = 40;

/// The file name of a program, cut off if it is very long.
#[derive(Clone, Copy)]
pub struct Name {
    units: [u16; NAME_SIZE],
    len: u16,
}

impl Name {
    pub const EMPTY: Self = Self {
        units: [0; NAME_SIZE],
        len: 0,
    };

    pub fn new(text: impl Iterator<Item = u16>) -> Self {
        let mut name = Self::EMPTY;
        for (to, unit) in name.units.iter_mut().zip(text) {
            *to = unit;
            name.len += 1;
        }
        name
    }

    pub fn units(&self) -> &[u16] {
        &self.units[..self.len as usize]
    }

    pub fn starts_with(&self, letter: u16) -> bool {
        self.units().first().map(|&unit| lower(unit)) == Some(lower(letter))
    }

    fn compare(&self, other: &Self) -> Ordering {
        let units = |name: &Self| name.units.map(lower);
        units(self).cmp(&units(other))
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.units() == other.units()
    }
}

fn lower(unit: u16) -> u16 {
    match unit {
        0x41..=0x5a => unit + 0x20,
        _ => unit,
    }
}

#[derive(Clone, Copy)]
pub struct Process {
    pub id: Id,
    pub parent: u32,
    pub name: Name,
    /// In bytes.
    pub memory: u64,
    /// CPU time since the process started, in any unit.
    pub busy: u64,
    /// Whether it has a window the user can see.
    pub window: bool,
    /// CPU time between the last two measurements.
    load: u64,
    /// `busy` at the last measurement.
    measured: u64,
}

impl Process {
    const EMPTY: Self = Self::new(Id { pid: 0, started: 0 }, 0, Name::EMPTY, 0, 0);

    pub const fn new(id: Id, parent: u32, name: Name, memory: u64, busy: u64) -> Self {
        Self {
            id,
            parent,
            name,
            memory,
            busy,
            window: false,
            load: 0,
            measured: 0,
        }
    }
}

/// One look at everything that runs, sorted by process number.
pub struct Processes {
    list: [Process; MAX],
    len: usize,
}

impl Processes {
    pub const fn new() -> Self {
        Self {
            list: [Process::EMPTY; MAX],
            len: 0,
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn push(&mut self, process: Process) {
        if self.len < MAX {
            self.list[self.len] = process;
            self.len += 1;
        }
    }

    pub fn list(&self) -> &[Process] {
        &self.list[..self.len]
    }

    /// Call this after the last [`push`](Self::push). `measure` starts a new
    /// measurement of the CPU load, otherwise the previous one stays.
    pub fn finish(&mut self, previous: &Self, measure: bool) {
        let list = &mut self.list[..self.len];
        list.sort_unstable_by_key(|process| process.id.pid);
        for process in list {
            match previous.get(process.id) {
                Some(old) if measure => {
                    process.load = process.busy.saturating_sub(old.measured);
                    process.measured = process.busy;
                }
                Some(old) => {
                    process.load = old.load;
                    process.measured = old.measured;
                }
                // Started since, so all its time belongs to the next measurement.
                None if previous.len > 0 => process.measured = 0,
                None => process.measured = process.busy,
            }
        }
    }

    #[cfg(windows)]
    pub fn mark_window(&mut self, pid: u32) {
        if let Ok(index) = self.find(pid) {
            self.list[index].window = true;
        }
    }

    pub fn contains(&self, id: Id) -> bool {
        self.get(id).is_some()
    }

    fn get(&self, id: Id) -> Option<&Process> {
        let process = &self.list[self.find(id.pid).ok()?];
        (process.id == id).then_some(process)
    }

    /// Where a process is in the list.
    #[cfg(windows)]
    pub fn position(&self, pid: u32) -> Option<usize> {
        self.find(pid).ok()
    }

    fn find(&self, pid: u32) -> Result<usize, usize> {
        self.list()
            .binary_search_by_key(&pid, |process| process.id.pid)
    }

    /// The process that stands for the task `index` belongs to: the topmost
    /// ancestor that is the same program. A browser is one task that way, while
    /// two servers started from different terminals stay two.
    pub fn root(&self, mut index: usize) -> usize {
        // Bounded, in case two processes ever claim to be each other's parent.
        for _ in 0..64 {
            let process = &self.list[index];
            match self.find(process.parent) {
                Ok(parent) if parent != index && is_child(process, &self.list[parent]) => {
                    index = parent;
                }
                _ => break,
            }
        }
        index
    }
}

/// Whether `process` is the same program as `parent` and was started by it,
/// not by an earlier process with the same number.
fn is_child(process: &Process, parent: &Process) -> bool {
    process.parent == parent.id.pid
        && process.id.started >= parent.id.started
        && process.name == parent.name
}

/// One line of the list.
#[derive(Clone, Copy)]
pub struct Task {
    /// The first process of the task.
    pub id: Id,
    pub name: Name,
    pub processes: u32,
    /// In bytes.
    pub memory: u64,
    /// CPU time in the unit of [`Process::busy`].
    pub load: u64,
    pub window: bool,
    /// Where to find out how far its ending is.
    pub ending: Option<u8>,
    /// Its place in the list last time, if that is to be kept.
    place: u32,
}

impl Task {
    pub const EMPTY: Self = Self {
        id: Id { pid: 0, started: 0 },
        name: Name::EMPTY,
        processes: 0,
        memory: 0,
        load: 0,
        window: false,
        ending: None,
        place: 0,
    };
}

#[derive(Clone, Copy, PartialEq)]
pub enum Order {
    Memory,
    Load,
    Name,
}

/// Everything in the list, programs with a window first.
pub struct Tasks {
    list: [Task; MAX],
    len: usize,
    /// The order of the list before.
    before: [Id; MAX],
    /// For every process, the index of its task.
    task_of: [u16; MAX],
}

/// In `task_of`: not part of any task in the list.
const NONE: u16 = u16::MAX;

impl Tasks {
    pub const fn new() -> Self {
        Self {
            list: [Task::EMPTY; MAX],
            len: 0,
            before: [Id { pid: 0, started: 0 }; MAX],
            task_of: [0; MAX],
        }
    }

    pub fn list(&self) -> &[Task] {
        &self.list[..self.len]
    }

    /// Lists `ending`, then every task made of processes for which `skip` is
    /// not true. With `keep`, tasks stay where they are and new ones go last.
    pub fn update(
        &mut self,
        processes: &Processes,
        ending: impl Iterator<Item = Task>,
        skip: impl Fn(Id) -> bool,
        order: Order,
        keep: bool,
    ) {
        let before = self.len;
        for (to, task) in self.before.iter_mut().zip(&self.list[..before]) {
            *to = task.id;
        }

        self.len = 0;
        for task in ending {
            self.push(task);
        }
        // The first process of a task can come after the others.
        for (index, process) in processes.list().iter().enumerate() {
            self.task_of[index] = NONE;
            if processes.root(index) == index && !skip(process.id) {
                self.task_of[index] = self.len.min(MAX - 1) as u16;
                self.push(Task {
                    id: process.id,
                    name: process.name,
                    ..Task::EMPTY
                });
            }
        }
        for (index, process) in processes.list().iter().enumerate() {
            let task = self.task_of[processes.root(index)];
            if task != NONE {
                let task = &mut self.list[task as usize];
                task.processes += 1;
                task.memory += process.memory;
                task.load += process.load;
                task.window |= process.window;
            }
        }

        let list = &mut self.list[..self.len];
        for task in &mut *list {
            let place = |id| self.before[..before].iter().position(|&old| old == id);
            task.place = match keep {
                true => place(task.id).map_or(u32::MAX, |place| place as u32),
                false => 0,
            };
        }
        list.sort_unstable_by(|a, b| {
            let by_value = match order {
                Order::Memory => b.memory.cmp(&a.memory),
                Order::Load => b.load.cmp(&a.load),
                Order::Name => Ordering::Equal,
            };
            (a.place.cmp(&b.place))
                .then(b.window.cmp(&a.window))
                .then(by_value)
                .then_with(|| a.name.compare(&b.name))
                .then(a.id.pid.cmp(&b.id.pid))
        });
    }

    fn push(&mut self, task: Task) {
        if self.len < MAX {
            self.list[self.len] = task;
            self.len += 1;
        }
    }
}

/// `part` of `whole` in percent, rounded and capped at 100.
pub fn percent(part: u64, whole: u64) -> u64 {
    if whole == 0 {
        return 0;
    }
    ((part.saturating_mul(100).saturating_add(whole / 2)) / whole).min(100)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn process(pid: u32, parent: u32, started: u64, name: &str) -> Process {
        let name = Name::new(name.encode_utf16());
        Process::new(Id { pid, started }, parent, name, 10, 0)
    }

    pub fn snapshot(list: &[Process]) -> Box<Processes> {
        let mut processes = Box::new(Processes::new());
        list.iter().for_each(|&process| processes.push(process));
        processes.finish(&Processes::new(), true);
        processes
    }

    fn pids(tasks: &Tasks) -> Vec<u32> {
        tasks.list().iter().map(|task| task.id.pid).collect()
    }

    fn update(tasks: &mut Tasks, processes: &Processes, order: Order, keep: bool) {
        tasks.update(processes, [].into_iter(), |_| false, order, keep);
    }

    #[test]
    fn a_program_and_its_children_are_one_task() {
        let processes = snapshot(&[
            process(90, 1, 5, "browser.exe"),
            process(20, 90, 6, "browser.exe"),
            process(30, 20, 7, "browser.exe"),
            process(40, 90, 8, "helper.exe"),
            process(50, 1, 9, "browser.exe"),
        ]);
        let mut tasks = Box::new(Tasks::new());
        update(&mut tasks, &processes, Order::Memory, false);
        assert_eq!(pids(&tasks), [90, 50, 40]);
        assert_eq!(tasks.list()[0].processes, 3);
        assert_eq!(tasks.list()[0].memory, 30);
    }

    #[test]
    fn a_reused_process_number_is_not_a_parent() {
        let processes = snapshot(&[process(10, 1, 50, "a.exe"), process(20, 10, 40, "a.exe")]);
        assert_eq!(processes.root(1), 1);
        assert!(!processes.contains(Id {
            pid: 10,
            started: 49
        }));
    }

    #[test]
    fn processes_that_claim_each_other_do_not_hang() {
        let processes = snapshot(&[process(10, 20, 5, "a.exe"), process(20, 10, 5, "a.exe")]);
        processes.root(0);
    }

    #[test]
    fn load_is_the_time_between_two_measurements() {
        let at = |busy| Process {
            busy,
            ..process(10, 1, 5, "a.exe")
        };
        let load = |processes: &Processes| processes.list()[0].load;
        let first = snapshot(&[at(1000)]);
        assert_eq!(load(&first), 0);

        let mut next = Box::new(Processes::new());
        next.push(at(1300));
        next.finish(&first, true);
        assert_eq!(load(&next), 300);

        // A look in between shows the old value and does not lose any time.
        let mut between = Box::new(Processes::new());
        between.push(at(1350));
        between.finish(&next, false);
        assert_eq!(load(&between), 300);
        let mut last = Box::new(Processes::new());
        last.push(at(1400));
        last.finish(&between, true);
        assert_eq!(load(&last), 100);
    }

    #[test]
    fn windows_come_first_and_kept_tasks_do_not_move() {
        let with = |pid, memory, window| Process {
            memory,
            window,
            ..process(pid, 0, 5, "a.exe")
        };
        let mut tasks = Box::new(Tasks::new());
        let first = snapshot(&[with(1, 5, false), with(2, 9, false), with(3, 1, true)]);
        update(&mut tasks, &first, Order::Memory, false);
        assert_eq!(pids(&tasks), [3, 2, 1]);

        let second = snapshot(&[with(1, 99, false), with(3, 1, true), with(4, 500, true)]);
        update(&mut tasks, &second, Order::Memory, true);
        assert_eq!(pids(&tasks), [3, 1, 4]);
        update(&mut tasks, &second, Order::Memory, false);
        assert_eq!(pids(&tasks), [4, 3, 1]);
    }

    #[test]
    fn names_sort_without_case() {
        let mut tasks = Box::new(Tasks::new());
        let processes = snapshot(&[
            process(1, 0, 5, "beta"),
            process(2, 0, 5, "Alpha"),
            process(3, 0, 5, "Gamma"),
        ]);
        update(&mut tasks, &processes, Order::Name, false);
        assert_eq!(pids(&tasks), [2, 1, 3]);
    }

    #[test]
    fn more_processes_than_fit_are_left_out() {
        let mut processes = Box::new(Processes::new());
        for pid in 0..MAX as u32 + 10 {
            processes.push(process(pid, 0, 5, "bomb.exe"));
        }
        processes.finish(&Processes::new(), true);
        let mut tasks = Box::new(Tasks::new());
        update(&mut tasks, &processes, Order::Memory, false);
        assert_eq!(tasks.list().iter().map(|t| t.processes).sum::<u32>(), 4096);
    }

    #[test]
    fn percent_rounds_caps_and_survives_zero() {
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(2, 3), 67);
        assert_eq!(percent(7, 5), 100);
        assert_eq!(percent(5, 0), 0);
    }
}
