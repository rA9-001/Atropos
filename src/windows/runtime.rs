//! The few things the C runtime and the standard library would otherwise bring.

use core::ffi::c_void;
use core::panic::PanicInfo;

use windows_sys::Win32::System::Threading::ExitProcess;

// The compiler emits calls to these on its own; ntdll has them on every system.
#[allow(dead_code)]
#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "C" {
    fn memcpy(to: *mut c_void, from: *const c_void, count: usize) -> *mut c_void;
    fn memmove(to: *mut c_void, from: *const c_void, count: usize) -> *mut c_void;
    fn memset(to: *mut c_void, value: i32, count: usize) -> *mut c_void;
    fn memcmp(a: *const c_void, b: *const c_void, count: usize) -> i32;
    fn wcslen(text: *const u16) -> usize;
}

/// The name the linker looks for as the entry point.
#[unsafe(no_mangle)]
extern "system" fn mainCRTStartup() -> ! {
    unsafe { ExitProcess(super::run()) }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
