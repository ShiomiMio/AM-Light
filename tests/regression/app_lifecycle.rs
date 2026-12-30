//! Starts the real program in a sandbox and drives it from outside.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SendMessageTimeoutW,
    SMTO_NORMAL, WM_ENDSESSION,
};

struct App {
    dir: PathBuf,
    exe: PathBuf,
}

impl App {
    /// A copy under a name of its own, so that an AM Light in use is not taken for another instance.
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("amlight_lifecycle_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(format!("AmLifecycle{}.exe", std::process::id()));
        std::fs::copy(env!("CARGO_BIN_EXE_AM-Light"), &exe).unwrap();
        Self { dir, exe }
    }

    fn start(&self, args: &[&Path]) -> Child {
        Command::new(&self.exe)
            .arg("--no-auto-update")
            .args(args)
            .env("AM_LIGHT_TEST_SANDBOX", "1")
            .env("AM_LIGHT_TEST_LOG_DIR", &self.dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn log(&self) -> String {
        let bytes = std::fs::read(self.dir.join("amlight.log")).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn wait(&self, what: &str, limit: Duration, mut done: impl FnMut() -> bool) -> Duration {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < limit, "{what} took too long. Log:\n{}", self.log());
            std::thread::sleep(Duration::from_millis(20));
        }
        start.elapsed()
    }

    fn windows_shown(&self) -> usize {
        self.log().matches("Window shown after").count()
    }
}

fn window_of(child: &Child) -> Option<HWND> {
    let mut at = None;
    while let Ok(hwnd) = unsafe { FindWindowExW(None, at, w!("AMLightNativeWindowClass"), None) } {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == child.id() && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return Some(hwnd);
        }
        at = Some(hwnd);
    }
    None
}

fn ended(child: &mut Child) -> bool {
    child.try_wait().unwrap().is_some()
}

#[test]
#[ignore = "opens the real window; run with --ignored"]
fn a_second_start_calls_on_the_first_or_waits_until_it_has_closed() {
    const WM_APP_TRAY_FORCE_EXIT: u32 = 0x801D;
    let app = App::new();
    let song = app.dir.join("song.wav");
    std::fs::write(&song, b"RIFF").unwrap();

    // Of two at once one goes on.
    let (mut a, mut b) = (app.start(&[]), app.start(&[]));
    let start = Duration::from_secs(60);
    app.wait("the first start", start, || app.windows_shown() == 1);
    app.wait("the other of two starts", start, || ended(&mut a) != ended(&mut b));
    let mut first = if ended(&mut a) { b } else { a };
    assert!(window_of(&first).is_some());

    let mut second = app.start(&[&song]);
    let took = app.wait("handing over a file", start, || ended(&mut second));
    println!("second start: {took:?}");
    app.wait("receiving the file", start, || app.log().contains("Opening 1 file"));
    assert!(!ended(&mut first));

    let hwnd = window_of(&first).unwrap();
    unsafe { PostMessageW(Some(hwnd), WM_APP_TRAY_FORCE_EXIT, WPARAM(0), LPARAM(0)) }.unwrap();
    app.wait("closing", start, || app.log().contains("WM_DESTROY received"));
    let mut third = app.start(&[]);
    let took = app.wait("ending", start, || ended(&mut first));
    println!("exit: {took:?}");
    app.wait("starting while the last one closes", start, || app.windows_shown() == 2);
    assert!(app.log().contains("clean shutdown complete"));
    assert!(!ended(&mut third));

    let hwnd = window_of(&third).unwrap();
    let start = Instant::now();
    unsafe { SendMessageTimeoutW(hwnd, WM_ENDSESSION, WPARAM(1), LPARAM(0), SMTO_NORMAL, 20_000, None) };
    println!("end of the Windows session: {:?}", start.elapsed());
    // Windows allows five seconds before it asks the user what to do.
    assert!(start.elapsed() < Duration::from_secs(5));
    third.kill().unwrap();
    let _ = third.wait();
    println!("{}", app.log());
    let _ = std::fs::remove_dir_all(&app.dir);
}
