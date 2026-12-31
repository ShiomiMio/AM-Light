//! Concurrent streaming Track Download Manager (`支持下载`) for AM-Light.
//!
//! Features:
//! - Downloads tracks from Custom Audio Sources (resolving real URL + headers via QuickJS) AND
//!   built-in direct-stream backends (NetEase, QQ Music, Bilibili, or direct HTTP(S) URLs).
//! - Max 2 concurrent downloads guarded by a `tokio::sync::Semaphore`.
//! - Streaming chunked download via `reqwest` with live progress updates (`received_bytes` / `total_bytes`).
//! - Atomic `.part` staging + `std::fs::rename` on completion so interrupted/cancelled downloads
//!   never leave corrupted audio files behind.
//! - A dropped or stalled connection is continued from the bytes already on disk (`Range`).
//! - Windows-safe filename sanitization (`<Artist> - <Title>.<ext>`) stripping illegal characters,
//!   handling reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`), and
//!   automatically deduplicating colliding filenames (`(1)`, `(2)`, ...).

use crate::am_agent::AgentTrackInput;
use crate::backends::ResolvedAudioStream;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

/// Maximum concurrent track downloads allowed at once.
pub const MAX_CONCURRENT_DOWNLOADS: usize = 2;

/// A connection that delivers nothing for this long is given up and continued on a new one.
const STALL_TIMEOUT: Duration = Duration::from_secs(25);
/// Reconnects in a row that brought no further data before the download fails.
const MAX_FRUITLESS_RESUMES: u32 = 6;
/// Replaces the total-duration limit of the shared HTTP pools: a lossless album track over a slow
/// line takes many minutes, and [`STALL_TIMEOUT`] already ends dead connections.
const TRANSFER_TIME_LIMIT: Duration = Duration::from_secs(6 * 3600);
const CANCELLED: &str = "CANCELLED";

static NEXT_DOWNLOAD_TASK_ID: AtomicU64 = AtomicU64::new(1);
static DOWNLOAD_SEMAPHORE: Lazy<Arc<Semaphore>> =
    Lazy::new(|| Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS)));

/// Live lifecycle status of a track download task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadTaskStatus {
    Queued,
    Downloading {
        received_bytes: u64,
        total_bytes: Option<u64>,
    },
    Tagging,
    Completed {
        path: String,
    },
    Failed {
        error: String,
    },
    Cancelled,
}

impl DownloadTaskStatus {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Downloading { .. } | Self::Tagging)
    }

    pub fn progress_fraction(&self) -> f32 {
        match self {
            Self::Queued => 0.0,
            Self::Downloading {
                received_bytes,
                total_bytes: Some(total),
            } if *total > 0 => (*received_bytes as f32 / *total as f32).clamp(0.0, 1.0),
            Self::Downloading { .. } => 0.15,
            Self::Tagging => 0.96,
            Self::Completed { .. } => 1.0,
            Self::Failed { .. } | Self::Cancelled => 0.0,
        }
    }
}

/// Snapshot of one track download task rendered in the Download Queue UI.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DownloadTaskSnapshot {
    pub task_id: u64,
    pub track: AgentTrackInput,
    pub quality: String,
    pub target_dir: String,
    pub file_name: String,
    pub status: DownloadTaskStatus,
    #[serde(default)]
    pub tag_note: Option<String>,
    pub created_at_unix: u64,
}

/// Source stream resolution mode for a download request.
#[derive(Clone, Debug)]
pub enum DownloadStreamSpec {
    /// Already resolved stream (used by direct URL downloads and deterministic tests).
    Resolved(ResolvedAudioStream),
    /// Resolve dynamically using track ID prefix (CustomSource / NetEase / QQ / Bilibili).
    ResolveByTrack {
        quality: String,
        netease_cookie: Option<String>,
        netease_quality: crate::backends::NetEaseQuality,
        qq_cookie: Option<String>,
        qq_quality: crate::backends::QQQuality,
        kugou_cookie: Option<String>,
        kugou_quality: crate::backends::KuGouQuality,
        bili_cookie: Option<String>,
        bili_quality: crate::backends::BilibiliQuality,
        bili_cdn_pref: crate::backends::BilibiliCdnPref,
        bili_prefer_dolby: bool,
    },
}

struct ManagedTaskEntry {
    snapshot: DownloadTaskSnapshot,
    cancel: Arc<AtomicBool>,
    spec: DownloadStreamSpec,
    tag_config: Option<crate::audio_tags::DownloadTagConfig>,
}

static DOWNLOAD_TASKS: Lazy<Mutex<Vec<ManagedTaskEntry>>> = Lazy::new(|| Mutex::new(Vec::new()));
static DOWNLOAD_STATE_REV: AtomicU64 = AtomicU64::new(0);

/// Returns a monotonically increasing revision counter bumped on every download state change.
pub fn download_state_rev() -> u64 {
    DOWNLOAD_STATE_REV.load(Ordering::Acquire)
}

fn bump_rev() {
    DOWNLOAD_STATE_REV.fetch_add(1, Ordering::AcqRel);
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Resolves the effective download directory from user setting (falling back to sandbox-safe default).
pub fn resolve_download_dir(configured: &str) -> PathBuf {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }
    crate::paths::default_track_downloads_dir()
}

fn is_windows_reserved_name(stem: &str) -> bool {
    let upper = stem.trim().trim_end_matches('.').to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Sanitizes a single filename component (artist or title) for Windows NTFS/FAT filesystems.
pub fn sanitize_filename_component(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        let mapped = if ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        {
            '_'
        } else {
            ch
        };
        if mapped.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(mapped);
            prev_space = false;
        }
    }
    let trimmed = cleaned
        .trim()
        .trim_matches('.')
        .trim_end_matches(|c: char| c == ' ' || c == '.');
    // NTFS counts UTF-16 units; two components, the separator and the suffixes stay below 255.
    let mut units = 0usize;
    let mut out: String = trimmed
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 100
        })
        .take(68)
        .collect();
    out = out.trim().trim_end_matches('.').to_string();
    if out.is_empty() || out.chars().all(|c| c == '_') {
        fallback.to_string()
    } else if is_windows_reserved_name(&out) {
        format!("{out}_track")
    } else {
        out
    }
}

/// Sanitizes an audio file extension (`flac`, `mp3`, `m4a`, `ogg`, `wav`, `aac`, `opus`).
pub fn sanitize_audio_ext(raw_ext: &str) -> String {
    let cleaned: String = raw_ext
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match cleaned.as_str() {
        "mp3" | "flac" | "m4a" | "aac" | "ogg" | "opus" | "wav" | "alac" => cleaned,
        "mp4" => "m4a".to_string(),
        _ => "mp3".to_string(),
    }
}

/// Builds a sanitized `<Artist> - <Title>.<ext>` filename (without directory).
pub fn build_sanitized_track_filename(artist: &str, title: &str, ext: &str) -> String {
    let safe_artist = sanitize_filename_component(artist, "未知艺人");
    let safe_title = sanitize_filename_component(title, "未命名曲目");
    let safe_ext = sanitize_audio_ext(ext);
    let mut stem = format!("{safe_artist} - {safe_title}");
    if is_windows_reserved_name(&stem) {
        stem.push_str("_track");
    }
    format!("{stem}.{safe_ext}")
}

/// Returns the `.part` atomic staging path corresponding to `final_path`.
pub fn part_path_for(final_path: &Path) -> PathBuf {
    let mut os = final_path.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

/// Staging files of the downloads running in this process.
static LIVE_PARTS: Lazy<Mutex<HashSet<PathBuf>>> = Lazy::new(|| Mutex::new(HashSet::new()));

/// Claim on a final file name through its `.part` file, which is deleted unless [`Self::finish`]
/// turned it into the final file.
struct StagedFile {
    part: PathBuf,
    final_path: PathBuf,
}

impl StagedFile {
    /// Creates the staging file for `<Artist> - <Title>.<ext>`, appending ` (1)`, ` (2)`, ... while
    /// the name is taken by a finished file or by another download. A `.part` file left behind by
    /// a run that was ended in the middle is used again.
    fn create(dir: &Path, artist: &str, title: &str, ext: &str) -> Result<(Self, fs::File), String> {
        let safe_ext = sanitize_audio_ext(ext);
        let base_name = build_sanitized_track_filename(artist, title, &safe_ext);
        let stem = base_name
            .strip_suffix(&format!(".{safe_ext}"))
            .unwrap_or(&base_name);
        let mut live = LIVE_PARTS.lock().unwrap_or_else(|e| e.into_inner());
        for n in 0..1000u32 {
            let final_path = match n {
                0 => dir.join(&base_name),
                n => dir.join(format!("{stem} ({n}).{safe_ext}")),
            };
            let part = part_path_for(&final_path);
            if final_path.exists() || live.contains(&part) {
                continue;
            }
            let file = fs::File::create(&part).map_err(|e| format!("创建临时下载文件失败: {e}"))?;
            live.insert(part.clone());
            return Ok((Self { part, final_path }, file));
        }
        Err(format!("创建临时下载文件失败: {base_name}"))
    }

    /// Moves the finished file to its final name.
    async fn finish(self) -> Result<PathBuf, String> {
        let mut tries = 0;
        while let Err(e) = fs::rename(&self.part, &self.final_path) {
            // Virus scanners open a file the moment it is closed.
            let in_use = matches!(e.raw_os_error(), Some(5 | 32));
            if !in_use || tries >= 10 {
                return Err(format!("完成下载后重命名文件失败: {e}"));
            }
            tries += 1;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(self.final_path.clone())
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        // Gone already after `finish`.
        let _ = fs::remove_file(&self.part);
        LIVE_PARTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.part);
    }
}

/// Runs `work` until it completes or the user cancels, whichever is first.
async fn unless_cancelled<T>(
    cancel: &AtomicBool,
    work: impl std::future::Future<Output = T>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        () = async {
            while !cancel.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        } => Err(CANCELLED.to_string()),
        out = work => Ok(out),
    }
}

/// Container of an audio file by its first bytes. `None` when they do not tell.
fn sniff_audio_ext(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"fLaC") {
        Some("flac")
    } else if head.get(4..8) == Some(b"ftyp") {
        Some("m4a")
    } else if head.starts_with(b"OggS") {
        Some("ogg")
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WAVE") {
        Some("wav")
    } else if head.starts_with(b"ID3") {
        // The tag may also precede FLAC or ADTS data, which starts behind it if already received.
        let size = head.get(6..10)?;
        let body = 10 + size.iter().fold(0usize, |n, b| (n << 7) | usize::from(b & 0x7f));
        match head.get(body..body + 4) {
            Some(b"fLaC") => Some("flac"),
            Some([0xff, b, ..]) if b & 0xe0 == 0xe0 && b & 0x06 != 0 => Some("mp3"),
            _ => None,
        }
    } else {
        None
    }
}

/// Whether an answer is declared as a page or an error object. Sources and CDNs report expired
/// links and missing rights this way.
fn is_declared_as_text(resp: &reqwest::Response) -> bool {
    resp.headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_ascii_lowercase())
        .is_some_and(|v| {
            v.starts_with("text/html")
                || v.starts_with("application/json")
                || v.starts_with("application/xml")
                || v.starts_with("text/xml")
        })
}

/// Whether an answer declared as text is one. A script that passes a song on without naming its
/// type sends it as `text/html`.
fn begins_like_text(head: &[u8]) -> bool {
    let head = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head);
    matches!(head.trim_ascii_start().first(), None | Some(b'<' | b'{' | b'['))
}

/// `(first byte, total size)` of a `Content-Range: bytes a-b/total` header.
fn parse_content_range(raw: &str) -> Option<(u64, Option<u64>)> {
    let rest = raw.trim().strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let (first, _) = range.split_once('-')?;
    Some((first.trim().parse().ok()?, total.trim().parse().ok()))
}

/// Lists all tracked download tasks (newest first).
pub fn list_download_tasks() -> Vec<DownloadTaskSnapshot> {
    let guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<DownloadTaskSnapshot> = guard.iter().map(|e| e.snapshot.clone()).collect();
    out.reverse();
    out
}

/// Replaces task list (test/proof-shot helper only).
pub fn set_tasks_for_preview(tasks: Vec<DownloadTaskSnapshot>) {
    let mut guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.clear();
    for snap in tasks {
        guard.push(ManagedTaskEntry {
            snapshot: snap,
            cancel: Arc::new(AtomicBool::new(false)),
            spec: DownloadStreamSpec::Resolved(ResolvedAudioStream::default()),
            tag_config: None,
        });
    }
    bump_rev();
}

/// Cancels an active or queued download task by `task_id`.
pub fn cancel_download_task(task_id: u64) -> bool {
    let mut guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = guard.iter_mut().find(|e| e.snapshot.task_id == task_id) {
        entry.cancel.store(true, Ordering::Release);
        if matches!(entry.snapshot.status, DownloadTaskStatus::Queued) {
            entry.snapshot.status = DownloadTaskStatus::Cancelled;
        }
        bump_rev();
        return true;
    }
    false
}

/// Clears finished (`Completed`, `Failed`, `Cancelled`) entries from the queue view.
pub fn clear_finished_downloads() -> usize {
    let mut guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let before = guard.len();
    guard.retain(|e| e.snapshot.status.is_active());
    let removed = before.saturating_sub(guard.len());
    if removed > 0 {
        bump_rev();
    }
    removed
}

fn update_task_status_ex(
    task_id: u64,
    status: DownloadTaskStatus,
    file_name: Option<String>,
    tag_note: Option<Option<String>>,
) {
    let mut guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = guard.iter_mut().find(|e| e.snapshot.task_id == task_id) {
        entry.snapshot.status = status;
        if let Some(fname) = file_name {
            entry.snapshot.file_name = fname;
        }
        if let Some(note) = tag_note {
            entry.snapshot.tag_note = note;
        }
        bump_rev();
    }
}

fn update_task_status(
    task_id: u64,
    status: DownloadTaskStatus,
    file_name: Option<String>,
) {
    update_task_status_ex(task_id, status, file_name, None);
}

/// Resolves a direct stream for any supported track backend (`cs:`, `ne:`, `qq:`, `bili:`, or `http(s)://`).
async fn resolve_download_stream(
    track: &AgentTrackInput,
    spec: &DownloadStreamSpec,
) -> Result<ResolvedAudioStream, String> {
    match spec {
        DownloadStreamSpec::Resolved(stream) => Ok(stream.clone()),
        DownloadStreamSpec::ResolveByTrack {
            quality,
            netease_cookie,
            netease_quality,
            qq_cookie,
            qq_quality,
            kugou_cookie,
            kugou_quality,
            bili_cookie,
            bili_quality,
            bili_cdn_pref,
            bili_prefer_dolby,
        } => {
            let id = track.id.trim();
            if id.starts_with("http://") || id.starts_with("https://") {
                let _ = super::js_runtime::validate_http_url(id)?;
                return Ok(ResolvedAudioStream {
                    url: id.to_string(),
                    quality_label: quality.clone(),
                    ..Default::default()
                });
            }
            if id.starts_with("cs:") {
                return super::resolve_track_stream_for_download(track, quality).await;
            }
            if id.starts_with("ne:") || track.kind.as_deref() == Some("ne-song") {
                match crate::netease_api::resolve_song_stream(
                    id,
                    *netease_quality,
                    netease_cookie.as_deref(),
                )
                .await
                {
                    Ok(s) if !s.is_trial => return Ok(s),
                    Ok(_) => {
                        if let Ok(cs) =
                            super::resolve_track_stream_for_download(track, quality).await
                        {
                            return Ok(cs);
                        }
                        let ne_acc = crate::netease_api::inspect_ne_track_access(track);
                        if ne_acc.is_paid_album {
                            return Err(
                                "该歌曲为网易云付费数字专辑，当前账号未购买，无法下载完整音频"
                                    .to_string(),
                            );
                        }
                        return Err(
                            "该歌曲需要网易云黑胶 VIP 会员，当前账号未开通会员，无法下载完整音频（请在设置中登录黑胶 VIP 账号）"
                                .to_string(),
                        );
                    }
                    Err(e) => {
                        if let Ok(cs) =
                            super::resolve_track_stream_for_download(track, quality).await
                        {
                            return Ok(cs);
                        }
                        let dl_err = e.replace("无法播放", "无法下载");
                        if dl_err.contains("暂无法从网易云获取音频链接") {
                            let ne_acc = crate::netease_api::inspect_ne_track_access(track);
                            if let Some(reason) = ne_acc.download_blocked_reason(&track.name) {
                                return Err(reason);
                            }
                        }
                        return Err(dl_err);
                    }
                }
            }
            if id.starts_with("qq:") || track.kind.as_deref() == Some("qq-song") {
                match crate::qq_api::resolve_song_stream(
                    id,
                    track.catalog_id.as_deref(),
                    *qq_quality,
                    qq_cookie.as_deref(),
                )
                .await
                {
                    Ok(s) if !s.is_trial => return Ok(s),
                    Ok(trial_stream) => {
                        if let Ok(cs) =
                            super::resolve_track_stream_for_download(track, quality).await
                        {
                            return Ok(cs);
                        }
                        return Ok(trial_stream);
                    }
                    Err(e) => {
                        if let Ok(cs) =
                            super::resolve_track_stream_for_download(track, quality).await
                        {
                            return Ok(cs);
                        }
                        return Err(e);
                    }
                }
            }
            if id.starts_with("kg:") || track.kind.as_deref() == Some("kg-song") {
                return crate::kugou_api::resolve_song_stream(
                    id,
                    track.catalog_id.as_deref(),
                    *kugou_quality,
                    kugou_cookie.as_deref(),
                )
                .await;
            }
            if id.starts_with("bili:") || track.kind.as_deref() == Some("bili-audio") {
                let opts = crate::bilibili_api::BiliStreamResolveOpts {
                    quality: *bili_quality,
                    cdn_pref: *bili_cdn_pref,
                    prefer_dolby: *bili_prefer_dolby,
                };
                return crate::bilibili_api::resolve_audio_stream_with_opts(
                    id,
                    bili_cookie.as_deref(),
                    opts,
                )
                .await;
            }
            // Fallback: try active custom JS source if enabled
            super::resolve_track_stream_for_download(track, quality)
                .await
                .map_err(|_| "当前曲目暂不支持直接下载（请切换至自定义音源 / 网易云 / QQ / B 站）".to_string())
        }
    }
}

/// The headers of `stream` on a `GET` for `url`, continuing at byte `from`.
fn build_request(
    client: &reqwest::Client,
    stream: &ResolvedAudioStream,
    url: &reqwest::Url,
    from: u64,
) -> reqwest::RequestBuilder {
    let mut req = client.get(url.clone()).timeout(TRANSFER_TIME_LIMIT);
    if !stream.referer.trim().is_empty() {
        req = req.header(reqwest::header::REFERER, stream.referer.trim());
    }
    if let Some(cookie) = stream.cookie.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        req = req.header(reqwest::header::COOKIE, cookie);
    }
    let mut seen_headers: HashSet<String> = HashSet::new();
    for (k, v) in &stream.extra_headers {
        let key = k.trim();
        if key.is_empty() || !seen_headers.insert(key.to_ascii_lowercase()) {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            reqwest::header::HeaderName::from_bytes(key.as_bytes()),
            reqwest::header::HeaderValue::from_str(v),
        ) {
            req = req.header(hn, hv);
        }
    }
    if from > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={from}-"));
    }
    req
}

/// Connects to `url`, falling back to a fresh TLS 1.2 connection when the pooled one fails. The
/// first bytes come along if they had to be looked at.
async fn open_audio_response(
    stream: &ResolvedAudioStream,
    url: &reqwest::Url,
    from: u64,
) -> Result<(reqwest::Response, Option<Vec<u8>>), String> {
    let is_loopback = url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "[::1]");
    let host = url.host_str().unwrap_or("").to_string();
    let connect_failed = |e: String| {
        crate::logger::warn("download", &format!("download connect failed host={host}: {e}"));
        if host.is_empty() {
            format!("连接音频流失败: {e}")
        } else {
            format!("连接音频流失败: {host}")
        }
    };
    let send = |client: Arc<reqwest::Client>| {
        let req = build_request(&client, stream, url, from);
        async move {
            match tokio::time::timeout(STALL_TIMEOUT, req.send()).await {
                // The address may carry a key, and the text ends up in the log.
                Ok(res) => res.map_err(|e| e.without_url().to_string()),
                Err(_) => Err("timed out".to_string()),
            }
        }
    };
    let mut resp = if is_loopback {
        send(crate::http_client::local_cdp()).await
    } else {
        match send(crate::http_client::long_transfer()).await {
            Ok(resp) => Ok(resp),
            Err(e) => {
                crate::logger::warn(
                    "download",
                    &format!("primary download connect failed host={host}: {e}; retrying compat"),
                );
                send(crate::http_client::cdn_media_compat()).await
            }
        }
    }
    .map_err(connect_failed)?;
    if !resp.status().is_success() {
        return Err(format!("下载失败：HTTP {}", resp.status().as_u16()));
    }
    if from > 0 || !is_declared_as_text(&resp) {
        return Ok((resp, None));
    }
    let head = match tokio::time::timeout(STALL_TIMEOUT, resp.chunk()).await {
        Ok(Ok(chunk)) => chunk.unwrap_or_default().to_vec(),
        Ok(Err(e)) => return Err(format!("下载数据中断: {}", e.without_url())),
        Err(_) => return Err("下载数据中断: no data".to_string()),
    };
    if begins_like_text(&head) {
        return Err("下载失败：服务器返回的不是音频".to_string());
    }
    Ok((resp, Some(head)))
}

/// Streams `stream` into a `.part` staging file inside `target_dir`, so callers can perform
/// post-download tagging before the atomic rename.
async fn download_stream_to_part<F>(
    stream: &ResolvedAudioStream,
    artist: &str,
    title: &str,
    target_dir: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<StagedFile, String>
where
    F: FnMut(u64, Option<u64>),
{
    let parsed_url = super::js_runtime::validate_http_url(&stream.url)?;
    fs::create_dir_all(target_dir).map_err(|e| format!("无法创建下载目录: {e}"))?;

    let declared_ext = if !stream.file_ext.trim().is_empty() {
        sanitize_audio_ext(&stream.file_ext)
    } else {
        sanitize_audio_ext(parsed_url.path().rsplit('.').next().unwrap_or("mp3"))
    };

    let mut candidate_urls: Vec<reqwest::Url> = Vec::with_capacity(1 + stream.fallback_urls.len());
    candidate_urls.push(parsed_url);
    for raw_fb in &stream.fallback_urls {
        if let Ok(u) = super::js_runtime::validate_http_url(raw_fb) {
            if !candidate_urls.contains(&u) {
                candidate_urls.push(u);
            }
        }
    }

    let mut opened = Err(String::new());
    for url in candidate_urls {
        opened = unless_cancelled(cancel, open_audio_response(stream, &url, 0))
            .await?
            .map(|(resp, head)| (resp, head, url));
        if opened.is_ok() {
            break;
        }
    }
    let (mut resp, mut head, url) = opened?;
    let mut total_bytes = resp.content_length().filter(|n| *n > 0);
    // A server that compresses on the fly counts other bytes than those that arrive here.
    let mut resumable = total_bytes.is_some();
    on_progress(0, total_bytes);

    // The writer comes first, so that it is closed before the claim deletes the file.
    let mut staged: Option<(BufWriter<fs::File>, StagedFile)> = None;
    let mut received: u64 = 0;
    let mut fruitless_resumes = 0u32;
    loop {
        let next = match head.take() {
            Some(head) => Ok(Ok(Some(head.into()))),
            None => {
                let chunk = tokio::time::timeout(STALL_TIMEOUT, resp.chunk());
                unless_cancelled(cancel, chunk).await?
            }
        };
        let failure = match next {
            Ok(Ok(Some(chunk))) => {
                if chunk.is_empty() {
                    continue;
                }
                crate::perf_monitor::record_net_rx(chunk.len() as u64);
                let (file, _) = match staged {
                    Some(ref mut s) => s,
                    None => {
                        let ext = sniff_audio_ext(&chunk)
                            .filter(|found| (*found, declared_ext.as_str()) != ("ogg", "opus"))
                            .unwrap_or(&declared_ext);
                        let (claim, file) = StagedFile::create(target_dir, artist, title, ext)?;
                        staged.insert((BufWriter::with_capacity(256 * 1024, file), claim))
                    }
                };
                file.write_all(&chunk)
                    .map_err(|e| format!("写入本地文件失败: {e}"))?;
                received = received.saturating_add(chunk.len() as u64);
                fruitless_resumes = 0;
                on_progress(received, total_bytes);
                continue;
            }
            Ok(Ok(None)) if total_bytes.is_none_or(|t| received >= t) => break,
            Ok(Ok(None)) => "connection closed early".to_string(),
            Ok(Err(e)) => e.without_url().to_string(),
            Err(_) => "no data".to_string(),
        };

        // Continue where the connection broke off.
        loop {
            if !resumable || fruitless_resumes >= MAX_FRUITLESS_RESUMES {
                return Err(format!("下载数据中断: {failure}"));
            }
            crate::logger::warn(
                "download",
                &format!("transfer interrupted at {received} bytes ({failure}); resuming"),
            );
            let pause = Duration::from_millis(500) * (1 << fruitless_resumes);
            fruitless_resumes += 1;
            unless_cancelled(cancel, tokio::time::sleep(pause)).await?;
            match unless_cancelled(cancel, open_audio_response(stream, &url, received)).await? {
                Ok((next, next_head)) => {
                    let continues = received == 0
                        || (next.status() == reqwest::StatusCode::PARTIAL_CONTENT
                            && next
                                .headers()
                                .get(reqwest::header::CONTENT_RANGE)
                                .and_then(|v| v.to_str().ok())
                                .and_then(parse_content_range)
                                .is_some_and(|(first, total)| {
                                    first == received && (total.is_none() || total == total_bytes)
                                }));
                    if !continues {
                        if next.status() == reqwest::StatusCode::PARTIAL_CONTENT {
                            return Err(format!("下载数据中断: {failure}"));
                        }
                        // The server only sends whole files: start over, once.
                        resumable = false;
                        if let Some((ref mut file, _)) = staged {
                            rewind(file).map_err(|e| format!("写入本地文件失败: {e}"))?;
                        }
                        received = 0;
                        total_bytes = next.content_length().filter(|n| *n > 0);
                    }
                    resp = next;
                    head = next_head;
                    break;
                }
                // Refused for good, like an expired link; a server error may pass.
                Err(e) if e.starts_with("下载失败") && !e.starts_with("下载失败：HTTP 5") => {
                    return Err(e);
                }
                Err(_) => {}
            }
        }
    }

    let Some((file, claim)) = staged else {
        return Err("下载内容为空（0 字节）".to_string());
    };
    // Closes the handle before tagging, rename, or cleanup (required on Windows!)
    file.into_inner()
        .map_err(|e| format!("刷新文件缓冲失败: {}", e.error()))?;
    Ok(claim)
}

fn rewind(file: &mut BufWriter<fs::File>) -> std::io::Result<()> {
    use std::io::Seek;
    file.seek(std::io::SeekFrom::Start(0))?;
    file.get_ref().set_len(0)
}

/// Streams `stream` to `target_dir/<Artist> - <Title>.<ext>` via a `.part` temp file + atomic rename,
/// invoking `on_progress(received_bytes, total_bytes)` on every chunk and honoring `cancel`.
pub async fn download_stream_to_dir<F>(
    stream: &ResolvedAudioStream,
    artist: &str,
    title: &str,
    target_dir: &Path,
    cancel: Arc<AtomicBool>,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, Option<u64>),
{
    download_stream_to_part(stream, artist, title, target_dir, &cancel, on_progress)
        .await?
        .finish()
        .await
}

/// Enqueues a track download task onto `rt_handle`, enforcing max 2 concurrent downloads and
/// invoking `on_notify()` whenever task status or chunk progress updates.
pub fn enqueue_download_task<N>(
    rt_handle: &tokio::runtime::Handle,
    track: AgentTrackInput,
    target_dir: PathBuf,
    quality: String,
    spec: DownloadStreamSpec,
    on_notify: N,
) -> DownloadTaskSnapshot
where
    N: Fn() + Send + Sync + 'static,
{
    enqueue_download_task_with_tags(rt_handle, track, target_dir, quality, spec, None, on_notify)
}

/// Enqueues a track download task with optional post-download embedded tagging and `.lrc` export.
/// Tagging runs on the `.part` file before atomic rename and is best-effort so a metadata/network
/// issue never discards a successfully downloaded audio file.
pub fn enqueue_download_task_with_tags<N>(
    rt_handle: &tokio::runtime::Handle,
    track: AgentTrackInput,
    target_dir: PathBuf,
    quality: String,
    spec: DownloadStreamSpec,
    tag_config: Option<crate::audio_tags::DownloadTagConfig>,
    on_notify: N,
) -> DownloadTaskSnapshot
where
    N: Fn() + Send + Sync + 'static,
{
    let task_id = NEXT_DOWNLOAD_TASK_ID.fetch_add(1, Ordering::AcqRel);
    let initial_name = build_sanitized_track_filename(&track.artist_name, &track.name, "mp3");
    let snapshot = DownloadTaskSnapshot {
        task_id,
        track: track.clone(),
        quality: quality.clone(),
        target_dir: target_dir.to_string_lossy().to_string(),
        file_name: initial_name,
        status: DownloadTaskStatus::Queued,
        tag_note: None,
        created_at_unix: now_unix_secs(),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = DOWNLOAD_TASKS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.push(ManagedTaskEntry {
            snapshot: snapshot.clone(),
            cancel: Arc::clone(&cancel),
            spec: spec.clone(),
            tag_config: tag_config.clone(),
        });
        // Keep queue list bounded at 64 entries (evicting oldest non-active entries first)
        while guard.len() > 64 {
            if let Some(pos) = guard.iter().position(|e| !e.snapshot.status.is_active()) {
                guard.remove(pos);
            } else {
                break;
            }
        }
        bump_rev();
    }

    let notify = Arc::new(on_notify);
    notify();

    rt_handle.spawn(async move {
        let permit = match Arc::clone(&DOWNLOAD_SEMAPHORE).acquire_owned().await {
            Ok(p) => p,
            Err(_) => {
                update_task_status(
                    task_id,
                    DownloadTaskStatus::Failed {
                        error: "下载调度队列不可用".to_string(),
                    },
                    None,
                );
                notify();
                return;
            }
        };
        let _permit = permit;
        if cancel.load(Ordering::Acquire) {
            update_task_status(task_id, DownloadTaskStatus::Cancelled, None);
            notify();
            return;
        }

        update_task_status(
            task_id,
            DownloadTaskStatus::Downloading {
                received_bytes: 0,
                total_bytes: None,
            },
            None,
        );
        notify();

        let end = |error: String| {
            let status = if error == CANCELLED {
                DownloadTaskStatus::Cancelled
            } else {
                DownloadTaskStatus::Failed { error }
            };
            update_task_status(task_id, status, None);
            notify();
        };
        let stream = match unless_cancelled(&cancel, resolve_download_stream(&track, &spec))
            .await
            .and_then(|resolved| resolved)
        {
            Ok(s) => s,
            Err(e) => return end(e),
        };

        let mut last_notify = std::time::Instant::now() - std::time::Duration::from_secs(1);
        let notify_prog = Arc::clone(&notify);
        let part_res = download_stream_to_part(
            &stream,
            &track.artist_name,
            &track.name,
            &target_dir,
            &cancel,
            move |received, total| {
                let now = std::time::Instant::now();
                let is_done = total.is_some_and(|t| received >= t);
                if received == 0
                    || is_done
                    || now.duration_since(last_notify) >= std::time::Duration::from_millis(60)
                {
                    last_notify = now;
                    update_task_status(
                        task_id,
                        DownloadTaskStatus::Downloading {
                            received_bytes: received,
                            total_bytes: total,
                        },
                        None,
                    );
                    notify_prog();
                }
            },
        )
        .await;

        let staged = match part_res {
            Ok(staged) => staged,
            Err(e) => return end(e),
        };

        let mut tag_outcome = crate::audio_tags::TagWriteOutcome::default();
        let mut pending_sidecar_lrc: Option<String> = None;
        if let Some(ref cfg) = tag_config {
            if cfg.needs_any_work() {
                update_task_status(task_id, DownloadTaskStatus::Tagging, None);
                notify();
                match crate::audio_tags::enrich_staged_audio_file(&staged.part, &track, cfg, false)
                    .await
                {
                    Ok((outcome, sidecar_lrc)) => {
                        tag_outcome = outcome;
                        pending_sidecar_lrc = sidecar_lrc;
                    }
                    Err(err) => {
                        crate::logger::warn(
                            "DOWNLOAD",
                            &format!("post-download tag embed skipped for '{}': {err}", track.name),
                        );
                    }
                }
            }
        }

        if cancel.load(Ordering::Acquire) {
            return end(CANCELLED.to_string());
        }

        match staged.finish().await {
            Ok(final_path) => {
                if let Some(ref lrc_text) = pending_sidecar_lrc {
                    match crate::audio_tags::write_sidecar_lrc(&final_path, lrc_text) {
                        Ok(lrc_path) => tag_outcome.wrote_lrc_path = Some(lrc_path),
                        Err(err) => {
                            crate::logger::warn(
                                "DOWNLOAD",
                                &format!("sidecar .lrc export skipped for '{}': {err}", track.name),
                            );
                        }
                    }
                }
                let fname = final_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.to_string());
                let badge = crate::audio_tags::format_tag_outcome_badge(&tag_outcome);
                update_task_status_ex(
                    task_id,
                    DownloadTaskStatus::Completed {
                        path: final_path.to_string_lossy().to_string(),
                    },
                    fname,
                    Some(badge),
                );
            }
            Err(e) => return end(e),
        }
        notify();
    });

    snapshot
}

/// Retries a failed/cancelled download task by `task_id`; the new task takes its place in the list.
pub fn retry_download_task<N>(
    rt_handle: &tokio::runtime::Handle,
    task_id: u64,
    on_notify: N,
) -> Option<DownloadTaskSnapshot>
where
    N: Fn() + Send + Sync + 'static,
{
    let old = {
        let mut guard = DOWNLOAD_TASKS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pos = guard
            .iter()
            .position(|e| e.snapshot.task_id == task_id && !e.snapshot.status.is_active())?;
        guard.remove(pos)
    };
    Some(enqueue_download_task_with_tags(
        rt_handle,
        old.snapshot.track,
        PathBuf::from(old.snapshot.target_dir),
        old.snapshot.quality,
        old.spec,
        old.tag_config,
        on_notify,
    ))
}

/// Opens the configured track download directory in Windows Explorer (creates it if absent).
pub fn open_download_directory(configured: &str) -> Result<String, String> {
    let dir = resolve_download_dir(configured);
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(target_os = "windows")]
    {
        if !crate::paths::is_test_sandbox() {
            std::process::Command::new("explorer.exe")
                .arg(&dir)
                .spawn()
                .map_err(|e| format!("打开下载目录失败: {e}"))?;
        }
        Ok(dir.to_string_lossy().to_string())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("仅支持 Windows 平台".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Serves one scripted answer per connection: raw bytes, then either close or stay silent.
    async fn serve(answers: Vec<(Vec<u8>, bool)>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let mut requests = Vec::new();
            let mut silent = Vec::new();
            for (answer, stay_open) in answers {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                requests.push(String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase());
                let _ = sock.write_all(&answer).await;
                if stay_open {
                    silent.push(sock);
                } else {
                    let _ = sock.shutdown().await;
                }
            }
            if !silent.is_empty() {
                std::future::pending::<()>().await;
            }
            requests
        });
        (base, handle)
    }

    fn answer(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut out =
            format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n").into_bytes();
        out.extend_from_slice(body);
        out
    }

    fn flac_body(len: usize) -> Vec<u8> {
        let mut body = b"fLaC".to_vec();
        body.extend((4..len).map(|i| (i % 251) as u8));
        body
    }

    async fn download(url: String, dir: &Path) -> Result<PathBuf, String> {
        let stream = ResolvedAudioStream {
            url,
            file_ext: "mp3".to_string(),
            ..Default::default()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        download_stream_to_dir(&stream, "Artist", "Title", dir, cancel, |_, _| {}).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn broken_connection_is_continued_from_the_bytes_on_disk() {
        let sandbox = crate::paths::ScopedTestDataDir::temp_unique("dl_resume");
        let body = flac_body(90_000);
        let (base, server) = serve(vec![
            (answer("200 OK", "Content-Length: 90000\r\n", &body[..40_000]), false),
            (
                answer(
                    "206 Partial Content",
                    "Content-Length: 50000\r\nContent-Range: bytes 40000-89999/90000\r\n",
                    &body[40_000..],
                ),
                false,
            ),
        ])
        .await;
        let path = download(format!("{base}/a"), sandbox.root()).await.unwrap();
        assert_eq!(fs::read(&path).unwrap(), body);
        // Named after what it is, not after what the source announced.
        assert_eq!(path.file_name().unwrap(), "Artist - Title.flac");
        let requests = server.await.unwrap();
        assert!(!requests[0].contains("range:"));
        assert!(requests[1].contains("range: bytes=40000-"), "{}", requests[1]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn server_without_ranges_restarts_the_file_instead_of_appending() {
        let sandbox = crate::paths::ScopedTestDataDir::temp_unique("dl_restart");
        let body = flac_body(60_000);
        let whole = answer("200 OK", "Content-Length: 60000\r\n", &body);
        let (base, _server) = serve(vec![
            (answer("200 OK", "Content-Length: 60000\r\n", &body[..30_000]), false),
            (whole, false),
        ])
        .await;
        let path = download(format!("{base}/a"), sandbox.root()).await.unwrap();
        assert_eq!(fs::read(&path).unwrap(), body);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn error_page_is_not_saved_as_a_song() {
        let sandbox = crate::paths::ScopedTestDataDir::temp_unique("dl_html");
        let page = b"<html>link expired</html>";
        let headers = format!("Content-Type: text/html\r\nContent-Length: {}\r\n", page.len());
        let (base, _server) = serve(vec![(answer("200 OK", &headers, page), false)]).await;
        assert!(download(format!("{base}/a.mp3"), sandbox.root()).await.is_err());
        assert_eq!(fs::read_dir(sandbox.root()).unwrap().filter(|e| {
            e.as_ref().unwrap().file_name().to_string_lossy().starts_with("Artist")
        }).count(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_song_declared_as_a_page_is_saved_whole() {
        let sandbox = crate::paths::ScopedTestDataDir::temp_unique("dl_untyped");
        let body = flac_body(20_000);
        let headers = "Content-Type: text/html; charset=UTF-8\r\nContent-Length: 20000\r\n";
        let (base, _server) = serve(vec![(answer("200 OK", headers, &body), false)]).await;
        let path = download(format!("{base}/song.php"), sandbox.root()).await.unwrap();
        assert_eq!(fs::read(&path).unwrap(), body);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelling_does_not_wait_for_a_silent_server() {
        let sandbox = crate::paths::ScopedTestDataDir::temp_unique("dl_cancel");
        let body = flac_body(1000);
        let (base, server) = serve(vec![(
            answer("200 OK", "Content-Length: 90000\r\n", &body),
            true,
        )])
        .await;
        let stream = ResolvedAudioStream {
            url: format!("{base}/a"),
            ..Default::default()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let raise = Arc::clone(&cancel);
        let res = tokio::time::timeout(
            STALL_TIMEOUT / 2,
            download_stream_to_dir(&stream, "Artist", "Title", sandbox.root(), cancel, |n, _| {
                if n > 0 {
                    raise.store(true, Ordering::Release);
                }
            }),
        )
        .await
        .expect("cancel is noticed while no data arrives");
        assert_eq!(res.unwrap_err(), CANCELLED);
        assert!(!sandbox.root().join("Artist - Title.flac.part").exists());
        server.abort();
    }

    #[test]
    fn staging_names_are_claimed_once_and_reused_after_a_crash() {
        let sandbox = crate::paths::ScopedTestDataDir::temp_unique("dl_claim");
        let dir = sandbox.root();
        fs::write(dir.join("A - B.mp3.part"), b"left behind by a crash").unwrap();
        let (first, file) = StagedFile::create(dir, "A", "B", "mp3").unwrap();
        assert_eq!(first.final_path, dir.join("A - B.mp3"));
        assert_eq!(file.metadata().unwrap().len(), 0);
        let (second, _file2) = StagedFile::create(dir, "A", "B", "mp3").unwrap();
        assert_eq!(second.final_path, dir.join("A - B (1).mp3"));
        drop((file, first));
        assert!(!dir.join("A - B.mp3.part").exists());
    }

    #[test]
    fn container_is_read_from_the_first_bytes() {
        assert_eq!(sniff_audio_ext(b"fLaC\0\0\0\x22"), Some("flac"));
        assert_eq!(sniff_audio_ext(b"\0\0\0\x20ftypM4A "), Some("m4a"));
        assert_eq!(sniff_audio_ext(b"RIFF\0\0\0\0WAVE"), Some("wav"));
        let id3 = |body: &[u8]| [b"ID3\x04\0\0\0\0\0\x02xx".as_slice(), body].concat();
        assert_eq!(sniff_audio_ext(&id3(b"fLaC")), Some("flac"));
        assert_eq!(sniff_audio_ext(&id3(&[0xff, 0xfb, 0x90, 0x64])), Some("mp3"));
        // ADTS AAC shares the sync word but has layer 0.
        assert_eq!(sniff_audio_ext(&id3(&[0xff, 0xf1, 0x50, 0x80])), None);
        assert_eq!(sniff_audio_ext(&[0xff, 0xfb]), None);
        assert_eq!(parse_content_range("bytes 5-9/10"), Some((5, Some(10))));
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((5, None)));
        assert_eq!(parse_content_range("bytes */10"), None);
    }

    #[test]
    fn long_names_stay_within_the_file_system_limit() {
        let long = "𠮷".repeat(200);
        let name = build_sanitized_track_filename(&long, &long, "flac");
        assert!(name.encode_utf16().count() + ".part.amtag.tmp".len() + 6 < 255);
    }
}
