//! Input methods: what is still being composed shows in the text field itself, not in a window of
//! the system's own on top of it.
use super::*;
use crate::app_ui::{is_composing, set_composing};
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmNotifyIME, ImmReleaseContext,
    ImmSetCandidateWindow, ImmSetCompositionWindow, CANDIDATEFORM, CFS_EXCLUDE, CFS_POINT,
    COMPOSITIONFORM, CPS_COMPLETE, GCS_COMPSTR, GCS_CURSORPOS, GCS_RESULTSTR, IME_COMPOSITION_STRING,
    ISC_SHOWUICOMPOSITIONWINDOW, NI_COMPOSITIONSTR,
};

/// Height of the caret in DIP, which the list of candidates keeps clear of.
const CARET_H: f32 = 22.0;

/// Puts the window of the input method at a client position given in pixels, just below the caret.
unsafe fn set_ime_position(hwnd: HWND, x: f32, y: f32) {
    let himc = ImmGetContext(hwnd);
    if himc.is_invalid() {
        return;
    }
    let (x, y) = (x as i32, y as i32);
    let pos = POINT { x, y };
    let composition = COMPOSITIONFORM {
        dwStyle: CFS_POINT,
        ptCurrentPos: pos,
        rcArea: RECT::default(),
    };
    let _ = ImmSetCompositionWindow(himc, &composition);
    let caret_h = (CARET_H * dpi_scale_for_hwnd(hwnd)) as i32;
    let candidates = CANDIDATEFORM {
        dwIndex: 0,
        dwStyle: CFS_EXCLUDE,
        ptCurrentPos: pos,
        rcArea: RECT { left: x, top: y - caret_h, right: x + 1, bottom: y },
    };
    let _ = ImmSetCandidateWindow(himc, &candidates);
    let _ = ImmReleaseContext(hwnd, himc);
}

/// What one of the `WM_IME_…` messages asks for. `caret` is where the text goes, in DIP from the
/// corner of the window and below the line; `typed` takes finished text.
pub(super) unsafe fn on_message(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    caret: impl FnOnce() -> Option<(f32, f32)>,
    mut typed: impl FnMut(char),
) -> LRESULT {
    match msg {
        WM_IME_SETCONTEXT => {
            let parts = lparam.0 & !(ISC_SHOWUICOMPOSITIONWINDOW as isize);
            DefWindowProcW(hwnd, msg, wparam, LPARAM(parts))
        }
        WM_IME_STARTCOMPOSITION => {
            if let Some((x, y)) = caret() {
                let scale = dpi_scale_for_hwnd(hwnd);
                set_ime_position(hwnd, x * scale, y * scale);
            }
            LRESULT(0)
        }
        WM_IME_COMPOSITION => {
            let himc = ImmGetContext(hwnd);
            if himc.is_invalid() {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let read = |what: IME_COMPOSITION_STRING| {
                let len = ImmGetCompositionStringW(himc, what, None, 0).max(0) as usize;
                let mut text = vec![0u16; len / 2];
                if !text.is_empty() {
                    let to = Some(text.as_mut_ptr().cast());
                    ImmGetCompositionStringW(himc, what, to, len as u32);
                }
                text
            };
            let done = if lparam.0 as u32 & GCS_RESULTSTR.0 != 0 { read(GCS_RESULTSTR) } else { Vec::new() };
            let composing = read(GCS_COMPSTR);
            let at = ImmGetCompositionStringW(himc, GCS_CURSORPOS, None, 0).max(0) as usize;
            let _ = ImmReleaseContext(hwnd, himc);
            set_composing("", 0);
            for ch in char::decode_utf16(done).flatten() {
                typed(ch);
            }
            let before = String::from_utf16_lossy(&composing[..at.min(composing.len())]).len();
            set_composing(&String::from_utf16_lossy(&composing), before);
            LRESULT(0)
        }
        _ => {
            set_composing("", 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

/// Takes what is being composed as it is, before a click moves the caret away from it.
pub(super) unsafe fn finish_composing(hwnd: HWND) {
    if !is_composing() {
        return;
    }
    let himc = ImmGetContext(hwnd);
    if !himc.is_invalid() {
        let _ = ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_COMPLETE, 0);
        let _ = ImmReleaseContext(hwnd, himc);
    }
}
