//! Tells a window at once that its graphics device was removed. An idle window draws nothing, so
//! without this it would find out only at the next input and stay blank until then.

use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Device4};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Threading::{
    CreateEventW, RegisterWaitForSingleObject, UnregisterWaitEx, INFINITE, WT_EXECUTEONLYONCE,
};

struct Target {
    hwnd: isize,
    fired: AtomicBool,
}

pub(super) struct DeviceRemovedWatch {
    device: ID3D11Device4,
    cookie: u32,
    event: HANDLE,
    wait: HANDLE,
    target: Box<Target>,
}

unsafe extern "system" fn on_removed(context: *mut c_void, _timed_out: bool) {
    let target = &*(context as *const Target);
    target.fired.store(true, Ordering::Release);
    let _ = InvalidateRect(Some(HWND(target.hwnd as *mut c_void)), None, false);
}

impl DeviceRemovedWatch {
    /// `None` before Windows 10 1607, where a lost device is noticed by the next frame.
    pub fn new(device: &ID3D11Device, hwnd: HWND) -> Option<Self> {
        let device = device.cast::<ID3D11Device4>().ok()?;
        let target = Box::new(Target {
            hwnd: hwnd.0 as isize,
            fired: AtomicBool::new(false),
        });
        unsafe {
            let event = CreateEventW(None, true, false, None).ok()?;
            let Ok(cookie) = device.RegisterDeviceRemovedEvent(event) else {
                let _ = CloseHandle(event);
                return None;
            };
            let mut wait = HANDLE::default();
            let context: *const Target = &*target;
            if RegisterWaitForSingleObject(
                &mut wait,
                event,
                Some(on_removed),
                Some(context as *const c_void),
                INFINITE,
                WT_EXECUTEONLYONCE,
            )
            .is_err()
            {
                device.UnregisterDeviceRemoved(cookie);
                let _ = CloseHandle(event);
                return None;
            }
            Some(Self { device, cookie, event, wait, target })
        }
    }

    pub fn fired(&self) -> bool {
        self.target.fired.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn signal(&self) {
        let _ = unsafe { windows::Win32::System::Threading::SetEvent(self.event) };
    }
}

impl Drop for DeviceRemovedWatch {
    fn drop(&mut self) {
        unsafe {
            self.device.UnregisterDeviceRemoved(self.cookie);
            // Waits for a running callback: it still reads `target`.
            let _ = UnregisterWaitEx(self.wait, Some(INVALID_HANDLE_VALUE));
            let _ = CloseHandle(self.event);
        }
    }
}
