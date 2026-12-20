//! Native corners for the application window, never winit's event target at (0, 0).
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::c_void;

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: *mut c_void,
        attribute: u32,
        value: *const c_void,
        size: u32,
    ) -> i32;
}

pub fn apply(cc: &eframe::CreationContext<'_>) {
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;

    let Ok(handle) = cc.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        return;
    };
    // SAFETY: eframe lends this window for the call. DWM copies the u32
    // synchronously. Unsupported Windows versions keep the system default.
    unsafe {
        let _ = DwmSetWindowAttribute(
            window.hwnd.get() as *mut c_void,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&DWMWCP_ROUND as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}
