//! Ending a task, step by step: ask it to close, wait, end it by force, and
//! look whether it is really gone.

use crate::tasks::{Id, Processes, Task};
use crate::text::Text;

/// How long a program has to close by itself, in milliseconds like all times here.
const GRACE: u64 = 3000;
/// Before that, a second click counts as an accident.
const PATIENCE: u64 = 500;
/// A process that still exists after this long is held by a driver.
const STUCK: u64 = 5000;
/// How long the result stays in the list.
const SUCCESS_SHOWN: u64 = 4000;
const FAILURE_SHOWN: u64 = 10_000;

/// Processes of one task that are watched at a time. Others follow as these end.
const MEMBERS: usize = 256;
/// Tasks that can be ended at the same time.
const SLOTS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// The slot is not in use.
    Free,
    /// Asked to close, and has time to do so.
    Closing,
    /// Ended by force, but not gone yet.
    Ending,
    Ended,
    /// The system refused.
    Denied,
    /// The system would crash without it.
    Critical,
}

#[derive(Clone, Copy)]
pub struct Member {
    pub id: Id,
    /// Whether it has been ended by force.
    pub cut: bool,
}

pub struct Ending {
    phase: Phase,
    task: Task,
    members: [Member; MEMBERS],
    len: usize,
    /// All processes seen so far, including those already gone.
    total: u32,
    begun: u64,
    /// When the current phase began.
    since: u64,
}

impl Ending {
    const FREE: Self = Self {
        phase: Phase::Free,
        task: Task::EMPTY,
        members: [Member {
            id: Id { pid: 0, started: 0 },
            cut: false,
        }; MEMBERS],
        len: 0,
        total: 0,
        begun: 0,
        since: 0,
    };

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn set_phase(&mut self, phase: Phase, now: u64) {
        self.phase = phase;
        self.since = now;
    }

    pub fn members(&mut self) -> &mut [Member] {
        &mut self.members[..self.len]
    }

    fn owns(&self, id: Id) -> bool {
        self.members[..self.len]
            .iter()
            .any(|member| member.id == id)
    }

    /// The same by number alone, for a process that is known to run.
    #[cfg(windows)]
    pub fn owns_pid(&self, pid: u32) -> bool {
        self.members[..self.len].iter().any(|m| m.id.pid == pid)
    }

    /// Stops waiting for the program to close by itself.
    pub fn hurry(&mut self, now: u64) {
        // The second half of a double click does not mean that.
        if self.phase == Phase::Closing && now.saturating_sub(self.since) >= PATIENCE {
            self.set_phase(Phase::Ending, now);
        }
    }

    fn add(&mut self, id: Id) {
        if self.len < MEMBERS {
            self.members[self.len] = Member { id, cut: false };
            self.len += 1;
            self.total += 1;
        }
    }

    /// Compares with what still runs and moves on to the next phase if it is time.
    fn update(&mut self, processes: &Processes, now: u64) {
        let waited = now.saturating_sub(self.since);
        match self.phase {
            Phase::Free => return,
            Phase::Ended if waited >= SUCCESS_SHOWN => return self.phase = Phase::Free,
            Phase::Ended => return,
            Phase::Denied | Phase::Critical if waited >= FAILURE_SHOWN => {
                return self.phase = Phase::Free;
            }
            _ => {}
        }

        // Children started in the meantime, while their parent is still known.
        for process in processes.list() {
            let parent = |member: &Member| {
                member.id.pid == process.parent && member.id.started <= process.id.started
            };
            if process.name == self.task.name
                && self.members[..self.len].iter().any(parent)
                && !self.owns(process.id)
            {
                self.add(process.id);
            }
        }

        let mut left = 0;
        for index in 0..self.len {
            if processes.contains(self.members[index].id) {
                self.members[left] = self.members[index];
                left += 1;
            }
        }
        self.len = left;

        if left == 0 {
            self.set_phase(Phase::Ended, now);
        } else if self.phase == Phase::Closing && waited >= GRACE {
            self.set_phase(Phase::Ending, now);
        }
    }

    /// How much of the thread is left, in thousandths.
    pub fn thread(&self, now: u64) -> u64 {
        match self.phase {
            Phase::Closing => 1000 - now.saturating_sub(self.since).min(GRACE) * 1000 / GRACE,
            Phase::Ending => self.len as u64 * 1000 / u64::from(self.total.max(1)),
            _ => 0,
        }
    }

    /// A word or two for the list.
    pub fn push_status(&self, now: u64, text: &mut Text) {
        match self.phase {
            Phase::Free => {}
            Phase::Closing => _ = text.push("closing ").push_seconds(self.grace(now)),
            Phase::Ending if self.stuck(now) => _ = text.push("stuck"),
            Phase::Ending if self.total == 1 => _ = text.push("ending"),
            Phase::Ending => {
                text.push("ending, ").push_number(self.len as u64);
                text.push(" left");
            }
            Phase::Ended => _ = text.push("ended in ").push_seconds(self.took()),
            Phase::Denied => _ = text.push("access denied"),
            Phase::Critical => _ = text.push("protected"),
        }
    }

    /// A sentence for the bottom of the window.
    pub fn push_description(&self, now: u64, admin: bool, text: &mut Text) {
        match self.phase {
            Phase::Free => {}
            Phase::Closing => {
                text.push("Asked it to close, ending it in ");
                text.push_seconds(self.grace(now));
            }
            Phase::Ending if self.stuck(now) => _ = text.push("Ended, but a driver still holds it"),
            Phase::Ending => {
                text.push("Ending it by force, ");
                text.push_number(self.len as u64).push(" of ");
                text.push_number(self.total.into()).push(" left");
            }
            Phase::Ended => _ = text.push("Ended in ").push_seconds(self.took()),
            Phase::Denied if admin => _ = text.push("The system protects this process"),
            Phase::Denied => _ = text.push("Needs administrator rights"),
            Phase::Critical => _ = text.push("The system would crash without it"),
        }
    }

    fn grace(&self, now: u64) -> u64 {
        GRACE.saturating_sub(now.saturating_sub(self.since))
    }

    fn stuck(&self, now: u64) -> bool {
        now.saturating_sub(self.since) >= STUCK
    }

    fn took(&self) -> u64 {
        self.since.saturating_sub(self.begun)
    }
}

pub struct Endings {
    list: [Ending; SLOTS],
}

impl Endings {
    pub const fn new() -> Self {
        Self {
            list: [const { Ending::FREE }; SLOTS],
        }
    }

    pub fn get(&self, slot: u8) -> &Ending {
        &self.list[slot as usize]
    }

    pub fn list(&mut self) -> &mut [Ending] {
        &mut self.list
    }

    /// Starts with giving the task time to close. `None` if too many others are
    /// being ended already.
    pub fn begin(&mut self, task: &Task, processes: &Processes, now: u64) -> Option<&mut Ending> {
        let slot = self.list.iter().position(|e| e.phase == Phase::Free)?;
        let ending = &mut self.list[slot];
        ending.set_phase(Phase::Closing, now);
        ending.task = *task;
        ending.task.ending = Some(slot as u8);
        ending.begun = now;
        ending.total = 0;
        ending.len = 0;
        // The first process goes first, or it might restart the others.
        ending.add(task.id);
        for (index, process) in processes.list().iter().enumerate() {
            if process.id != task.id && processes.list()[processes.root(index)].id == task.id {
                ending.add(process.id);
            }
        }
        Some(ending)
    }

    pub fn update(&mut self, processes: &Processes, now: u64) {
        for ending in &mut self.list {
            ending.update(processes, now);
        }
    }

    /// Whether something is still changing that the user wants to watch.
    pub fn active(&self) -> bool {
        self.list
            .iter()
            .any(|ending| matches!(ending.phase, Phase::Closing | Phase::Ending))
    }

    pub fn tasks(&self) -> impl Iterator<Item = Task> {
        self.list
            .iter()
            .filter(|ending| ending.phase != Phase::Free)
            .map(|ending| ending.task)
    }

    pub fn owns(&self, id: Id) -> bool {
        self.list
            .iter()
            .any(|ending| ending.phase != Phase::Free && ending.owns(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::tests::{process, snapshot};
    use crate::tasks::{Order, Tasks};

    /// Begins ending the task of the first process in `processes`.
    fn begin(endings: &mut Endings, processes: &Processes) {
        let mut tasks = Box::new(Tasks::new());
        tasks.update(processes, [].into_iter(), |_| false, Order::Name, false);
        let id = processes.list()[0].id;
        let task = tasks.list().iter().find(|task| task.id == id).unwrap();
        endings.begin(task, processes, 0).unwrap();
    }

    fn status(ending: &Ending, now: u64) -> String {
        let mut text = Text::new();
        ending.push_status(now, &mut text);
        String::from_utf16(text.units()).unwrap()
    }

    #[test]
    fn a_program_that_closes_is_never_forced() {
        let mut endings = Box::new(Endings::new());
        let processes = snapshot(&[process(1, 0, 5, "a.exe")]);
        begin(&mut endings, &processes);
        endings.update(&processes, 1000);
        assert_eq!(endings.get(0).phase(), Phase::Closing);
        assert_eq!(status(endings.get(0), 1000), "closing 2.0 s");
        assert_eq!(endings.get(0).thread(1500), 500);
        endings.update(&snapshot(&[]), 1200);
        assert_eq!(endings.get(0).phase(), Phase::Ended);
        assert_eq!(status(endings.get(0), 1300), "ended in 1.2 s");
        assert!(!endings.active());
        // The result disappears by itself.
        assert_eq!(endings.tasks().count(), 1);
        endings.update(&snapshot(&[]), 1200 + SUCCESS_SHOWN);
        assert_eq!(endings.tasks().count(), 0);
    }

    #[test]
    fn a_program_that_stays_is_forced_after_the_grace_period() {
        let mut endings = Box::new(Endings::new());
        let processes = snapshot(&[process(1, 0, 5, "a.exe"), process(2, 1, 5, "a.exe")]);
        begin(&mut endings, &processes);
        endings.update(&processes, GRACE - 1);
        assert_eq!(endings.get(0).phase(), Phase::Closing);
        endings.update(&processes, GRACE);
        assert_eq!(endings.get(0).phase(), Phase::Ending);
        assert_eq!(status(endings.get(0), GRACE), "ending, 2 left");
        assert_eq!(status(endings.get(0), GRACE + STUCK), "stuck");
        endings.update(&snapshot(&[process(2, 1, 5, "a.exe")]), GRACE + 10);
        assert_eq!(endings.get(0).thread(GRACE + 10), 500);
    }

    #[test]
    fn a_double_click_does_not_skip_the_grace_period() {
        let mut endings = Box::new(Endings::new());
        begin(&mut endings, &snapshot(&[process(1, 0, 5, "a.exe")]));
        endings.list()[0].hurry(PATIENCE - 1);
        assert_eq!(endings.get(0).phase(), Phase::Closing);
        endings.list()[0].hurry(PATIENCE);
        assert_eq!(endings.get(0).phase(), Phase::Ending);
    }

    #[test]
    fn children_started_meanwhile_belong_to_it_but_strangers_do_not() {
        let mut endings = Box::new(Endings::new());
        begin(&mut endings, &snapshot(&[process(1, 0, 5, "a.exe")]));
        // The parent is already gone, but its new child is still recognised.
        let later = snapshot(&[
            process(2, 1, 6, "a.exe"),
            process(3, 1, 6, "b.exe"),
            process(4, 0, 6, "a.exe"),
        ]);
        endings.update(&later, 100);
        assert_eq!(endings.get(0).phase(), Phase::Closing);
        let owned = |pid| endings.owns(Id { pid, started: 6 });
        assert_eq!([owned(2), owned(3), owned(4)], [true, false, false]);
    }

    #[test]
    fn a_new_process_with_the_same_number_is_left_alone() {
        let mut endings = Box::new(Endings::new());
        begin(&mut endings, &snapshot(&[process(1, 0, 5, "a.exe")]));
        endings.update(&snapshot(&[process(1, 0, 9, "a.exe")]), 100);
        assert_eq!(endings.get(0).phase(), Phase::Ended);
        assert!(!endings.owns(Id { pid: 1, started: 9 }));
    }

    #[test]
    fn the_first_process_is_ended_first() {
        let mut endings = Box::new(Endings::new());
        let processes = snapshot(&[process(9, 0, 5, "a.exe"), process(2, 9, 5, "a.exe")]);
        let mut tasks = Box::new(Tasks::new());
        tasks.update(&processes, [].into_iter(), |_| false, Order::Name, false);
        let ending = endings.begin(&tasks.list()[0], &processes, 0).unwrap();
        let pids: Vec<_> = ending.members().iter().map(|m| m.id.pid).collect();
        assert_eq!(pids, [9, 2]);
    }

    #[test]
    fn larger_tasks_than_fit_are_ended_in_turns() {
        let mut all = vec![process(1, 0, 5, "bomb.exe")];
        all.extend((2..=600).map(|pid| process(pid, 1, 6, "bomb.exe")));
        let mut endings = Box::new(Endings::new());
        begin(&mut endings, &snapshot(&all));
        endings.list()[0].set_phase(Phase::Ending, 0);
        let mut rounds = 0;
        while endings.get(0).phase() == Phase::Ending && rounds < 10 {
            // Everything but the first process ends; that one is in a driver's hands.
            let gone: Vec<_> = endings.list()[0].members().iter().map(|m| m.id).collect();
            all.retain(|process| process.id.pid == 1 || !gone.contains(&process.id));
            endings.update(&snapshot(&all), rounds);
            rounds += 1;
        }
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn a_failure_is_shown_and_then_forgotten() {
        let mut endings = Box::new(Endings::new());
        let processes = snapshot(&[process(1, 0, 5, "a.exe")]);
        begin(&mut endings, &processes);
        endings.list()[0].set_phase(Phase::Denied, 0);
        endings.update(&processes, 100);
        assert_eq!(status(endings.get(0), 100), "access denied");
        endings.update(&processes, FAILURE_SHOWN);
        assert!(!endings.owns(processes.list()[0].id));
    }

    #[test]
    fn there_is_a_limit_to_how_many_run_at_once() {
        let mut endings = Box::new(Endings::new());
        let processes = snapshot(&[process(1, 0, 5, "a.exe")]);
        (0..SLOTS).for_each(|_| begin(&mut endings, &processes));
        let task = endings.tasks().next().unwrap();
        assert!(endings.begin(&task, &processes, 0).is_none());
    }
}
