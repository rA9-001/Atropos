//! What the user sees of the list: the selection and the part scrolled into view.

use crate::tasks::{Id, Order, Task};

pub struct View {
    order: Order,
    /// Follows the task, not the line, so a moving list never changes it.
    selected: Option<Id>,
    /// Index of the first visible line.
    top: usize,
    /// How many lines fit into the window.
    lines: usize,
}

impl View {
    pub const fn new() -> Self {
        Self {
            order: Order::Memory,
            selected: None,
            top: 0,
            lines: 0,
        }
    }

    pub fn order(&self) -> Order {
        self.order
    }

    pub fn top(&self) -> usize {
        self.top
    }

    pub fn sort_by(&mut self, order: Order) {
        self.order = order;
        self.top = 0;
    }

    pub fn selected<'a>(&self, tasks: &'a [Task]) -> Option<&'a Task> {
        Some(&tasks[self.index(tasks)?])
    }

    fn index(&self, tasks: &[Task]) -> Option<usize> {
        let id = self.selected?;
        tasks.iter().position(|task| task.id == id)
    }

    /// Call this after the list or the size of the window changed.
    pub fn fit(&mut self, tasks: &[Task], lines: usize) {
        self.lines = lines;
        self.top = self.top.min(self.last_top(tasks.len()));
        if self.index(tasks).is_none() {
            self.selected = None;
        }
    }

    fn last_top(&self, tasks: usize) -> usize {
        tasks.saturating_sub(self.lines)
    }

    pub fn scroll(&mut self, tasks: &[Task], by: isize) {
        let last = self.last_top(tasks.len());
        self.top = self.top.saturating_add_signed(by).min(last);
    }

    /// Selects a task without scrolling to it.
    pub fn select(&mut self, task: Option<Id>) {
        self.selected = task;
    }

    /// Moves the selection by `by` lines, or into the list if there is none.
    pub fn step(&mut self, tasks: &[Task], by: isize) {
        let Some(last) = tasks.len().checked_sub(1) else {
            return;
        };
        let index = match self.index(tasks) {
            Some(index) => index.saturating_add_signed(by).min(last),
            None if by < 0 => last,
            None => 0,
        };
        self.reveal(tasks, index);
    }

    /// Moves the selection by almost a window.
    pub fn page(&mut self, tasks: &[Task], down: bool) {
        let lines = self.lines.saturating_sub(1).max(1) as isize;
        self.step(tasks, if down { lines } else { -lines });
    }

    /// Selects the next task whose name starts with `letter`.
    pub fn jump(&mut self, tasks: &[Task], letter: u16) {
        let start = self.index(tasks).map_or(0, |index| index + 1);
        let next = (start..tasks.len())
            .chain(0..start.min(tasks.len()))
            .find(|&index| tasks[index].name.starts_with(letter));
        if let Some(index) = next {
            self.reveal(tasks, index);
        }
    }

    fn reveal(&mut self, tasks: &[Task], index: usize) {
        self.selected = Some(tasks[index].id);
        self.top = self
            .top
            .max((index + 1).saturating_sub(self.lines))
            .min(index);
    }

    /// First and last visible line of the list in thousandths, for the scroll
    /// bar. `None` if everything fits.
    pub fn span(&self, tasks: &[Task]) -> Option<(i32, i32)> {
        let all = tasks.len();
        (all > self.lines).then(|| {
            let thousandths = |line: usize| (line * 1000 / all) as i32;
            (
                thousandths(self.top),
                thousandths((self.top + self.lines).min(all)),
            )
        })
    }

    /// Scrolls so that the scroll bar begins at `start` thousandths.
    pub fn drag(&mut self, tasks: &[Task], start: i32) {
        let line = start.max(0) as usize * tasks.len() / 1000;
        self.top = line.min(self.last_top(tasks.len()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::Name;

    fn tasks(names: &[&str]) -> Vec<Task> {
        let task = |(pid, name): (usize, &&str)| {
            let mut task = Task::EMPTY;
            task.id.pid = pid as u32;
            task.name = Name::new(name.encode_utf16());
            task
        };
        names.iter().enumerate().map(task).collect()
    }

    fn selected(view: &View, tasks: &[Task]) -> Option<u32> {
        view.selected(tasks).map(|task| task.id.pid)
    }

    #[test]
    fn the_selection_follows_the_task() {
        let mut list = tasks(&["a", "b", "c"]);
        let mut view = View::new();
        view.fit(&list, 10);
        view.select(Some(list[1].id));
        list.swap(1, 2);
        view.fit(&list, 10);
        assert_eq!(selected(&view, &list), Some(1));
        // Nothing else takes the place of a task that is gone.
        list.remove(2);
        view.fit(&list, 10);
        assert_eq!(selected(&view, &list), None);
    }

    #[test]
    fn moving_the_selection_scrolls_along() {
        let list = tasks(&["a", "b", "c", "d", "e"]);
        let mut view = View::new();
        view.fit(&list, 2);
        view.step(&list, 1);
        assert_eq!((selected(&view, &list), view.top()), (Some(0), 0));
        view.step(&list, 3);
        assert_eq!((selected(&view, &list), view.top()), (Some(3), 2));
        view.step(&list, 100);
        assert_eq!((selected(&view, &list), view.top()), (Some(4), 3));
        view.step(&list, -100);
        assert_eq!((selected(&view, &list), view.top()), (Some(0), 0));
    }

    #[test]
    fn scrolling_stops_at_both_ends() {
        let list = tasks(&["a", "b", "c", "d", "e"]);
        let mut view = View::new();
        view.fit(&list, 2);
        view.scroll(&list, 100);
        assert_eq!(view.top(), 3);
        assert_eq!(view.span(&list), Some((600, 1000)));
        view.scroll(&list, -100);
        assert_eq!(view.top(), 0);
        view.drag(&list, 400);
        assert_eq!(view.top(), 2);
        view.drag(&list, -5);
        assert_eq!(view.top(), 0);
        view.fit(&list, 5);
        assert_eq!(view.span(&list), None);
    }

    #[test]
    fn letters_go_round_all_matches() {
        let list = tasks(&["Alpha", "beta", "almond", "gamma"]);
        let mut view = View::new();
        view.fit(&list, 10);
        let mut jump = |letter: char| {
            view.jump(&list, letter as u16);
            selected(&view, &list)
        };
        assert_eq!(jump('a'), Some(0));
        assert_eq!(jump('A'), Some(2));
        assert_eq!(jump('a'), Some(0));
        assert_eq!(jump('x'), Some(0));
    }

    #[test]
    fn an_empty_list_is_no_problem() {
        let mut view = View::new();
        view.fit(&[], 0);
        view.step(&[], 1);
        view.page(&[], true);
        view.jump(&[], 97);
        view.scroll(&[], 1);
        assert!(view.selected(&[]).is_none());
        assert_eq!(view.span(&[]), None);
    }
}
