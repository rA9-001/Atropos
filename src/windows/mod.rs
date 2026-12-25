//! The window and the one timer that drives it.

mod admin;
mod apps;
mod shears;
mod snapshot;

#[cfg(not(test))]
mod runtime;

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::mem::{size_of, transmute, zeroed};
use core::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::Ime::ImmDisableIME;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{HRESULT, PCWSTR};
use windows_sys::{s, w};

use crate::ending::{Endings, Phase};
use crate::tasks::{Id, Order, Processes, Task, Tasks, percent};
use crate::text::Text;
use crate::view::View;
use apps::Apps;
use snapshot::Snapshot;

const CLASS: PCWSTR = w!("Atropos");

/// Sent by a second instance, which then exits.
const WM_SHOW: u32 = WM_APP;

const TIMER: usize = 1;
const INTERVAL: u32 = 1000;
/// While a task is being ended, so that the list shows it live.
const LIVE_INTERVAL: u32 = 100;
/// CPU load is measured between two looks; at the start this is the second one.
const FIRST_INTERVAL: u32 = 250;
/// Lets Windows bundle our wake-up with others instead of waking the CPU for it.
const TOLERANCE: u32 = 100;
/// How long Windows has to bring back the desktop itself, in milliseconds.
const DESKTOP_WAIT: u64 = 2000;

// Layout in pixels at 100 % scaling.
const WIDTH: i32 = 460;
const HEIGHT: i32 = HEADER + 18 * LINE + FOOTER;
const MIN_WIDTH: i32 = 380;
const MIN_HEIGHT: i32 = HEADER + 4 * LINE + FOOTER;
const HEADER: i32 = 28;
const LINE: i32 = 24;
const FOOTER: i32 = 60;
const MARGIN: i32 = 14;
const GAP: i32 = 8;
/// Right edges of the two columns with numbers, from the right edge of the window.
const LOAD_RIGHT: i32 = 92;
const MEMORY_RIGHT: i32 = 18;
const LOAD_WIDTH: i32 = 56;
/// Width of the text that takes the place of both columns.
const STATUS_WIDTH: i32 = 130;
const BUTTON_WIDTH: i32 = 136;
const BUTTON_HEIGHT: i32 = 32;
const SHIELD: i32 = 16;
const SCROLL_BAR: i32 = 5;
/// The part of the right edge that reacts to the mouse.
const SCROLL_AREA: i32 = 14;
const MIN_THUMB: i32 = 24;
const THREAD: i32 = 2;
const FONT: i32 = 13;
/// With the space the font leaves above and below its letters.
const TEXT_HEIGHT: i32 = 18;
/// Lines per notch of the mouse wheel.
const WHEEL_LINES: i32 = 3;

const BACKGROUND: COLORREF = rgb(20, 20, 25);
const SELECTED: COLORREF = rgb(48, 48, 61);
const RULE: COLORREF = rgb(44, 44, 55);
const DIM: COLORREF = rgb(142, 141, 156);
const TEXT: COLORREF = rgb(236, 234, 240);
const RED: COLORREF = rgb(208, 54, 68);
const PRESSED: COLORREF = rgb(160, 38, 50);
const DISABLED: COLORREF = rgb(38, 38, 47);
const THUMB: COLORREF = rgb(84, 83, 98);

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// What the mouse button is being held on.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    Nothing,
    Button,
    /// The scroll bar, this far below its upper end.
    Bar(i32),
}

/// What a click on the button does.
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Nothing,
    End,
    /// Do not wait for the program any longer.
    EndNow,
    Elevate,
}

/// Everything about the window itself.
struct App {
    dpi: Cell<i32>,
    font: Cell<HFONT>,
    width: Cell<i32>,
    height: Cell<i32>,
    /// One strip of the window, drawn here first so that nothing flickers.
    strip: Cell<HDC>,
    interval: Cell<u32>,
    held: Cell<Held>,
    /// Wheel movement that was too small for a whole line.
    wheel: Cell<i32>,
    admin: Cell<bool>,
    shield: Cell<HICON>,
    state: RefCell<State>,
}

/// Everything about the tasks.
struct State {
    snapshot: Snapshot,
    /// The current look at the processes and the one before.
    processes: [Processes; 2],
    current: usize,
    apps: Apps,
    dwm: Dwm,
    tasks: Tasks,
    endings: Endings,
    view: View,
    /// When CPU load was last measured.
    measured: u64,
    /// CPU time there was between the last two measurements.
    capacity: u64,
    /// When to look whether the desktop is back, zero if it was not ended.
    desktop_due: u64,
}

// SAFETY: only the one thread that owns the window ever touches it.
unsafe impl Sync for App {}

// All zeros, so that the tables take no space in the file and no memory until used.
static APP: App = App {
    dpi: Cell::new(0),
    font: Cell::new(null_mut()),
    width: Cell::new(0),
    height: Cell::new(0),
    strip: Cell::new(null_mut()),
    interval: Cell::new(0),
    held: Cell::new(Held::Nothing),
    wheel: Cell::new(0),
    admin: Cell::new(false),
    shield: Cell::new(null_mut()),
    state: RefCell::new(State {
        snapshot: Snapshot::new(),
        processes: [const { Processes::new() }; 2],
        current: 0,
        apps: Apps::new(),
        dwm: Dwm::NONE,
        tasks: Tasks::new(),
        endings: Endings::new(),
        view: View::new(),
        measured: 0,
        capacity: 0,
        desktop_due: 0,
    }),
};

/// Runs until the user quits and returns the exit code.
pub fn run() -> u32 {
    unsafe {
        // Atropos can run as administrator, so never load a DLL from its own folder.
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        get_ahead();
        // Nothing is typed here, and without input methods Windows loads 24 DLLs instead of 35.
        ImmDisableIME(u32::MAX);

        let passed_on = admin::passed_on();
        let mut position = None;
        let running = FindWindowW(CLASS, null());
        if !running.is_null() {
            if passed_on.is_none() {
                AllowSetForegroundWindow(ASFW_ANY);
                PostMessageW(running, WM_SHOW, 0, 0);
                return 0;
            }
            position = Some(replace(running));
        }
        APP.admin.set(admin::use_rights());

        let instance = GetModuleHandleW(null());
        let mut class: WNDCLASSEXW = zeroed();
        class.cbSize = size_of::<WNDCLASSEXW>() as u32;
        class.style = CS_HREDRAW | CS_VREDRAW;
        class.lpfnWndProc = Some(window_proc);
        class.hInstance = instance;
        class.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        class.lpszClassName = CLASS;
        // 1 is the resource ID given in build.rs.
        let icon = |size| {
            let size = GetSystemMetrics(size);
            LoadImageW(instance, 1 as PCWSTR, IMAGE_ICON, size, size, LR_SHARED)
        };
        class.hIcon = icon(SM_CXICON);
        class.hIconSm = icon(SM_CXSMICON);
        RegisterClassExW(&class);

        let window = CreateWindowExW(
            // Also in front of a full-screen program that hangs.
            WS_EX_TOPMOST,
            CLASS,
            CLASS,
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return 1;
        }
        // A second instance may have fewer rights than this one.
        ChangeWindowMessageFilterEx(window, WM_SHOW, MSGFLT_ALLOW, null_mut());

        let dwm = Dwm::load();
        dwm.set(window, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, 1);
        dwm.set(window, DWMWA_CAPTION_COLOR as u32, BACKGROUND);
        APP.state.borrow_mut().dwm = dwm;

        place(window, position);
        tick(window);
        if let Some(id) = passed_on {
            select(window, id);
            press(window);
        }
        ShowWindow(window, SW_SHOWNORMAL);
        SetForegroundWindow(window);

        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        0
    }
}

/// Puts this process in front of everything that keeps the PC busy.
unsafe fn get_ahead() {
    // Never to be slowed down to save power either.
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    unsafe {
        SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of_val(&state) as u32,
        );
    }
}

/// Closes the instance this one takes over from and returns where it was.
unsafe fn replace(running: HWND) -> RECT {
    unsafe {
        let mut area: RECT = zeroed();
        GetWindowRect(running, &mut area);
        PostMessageW(running, WM_CLOSE, 0, 0);
        for _ in 0..200 {
            if FindWindowW(CLASS, null()).is_null() {
                break;
            }
            Sleep(10);
        }
        area
    }
}

type SetAttribute = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> HRESULT;
type GetAttribute = unsafe extern "system" fn(HWND, u32, *mut c_void, u32) -> HRESULT;

/// Loaded by hand because Windows would look for a dwmapi.dll next to the
/// program first.
#[derive(Clone, Copy)]
struct Dwm {
    set: Option<SetAttribute>,
    get: Option<GetAttribute>,
}

impl Dwm {
    const NONE: Self = Self {
        set: None,
        get: None,
    };

    unsafe fn load() -> Self {
        type Function = unsafe extern "system" fn() -> isize;
        unsafe {
            let flags = LOAD_LIBRARY_SEARCH_SYSTEM32;
            let library = LoadLibraryExW(w!("dwmapi.dll"), null_mut(), flags);
            Self {
                set: GetProcAddress(library, s!("DwmSetWindowAttribute"))
                    .map(|function| transmute::<Function, SetAttribute>(function)),
                get: GetProcAddress(library, s!("DwmGetWindowAttribute"))
                    .map(|function| transmute::<Function, GetAttribute>(function)),
            }
        }
    }

    unsafe fn set(self, window: HWND, attribute: u32, value: u32) {
        if let Some(set) = self.set {
            unsafe { set(window, attribute, (&raw const value).cast(), 4) };
        }
    }

    unsafe fn get(self, window: HWND, attribute: u32) -> u32 {
        let mut value = 0u32;
        if let Some(get) = self.get {
            unsafe { get(window, attribute, (&raw mut value).cast(), 4) };
        }
        value
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let (x, y) = (lparam as i16 as i32, (lparam >> 16) as i16 as i32);
        match message {
            WM_TIMER => tick(window),
            WM_PAINT => paint(window),
            // Everything is drawn in WM_PAINT.
            WM_ERASEBKGND => return 1,
            WM_SIZE if wparam as u32 != SIZE_MINIMIZED => resize(window, x, y),
            WM_LBUTTONDOWN => mouse_down(window, x, y),
            WM_MOUSEMOVE => mouse_move(window, y),
            WM_LBUTTONUP => {
                let held = APP.held.replace(Held::Nothing);
                ReleaseCapture();
                redraw(window);
                if held == Held::Button && contains(&button_rect(), x, y) {
                    press(window);
                }
            }
            WM_CAPTURECHANGED => {
                APP.held.set(Held::Nothing);
                redraw(window);
            }
            WM_MOUSEWHEEL => {
                let moved = APP.wheel.get() - (wparam >> 16) as i16 as i32 * WHEEL_LINES;
                let lines = moved / WHEEL_DELTA as i32;
                APP.wheel.set(moved - lines * WHEEL_DELTA as i32);
                look(window, |view, tasks| view.scroll(tasks, lines as isize));
            }
            WM_KEYDOWN => key(window, wparam as VIRTUAL_KEY, lparam >> 30 & 1 != 0),
            WM_CHAR if wparam > 0x20 => {
                look(window, |view, tasks| view.jump(tasks, wparam as u16));
            }
            WM_SHOW => {
                if IsIconic(window) != 0 {
                    ShowWindow(window, SW_RESTORE);
                }
                SetForegroundWindow(window);
            }
            WM_GETMINMAXINFO => {
                let limits = &mut *(lparam as *mut MINMAXINFO);
                limits.ptMinTrackSize = outer_size(MIN_WIDTH, MIN_HEIGHT);
            }
            WM_DPICHANGED => {
                set_dpi(wparam as u32 & 0xffff);
                let to = &*(lparam as *const RECT);
                move_to(window, to);
                // The size may be the same, but the strip has another height now.
                resize(window, APP.width.get(), APP.height.get());
            }
            WM_DESTROY => {
                if APP.state.borrow().desktop_due != 0 && shears::desktop() == 0 {
                    shears::start_desktop();
                }
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(window, message, wparam, lparam),
        }
        0
    }
}

// Tasks

impl State {
    /// Looks at everything that runs and moves every ending on.
    fn update(&mut self, now: u64, keep: bool) {
        let passed = now - self.measured;
        let wanted = if self.capacity == 0 {
            FIRST_INTERVAL - TOLERANCE
        } else {
            INTERVAL - TOLERANCE
        };
        let measure = passed >= wanted.into();
        if measure {
            self.apps.update(self.dwm);
        }

        let [first, second] = &mut self.processes;
        let (old, new) = match self.current {
            0 => (first, second),
            _ => (second, first),
        };
        if self.snapshot.read(new) {
            new.finish(old, measure);
            for app in self.apps.list() {
                new.mark_window(app.pid);
            }
            self.current ^= 1;
            if measure {
                let processors = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
                self.capacity = match self.measured {
                    0 => 0,
                    // Windows counts CPU time in units of 100 ns.
                    _ => passed * 10_000 * u64::from(processors),
                };
                self.measured = now;
            }
        }

        let processes = &self.processes[self.current];
        self.endings.update(processes, now);
        for ending in self.endings.list() {
            if ending.phase() == Phase::Ending {
                let phase = shears::cut(ending.members());
                if phase != Phase::Ending {
                    ending.set_phase(phase, now);
                }
            }
        }
        self.sort(keep);

        if self.desktop_due != 0 && now >= self.desktop_due {
            self.desktop_due = 0;
            if shears::desktop() == 0 {
                shears::start_desktop();
            }
        }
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
        self.view.fit(self.tasks.list(), lines());
    }

    fn end_selected(&mut self, now: u64) {
        let Some(task) = self.view.selected(self.tasks.list()) else {
            return;
        };
        let processes = &self.processes[self.current];
        let Some(ending) = self.endings.begin(task, processes, now) else {
            return;
        };

        // A window that opened just now is to be asked as well.
        self.apps.update(self.dwm);
        let desktop = shears::desktop();
        let owns = |pid| ending.owns_pid(pid);
        let mut asked = false;
        if owns(desktop) {
            // Closing the folders would not end it, so there is nothing to wait for.
            self.desktop_due = now + DESKTOP_WAIT;
        } else {
            let mut apps = self.apps.list().iter().filter(|app| owns(app.pid));
            let hangs = apps.clone().any(|app| app.hangs());
            asked = !hangs && apps.by_ref().fold(false, |asked, app| app.close() | asked);
        }
        if !asked {
            ending.set_phase(Phase::Ending, now);
        }
    }

    fn action(&self) -> Action {
        let Some(task) = self.view.selected(self.tasks.list()) else {
            return Action::Nothing;
        };
        match task.ending.map(|slot| self.endings.get(slot).phase()) {
            None => Action::End,
            Some(Phase::Closing) => Action::EndNow,
            Some(Phase::Denied) if !APP.admin.get() => Action::Elevate,
            Some(_) => Action::Nothing,
        }
    }
}

unsafe fn tick(window: HWND) {
    unsafe {
        let minimized = IsIconic(window) != 0;
        // A list that moves under the mouse is a good way to end the wrong task.
        let keep = !minimized && mouse_on_list(window);
        let mut state = APP.state.borrow_mut();
        state.update(GetTickCount64(), keep);
        let busy = state.endings.active() || state.desktop_due != 0;
        let first = state.capacity == 0;
        if minimized && !busy {
            // Nobody is looking: stop completely and start afresh later.
            state.measured = 0;
            state.capacity = 0;
        }
        drop(state);

        redraw(window);
        if minimized && !busy {
            KillTimer(window, TIMER);
            APP.interval.set(0);
        } else if busy {
            set_timer(window, LIVE_INTERVAL);
        } else {
            set_timer(window, if first { FIRST_INTERVAL } else { INTERVAL });
        }
    }
}

unsafe fn set_timer(window: HWND, interval: u32) {
    if APP.interval.replace(interval) != interval {
        let tolerance = if interval == INTERVAL {
            TOLERANCE
        } else {
            TIMERV_DEFAULT_COALESCING
        };
        unsafe { SetCoalescableTimer(window, TIMER, interval, None, tolerance) };
    }
}

unsafe fn select(window: HWND, id: Id) {
    unsafe { look(window, |view, _| view.select(Some(id))) };
}

/// Changes what part of the list is shown or selected.
unsafe fn look(window: HWND, change: impl FnOnce(&mut View, &[Task])) {
    let state = &mut *APP.state.borrow_mut();
    change(&mut state.view, state.tasks.list());
    unsafe { redraw(window) };
}

/// The button, or the key that does the same.
unsafe fn press(window: HWND) {
    unsafe {
        let now = GetTickCount64();
        let mut state = APP.state.borrow_mut();
        let selected = state.view.selected(state.tasks.list()).copied();
        match (state.action(), selected) {
            (Action::End, _) => state.end_selected(now),
            (Action::EndNow, Some(Task { ending, .. })) => {
                if let Some(slot) = ending {
                    state.endings.list()[slot as usize].hurry(now);
                }
            }
            (Action::Elevate, Some(task)) => {
                // Shows a dialog, and the window goes on working behind it.
                drop(state);
                return admin::restart(window, task.id);
            }
            _ => return,
        }
        drop(state);
        tick(window);
    }
}

// Input

unsafe fn mouse_down(window: HWND, x: i32, y: i32) {
    unsafe {
        let list = list_rect();
        if contains(&button_rect(), x, y) {
            APP.held.set(Held::Button);
            SetCapture(window);
        } else if y < list.top {
            let right = |edge| APP.width.get() - scale(edge);
            let order = if x >= right(LOAD_RIGHT) {
                Order::Memory
            } else if x >= right(LOAD_RIGHT + LOAD_WIDTH) {
                Order::Load
            } else {
                Order::Name
            };
            let mut state = APP.state.borrow_mut();
            state.view.sort_by(order);
            state.sort(false);
        } else if x >= list.right - scale(SCROLL_AREA) && y < list.bottom {
            let thumb = thumb(&APP.state.borrow());
            if let Some((top, bottom)) = thumb {
                let inside = (top..bottom).contains(&y);
                let grip = if inside { y - top } else { (bottom - top) / 2 };
                APP.held.set(Held::Bar(grip));
                SetCapture(window);
                mouse_move(window, y);
            }
        } else if y < list.bottom {
            let line = ((y - list.top) / scale(LINE)) as usize;
            look(window, |view, tasks| {
                let task = tasks.get(view.top() + line);
                view.select(task.map(|task| task.id));
            });
        }
        redraw(window);
    }
}

unsafe fn mouse_move(window: HWND, y: i32) {
    if let Held::Bar(grip) = APP.held.get() {
        let list = list_rect();
        let start = (y - grip - list.top) * 1000 / (list.bottom - list.top).max(1);
        unsafe { look(window, |view, tasks| view.drag(tasks, start)) };
    }
}

unsafe fn mouse_on_list(window: HWND) -> bool {
    unsafe {
        let mut at: POINT = zeroed();
        GetCursorPos(&mut at);
        let on_window = WindowFromPoint(at) == window;
        ScreenToClient(window, &mut at);
        on_window && contains(&list_rect(), at.x, at.y)
    }
}

unsafe fn key(window: HWND, key: VIRTUAL_KEY, repeated: bool) {
    let step = |by| unsafe { look(window, |view, tasks| view.step(tasks, by)) };
    let page = |down| unsafe { look(window, |view, tasks| view.page(tasks, down)) };
    match key {
        VK_UP => step(-1),
        VK_DOWN => step(1),
        VK_HOME => step(-isize::MAX),
        VK_END => step(isize::MAX),
        VK_PRIOR => page(false),
        VK_NEXT => page(true),
        // Holding the key must not end one task after another.
        VK_DELETE if !repeated => unsafe { press(window) },
        _ => {}
    }
}

// Window

unsafe fn redraw(window: HWND) {
    unsafe { InvalidateRect(window, null(), 0) };
}

/// Shows the window where `position` is, by default in the middle of the
/// screen the mouse is on.
unsafe fn place(window: HWND, position: Option<RECT>) {
    unsafe {
        let mut at: POINT = zeroed();
        GetCursorPos(&mut at);
        if let Some(area) = position {
            (at.x, at.y) = (area.left, area.top);
        }
        let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(monitor, &mut info);
        // There first, because the size depends on the scaling of the screen.
        let work = info.rcWork;
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE;
        SetWindowPos(window, null_mut(), work.left, work.top, 0, 0, flags);
        set_dpi(GetDpiForWindow(window));

        let size = outer_size(WIDTH, HEIGHT);
        let area = position.unwrap_or_else(|| {
            let height = size.y.min(work.bottom - work.top);
            let left = (work.left + work.right - size.x) / 2;
            let top = (work.top + work.bottom - height) / 2;
            RECT {
                left,
                top,
                right: left + size.x,
                bottom: top + height,
            }
        });
        move_to(window, &area);
    }
}

unsafe fn move_to(window: HWND, area: &RECT) {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    unsafe {
        SetWindowPos(
            window,
            null_mut(),
            area.left,
            area.top,
            width,
            height,
            flags,
        )
    };
}

/// The size of the whole window for a size of its inside.
fn outer_size(width: i32, height: i32) -> POINT {
    let mut area = RECT {
        left: 0,
        top: 0,
        right: scale(width),
        bottom: scale(height),
    };
    unsafe {
        let style = WS_OVERLAPPEDWINDOW;
        AdjustWindowRectExForDpi(&mut area, style, 0, WS_EX_TOPMOST, APP.dpi.get() as u32);
    }
    POINT {
        x: area.right - area.left,
        y: area.bottom - area.top,
    }
}

unsafe fn resize(window: HWND, width: i32, height: i32) {
    unsafe {
        APP.width.set(width);
        APP.height.set(height);
        let dc = GetDC(window);
        if APP.strip.get().is_null() {
            APP.strip.set(CreateCompatibleDC(dc));
        }
        // Deletes the previous one, except for the very first, which is not ours.
        let bitmap = CreateCompatibleBitmap(dc, width.max(1), scale(FOOTER));
        DeleteObject(SelectObject(APP.strip.get(), bitmap));
        ReleaseDC(window, dc);

        look(window, |view, tasks| view.fit(tasks, lines()));
        // Back from being minimized.
        if APP.interval.get() == 0 && IsWindowVisible(window) != 0 {
            tick(window);
        }
    }
}

unsafe fn set_dpi(dpi: u32) {
    APP.dpi.set(dpi as i32);
    unsafe {
        let font = CreateFontW(
            -scale(FONT),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            w!("Segoe UI"),
        );
        let previous = APP.font.replace(font);
        if !previous.is_null() {
            DeleteObject(previous);
        }
    }
}

// Layout

fn scale(pixels: i32) -> i32 {
    (pixels * APP.dpi.get() + 48) / 96
}

fn contains(area: &RECT, x: i32, y: i32) -> bool {
    (area.left..area.right).contains(&x) && (area.top..area.bottom).contains(&y)
}

fn list_rect() -> RECT {
    RECT {
        left: 0,
        top: scale(HEADER),
        right: APP.width.get(),
        bottom: (APP.height.get() - scale(FOOTER)).max(scale(HEADER)),
    }
}

/// How many lines are visible in full.
fn lines() -> usize {
    let list = list_rect();
    ((list.bottom - list.top) / scale(LINE).max(1)) as usize
}

fn button_rect() -> RECT {
    let right = APP.width.get() - scale(MARGIN);
    let top = APP.height.get() - scale(FOOTER) + (scale(FOOTER) - scale(BUTTON_HEIGHT)) / 2;
    RECT {
        left: right - scale(BUTTON_WIDTH),
        top,
        right,
        bottom: top + scale(BUTTON_HEIGHT),
    }
}

/// Upper and lower end of the scroll bar, if there is one.
fn thumb(state: &State) -> Option<(i32, i32)> {
    let (start, end) = state.view.span(state.tasks.list())?;
    let list = list_rect();
    let height = list.bottom - list.top;
    let top = list.top + height * start / 1000;
    let bottom = (list.top + height * end / 1000).max(top + scale(MIN_THUMB));
    // Never beyond the end of the list, even if that makes it start earlier.
    let beyond = (bottom - list.bottom).max(0);
    Some((top - beyond, bottom - beyond))
}

// Drawing

/// Draws the window strip by strip.
unsafe fn paint(window: HWND) {
    unsafe {
        let mut info: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(window, &mut info);
        let strip = APP.strip.get();
        let previous = SelectObject(strip, APP.font.get());
        SetBkMode(strip, TRANSPARENT as i32);

        let state = APP.state.borrow();
        let now = GetTickCount64();
        let (width, list) = (APP.width.get(), list_rect());
        let copy = |top: i32, height: i32| {
            BitBlt(dc, 0, top, width, height, strip, 0, 0, SRCCOPY);
        };

        draw_header(&state);
        copy(0, list.top);

        let line = scale(LINE);
        let tasks = state.tasks.list();
        let thumb = thumb(&state);
        let mut index = state.view.top();
        let mut top = list.top;
        while top < list.bottom {
            let area = strip_rect(line);
            let selected = state.view.selected(tasks).map(|task| task.id);
            match tasks.get(index) {
                Some(task) => {
                    let selected = selected == Some(task.id);
                    fill(&area, if selected { SELECTED } else { BACKGROUND });
                    // Where the programs with a window end.
                    if index > 0 && tasks[index - 1].window && !task.window {
                        fill(&RECT { bottom: 1, ..area }, RULE);
                    }
                    draw_task(&state, task, now);
                }
                None => fill(&area, BACKGROUND),
            }
            if let Some((start, end)) = thumb {
                let bar = RECT {
                    left: width - scale(SCROLL_BAR + 2),
                    top: (start - top).max(0),
                    right: width - scale(2),
                    bottom: (end - top).min(line),
                };
                if bar.top < bar.bottom {
                    fill(&bar, THUMB);
                }
            }
            copy(top, line.min(list.bottom - top));
            top += line;
            index += 1;
        }

        draw_footer(&state, now);
        copy(list.bottom, APP.height.get() - list.bottom);

        SelectObject(strip, previous);
        EndPaint(window, &info);
    }
}

/// The whole width of the window, as high as given.
fn strip_rect(height: i32) -> RECT {
    RECT {
        left: 0,
        top: 0,
        right: APP.width.get(),
        bottom: height,
    }
}

/// The columns for CPU load and memory.
fn number_columns(height: i32) -> [RECT; 2] {
    let area = strip_rect(height);
    let right = |edge| area.right - scale(edge);
    [
        RECT {
            left: right(LOAD_RIGHT + LOAD_WIDTH),
            right: right(LOAD_RIGHT),
            ..area
        },
        RECT {
            left: right(LOAD_RIGHT),
            right: right(MEMORY_RIGHT),
            ..area
        },
    ]
}

unsafe fn draw_header(state: &State) {
    unsafe {
        let height = scale(HEADER);
        let area = strip_rect(height);
        fill(&area, BACKGROUND);
        let rule = RECT {
            top: height - 1,
            ..area
        };
        fill(&rule, RULE);

        let [load, memory] = number_columns(height);
        let name = RECT {
            left: scale(MARGIN),
            right: load.left,
            ..area
        };
        let columns = [
            (name, TA_LEFT, Order::Name, "Name"),
            (load, TA_RIGHT, Order::Load, "CPU"),
            (memory, TA_RIGHT, Order::Memory, "Memory"),
        ];
        for (area, align, order, label) in columns {
            // The bright one is the one the list is sorted by.
            let color = if state.view.order() == order {
                TEXT
            } else {
                DIM
            };
            write(&area, align, color, Text::new().push(label));
        }
    }
}

unsafe fn draw_task(state: &State, task: &Task, now: u64) {
    unsafe {
        let height = scale(LINE);
        let area = strip_rect(height);
        let ending = task.ending.map(|slot| state.endings.get(slot));
        let ended = ending.is_some_and(|ending| ending.phase() == Phase::Ended);
        let bright = if ended { DIM } else { TEXT };

        let right = if let Some(ending) = ending {
            let status = RECT {
                left: area.right - scale(MEMORY_RIGHT + STATUS_WIDTH),
                right: area.right - scale(MEMORY_RIGHT),
                ..area
            };
            let mut text = Text::new();
            ending.push_status(now, &mut text);
            write(&status, TA_RIGHT, bright, &text);

            // The thread of life, as long as what is left of it.
            let (left, right) = (scale(MARGIN), area.right - scale(MEMORY_RIGHT));
            let thread = RECT {
                left,
                top: height - scale(THREAD),
                right: left + (right - left) * ending.thread(now) as i32 / 1000,
                bottom: height,
            };
            fill(&thread, RED);
            status.left
        } else {
            let [load, memory] = number_columns(height);
            let mut text = Text::new();
            let share = percent(task.load, state.capacity);
            text.push_number(share).push(" %");
            let color = if share == 0 { DIM } else { TEXT };
            write(&load, TA_RIGHT, color, &text);
            write(
                &memory,
                TA_RIGHT,
                TEXT,
                Text::new().push_memory(task.memory),
            );
            load.left
        };

        let mut rest = RECT {
            left: scale(MARGIN),
            right: right - scale(GAP),
            ..area
        };
        let mut name = Text::new();
        name.push_units(task.name.units());
        write(&rest, TA_LEFT, bright, &name);
        let width = width(&name);
        if ended {
            // Cut.
            let middle = height / 2 + 1;
            let cut = RECT {
                top: middle,
                right: (rest.left + width).min(rest.right),
                bottom: middle + 1,
                ..rest
            };
            fill(&cut, DIM);
        }

        rest.left += width + scale(GAP);
        let mut more = Text::new();
        if task.processes > 1 {
            more.push("(").push_number(task.processes.into()).push(") ");
        }
        let pid = task.id.pid;
        let mut apps = state.apps.list().iter();
        // The window of the first process, or else of any of the others.
        let app = apps.find(|app| app.pid == pid).or_else(|| {
            let mut apps = state.apps.list().iter();
            apps.find(|app| task.window && state.root_of(app.pid) == Some(task.id))
        });
        if let Some(app) = app {
            more.push_units(app.title());
        }
        if rest.left < rest.right {
            write(&rest, TA_LEFT, DIM, &more);
        }
    }
}

impl State {
    /// The task a process belongs to.
    fn root_of(&self, pid: u32) -> Option<Id> {
        let processes = &self.processes[self.current];
        let index = processes.position(pid)?;
        Some(processes.list()[processes.root(index)].id)
    }
}

unsafe fn draw_footer(state: &State, now: u64) {
    unsafe {
        let height = scale(FOOTER);
        let area = strip_rect(height);
        fill(&area, BACKGROUND);
        fill(&RECT { bottom: 1, ..area }, RULE);

        let mut button = button_rect();
        let above = APP.height.get() - height;
        button.top -= above;
        button.bottom -= above;

        let tasks = state.tasks.list();
        let (mut title, mut details) = (Text::new(), Text::new());
        if let Some(task) = state.view.selected(tasks) {
            title.push_units(task.name.units());
            match task.ending {
                Some(slot) => {
                    let ending = state.endings.get(slot);
                    ending.push_description(now, APP.admin.get(), &mut details);
                }
                None if task.processes == 1 => _ = details.push("1 process"),
                None => {
                    details.push_number(task.processes.into());
                    details.push(" processes");
                }
            }
        } else {
            title.push("Select the task to end");
            details.push_number(tasks.len() as u64).push(" tasks, ");
            let processes = state.processes[state.current].list().len();
            details.push_number(processes as u64).push(" processes");
        }
        let middle = height / 2;
        let line = scale(LINE - 4);
        let upper = RECT {
            left: scale(MARGIN),
            top: middle - line,
            right: button.left - scale(GAP),
            bottom: middle,
        };
        let lower = RECT {
            top: middle,
            bottom: middle + line,
            ..upper
        };
        write(&upper, TA_LEFT, TEXT, &title);
        write(&lower, TA_LEFT, DIM, &details);

        let action = state.action();
        let color = match action {
            Action::Nothing => DISABLED,
            _ if APP.held.get() == Held::Button => PRESSED,
            _ => RED,
        };
        fill(&button, color);
        let mut label = Text::new();
        label.push(match action {
            Action::Nothing | Action::End => "End task",
            Action::EndNow => "End now",
            Action::Elevate => "As administrator",
        });
        if action == Action::Elevate {
            let size = scale(SHIELD);
            if APP.shield.get().is_null() {
                let shield = LoadImageW(null_mut(), IDI_SHIELD, IMAGE_ICON, size, size, LR_SHARED);
                APP.shield.set(shield);
            }
            let x = button.left + scale(GAP);
            let y = (button.top + button.bottom - size) / 2;
            let (strip, shield) = (APP.strip.get(), APP.shield.get());
            DrawIconEx(strip, x, y, shield, size, size, 0, null_mut(), DI_NORMAL);
            button.left += size + scale(GAP);
        }
        let color = if action == Action::Nothing { DIM } else { TEXT };
        write(&button, TA_CENTER, color, &label);
    }
}

fn width(text: &Text) -> i32 {
    let units = text.units();
    unsafe {
        let mut size: SIZE = zeroed();
        let length = units.len() as i32;
        GetTextExtentPoint32W(APP.strip.get(), units.as_ptr(), length, &mut size);
        size.cx
    }
}

/// Writes one line in the middle of `area`. DrawText could do all of this too,
/// but takes four times as long.
unsafe fn write(area: &RECT, align: TEXT_ALIGN_OPTIONS, color: COLORREF, text: &Text) {
    let strip = APP.strip.get();
    let units = text.units();
    let mut short = Text::new();
    unsafe {
        let mut fits = 0;
        let mut size: SIZE = zeroed();
        GetTextExtentExPointW(
            strip,
            units.as_ptr(),
            units.len() as i32,
            area.right - area.left,
            &mut fits,
            null_mut(),
            &mut size,
        );
        let units = if (fits as usize) < units.len() {
            // The dots are about as wide as the two characters they replace.
            short.push_units(&units[..(fits as usize).saturating_sub(2)]);
            short.push("\u{2026}").units()
        } else {
            units
        };

        let x = match align {
            TA_RIGHT => area.right,
            TA_CENTER => (area.left + area.right) / 2,
            _ => area.left,
        };
        let y = (area.top + area.bottom - scale(TEXT_HEIGHT)) / 2;
        SetTextAlign(strip, align);
        SetTextColor(strip, color);
        let length = units.len() as u32;
        ExtTextOutW(
            strip,
            x,
            y,
            ETO_CLIPPED,
            area,
            units.as_ptr(),
            length,
            null(),
        );
    }
}

unsafe fn fill(area: &RECT, color: COLORREF) {
    let strip = APP.strip.get();
    unsafe {
        SetBkColor(strip, color);
        ExtTextOutW(strip, 0, 0, ETO_OPAQUE, area, null(), 0, null());
    }
}
