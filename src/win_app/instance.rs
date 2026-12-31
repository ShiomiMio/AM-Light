//! One AM Light at a time: a second start hands its files to the one that is running and ends.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, TerminateProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowExW, GetPropW, GetWindowThreadProcessId, PostMessageW,
    SendMessageTimeoutW, SetPropW, SMTO_NORMAL, WM_COPYDATA,
};

use crate::app_ui::WM_APP_TRAY_RESTORE_WINDOW;

pub(super) const WINDOW_CLASS: windows::core::PCWSTR = w!("AMLightNativeWindowClass");
const CLOSING_PROP: windows::core::PCWSTR = w!("AMLightClosing");
/// Marks our own `WM_COPYDATA` ("AMLF").
const FILES_TAG: usize = 0x414D_4C46;
/// Time for another instance to show its window or to end.
const PATIENCE: Duration = Duration::from_secs(5);

#[link(name = "kernel32")]
extern "system" {
    fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
}

struct Process(HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Process {
    unsafe fn open(pid: u32) -> Option<Self> {
        let watch = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        OpenProcess(watch | PROCESS_TERMINATE, false, pid)
            .or_else(|_| OpenProcess(watch, false, pid))
            .ok()
            .map(Self)
    }

    unsafe fn started_at(handle: HANDLE) -> u64 {
        let (mut created, mut other) = (FILETIME::default(), [FILETIME::default(); 3]);
        let [exit, kernel, user] = &mut other;
        if GetProcessTimes(handle, &mut created, exit, kernel, user).is_err() {
            return 0;
        }
        (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
    }
}

unsafe fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0;
    (ProcessIdToSessionId(pid, &mut session) != 0).then_some(session)
}

/// The main window of a process, unless it is already closing.
unsafe fn main_window_of(pid: u32) -> Option<HWND> {
    let mut at = None;
    while let Ok(hwnd) = FindWindowExW(None, at, WINDOW_CLASS, None) {
        let mut owner = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut owner));
        if owner == pid && GetPropW(hwnd, CLOSING_PROP).is_invalid() {
            return Some(hwnd);
        }
        at = Some(hwnd);
    }
    None
}

/// From here on a new start waits for this process to end instead of calling on its window.
pub(super) unsafe fn mark_closing(hwnd: HWND) {
    let _ = SetPropW(hwnd, CLOSING_PROP, Some(HANDLE(1 as _)));
}

/// Returns `false` when another instance is running and has been brought to the front with `files`.
pub(super) fn is_only_one(files: &[PathBuf]) -> bool {
    let me = std::process::id();
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "AM-Light.exe".to_string());
    let deadline = Instant::now() + PATIENCE;
    unsafe {
        let my_age = (Process::started_at(GetCurrentProcess()), me);
        for pid in crate::am_agent::list_matching_pids(&exe) {
            if pid == me || session_of(pid) != session_of(me) {
                continue;
            }
            let process = Process::open(pid);
            loop {
                if let Some(hwnd) = main_window_of(pid) {
                    hand_over(hwnd, pid, files);
                    return false;
                }
                let Some(Process(handle)) = process else {
                    break;
                };
                // Of two that start together the older one goes on.
                if (Process::started_at(handle), pid) > my_age {
                    break;
                }
                if WaitForSingleObject(handle, 40) == WAIT_OBJECT_0 {
                    break;
                }
                if Instant::now() >= deadline {
                    crate::logger::warn(
                        "boot",
                        &format!("Ending process {pid}, which has no window and does not exit"),
                    );
                    let _ = TerminateProcess(handle, 0);
                    let _ = WaitForSingleObject(handle, 1000);
                    break;
                }
            }
        }
    }
    true
}

unsafe fn hand_over(hwnd: HWND, pid: u32, files: &[PathBuf]) {
    let _ = AllowSetForegroundWindow(pid);
    let _ = PostMessageW(Some(hwnd), WM_APP_TRAY_RESTORE_WINDOW, WPARAM(0), LPARAM(0));
    if !files.is_empty() {
        let text = join_files(files);
        let data = COPYDATASTRUCT {
            dwData: FILES_TAG,
            cbData: (text.len() * 2) as u32,
            lpData: text.as_ptr() as *mut _,
        };
        let data = LPARAM(&data as *const COPYDATASTRUCT as isize);
        // Answered only once the other instance has finished starting. Opening several files at once
        // starts one process for each of them.
        SendMessageTimeoutW(hwnd, WM_COPYDATA, WPARAM(0), data, SMTO_NORMAL, 20_000, None);
    }
}

fn join_files(files: &[PathBuf]) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut text = Vec::new();
    for file in files {
        text.extend(file.as_os_str().encode_wide());
        text.push(0);
    }
    text
}

/// The files in a `WM_COPYDATA` of [`hand_over`].
pub(super) unsafe fn received_files(lparam: LPARAM) -> Option<Vec<PathBuf>> {
    use std::os::windows::ffi::OsStringExt;
    let data = (lparam.0 as *const COPYDATASTRUCT).as_ref()?;
    if data.dwData != FILES_TAG || data.lpData.is_null() {
        return None;
    }
    let text: Vec<u16> = std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize)
        .chunks_exact(2)
        .map(|c| u16::from_ne_bytes([c[0], c[1]]))
        .collect();
    let paths = text.split(|&c| c == 0).filter(|p| !p.is_empty());
    Some(paths.map(|p| OsString::from_wide(p).into()).collect())
}

/// The existing files and folders among the command line arguments, as full paths.
pub(super) fn files_from_args(args: impl Iterator<Item = OsString>, dir: &Path) -> Vec<PathBuf> {
    args.filter(|a| !a.to_string_lossy().starts_with("--"))
        .take(crate::MAX_DROPPED_FILES_PER_EVENT)
        .map(|a| dir.join(a))
        .filter(|p| p.exists())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_survive_the_way_to_the_other_instance() {
        let files = [PathBuf::from(r"C:\Musik\a b.flac"), PathBuf::from(r"D:\音乐\歌.ttml")];
        let text = join_files(&files);
        let mut data = COPYDATASTRUCT {
            dwData: FILES_TAG,
            cbData: (text.len() * 2) as u32,
            lpData: text.as_ptr() as *mut _,
        };
        unsafe {
            let at = |d: &COPYDATASTRUCT| LPARAM(d as *const COPYDATASTRUCT as isize);
            assert_eq!(received_files(at(&data)).unwrap(), files);
            data.dwData = 7;
            assert_eq!(received_files(at(&data)), None, "somebody else's message");
            assert_eq!(received_files(LPARAM(0)), None);
        }
    }

    #[test]
    fn only_existing_files_are_taken_from_the_command_line() {
        let dir = crate::paths::ScopedTestDataDir::temp_unique("args");
        let song = dir.root().join("song.mp3");
        std::fs::write(&song, b"x").unwrap();
        let args = ["--safe-mode", "/quiet", "song.mp3", "missing.mp3"].map(OsString::from);
        assert_eq!(files_from_args(args.into_iter(), dir.root()), [song.clone()]);
        assert_eq!(files_from_args([song.clone().into()].into_iter(), Path::new("C:\\")), [song]);
    }

    #[test]
    fn a_closing_window_is_not_called_on() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, WINDOW_EX_STYLE,
            WNDCLASSEXW, WS_POPUP,
        };
        unsafe extern "system" fn proc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        unsafe {
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                lpszClassName: WINDOW_CLASS,
                ..Default::default()
            });
            let me = std::process::id();
            assert!(main_window_of(me).is_none());
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0), WINDOW_CLASS, w!("x"), WS_POPUP, 0, 0, 9, 9, None, None, None, None,
            )
            .unwrap();
            assert_eq!(main_window_of(me), Some(hwnd), "found while hidden, too");
            assert!(main_window_of(me.wrapping_add(1)).is_none());
            mark_closing(hwnd);
            assert!(main_window_of(me).is_none());
            let _ = DestroyWindow(hwnd);
        }
    }
}
