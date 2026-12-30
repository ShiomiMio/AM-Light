//! High-precision, AM-Light-process-only performance & resource telemetry ring buffer.
//!
//! - Completely parked (0% CPU, PDH closed) while disabled.
//! - When enabled, samples every **50 ms (20 Hz)** into a fixed 120-entry ring buffer (`6.0 s`).
//! - Preserves exact per-bucket **peak** frame render time (`frame_ms_peak`), so even a single
//!   1-frame hitch inside a 50 ms window stays visible instead of being averaged away.
//! - Strictly measures **AM-Light only** (never system-wide totals):
//!   - CPU %: `GetProcessTimes` delta divided by `(wall_100ns * logical_cpus)`.
//!   - GPU %: PDH `\GPU Engine(pid_<OUR_PID>_*)\Utilization Percentage` every 200 ms
//!     (fallback to frame-time ratio only when PDH counters are unavailable).
//!   - RAM MB: `K32GetProcessMemoryInfo` (`WorkingSetSize` and `PrivateUsage`).
//!   - VRAM MB: DXGI `IDXGIAdapter3::QueryVideoMemoryInfo` (calling-process-only local usage).
//!   - Disk R/W B/s: `GetProcessIoCounters` (`ReadTransferCount` / `WriteTransferCount`).
//!   - Network RX/TX B/s: lock-free `AtomicU64` counters instrumented across AM-Light's HTTP pools.

use once_cell::sync::Lazy;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Number of 50 ms samples retained in the rolling chart (`6.0 seconds`).
pub const HISTORY_LEN: usize = 120;
/// Sampler tick cadence (`50 ms` = `20 Hz`).
pub const SAMPLE_INTERVAL_MS: u64 = 50;

/// Sampling now: the window is open and the screen can be seen.
static ENABLED: AtomicBool = AtomicBool::new(false);
static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);
static SCREEN_HIDDEN: AtomicBool = AtomicBool::new(false);
static NET_RX_BYTES: AtomicU64 = AtomicU64::new(0);
static NET_TX_BYTES: AtomicU64 = AtomicU64::new(0);
static VRAM_CUR_BYTES: AtomicU64 = AtomicU64::new(0);
static VRAM_BUDGET_BYTES: AtomicU64 = AtomicU64::new(0);

static WAKE_STATE: Lazy<(Mutex<bool>, Condvar)> = Lazy::new(|| (Mutex::new(false), Condvar::new()));
static SAMPLER_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct FrameBucket {
    max_render_ms: f32,
    sum_render_ms: f32,
    last_budget_ms: f32,
    frame_count: u32,
}

static FRAME_BUCKET: Lazy<Mutex<FrameBucket>> = Lazy::new(|| Mutex::new(FrameBucket::default()));

/// One 50 ms snapshot of AM-Light's own process performance & resource usage.
#[derive(Clone, Copy, Debug, Default)]
pub struct PerfSample {
    pub fps: f32,
    pub frame_ms_peak: f32,
    pub frame_ms_avg: f32,
    pub frame_budget_ms: f32,
    pub cpu_pct: f32,
    pub gpu_pct: f32,
    pub gpu_from_pdh: bool,
    pub ram_mb: f32,
    pub ram_private_mb: f32,
    pub vram_mb: f32,
    pub disk_read_bps: f32,
    pub disk_write_bps: f32,
    pub net_rx_bps: f32,
    pub net_tx_bps: f32,
}

/// Fixed-size zero-allocation copy of the rolling 6-second telemetry history.
#[derive(Clone, Copy, Debug)]
pub struct PerfMonitorSnapshot {
    pub samples: [PerfSample; HISTORY_LEN],
    /// Index of the oldest slot (`(head + i) % HISTORY_LEN` yields chronological order).
    pub head: usize,
    pub len: usize,
    /// Monotonic counter bumped whenever a new sample is pushed.
    pub seq: u64,
    pub latest: PerfSample,
    pub peak_frame_ms: f32,
    pub peak_cpu_gpu_pct: f32,
    pub peak_io_bps: f32,
    pub vram_budget_mb: f32,
    pub gpu_from_pdh: bool,
}

impl Default for PerfMonitorSnapshot {
    fn default() -> Self {
        Self {
            samples: [PerfSample::default(); HISTORY_LEN],
            head: 0,
            len: 0,
            seq: 0,
            latest: PerfSample::default(),
            peak_frame_ms: 16.7,
            peak_cpu_gpu_pct: 0.0,
            peak_io_bps: 0.0,
            vram_budget_mb: 0.0,
            gpu_from_pdh: false,
        }
    }
}

struct RingBuffer {
    samples: [PerfSample; HISTORY_LEN],
    head: usize,
    len: usize,
    seq: u64,
}

impl Default for RingBuffer {
    fn default() -> Self {
        Self {
            samples: [PerfSample::default(); HISTORY_LEN],
            head: 0,
            len: 0,
            seq: 0,
        }
    }
}

impl RingBuffer {
    fn push(&mut self, sample: PerfSample) {
        if self.len < HISTORY_LEN {
            let idx = (self.head + self.len) % HISTORY_LEN;
            self.samples[idx] = sample;
            self.len += 1;
        } else {
            self.samples[self.head] = sample;
            self.head = (self.head + 1) % HISTORY_LEN;
        }
        self.seq = self.seq.wrapping_add(1);
    }

    fn snapshot(&self) -> PerfMonitorSnapshot {
        let mut out = PerfMonitorSnapshot {
            samples: self.samples,
            head: self.head,
            len: self.len,
            seq: self.seq,
            ..Default::default()
        };
        if self.len > 0 {
            let last_idx = (self.head + self.len - 1) % HISTORY_LEN;
            out.latest = self.samples[last_idx];
            out.gpu_from_pdh = out.latest.gpu_from_pdh;
        }
        let mut peak_f = 0.0f32;
        let mut peak_cg = 0.0f32;
        let mut peak_io = 0.0f32;
        for i in 0..self.len {
            let s = &self.samples[(self.head + i) % HISTORY_LEN];
            peak_f = peak_f.max(s.frame_ms_peak);
            peak_cg = peak_cg.max(s.cpu_pct).max(s.gpu_pct);
            peak_io = peak_io
                .max(s.disk_read_bps + s.disk_write_bps)
                .max(s.net_rx_bps + s.net_tx_bps);
        }
        out.peak_frame_ms = peak_f;
        out.peak_cpu_gpu_pct = peak_cg;
        out.peak_io_bps = peak_io;
        out.vram_budget_mb = VRAM_BUDGET_BYTES.load(Ordering::Relaxed) as f32 / (1024.0 * 1024.0);
        out
    }
}

static HISTORY: Lazy<Mutex<RingBuffer>> = Lazy::new(|| Mutex::new(RingBuffer::default()));

/// Lock-free counter for bytes received over the network by AM-Light (~2 ns overhead).
#[inline]
pub fn record_net_rx(bytes: u64) {
    if bytes > 0 {
        NET_RX_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// Lock-free counter for bytes transmitted over the network by AM-Light (~2 ns overhead).
#[inline]
pub fn record_net_tx(bytes: u64) {
    if bytes > 0 {
        NET_TX_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// Stores calling-process local GPU VRAM usage & budget reported by DXGI.
#[inline]
pub fn report_process_vram(current_bytes: u64, budget_bytes: u64) {
    VRAM_CUR_BYTES.store(current_bytes, Ordering::Relaxed);
    VRAM_BUDGET_BYTES.store(budget_bytes, Ordering::Relaxed);
}

/// Records a rendered frame duration into the active 50 ms bucket, preserving exact peak ms.
#[inline]
pub fn record_frame_sample(render_ms: f32, budget_ms: f32) {
    if !ENABLED.load(Ordering::Relaxed) || !render_ms.is_finite() {
        return;
    }
    let ms = render_ms.max(0.0);
    if let Ok(mut b) = FRAME_BUCKET.try_lock() {
        if ms > b.max_render_ms {
            b.max_render_ms = ms;
        }
        b.sum_render_ms += ms;
        if budget_ms.is_finite() && budget_ms > 0.1 {
            b.last_budget_ms = budget_ms;
        }
        b.frame_count = b.frame_count.saturating_add(1);
    }
}

#[inline]
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Enables or pauses the 20 Hz AM-Light-only sampler thread. When disabled the thread parks on
/// a `Condvar` (0% CPU) and closes its PDH query handle.
pub fn set_enabled(on: bool) {
    WINDOW_OPEN.store(on, Ordering::Release);
    apply();
}

/// Pauses the sampler while the session is locked or its display is off.
pub fn set_screen_hidden(hidden: bool) {
    SCREEN_HIDDEN.store(hidden, Ordering::Release);
    apply();
}

fn apply() {
    let on = WINDOW_OPEN.load(Ordering::Acquire) && !SCREEN_HIDDEN.load(Ordering::Acquire);
    let was = ENABLED.swap(on, Ordering::AcqRel);
    if on && !SAMPLER_STARTED.swap(true, Ordering::AcqRel) {
        let _ = thread::Builder::new()
            .name("am-perf-monitor".to_string())
            .spawn(sampler_thread_loop);
    }
    if was != on {
        let (lock, cv) = &*WAKE_STATE;
        if let Ok(mut g) = lock.lock() {
            *g = on;
            cv.notify_all();
        }
    }
}

/// Returns a copy of the 6-second ring buffer with zero heap allocations.
pub fn snapshot() -> PerfMonitorSnapshot {
    HISTORY
        .lock()
        .map(|g| g.snapshot())
        .unwrap_or_default()
}

/// Pure helper computing AM-Light's own process CPU % (`0.0..=100.0`) from `GetProcessTimes`
/// 100 ns deltas and elapsed wall time across all logical processors.
pub fn compute_process_cpu_pct(
    proc_kernel_delta_100ns: u64,
    proc_user_delta_100ns: u64,
    wall_delta_100ns: u64,
    logical_cpus: u32,
) -> f32 {
    if wall_delta_100ns == 0 || logical_cpus == 0 {
        return 0.0;
    }
    let busy = proc_kernel_delta_100ns.saturating_add(proc_user_delta_100ns) as f64;
    let cap = (wall_delta_100ns as f64) * (logical_cpus as f64);
    ((busy / cap) * 100.0).clamp(0.0, 100.0) as f32
}

/// Pure helper aggregating PDH `\GPU Engine(*)\Utilization Percentage` strictly for `target_pid`
/// (summing across same-PID engine instances per physical engine key and taking the max engine).
pub fn aggregate_pid_gpu_engine_samples<'a, I>(target_pid: u32, samples: I) -> Option<f32>
where
    I: IntoIterator<Item = (&'a str, f64)>,
{
    use std::collections::HashMap;
    let pid_tag = format!("pid_{target_pid}_");
    let mut per_engine: HashMap<&'a str, f64> = HashMap::new();
    let mut saw_our_pid = false;
    for (name, val) in samples {
        if !val.is_finite() || val < 0.0 {
            continue;
        }
        let lower_match = name
            .as_bytes()
            .windows(pid_tag.len())
            .any(|w| w.eq_ignore_ascii_case(pid_tag.as_bytes()));
        if !lower_match {
            continue;
        }
        saw_our_pid = true;
        let key = match name.find("luid_") {
            Some(pos) => &name[pos..],
            None => name,
        };
        *per_engine.entry(key).or_insert(0.0) += val.clamp(0.0, 100.0);
    }
    if !saw_our_pid {
        return None;
    }
    let max_eng = per_engine
        .values()
        .copied()
        .fold(0.0f64, f64::max)
        .clamp(0.0, 100.0);
    Some(max_eng as f32)
}

/// Formats bytes-per-second concisely (`0 B/s`, `12.4 KB/s`, `4.8 MB/s`, `1.2 GB/s`).
pub fn format_rate_bps(bps: f32) -> String {
    let v = if bps.is_finite() { bps.max(0.0) } else { 0.0 };
    if v < 1024.0 {
        format!("{v:.0} B/s")
    } else if v < 1024.0 * 1024.0 {
        format!("{:.1} KB/s", v / 1024.0)
    } else if v < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB/s", v / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB/s", v / (1024.0 * 1024.0 * 1024.0))
    }
}

/// Formats memory usage in MB cleanly (`184 MB` or `1.2 GB`).
pub fn format_mem_mb(mb: f32) -> String {
    let v = if mb.is_finite() { mb.max(0.0) } else { 0.0 };
    if v >= 1024.0 {
        format!("{:.2} GB", v / 1024.0)
    } else {
        format!("{v:.0} MB")
    }
}

fn take_frame_bucket() -> FrameBucket {
    FRAME_BUCKET
        .lock()
        .map(|mut g| {
            let last_budget = if g.last_budget_ms > 0.1 {
                g.last_budget_ms
            } else {
                16.67
            };
            let taken = std::mem::take(&mut *g);
            g.last_budget_ms = last_budget;
            taken
        })
        .unwrap_or_default()
}

fn wait_until_enabled() {
    let (lock, cv) = &*WAKE_STATE;
    let Ok(mut g) = lock.lock() else {
        return;
    };
    while !ENABLED.load(Ordering::Acquire) {
        *g = false;
        g = match cv.wait(g) {
            Ok(ng) => ng,
            Err(p) => p.into_inner(),
        };
    }
}

fn wait_tick_or_disable(dur: Duration) -> bool {
    if !ENABLED.load(Ordering::Acquire) {
        return false;
    }
    let (lock, cv) = &*WAKE_STATE;
    if let Ok(g) = lock.lock() {
        if !ENABLED.load(Ordering::Acquire) {
            return false;
        }
        let _ = cv.wait_timeout(g, dur);
    }
    ENABLED.load(Ordering::Acquire)
}

#[cfg(target_os = "windows")]
fn sampler_thread_loop() {
    let logical_cpus = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1)
        .max(1);
    let our_pid = std::process::id();

    loop {
        wait_until_enabled();

        // The curve would run on from where it was when the window was last closed.
        if let Ok(mut h) = HISTORY.lock() {
            h.len = 0;
        }
        let _ = take_frame_bucket();
        let mut prev_net_rx = NET_RX_BYTES.load(Ordering::Relaxed);
        let mut prev_net_tx = NET_TX_BYTES.load(Ordering::Relaxed);
        let mut prev_cpu = win32::sample_process_times();
        let mut prev_io = win32::sample_process_io();
        let mut prev_inst = Instant::now();
        let mut pdh = win32::PdhPidGpuSampler::open(our_pid);
        let mut last_gpu_pct = 0.0f32;
        let mut last_gpu_from_pdh = false;
        let mut tick_idx: u64 = 0;
        let mut fps_win: [(u32, f64); 10] = [(0, 0.0); 10];
        let mut fps_win_cursor: usize = 0;

        while wait_tick_or_disable(Duration::from_millis(SAMPLE_INTERVAL_MS)) {
            let now = Instant::now();
            let dt = now.duration_since(prev_inst).as_secs_f64().max(0.005);
            prev_inst = now;
            let wall_100ns = (dt * 10_000_000.0).round().max(1.0) as u64;

            let bucket = take_frame_bucket();
            fps_win[fps_win_cursor] = (bucket.frame_count, dt);
            fps_win_cursor = (fps_win_cursor + 1) % fps_win.len();
            let mut sum_frames: u64 = 0;
            let mut sum_dt: f64 = 0.0;
            for &(fc, wdt) in &fps_win {
                sum_frames = sum_frames.saturating_add(fc as u64);
                sum_dt += wdt;
            }
            let fps = if sum_dt > 0.001 {
                (sum_frames as f64 / sum_dt) as f32
            } else {
                0.0
            };
            let frame_ms_avg = if bucket.frame_count > 0 {
                bucket.sum_render_ms / bucket.frame_count as f32
            } else {
                0.0
            };
            let budget_ms = if bucket.last_budget_ms > 0.1 {
                bucket.last_budget_ms
            } else {
                16.67
            };

            let cpu_pct = if let Some(cur_cpu) = win32::sample_process_times() {
                let pct = if let Some(prev) = prev_cpu {
                    compute_process_cpu_pct(
                        cur_cpu.0.saturating_sub(prev.0),
                        cur_cpu.1.saturating_sub(prev.1),
                        wall_100ns,
                        logical_cpus,
                    )
                } else {
                    0.0
                };
                prev_cpu = Some(cur_cpu);
                pct
            } else {
                0.0
            };

            let (ram_mb, ram_private_mb) = win32::sample_process_memory_mb().unwrap_or((0.0, 0.0));
            let vram_mb = VRAM_CUR_BYTES.load(Ordering::Relaxed) as f32 / (1024.0 * 1024.0);

            let (disk_read_bps, disk_write_bps) = if let Some(cur_io) = win32::sample_process_io() {
                let pair = if let Some(prev) = prev_io {
                    (
                        (cur_io.0.saturating_sub(prev.0) as f64 / dt) as f32,
                        (cur_io.1.saturating_sub(prev.1) as f64 / dt) as f32,
                    )
                } else {
                    (0.0, 0.0)
                };
                prev_io = Some(cur_io);
                pair
            } else {
                (0.0, 0.0)
            };

            let cur_rx = NET_RX_BYTES.load(Ordering::Relaxed);
            let cur_tx = NET_TX_BYTES.load(Ordering::Relaxed);
            let net_rx_bps = (cur_rx.saturating_sub(prev_net_rx) as f64 / dt) as f32;
            let net_tx_bps = (cur_tx.saturating_sub(prev_net_tx) as f64 / dt) as f32;
            prev_net_rx = cur_rx;
            prev_net_tx = cur_tx;

            // Query per-PID GPU PDH every 200 ms (4th 50 ms tick) to keep overhead negligible.
            tick_idx = tick_idx.wrapping_add(1);
            if tick_idx % 4 == 1 {
                if let Some(ref mut sampler) = pdh {
                    if let Some(g) = sampler.sample_gpu_pct(our_pid) {
                        last_gpu_pct = g;
                        last_gpu_from_pdh = true;
                    }
                }
            }
            let (gpu_pct, gpu_from_pdh) = if last_gpu_from_pdh {
                (last_gpu_pct, true)
            } else {
                let est = ((bucket.max_render_ms / budget_ms) * 100.0).clamp(0.0, 100.0);
                (est, false)
            };

            let sample = PerfSample {
                fps,
                frame_ms_peak: bucket.max_render_ms,
                frame_ms_avg,
                frame_budget_ms: budget_ms,
                cpu_pct,
                gpu_pct,
                gpu_from_pdh,
                ram_mb,
                ram_private_mb,
                vram_mb,
                disk_read_bps,
                disk_write_bps,
                net_rx_bps,
                net_tx_bps,
            };
            if let Ok(mut h) = HISTORY.lock() {
                h.push(sample);
            }
        }
        drop(pdh);
    }
}

#[cfg(not(target_os = "windows"))]
fn sampler_thread_loop() {
    loop {
        wait_until_enabled();
        while wait_tick_or_disable(Duration::from_millis(SAMPLE_INTERVAL_MS)) {}
    }
}

#[cfg(target_os = "windows")]
mod win32 {
    use super::aggregate_pid_gpu_engine_samples;
    use std::ffi::c_void;
    use std::mem::{size_of, transmute};
    use std::ptr::{null, null_mut};

    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
    const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
    const PDH_MORE_DATA: u32 = 0x8000_07D2;
    const PDH_CSTATUS_VALID_DATA: u32 = 0x0000_0000;
    const PDH_CSTATUS_NEW_DATA: u32 = 0x0000_0001;
    const MAX_PDH_BUF_BYTES: u32 = 4 * 1024 * 1024;

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct FileTime {
        lo: u32,
        hi: u32,
    }

    impl FileTime {
        fn as_u64(self) -> u64 {
            ((self.hi as u64) << 32) | (self.lo as u64)
        }
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_op_count: u64,
        write_op_count: u64,
        other_op_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    #[repr(C)]
    struct PdhFmtCounterValue {
        c_status: u32,
        _pad: u32,
        double_val: f64,
    }

    #[repr(C)]
    struct PdhFmtCounterValueItemW {
        sz_name: *mut u16,
        fmt_value: PdhFmtCounterValue,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            h_process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GetProcessIoCounters(h_process: *mut c_void, counters: *mut IoCounters) -> i32;
        fn K32GetProcessMemoryInfo(
            h_process: *mut c_void,
            counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
        fn GetProcAddress(module: *mut c_void, proc_name: *const u8) -> *const c_void;
    }

    pub fn sample_process_times() -> Option<(u64, u64)> {
        let mut c = FileTime::default();
        let mut e = FileTime::default();
        let mut k = FileTime::default();
        let mut u = FileTime::default();
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
        (ok != 0).then_some((k.as_u64(), u.as_u64()))
    }

    pub fn sample_process_io() -> Option<(u64, u64)> {
        let mut io = IoCounters::default();
        let ok = unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut io) };
        (ok != 0).then_some((io.read_transfer_count, io.write_transfer_count))
    }

    pub fn sample_process_memory_mb() -> Option<(f32, f32)> {
        let mut pmc = ProcessMemoryCountersEx {
            cb: size_of::<ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
        if ok == 0 {
            return None;
        }
        let inv_mb = 1.0 / (1024.0 * 1024.0);
        Some((
            pmc.working_set_size as f32 * inv_mb,
            pmc.private_usage as f32 * inv_mb,
        ))
    }

    type FnPdhOpenQueryW = unsafe extern "system" fn(*const u16, usize, *mut isize) -> i32;
    type FnPdhAddEnglishCounterW =
        unsafe extern "system" fn(isize, *const u16, usize, *mut isize) -> i32;
    type FnPdhCollectQueryData = unsafe extern "system" fn(isize) -> i32;
    type FnPdhGetFormattedCounterArrayW =
        unsafe extern "system" fn(isize, u32, *mut u32, *mut u32, *mut c_void) -> i32;
    type FnPdhCloseQuery = unsafe extern "system" fn(isize) -> i32;

    pub struct PdhPidGpuSampler {
        module: *mut c_void,
        query: isize,
        counter: isize,
        fn_collect: FnPdhCollectQueryData,
        fn_get_array: FnPdhGetFormattedCounterArrayW,
        fn_close: FnPdhCloseQuery,
        buf: Vec<u8>,
        primed: bool,
    }

    unsafe impl Send for PdhPidGpuSampler {}

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    impl PdhPidGpuSampler {
        pub fn open(pid: u32) -> Option<Self> {
            unsafe {
                let dll = wide_nul("pdh.dll");
                let module = LoadLibraryExW(dll.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
                if module.is_null() {
                    return None;
                }
                let p_open = GetProcAddress(module, b"PdhOpenQueryW\0".as_ptr());
                let p_add = GetProcAddress(module, b"PdhAddEnglishCounterW\0".as_ptr());
                let p_collect = GetProcAddress(module, b"PdhCollectQueryData\0".as_ptr());
                let p_arr = GetProcAddress(module, b"PdhGetFormattedCounterArrayW\0".as_ptr());
                let p_close = GetProcAddress(module, b"PdhCloseQuery\0".as_ptr());
                if p_open.is_null()
                    || p_add.is_null()
                    || p_collect.is_null()
                    || p_arr.is_null()
                    || p_close.is_null()
                {
                    FreeLibrary(module);
                    return None;
                }
                let fn_open: FnPdhOpenQueryW = transmute(p_open);
                let fn_add: FnPdhAddEnglishCounterW = transmute(p_add);
                let fn_collect: FnPdhCollectQueryData = transmute(p_collect);
                let fn_get_array: FnPdhGetFormattedCounterArrayW = transmute(p_arr);
                let fn_close: FnPdhCloseQuery = transmute(p_close);

                let mut query: isize = 0;
                if fn_open(null(), 0, &mut query) != 0 || query == 0 {
                    FreeLibrary(module);
                    return None;
                }
                let path = wide_nul(&format!(r"\GPU Engine(pid_{pid}_*)\Utilization Percentage"));
                let mut counter: isize = 0;
                let mut add_rc = fn_add(query, path.as_ptr(), 0, &mut counter);
                if add_rc != 0 || counter == 0 {
                    let fallback = wide_nul(r"\GPU Engine(*)\Utilization Percentage");
                    add_rc = fn_add(query, fallback.as_ptr(), 0, &mut counter);
                }
                if add_rc != 0 || counter == 0 {
                    fn_close(query);
                    FreeLibrary(module);
                    return None;
                }
                let primed = fn_collect(query) == 0;
                Some(Self {
                    module,
                    query,
                    counter,
                    fn_collect,
                    fn_get_array,
                    fn_close,
                    buf: Vec::with_capacity(64 * 1024),
                    primed,
                })
            }
        }

        pub fn sample_gpu_pct(&mut self, pid: u32) -> Option<f32> {
            unsafe {
                if (self.fn_collect)(self.query) != 0 {
                    return None;
                }
                if !self.primed {
                    self.primed = true;
                    return None;
                }
                let mut buf_size: u32 = 0;
                let mut item_count: u32 = 0;
                let st = (self.fn_get_array)(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut buf_size,
                    &mut item_count,
                    null_mut(),
                );
                if (st as u32) != PDH_MORE_DATA && st != 0 {
                    return None;
                }
                if buf_size == 0 || buf_size > MAX_PDH_BUF_BYTES || item_count == 0 {
                    return Some(0.0);
                }
                self.buf.resize(buf_size as usize, 0);
                let st2 = (self.fn_get_array)(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut buf_size,
                    &mut item_count,
                    self.buf.as_mut_ptr() as *mut c_void,
                );
                if st2 != 0 {
                    return None;
                }
                let items = std::slice::from_raw_parts(
                    self.buf.as_ptr() as *const PdhFmtCounterValueItemW,
                    item_count as usize,
                );
                let mut parsed: Vec<(String, f64)> = Vec::with_capacity(items.len());
                for it in items {
                    if it.sz_name.is_null() {
                        continue;
                    }
                    let cstat = it.fmt_value.c_status;
                    if cstat != PDH_CSTATUS_VALID_DATA && cstat != PDH_CSTATUS_NEW_DATA {
                        continue;
                    }
                    let mut len = 0usize;
                    while *it.sz_name.add(len) != 0 {
                        len += 1;
                    }
                    let name = String::from_utf16_lossy(std::slice::from_raw_parts(it.sz_name, len));
                    parsed.push((name, it.fmt_value.double_val));
                }
                aggregate_pid_gpu_engine_samples(
                    pid,
                    parsed.iter().map(|(n, v)| (n.as_str(), *v)),
                )
            }
        }
    }

    impl Drop for PdhPidGpuSampler {
        fn drop(&mut self) {
            unsafe {
                if self.query != 0 {
                    (self.fn_close)(self.query);
                }
                if !self.module.is_null() {
                    FreeLibrary(self.module);
                }
            }
        }
    }
}

/// Test-only helper to push synthetic burst samples for visual HUD proofs.
#[cfg(test)]
pub(crate) fn push_synthetic_sample_for_test(sample: PerfSample) {
    if let Ok(mut h) = HISTORY.lock() {
        h.push(sample);
    }
}

#[cfg(test)]
pub(crate) fn clear_history_for_test() {
    if let Ok(mut h) = HISTORY.lock() {
        *h = RingBuffer::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_cpu_and_pid_gpu_filters_other_processes() {
        let cpu = compute_process_cpu_pct(2_000_000, 2_000_000, 10_000_000, 8);
        assert!((cpu - 5.0).abs() < 0.01, "cpu={cpu}");
        assert_eq!(compute_process_cpu_pct(100, 100, 0, 8), 0.0);

        let samples = [
            ("pid_9999_luid_0x0_engtype_3D", 95.0),
            ("pid_1234_luid_0x0_engtype_3D", 4.5),
            ("pid_1234_luid_0x0_engtype_3D", 2.0),
            ("pid_1234_luid_0x0_engtype_Copy", 1.5),
            ("PID_1234_luid_0x0_engtype_3D", 1.0),
        ];
        let gpu = aggregate_pid_gpu_engine_samples(1234, samples).expect("our pid present");
        assert!((gpu - 7.5).abs() < 0.01, "gpu={gpu}");
        assert_eq!(aggregate_pid_gpu_engine_samples(5555, samples), None);
    }

    #[test]
    fn bucket_preserves_single_frame_burst_peak() {
        ENABLED.store(true, Ordering::Release);
        let _ = take_frame_bucket();
        for _ in 0..5 {
            record_frame_sample(2.0, 16.67);
        }
        record_frame_sample(24.5, 16.67);
        record_frame_sample(1.8, 16.67);
        let b = take_frame_bucket();
        assert_eq!(b.frame_count, 7);
        assert!((b.max_render_ms - 24.5).abs() < 0.01, "peak={}", b.max_render_ms);
        ENABLED.store(false, Ordering::Release);
    }

    #[test]
    fn rate_and_memory_formatting() {
        assert_eq!(format_rate_bps(0.0), "0 B/s");
        assert_eq!(format_rate_bps(2048.0), "2.0 KB/s");
        assert_eq!(format_rate_bps(5.5 * 1024.0 * 1024.0), "5.5 MB/s");
        assert_eq!(format_mem_mb(184.0), "184 MB");
        assert_eq!(format_mem_mb(1536.0), "1.50 GB");
    }
}
