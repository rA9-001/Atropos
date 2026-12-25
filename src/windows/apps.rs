//! Finds the windows the user can see and who they belong to. Nothing here
//! waits for another program, so one that hangs cannot hold Atropos up.

use core::ffi::c_void;
use core::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::Graphics::Dwm::DWMWA_CLOAKED;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::BOOL;
use windows_sys::w;

use super::Dwm;

const MAX: usize = 256;
const TITLE_SIZE: usize = 80;

#[derive(Clone, Copy)]
pub struct App {
    window: HWND,
    pub pid: u32,
    title: [u16; TITLE_SIZE],
    length: usize,
}

impl App {
    const EMPTY: Self = Self {
        window: null_mut(),
        pid: 0,
        title: [0; TITLE_SIZE],
        length: 0,
    };

    pub fn title(&self) -> &[u16] {
        &self.title[..self.length]
    }

    /// Whether it has not reacted to anything for five seconds.
    pub fn hangs(&self) -> bool {
        unsafe { IsHungAppWindow(self.window) != 0 }
    }

    /// Asks the window to close, as its X would. Returns false if that is not allowed.
    pub fn close(&self) -> bool {
        unsafe { PostMessageW(self.window, WM_CLOSE, 0, 0) != 0 }
    }
}

pub struct Apps {
    list: [App; MAX],
    len: usize,
    dwm: Dwm,
}

impl Apps {
    pub const fn new() -> Self {
        Self {
            list: [App::EMPTY; MAX],
            len: 0,
            dwm: Dwm::NONE,
        }
    }

    pub fn list(&self) -> &[App] {
        &self.list[..self.len]
    }

    pub fn update(&mut self, dwm: Dwm) {
        self.len = 0;
        self.dwm = dwm;
        // SAFETY: `add` runs only during this call.
        unsafe { EnumWindows(Some(add), (&raw mut *self) as LPARAM) };
    }

    fn add(&mut self, window: HWND) {
        unsafe {
            if self.len == MAX
                || IsWindowVisible(window) == 0
                || !GetWindow(window, GW_OWNER).is_null()
                || GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
                || window == GetShellWindow()
            {
                return;
            }
            let app = &mut self.list[self.len];
            // Windows keeps the title itself, so this does not ask the program.
            let length = GetWindowTextW(window, app.title.as_mut_ptr(), TITLE_SIZE as i32);
            if length <= 0 {
                return;
            }

            let mut owner = window;
            if has_class(window, w!("ApplicationFrameWindow")) {
                // Store apps live in the frame of another process.
                let class = w!("Windows.UI.Core.CoreWindow");
                owner = FindWindowExW(window, null_mut(), class, null());
                if owner.is_null() || self.dwm.get(window, DWMWA_CLOAKED as u32) != 0 {
                    return;
                }
            } else if has_class(window, w!("Windows.UI.Core.CoreWindow"))
                || has_class(window, w!("Ghost"))
            {
                // Parts of the desktop, such as the start menu. A ghost is what
                // it shows in place of a window that hangs, with the same title.
                return;
            }

            app.window = window;
            app.length = length as usize;
            app.pid = 0;
            GetWindowThreadProcessId(owner, &mut app.pid);
            self.len += 1;
        }
    }
}

unsafe extern "system" fn add(window: HWND, apps: LPARAM) -> BOOL {
    // SAFETY: comes from `update`, which waits for this and does not touch it.
    unsafe { (*(apps as *mut c_void).cast::<Apps>()).add(window) };
    1
}

unsafe fn has_class(window: HWND, class: *const u16) -> bool {
    let mut name = [0; 32];
    unsafe {
        let length = GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) as usize;
        (0..=length).all(|index| name[index] == *class.add(index))
    }
}
