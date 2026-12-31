//! Finger panning. Windows reports it as pan gestures; left alone, a finger would only drag the
//! mouse and no list would scroll. The `windows` crate keeps these calls behind a feature that is
//! not enabled here.
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINTS};

pub(super) const WM_GESTURE: u32 = 0x0119;
pub(super) const WM_GESTURENOTIFY: u32 = 0x011A;
const GID_PAN: u32 = 4;
const GF_BEGIN: u32 = 1;
const GF_END: u32 = 4;

/// `GESTUREINFO` of winuser.h.
#[repr(C)]
#[derive(Default)]
struct GestureInfo {
    size: u32,
    flags: u32,
    id: u32,
    target: HWND,
    location: POINTS,
    instance: u32,
    sequence: u32,
    arguments: u64,
    extra_size: u32,
}

/// `GESTURENOTIFYSTRUCT` of winuser.h.
#[repr(C)]
struct GestureNotify {
    size: u32,
    flags: u32,
    target: HWND,
    location: POINTS,
    instance: u32,
}

/// `GESTURECONFIG` of winuser.h.
#[repr(C)]
struct GestureConfig {
    id: u32,
    want: u32,
    block: u32,
}

#[link(name = "user32")]
extern "system" {
    fn SetGestureConfig(
        window: HWND,
        reserved: u32,
        count: u32,
        configs: *const GestureConfig,
        size: u32,
    ) -> BOOL;
    fn GetGestureInfo(handle: isize, info: *mut GestureInfo) -> BOOL;
    fn CloseGestureInfoHandle(handle: isize) -> BOOL;
}

/// Where on the screen the finger of a `WM_GESTURENOTIFY` message has come down.
pub(super) unsafe fn finger_at(lparam: LPARAM) -> (i32, i32) {
    match (lparam.0 as *const GestureNotify).as_ref() {
        Some(n) => (i32::from(n.location.x), i32::from(n.location.y)),
        None => (i32::MIN, i32::MIN),
    }
}

/// Has the finger that has just come down reported as a pan. Going sideways, it otherwise drags
/// like the mouse, which sliders need.
pub(super) unsafe fn ask_for_pans(hwnd: HWND, sideways: bool) {
    const PAN: u32 = 0x01;
    const VERTICALLY: u32 = 0x02;
    const HORIZONTALLY: u32 = 0x04;
    const GUTTER: u32 = 0x08;
    const INERTIA: u32 = 0x10;
    let all = PAN | VERTICALLY | HORIZONTALLY | GUTTER | INERTIA;
    // The gutter would hold back a finger that leaves the vertical; `on_pan` keeps to one way.
    let block = if sideways { GUTTER } else { HORIZONTALLY };
    let config = GestureConfig { id: GID_PAN, want: all & !block, block };
    let size = std::mem::size_of::<GestureConfig>() as u32;
    let _ = SetGestureConfig(hwnd, 0, 1, &config, size);
}

/// Whether the mouse message being handled stands for a finger, which cannot hover. A pen can.
pub(super) fn is_finger() -> bool {
    const FROM_TOUCH: u32 = 0xFF51_5780;
    let extra = unsafe { windows::Win32::UI::WindowsAndMessaging::GetMessageExtraInfo() };
    extra.0 as u32 & 0xFFFF_FF80 == FROM_TOUCH
}

/// One step of a pan, in screen pixels.
pub(super) struct Pan {
    pub x: i32,
    pub y: i32,
    pub begins: bool,
    pub ends: bool,
}

/// Reads a `WM_GESTURE` message. `None` for other gestures, which belong to `DefWindowProcW`;
/// otherwise the message is used up.
pub(super) unsafe fn read_pan(lparam: LPARAM) -> Option<Pan> {
    let mut info = GestureInfo {
        size: std::mem::size_of::<GestureInfo>() as u32,
        ..Default::default()
    };
    if !GetGestureInfo(lparam.0, &mut info).as_bool() || info.id != GID_PAN {
        return None;
    }
    let _ = CloseGestureInfoHandle(lparam.0);
    Some(Pan {
        x: i32::from(info.location.x),
        y: i32::from(info.location.y),
        begins: info.flags & GF_BEGIN != 0,
        ends: info.flags & GF_END != 0,
    })
}
