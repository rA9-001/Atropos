//! A plain X11 window, which also runs on Wayland desktops through XWayland.

mod proc;

use std::error::Error;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use x11rb::COPY_DEPTH_FROM_PARENT;
use x11rb::connection::Connection;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::ending::{Endings, Phase};
use crate::tasks::{Order, Processes, Task, Tasks, percent};
use crate::text::Text;
use crate::view::View;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const INTERVAL: Duration = Duration::from_secs(1);
/// While a task is being ended, so that the list shows it live.
const LIVE_INTERVAL: Duration = Duration::from_millis(100);
/// CPU load is measured between two looks; at the start this is the second one.
const FIRST_INTERVAL: Duration = Duration::from_millis(250);

const WIDTH: i16 = 460;
const HEIGHT: i16 = HEADER + 18 * LINE + FOOTER;
const MIN_WIDTH: i16 = 380;
const MIN_HEIGHT: i16 = HEADER + 4 * LINE + FOOTER;
const HEADER: i16 = 28;
const LINE: i16 = 24;
const FOOTER: i16 = 60;
const MARGIN: i16 = 14;
const GAP: i16 = 8;
/// Right edges of the two columns with numbers, from the right edge of the window.
const LOAD_RIGHT: i16 = 92;
const MEMORY_RIGHT: i16 = 18;
const LOAD_WIDTH: i16 = 56;
/// Width of the text that takes the place of both columns.
const STATUS_WIDTH: i16 = 130;
const BUTTON_WIDTH: i16 = 136;
const BUTTON_HEIGHT: i16 = 32;
const SCROLL_BAR: i16 = 5;
/// The part of the right edge that reacts to the mouse.
const SCROLL_AREA: i16 = 14;
const MIN_THUMB: i16 = 24;
const THREAD: i16 = 2;
/// Every glyph of the font every X server has built in is this wide.
const GLYPH_WIDTH: i16 = 6;
/// From the middle of a line of text down to where its letters stand.
const BASELINE: i16 = 4;
const WHEEL_LINES: isize = 3;

const BACKGROUND: u32 = 0x141419;
const SELECTED: u32 = 0x30303d;
const RULE: u32 = 0x2c2c37;
const DIM: u32 = 0x8e8d9c;
const TEXT: u32 = 0xeceaf0;
const RED: u32 = 0xd03644;
const PRESSED: u32 = 0xa02632;
const DISABLED: u32 = 0x26262f;
const THUMB: u32 = 0x545362;

// From keysymdef.h.
const KEY_HOME: u32 = 0xff50;
const KEY_UP: u32 = 0xff52;
const KEY_DOWN: u32 = 0xff54;
const KEY_PAGE_UP: u32 = 0xff55;
const KEY_PAGE_DOWN: u32 = 0xff56;
const KEY_END: u32 = 0xff57;
const KEY_DELETE: u32 = 0xffff;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        WM_STATE,
        _NET_WM_STATE,
        _NET_WM_STATE_ABOVE,
    }
}

pub fn run() {
    if let Err(error) = try_run() {
        eprintln!("atropos: {error}");
        std::process::exit(1);
    }
}

/// What the mouse button is being held on.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    Nothing,
    Button,
    /// The scroll bar, this far below its upper end.
    Bar(i16),
}

struct App {
    connection: RustConnection,
    window: Window,
    gc: Gcontext,
    /// One strip of the window, drawn here first so that nothing flickers.
    strip: Pixmap,
    width: i16,
    height: i16,
    held: Held,

    /// The current look at the processes and the one before.
    processes: Box<[Processes; 2]>,
    current: usize,
    tasks: Box<Tasks>,
    endings: Box<Endings>,
    view: View,
    start: Instant,
    /// When CPU load was last measured.
    measured: Option<Instant>,
    /// CPU time there was between the last two measurements.
    capacity: u64,
    admin: bool,
}

fn try_run() -> Result<()> {
    // Only administrators may do this, and only they need no permission to try.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, -10) };

    let (connection, screen) = x11rb::connect(None)?;
    let atoms = Atoms::new(&connection)?.reply()?;
    let window = create_window(&connection, &connection.setup().roots[screen], &atoms)?;
    let gc = create_gc(&connection, window)?;
    let keys = Keys::read(&connection)?;
    let mut app = App {
        strip: connection.generate_id()?,
        connection,
        window,
        gc,
        width: 0,
        height: 0,
        held: Held::Nothing,
        processes: Box::new([const { Processes::new() }; 2]),
        current: 0,
        tasks: Box::new(Tasks::new()),
        endings: Box::new(Endings::new()),
        view: View::new(),
        start: Instant::now(),
        measured: None,
        capacity: 0,
        admin: unsafe { libc::geteuid() } == 0,
    };
    app.resize(WIDTH, HEIGHT)?;
    app.update(false);
    app.connection.map_window(window)?;

    let mut next = Instant::now() + FIRST_INTERVAL;
    let mut minimized = false;
    let mut released = (0, 0);
    loop {
        let mut redraw = false;
        while let Some(event) = app.connection.poll_for_event()? {
            redraw = true;
            match event {
                Event::ConfigureNotify(event) => {
                    app.resize(event.width as i16, event.height as i16)?;
                }
                Event::ButtonPress(event) => match event.detail {
                    1 => app.mouse_down(event.event_x, event.event_y),
                    4 => app.view.scroll(app.tasks.list(), -WHEEL_LINES),
                    5 => app.view.scroll(app.tasks.list(), WHEEL_LINES),
                    _ => {}
                },
                Event::MotionNotify(event) => app.mouse_move(event.event_y),
                Event::ButtonRelease(event) if event.detail == 1 => {
                    let held = std::mem::replace(&mut app.held, Held::Nothing);
                    if held == Held::Button && app.on_button(event.event_x, event.event_y) {
                        app.press();
                        next = Instant::now();
                    }
                }
                Event::KeyRelease(event) => released = (event.detail, event.time),
                Event::KeyPress(event) => {
                    let key = keys.symbol(event.detail);
                    // While a key is held, the server releases and presses it at once.
                    let repeated = released == (event.detail, event.time);
                    if key != KEY_DELETE {
                        app.key(key);
                    } else if !repeated {
                        app.press();
                        next = Instant::now();
                    }
                }
                Event::PropertyNotify(event) if event.atom == atoms.WM_STATE => {
                    let state = (app.connection)
                        .get_property(false, window, atoms.WM_STATE, AtomEnum::ANY, 0, 1)?
                        .reply()?;
                    // 3 is IconicState.
                    let now_minimized = state.value32().and_then(|mut v| v.next()) == Some(3);
                    if minimized && !now_minimized {
                        app.measured = None;
                        app.capacity = 0;
                        next = Instant::now();
                    }
                    minimized = now_minimized;
                }
                Event::ClientMessage(event)
                    if event.data.as_data32()[0] == atoms.WM_DELETE_WINDOW =>
                {
                    return Ok(());
                }
                _ => {}
            }
        }

        // Nobody can see a minimized window: sleep until the server has news.
        let watching = !minimized || app.endings.active();
        if watching && Instant::now() >= next {
            // A list that moves under the mouse is a good way to end the wrong task.
            let keep = app.mouse_on_list()?;
            app.update(keep);
            redraw = true;
            next = Instant::now()
                + if app.endings.active() {
                    LIVE_INTERVAL
                } else if app.capacity == 0 {
                    FIRST_INTERVAL
                } else {
                    INTERVAL
                };
        }
        if redraw {
            app.paint()?;
        }
        app.connection.flush()?;
        let time = next.saturating_duration_since(Instant::now());
        wait(&app.connection, watching.then_some(time));
    }
}

/// Sleeps until the server sends something or the time is up.
fn wait(connection: &RustConnection, time: Option<Duration>) {
    let mut socket = libc::pollfd {
        fd: connection.stream().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let timeout = time.map_or(-1, |time| time.as_millis() as i32 + 1);
    unsafe { libc::poll(&mut socket, 1, timeout) };
}

/// Which key means what, as the user has set it up.
struct Keys {
    first: u8,
    per_key: usize,
    symbols: Vec<u32>,
}

impl Keys {
    fn read(connection: &RustConnection) -> Result<Self> {
        let setup = connection.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let mapping = connection
            .get_keyboard_mapping(first, last - first + 1)?
            .reply()?;
        Ok(Self {
            first,
            per_key: mapping.keysyms_per_keycode.into(),
            symbols: mapping.keysyms,
        })
    }

    fn symbol(&self, code: u8) -> u32 {
        let index = usize::from(code.saturating_sub(self.first)) * self.per_key;
        self.symbols.get(index).copied().unwrap_or(0)
    }
}

fn create_window(connection: &RustConnection, screen: &Screen, atoms: &Atoms) -> Result<Window> {
    let window = connection.generate_id()?;
    let events = EventMask::EXPOSURE
        | EventMask::STRUCTURE_NOTIFY
        | EventMask::PROPERTY_CHANGE
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::BUTTON1_MOTION
        | EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE;
    connection.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        screen.root,
        0,
        0,
        WIDTH as u16,
        HEIGHT as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(BACKGROUND)
            .event_mask(events),
    )?;

    let (string, atom, replace) = (AtomEnum::STRING, AtomEnum::ATOM, PropMode::REPLACE);
    let class = b"atropos\0Atropos\0";
    connection.change_property8(replace, window, AtomEnum::WM_NAME, string, b"Atropos")?;
    connection.change_property8(replace, window, AtomEnum::WM_CLASS, string, class)?;
    let protocols = [atoms.WM_DELETE_WINDOW];
    connection.change_property32(replace, window, atoms.WM_PROTOCOLS, atom, &protocols)?;
    let state = [atoms._NET_WM_STATE_ABOVE];
    connection.change_property32(replace, window, atoms._NET_WM_STATE, atom, &state)?;

    let hints = WmSizeHints {
        min_size: Some((MIN_WIDTH.into(), MIN_HEIGHT.into())),
        ..WmSizeHints::new()
    };
    hints.set_normal_hints(connection, window)?;
    Ok(window)
}

fn create_gc(connection: &RustConnection, window: Window) -> Result<Gcontext> {
    let font = connection.generate_id()?;
    connection.open_font(font, b"fixed")?.check()?;
    let gc = connection.generate_id()?;
    let values = CreateGCAux::new().font(font).graphics_exposures(0);
    connection.create_gc(gc, window, &values)?;
    Ok(gc)
}

// Tasks

impl App {
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// Looks at everything that runs and moves every ending on.
    fn update(&mut self, keep: bool) {
        let passed = self.measured.map(|measured| measured.elapsed());
        let wanted = if self.capacity == 0 {
            FIRST_INTERVAL
        } else {
            INTERVAL
        };
        let measure = passed.is_none_or(|passed| passed + LIVE_INTERVAL > wanted);

        let [first, second] = &mut *self.processes;
        let (old, new) = match self.current {
            0 => (first, second),
            _ => (second, first),
        };
        if proc::read(new) {
            new.finish(old, measure);
            self.current ^= 1;
            if measure {
                let (ticks, processors) = unsafe {
                    (
                        libc::sysconf(libc::_SC_CLK_TCK) as u64,
                        libc::sysconf(libc::_SC_NPROCESSORS_ONLN) as u64,
                    )
                };
                let passed = passed.map_or(0, |passed| passed.as_millis() as u64);
                self.capacity = passed * ticks * processors / 1000;
                self.measured = Some(Instant::now());
            }
        }

        let now = self.now();
        self.endings.update(&self.processes[self.current], now);
        for ending in self.endings.list() {
            if ending.phase() == Phase::Ending {
                let phase = proc::cut(ending.members());
                if phase != Phase::Ending {
                    ending.set_phase(phase, now);
                }
            }
        }
        self.sort(keep);
    }

    fn sort(&mut self, keep: bool) {
        let endings = &self.endings;
        self.tasks.update(
            &self.processes[self.current],
            endings.tasks(),
            |id| endings.owns(id),
            self.view.order(),
            keep,
        );
        self.view.fit(self.tasks.list(), self.lines());
    }

    /// The phase of the selected task, `None` if there is nothing to press.
    fn selected(&self) -> Option<(Task, Phase)> {
        let task = *self.view.selected(self.tasks.list())?;
        let phase = task.ending.map(|slot| self.endings.get(slot).phase());
        Some((task, phase.unwrap_or(Phase::Free)))
    }

    /// The button, or the key that does the same.
    fn press(&mut self) {
        let now = self.now();
        let Some((task, phase)) = self.selected() else {
            return;
        };
        let processes = &self.processes[self.current];
        match (phase, task.ending) {
            (Phase::Free, _) => {
                if let Some(ending) = self.endings.begin(&task, processes, now) {
                    let phase = proc::ask(ending.members());
                    ending.set_phase(phase, now);
                }
            }
            (Phase::Closing, Some(slot)) => self.endings.list()[slot as usize].hurry(now),
            _ => {}
        }
    }
}

// Input

impl App {
    fn mouse_down(&mut self, x: i16, y: i16) {
        let bottom = self.list_bottom();
        if self.on_button(x, y) {
            self.held = Held::Button;
        } else if y < HEADER {
            let order = if x >= self.width - LOAD_RIGHT {
                Order::Memory
            } else if x >= self.width - LOAD_RIGHT - LOAD_WIDTH {
                Order::Load
            } else {
                Order::Name
            };
            self.view.sort_by(order);
            self.sort(false);
        } else if x >= self.width - SCROLL_AREA && y < bottom {
            if let Some((top, bottom)) = self.thumb() {
                let inside = (top..bottom).contains(&y);
                self.held = Held::Bar(if inside { y - top } else { (bottom - top) / 2 });
                self.mouse_move(y);
            }
        } else if y < bottom {
            let index = self.view.top() + ((y - HEADER) / LINE) as usize;
            let task = self.tasks.list().get(index).map(|task| task.id);
            self.view.select(task);
        }
    }

    fn mouse_move(&mut self, y: i16) {
        if let Held::Bar(grip) = self.held {
            let height = i32::from(self.list_bottom() - HEADER).max(1);
            let start = i32::from(y - grip - HEADER) * 1000 / height;
            self.view.drag(self.tasks.list(), start);
        }
    }

    fn mouse_on_list(&self) -> Result<bool> {
        let at = self.connection.query_pointer(self.window)?.reply()?;
        let inside = (0..self.width).contains(&at.win_x);
        Ok(at.same_screen && inside && (HEADER..self.list_bottom()).contains(&at.win_y))
    }

    fn key(&mut self, key: u32) {
        let (view, tasks) = (&mut self.view, self.tasks.list());
        match key {
            KEY_UP => view.step(tasks, -1),
            KEY_DOWN => view.step(tasks, 1),
            KEY_HOME => view.step(tasks, -isize::MAX),
            KEY_END => view.step(tasks, isize::MAX),
            KEY_PAGE_UP => view.page(tasks, false),
            KEY_PAGE_DOWN => view.page(tasks, true),
            0x21..=0x7e => view.jump(tasks, key as u16),
            _ => {}
        }
    }
}

// Layout

impl App {
    fn resize(&mut self, width: i16, height: i16) -> Result<()> {
        if width != self.width {
            if self.width != 0 {
                self.connection.free_pixmap(self.strip)?;
            }
            let depth = self.connection.get_geometry(self.window)?.reply()?.depth;
            let (strip, window) = (self.strip, self.window);
            (self.connection).create_pixmap(depth, strip, window, width as u16, FOOTER as u16)?;
        }
        (self.width, self.height) = (width, height);
        self.view.fit(self.tasks.list(), self.lines());
        Ok(())
    }

    fn list_bottom(&self) -> i16 {
        (self.height - FOOTER).max(HEADER)
    }

    /// How many lines are visible in full.
    fn lines(&self) -> usize {
        ((self.list_bottom() - HEADER) / LINE) as usize
    }

    fn on_button(&self, x: i16, y: i16) -> bool {
        let left = self.width - MARGIN - BUTTON_WIDTH;
        let top = self.height - FOOTER + (FOOTER - BUTTON_HEIGHT) / 2;
        (left..left + BUTTON_WIDTH).contains(&x) && (top..top + BUTTON_HEIGHT).contains(&y)
    }

    /// Upper and lower end of the scroll bar, if there is one.
    fn thumb(&self) -> Option<(i16, i16)> {
        let (start, end) = self.view.span(self.tasks.list())?;
        let list = self.list_bottom();
        let at = |part: i32| HEADER + (i32::from(list - HEADER) * part / 1000) as i16;
        let bottom = at(end).max(at(start) + MIN_THUMB);
        // Never beyond the end of the list, even if that makes it start earlier.
        let beyond = (bottom - list).max(0);
        Some((at(start) - beyond, bottom - beyond))
    }
}

// Drawing

#[derive(Clone, Copy)]
enum Align {
    Left,
    Right,
    Center,
}

impl App {
    /// Draws the window strip by strip.
    fn paint(&self) -> Result<()> {
        let bottom = self.list_bottom();
        self.draw_header()?;
        self.copy(0, HEADER)?;

        let tasks = self.tasks.list();
        let selected = self.view.selected(tasks).map(|task| task.id);
        let thumb = self.thumb();
        let mut index = self.view.top();
        let mut top = HEADER;
        while top < bottom {
            let task = tasks.get(index);
            let chosen = task.is_some_and(|task| selected == Some(task.id));
            let background = if chosen { SELECTED } else { BACKGROUND };
            self.fill(0, 0, self.width, LINE, background)?;
            if let Some(task) = task {
                self.draw_task(task)?;
            }
            if let Some((start, end)) = thumb {
                let (from, to) = ((start - top).max(0), (end - top).min(LINE));
                let left = self.width - SCROLL_BAR - 2;
                self.fill(left, from, SCROLL_BAR, to - from, THUMB)?;
            }
            self.copy(top, LINE.min(bottom - top))?;
            top += LINE;
            index += 1;
        }

        self.draw_footer()?;
        self.copy(bottom, self.height - bottom)
    }

    fn draw_header(&self) -> Result<()> {
        self.fill(0, 0, self.width, HEADER, BACKGROUND)?;
        self.fill(0, HEADER - 1, self.width, 1, RULE)?;
        let load = self.width - LOAD_RIGHT;
        let memory = self.width - MEMORY_RIGHT;
        let columns = [
            (MARGIN, load - LOAD_WIDTH, Align::Left, Order::Name, "Name"),
            (load - LOAD_WIDTH, load, Align::Right, Order::Load, "CPU"),
            (load, memory, Align::Right, Order::Memory, "Memory"),
        ];
        for (left, right, align, order, label) in columns {
            // The bright one is the one the list is sorted by.
            let color = if self.view.order() == order {
                TEXT
            } else {
                DIM
            };
            let label = Text::new().push(label).units().to_vec();
            self.write(left, right, HEADER / 2, align, color, &label)?;
        }
        Ok(())
    }

    fn draw_task(&self, task: &Task) -> Result<()> {
        let middle = LINE / 2;
        let ending = task.ending.map(|slot| self.endings.get(slot));
        let ended = ending.is_some_and(|ending| ending.phase() == Phase::Ended);
        let bright = if ended { DIM } else { TEXT };
        let end = self.width - MEMORY_RIGHT;

        let right = if let Some(ending) = ending {
            let mut text = Text::new();
            ending.push_status(self.now(), &mut text);
            let left = end - STATUS_WIDTH;
            self.write(left, end, middle, Align::Right, bright, text.units())?;
            // The thread of life, as long as what is left of it.
            let thread = i32::from(end - MARGIN) * ending.thread(self.now()) as i32 / 1000;
            self.fill(MARGIN, LINE - THREAD, thread as i16, THREAD, RED)?;
            left
        } else {
            let load = self.width - LOAD_RIGHT;
            let share = percent(task.load, self.capacity);
            let color = if share == 0 { DIM } else { TEXT };
            let mut text = Text::new();
            text.push_number(share).push(" %");
            let left = load - LOAD_WIDTH;
            self.write(left, load, middle, Align::Right, color, text.units())?;
            let mut text = Text::new();
            text.push_memory(task.memory);
            self.write(load, end, middle, Align::Right, TEXT, text.units())?;
            left
        };

        let right = right - GAP;
        let name = task.name.units();
        self.write(MARGIN, right, middle, Align::Left, bright, name)?;
        let after = (MARGIN + name.len() as i16 * GLYPH_WIDTH).min(right);
        if ended {
            // Cut.
            self.fill(MARGIN, middle, after - MARGIN, 1, DIM)?;
        }
        if task.processes > 1 {
            let mut text = Text::new();
            text.push("(").push_number(task.processes.into()).push(")");
            let left = after + GAP;
            self.write(left, right, middle, Align::Left, DIM, text.units())?;
        }
        Ok(())
    }

    fn draw_footer(&self) -> Result<()> {
        self.fill(0, 0, self.width, FOOTER, BACKGROUND)?;
        self.fill(0, 0, self.width, 1, RULE)?;

        let selected = self.selected();
        let (mut title, mut details) = (Text::new(), Text::new());
        match selected {
            Some((task, _)) => {
                title.push_units(task.name.units());
                match task.ending {
                    Some(slot) => {
                        let ending = self.endings.get(slot);
                        ending.push_description(self.now(), self.admin, &mut details);
                    }
                    None if task.processes == 1 => _ = details.push("1 process"),
                    None => {
                        details.push_number(task.processes.into());
                        details.push(" processes");
                    }
                }
            }
            None => {
                title.push("Select the task to end");
                let processes = self.processes[self.current].list().len();
                details.push_number(self.tasks.list().len() as u64);
                details.push(" tasks, ").push_number(processes as u64);
                details.push(" processes");
            }
        }
        let left = self.width - MARGIN - BUTTON_WIDTH;
        let (middle, right) = (FOOTER / 2, left - GAP);
        self.write(MARGIN, right, middle - 9, Align::Left, TEXT, title.units())?;
        self.write(MARGIN, right, middle + 9, Align::Left, DIM, details.units())?;

        let phase = selected.map(|(_, phase)| phase);
        let enabled = matches!(phase, Some(Phase::Free | Phase::Closing));
        let color = match self.held {
            _ if !enabled => DISABLED,
            Held::Button => PRESSED,
            _ => RED,
        };
        let top = (FOOTER - BUTTON_HEIGHT) / 2;
        self.fill(left, top, BUTTON_WIDTH, BUTTON_HEIGHT, color)?;
        let label = match phase {
            Some(Phase::Closing) => "End now",
            _ => "End task",
        };
        let label = Text::new().push(label).units().to_vec();
        let color = if enabled { TEXT } else { DIM };
        let right = left + BUTTON_WIDTH;
        self.write(left, right, middle, Align::Center, color, &label)
    }

    fn copy(&self, top: i16, height: i16) -> Result<()> {
        let (width, height) = (self.width as u16, height as u16);
        let (from, to) = (self.strip, self.window);
        (self.connection).copy_area(from, to, self.gc, 0, 0, 0, top, width, height)?;
        Ok(())
    }

    fn color(&self, color: u32) -> Result<()> {
        let values = ChangeGCAux::new().foreground(color);
        self.connection.change_gc(self.gc, &values)?;
        Ok(())
    }

    fn fill(&self, x: i16, y: i16, width: i16, height: i16, color: u32) -> Result<()> {
        if width > 0 && height > 0 {
            self.color(color)?;
            let area = [Rectangle {
                x,
                y,
                width: width as u16,
                height: height as u16,
            }];
            (self.connection).poly_fill_rectangle(self.strip, self.gc, &area)?;
        }
        Ok(())
    }

    /// Writes as much of the text as fits between `left` and `right`.
    fn write(
        &self,
        left: i16,
        right: i16,
        middle: i16,
        align: Align,
        color: u32,
        units: &[u16],
    ) -> Result<()> {
        let fits = ((right - left) / GLYPH_WIDTH).clamp(0, 255) as usize;
        let text: Vec<_> = (units.iter().take(fits))
            .map(|&unit| Char2b {
                byte1: (unit >> 8) as u8,
                byte2: unit as u8,
            })
            .collect();
        if text.is_empty() {
            return Ok(());
        }
        let rest = right - left - text.len() as i16 * GLYPH_WIDTH;
        let x = match align {
            Align::Left => left,
            Align::Right => left + rest,
            Align::Center => left + rest / 2,
        };
        self.color(color)?;
        let mut items = vec![text.len() as u8, 0];
        items.extend(text.iter().flat_map(|unit| [unit.byte1, unit.byte2]));
        let y = middle + BASELINE;
        (self.connection).poly_text16(self.strip, self.gc, x, y, &items)?;
        Ok(())
    }
}
