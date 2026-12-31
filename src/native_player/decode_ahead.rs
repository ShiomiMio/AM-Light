//! Decodes ahead on a thread of its own for the shared-mode output, so that a disk or network
//! that stops for a moment never holds up the thread that feeds the sound card.

use super::AudioThreadPriorityGuard;
use crate::ogg_decoder::{OggAudioReader, OggReadChunk};
use crate::wav_decoder::WavAudioReader;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

/// How much is kept decoded, on top of what the output thread holds itself.
const AHEAD: Duration = Duration::from_millis(2500);
/// Decoding goes on once less than this is left.
const REFILL_BELOW: Duration = Duration::from_millis(1800);
/// How often a wait for audio looks whether it is still wanted.
const INTERRUPT_POLL: Duration = Duration::from_millis(20);
const SPARE_BUFFERS: usize = 4;
/// Pause between two attempts to open a source again; doubles up to the maximum.
const REOPEN_PAUSE: Duration = Duration::from_millis(250);
const REOPEN_PAUSE_MAX: Duration = Duration::from_secs(2);
/// How far before the break a reopened source starts: lossy codecs need a few packets until their
/// output is that of the uninterrupted song again.
const REJOIN_LEAD_SEC: f64 = 0.25;

/// A decoder of interleaved `f32` samples.
pub(super) trait PcmReader: Send {
    /// What the thread that reads and seeks needs, for as long as the result is kept.
    fn attach_thread(&self) -> Option<Box<dyn std::any::Any>> {
        None
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Result<OggReadChunk, String>;
    fn seek(&mut self, target_sec: f64) -> Result<(), String>;
    /// Speaker of each decoded channel; may change with the format.
    fn ch_positions(&self) -> &[u32];
}

impl PcmReader for OggAudioReader {
    fn read(&mut self, out: &mut Vec<f32>) -> Result<OggReadChunk, String> {
        self.read_interleaved_f32(out)
    }
    fn seek(&mut self, target_sec: f64) -> Result<(), String> {
        self.seek_to(target_sec)
    }
    fn ch_positions(&self) -> &[u32] {
        &self.src_ch_positions
    }
}

impl PcmReader for WavAudioReader {
    fn read(&mut self, out: &mut Vec<f32>) -> Result<OggReadChunk, String> {
        self.read_interleaved_f32(out)
    }
    fn seek(&mut self, target_sec: f64) -> Result<(), String> {
        self.seek_to(target_sec)
    }
    fn ch_positions(&self) -> &[u32] {
        &self.src_ch_positions
    }
}

/// Opens the source of a reader once more, from its beginning.
type Reopen<R> = Box<dyn FnMut() -> Option<R> + Send>;

/// Where the sample after the last one that was read belongs.
#[derive(Clone, Copy)]
struct Joint {
    sec: f64,
    src_sr: u32,
    src_ch: usize,
}

impl Joint {
    /// The joint after `chunk`, which followed `before`. `None` when its position can't be relied on.
    fn after(before: Option<Joint>, chunk: &OggReadChunk) -> Option<Joint> {
        let OggReadChunk::Data { frames, src_sr, src_ch, sample_start_sec } = *chunk else {
            return None;
        };
        let rate = f64::from(src_sr);
        let follows =
            before.is_none_or(|j| ((sample_start_sec - j.sec) * rate).abs() < 0.5);
        follows.then_some(Joint { sec: sample_start_sec + frames as f64 / rate, src_sr, src_ch })
    }

    /// The first part of a reopened `reader` that goes on exactly here.
    fn resume(self, reader: &mut impl PcmReader, out: &mut Vec<f32>) -> Option<OggReadChunk> {
        reader.seek((self.sec - REJOIN_LEAD_SEC).max(0.0)).ok()?;
        let rate = f64::from(self.src_sr);
        let mut before: Option<Joint> = None;
        loop {
            let chunk = reader.read(out).ok()?;
            if matches!(chunk, OggReadChunk::EndOfStream) {
                // The source failed after the last sample of the song.
                let ends_here = before.is_some_and(|b| ((b.sec - self.sec) * rate).abs() < 0.5);
                return ends_here.then_some(chunk);
            }
            let next = Joint::after(before, &chunk)?;
            if (next.src_sr, next.src_ch) != (self.src_sr, self.src_ch) {
                return None;
            }
            let OggReadChunk::Data { frames, src_sr, src_ch, sample_start_sec } = chunk else {
                return None;
            };
            let skip = ((self.sec - sample_start_sec) * rate).round();
            if skip < 0.0 {
                return None;
            }
            let skip = skip as usize;
            if skip < frames {
                out.drain(..skip * src_ch);
                return Some(OggReadChunk::Data {
                    frames: frames - skip,
                    src_sr,
                    src_ch,
                    sample_start_sec: sample_start_sec + skip as f64 / rate,
                });
            }
            before = Some(next);
        }
    }
}

struct Entry {
    chunk: Result<OggReadChunk, String>,
    pcm: Vec<f32>,
    length: Duration,
    /// Set when they differ from those of the entry before.
    ch_positions: Option<Vec<u32>>,
}

#[derive(Default)]
struct State {
    ready: VecDeque<Entry>,
    length: Duration,
    spare: Vec<Vec<f32>>,
    seek: Option<f64>,
    seek_done: Option<Result<(), String>>,
    /// Nothing is read before the first request: a song may start somewhere in the middle.
    started: bool,
    /// The last entry is the end of the song or an error.
    ended: bool,
    /// The output has used up everything and waits.
    starved: bool,
    quit: bool,
    worker_attached: bool,
    worker_gone: bool,
}

impl State {
    /// Whether an attempt to get a failed source going again has to end.
    fn needs_answer(&self) -> bool {
        self.quit || self.seek.is_some() || self.starved
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait<'a>(&self, g: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed.wait(g).unwrap_or_else(|e| e.into_inner())
    }
}

pub(super) struct DecodeAhead {
    shared: Arc<Shared>,
    ch_positions: Vec<u32>,
}

impl DecodeAhead {
    pub(super) fn new(reader: impl PcmReader + 'static) -> Result<Self, String> {
        Self::start(reader, None)
    }

    /// Like [`Self::new`]. When the source fails, it is opened again while what is decoded already
    /// plays; the error is only reported when that runs out first. The reader must seek and report
    /// positions exactly.
    pub(super) fn with_reopen<R: PcmReader + 'static>(
        reader: R,
        reopen: impl FnMut() -> Option<R> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start(reader, Some(Box::new(reopen)))
    }

    fn start<R: PcmReader + 'static>(
        reader: R,
        reopen: Option<Reopen<R>>,
    ) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        let ch_positions = reader.ch_positions().to_vec();
        let worker = Arc::clone(&shared);
        thread::Builder::new()
            .name("am-decode-ahead".to_string())
            .spawn(move || {
                // Other programs that keep every core busy must not hold up the music.
                let _priority = unsafe { AudioThreadPriorityGuard::boost() };
                let _attached = reader.attach_thread();
                worker.lock().worker_attached = true;
                worker.changed.notify_all();
                decode(reader, reopen, &worker);
            })
            .map_err(|e| format!("无法启动解码线程: {e}"))?;
        // Until then the caller's thread is all that keeps the reader's environment alive.
        let mut g = shared.lock();
        while !g.worker_attached {
            g = shared.wait(g);
        }
        drop(g);
        Ok(Self { shared, ch_positions })
    }

    pub(super) fn ch_positions(&self) -> &[u32] {
        &self.ch_positions
    }

    /// Whether [`Self::read`] has something to return without waiting.
    pub(super) fn is_ready(&self) -> bool {
        !self.shared.lock().ready.is_empty()
    }

    /// The next decoded part. Waits for it while `wanted`; `None` when it no longer is.
    pub(super) fn read(
        &mut self,
        out: &mut Vec<f32>,
        wanted: impl Fn() -> bool,
    ) -> Option<Result<OggReadChunk, String>> {
        let mut g = self.shared.lock();
        loop {
            if let Some(entry) = g.ready.pop_front() {
                g.length = g.length.saturating_sub(entry.length);
                let used = std::mem::replace(out, entry.pcm);
                if g.spare.len() < SPARE_BUFFERS {
                    g.spare.push(used);
                }
                let refill = g.length < REFILL_BELOW;
                drop(g);
                if refill {
                    self.shared.changed.notify_all();
                }
                if let Some(positions) = entry.ch_positions {
                    self.ch_positions = positions;
                }
                return Some(entry.chunk);
            }
            if g.worker_gone {
                return Some(Err("音频解码线程已退出".to_string()));
            }
            if !g.started || g.ended || !g.starved {
                g.started = true;
                g.ended = false;
                g.starved = true;
                self.shared.changed.notify_all();
            }
            if !wanted() {
                return None;
            }
            g = self
                .shared
                .changed
                .wait_timeout(g, INTERRUPT_POLL)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// What was decoded before is only dropped when the seek succeeds.
    pub(super) fn seek_to(&mut self, target_sec: f64) -> Result<(), String> {
        let mut g = self.shared.lock();
        g.seek_done = None;
        g.seek = Some(target_sec);
        self.shared.changed.notify_all();
        loop {
            if let Some(done) = g.seek_done.take() {
                return done;
            }
            if g.worker_gone {
                return Err("音频解码线程已退出".to_string());
            }
            g = self.shared.wait(g);
        }
    }
}

impl Drop for DecodeAhead {
    /// A read that still waits for the network finishes on its own.
    fn drop(&mut self) {
        self.shared.lock().quit = true;
        self.shared.changed.notify_all();
    }
}

/// Opens the source again until it goes on at `joint`; `None` once the output needs an answer.
fn recover<R: PcmReader>(
    reopen: &mut Reopen<R>,
    joint: Joint,
    pcm: &mut Vec<f32>,
    shared: &Shared,
) -> Option<(R, OggReadChunk)> {
    let mut pause = REOPEN_PAUSE;
    while !shared.lock().needs_answer() {
        if let Some(mut reader) = reopen() {
            if let Some(chunk) = joint.resume(&mut reader, pcm) {
                return Some((reader, chunk));
            }
        }
        let g = shared.lock();
        drop(
            shared
                .changed
                .wait_timeout_while(g, pause, |g| !g.needs_answer())
                .unwrap_or_else(|e| e.into_inner()),
        );
        pause = (pause * 2).min(REOPEN_PAUSE_MAX);
    }
    None
}

fn decode<R: PcmReader>(mut reader: R, mut reopen: Option<Reopen<R>>, shared: &Shared) {
    /// Also when a damaged file makes the decoder panic: nobody must wait for it then.
    struct Gone<'a>(&'a Shared);
    impl Drop for Gone<'_> {
        fn drop(&mut self) {
            self.0.lock().worker_gone = true;
            self.0.changed.notify_all();
        }
    }
    let _gone = Gone(shared);
    let mut ch_positions = reader.ch_positions().to_vec();
    let mut filling = true;
    let mut joint: Option<Joint> = None;
    let mut joint_lost = false;
    let mut g = shared.lock();
    loop {
        if g.quit {
            return;
        }
        if let Some(target_sec) = g.seek.take() {
            drop(g);
            let done = reader.seek(target_sec);
            (joint, joint_lost) = (None, false);
            g = shared.lock();
            if done.is_ok() {
                g.ready.clear();
                g.length = Duration::ZERO;
                g.ended = false;
                g.started = true;
                filling = true;
            }
            g.seek_done = Some(done);
            shared.changed.notify_all();
            continue;
        }
        if g.length < REFILL_BELOW {
            filling = true;
        } else if g.length >= AHEAD {
            filling = false;
        }
        if !filling || !g.started || g.ended {
            g = shared.wait(g);
            continue;
        }
        let mut pcm = g.spare.pop().unwrap_or_default();
        drop(g);
        let mut chunk = reader.read(&mut pcm);
        if let (Err(e), Some(at), Some(reopen)) = (&chunk, joint, reopen.as_mut()) {
            let sec = at.sec;
            if !shared.lock().needs_answer() {
                crate::logger::warn(
                    "native_player",
                    &format!("{e} at {sec:.2}s; reopening the source while the music goes on"),
                );
            }
            if let Some((again, first)) = recover(reopen, at, &mut pcm, shared) {
                crate::logger::info("native_player", &format!("source is back at {sec:.2}s"));
                reader = again;
                chunk = Ok(first);
            }
        }
        if let Ok(read) = &chunk {
            let next = if joint_lost { None } else { Joint::after(joint, read) };
            joint_lost |= next.is_none();
            joint = next;
        }
        let length = match &chunk {
            Ok(OggReadChunk::Data { frames, src_sr, .. }) => {
                Duration::from_secs_f64(*frames as f64 / f64::from((*src_sr).max(1)))
            }
            _ => Duration::ZERO,
        };
        let positions = (reader.ch_positions() != ch_positions).then(|| {
            ch_positions = reader.ch_positions().to_vec();
            ch_positions.clone()
        });
        g = shared.lock();
        g.length += length;
        g.starved = false;
        g.ended = matches!(chunk, Err(_) | Ok(OggReadChunk::EndOfStream));
        g.ready.push_back(Entry { chunk, pcm, length, ch_positions: positions });
        shared.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const RATE: u32 = 1000;

    /// Counts up from the position sought to, 100 frames at a time. Takes a permit for each read
    /// when there is a `gate`.
    struct Counter {
        at: usize,
        end: usize,
        gate: Option<mpsc::Receiver<()>>,
        fail_seek: bool,
    }

    impl PcmReader for Counter {
        fn read(&mut self, out: &mut Vec<f32>) -> Result<OggReadChunk, String> {
            if let Some(gate) = &self.gate {
                gate.recv().map_err(|e| e.to_string())?;
            }
            out.clear();
            if self.at >= self.end {
                return Ok(OggReadChunk::EndOfStream);
            }
            let frames = (self.end - self.at).min(100);
            out.extend((self.at..self.at + frames).map(|n| n as f32));
            let sample_start_sec = self.at as f64 / f64::from(RATE);
            self.at += frames;
            Ok(OggReadChunk::Data { frames, src_sr: RATE, src_ch: 1, sample_start_sec })
        }
        fn seek(&mut self, target_sec: f64) -> Result<(), String> {
            if self.fail_seek {
                return Err("no".to_string());
            }
            self.at = (target_sec * f64::from(RATE)) as usize;
            Ok(())
        }
        fn ch_positions(&self) -> &[u32] {
            &[4]
        }
    }

    fn counter(end: usize) -> Counter {
        Counter { at: 0, end, gate: None, fail_seek: false }
    }

    /// Everything up to the end of the song.
    fn rest(ahead: &mut DecodeAhead) -> Vec<f32> {
        let (mut all, mut buf) = (Vec::new(), Vec::new());
        loop {
            match ahead.read(&mut buf, || true).unwrap().unwrap() {
                OggReadChunk::Data { frames, .. } => all.extend_from_slice(&buf[..frames]),
                _ => return all,
            }
        }
    }

    fn numbers(range: std::ops::Range<usize>) -> Vec<f32> {
        range.map(|n| n as f32).collect()
    }

    #[test]
    fn everything_arrives_in_order_and_seeks_are_exact() {
        let mut ahead = DecodeAhead::new(counter(12_345)).unwrap();
        assert_eq!(ahead.ch_positions(), [4]);
        assert!(rest(&mut ahead) == numbers(0..12_345));
        // The end is reported again, and a seek goes back from it.
        assert!(rest(&mut ahead).is_empty());
        ahead.seek_to(11.0).unwrap();
        assert!(rest(&mut ahead) == numbers(11_000..12_345));
        ahead.seek_to(0.0).unwrap();
        let mut buf = Vec::new();
        assert!(ahead.read(&mut buf, || true).unwrap().is_ok());
        ahead.seek_to(12.3).unwrap();
        assert!(rest(&mut ahead) == numbers(12_300..12_345));
    }

    #[test]
    fn a_seek_that_fails_loses_nothing() {
        let mut ahead = DecodeAhead::new(Counter { fail_seek: true, ..counter(5_000) }).unwrap();
        let mut buf = Vec::new();
        assert!(ahead.read(&mut buf, || true).unwrap().is_ok());
        assert!(ahead.seek_to(3.0).is_err());
        assert!(rest(&mut ahead) == numbers(100..5_000));
    }

    #[test]
    fn decodes_ahead_only_so_far_and_waits_only_while_wanted() {
        let (permit, gate) = mpsc::channel();
        let mut ahead = DecodeAhead::new(Counter { gate: Some(gate), ..counter(100_000) }).unwrap();
        let mut buf = Vec::new();
        assert!(!ahead.is_ready());
        // Nothing can be read yet.
        assert!(ahead.read(&mut buf, || false).is_none());
        for _ in 0..1_000 {
            permit.send(()).unwrap();
        }
        let shared = Arc::clone(&ahead.shared);
        let mut g = shared.lock();
        while g.length < AHEAD {
            g = shared.wait(g);
        }
        drop(g);
        assert!(ahead.is_ready());
        for _ in 0..5 {
            assert!(ahead.read(&mut buf, || false).is_some_and(|r| r.is_ok()));
        }
        // Not below the mark yet: the decoder rests.
        assert_eq!(shared.lock().length, AHEAD - Duration::from_millis(500));
        for _ in 0..3 {
            assert!(ahead.read(&mut buf, || false).is_some_and(|r| r.is_ok()));
        }
        let mut g = shared.lock();
        while g.length < AHEAD {
            g = shared.wait(g);
        }
    }

    /// Fails for good once it gets to `breaks_at`; starts up to 70 frames before where it is sent.
    struct Fragile {
        song: Counter,
        breaks_at: usize,
    }

    impl PcmReader for Fragile {
        fn read(&mut self, out: &mut Vec<f32>) -> Result<OggReadChunk, String> {
            if self.song.at >= self.breaks_at {
                return Err("gone".to_string());
            }
            self.song.read(out)
        }
        fn seek(&mut self, target_sec: f64) -> Result<(), String> {
            self.song.seek(target_sec)?;
            self.song.at -= self.song.at % 71;
            Ok(())
        }
        fn ch_positions(&self) -> &[u32] {
            &[4]
        }
    }

    fn fragile(breaks_at: usize) -> Fragile {
        Fragile { song: counter(20_000), breaks_at }
    }

    /// Everything up to the end, for an output that never runs dry: it only takes what is ready.
    fn all_that_is_ready(ahead: &mut DecodeAhead) -> Vec<f32> {
        let (mut all, mut buf) = (Vec::new(), Vec::new());
        while let OggReadChunk::Data { frames, src_ch, src_sr, sample_start_sec } =
            ahead.read(&mut buf, || true).unwrap().unwrap()
        {
            let at = (sample_start_sec * f64::from(src_sr)).round() as usize * src_ch;
            assert_eq!((at, buf.len()), (all.len(), frames * src_ch));
            all.extend_from_slice(&buf);
            while !ahead.is_ready() {
                thread::sleep(Duration::from_millis(1));
            }
        }
        all
    }

    #[test]
    fn a_source_that_fails_again_and_again_is_not_heard() {
        let mut opened = 0;
        let ahead = DecodeAhead::with_reopen(fragile(3_000), move || {
            opened += 1;
            // Every other attempt finds nothing or gets nowhere.
            match opened % 4 {
                1 => None,
                2 => Some(fragile(0)),
                _ => Some(fragile(3_000 + opened * 1_000)),
            }
        });
        assert!(all_that_is_ready(&mut ahead.unwrap()) == numbers(0..20_000));
    }

    #[test]
    fn an_output_that_runs_dry_gets_the_error_once_and_at_the_right_place() {
        let (tried, tries) = mpsc::channel();
        let mut ahead = DecodeAhead::with_reopen(fragile(1_000), move || {
            tried.send(()).unwrap();
            None
        })
        .unwrap();
        let (mut all, mut buf) = (Vec::new(), Vec::new());
        assert!(ahead.read(&mut buf, || true).unwrap().is_ok());
        all.extend_from_slice(&buf);
        tries.recv().unwrap();
        let error = loop {
            match ahead.read(&mut buf, || true).unwrap() {
                Ok(_) => all.extend_from_slice(&buf),
                Err(e) => break e,
            }
        };
        assert_eq!(error, "gone");
        assert!(all == numbers(0..1_000));
        // The reader goes on from a seek as before.
        ahead.seek_to(0.0).unwrap();
        assert!(ahead.read(&mut buf, || true).unwrap().is_ok());
    }

    #[test]
    fn a_seek_or_the_end_of_the_song_does_not_wait_for_a_source_to_come_back() {
        let (tried, tries) = mpsc::channel();
        let mut ahead = DecodeAhead::with_reopen(fragile(1_000), move || {
            tried.send(()).unwrap();
            None
        })
        .unwrap();
        let mut buf = Vec::new();
        assert!(ahead.read(&mut buf, || true).unwrap().is_ok());
        // Up to the pause of two seconds.
        for _ in 0..4 {
            tries.recv().unwrap();
        }
        let asked = std::time::Instant::now();
        ahead.seek_to(0.5).unwrap();
        assert!(asked.elapsed() < Duration::from_secs(1));
        assert!(ahead.read(&mut buf, || true).unwrap().is_ok());
        assert_eq!(buf[0], 497.0);
        while tries.recv_timeout(Duration::from_millis(1)).is_err() {}
        drop(ahead);
        // The thread and its sender are gone.
        while tries.recv().is_ok() {}
    }

    #[test]
    fn real_songs_join_to_the_sample() {
        use crate::backends::AudioClip;
        use crate::ogg_decoder::tests::synthesize_seektableless_flac;
        use std::io::{Cursor, Error, Read, Result as IoResult, Seek, SeekFrom};
        use symphonia::core::{formats::probe::Hint, io::MediaSource};

        /// A share that is gone after `left` more bytes.
        struct Share {
            data: Cursor<Vec<u8>>,
            left: usize,
        }
        impl Read for Share {
            fn read(&mut self, out: &mut [u8]) -> IoResult<usize> {
                let n = out.len().min(4096).min(self.left);
                if n == 0 && !out.is_empty() {
                    return Err(Error::other("the network name is no longer available"));
                }
                self.left -= n;
                self.data.read(&mut out[..n])
            }
        }
        impl Seek for Share {
            fn seek(&mut self, to: SeekFrom) -> IoResult<u64> {
                self.data.seek(to)
            }
        }
        impl MediaSource for Share {
            fn is_seekable(&self) -> bool {
                true
            }
            fn byte_len(&self) -> Option<u64> {
                Some(self.data.get_ref().len() as u64)
            }
        }

        fn check<R: PcmReader + 'static>(mut open: impl FnMut(usize) -> Option<R> + Send + 'static, step: usize) {
            let mut whole = DecodeAhead::new(open(usize::MAX).unwrap()).unwrap();
            let whole = all_that_is_ready(&mut whole);
            let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = Arc::clone(&opened);
            let mut ahead = DecodeAhead::with_reopen(open(step).unwrap(), move || {
                let n = count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 2;
                open(n * step)
            })
            .unwrap();
            let all = all_that_is_ready(&mut ahead);
            assert!(opened.load(std::sync::atomic::Ordering::Relaxed) > 0);
            assert_eq!(all.len(), whole.len());
            assert!(all == whole);
        }

        let share = |data: &Vec<u8>, left| Share { data: Cursor::new(data.clone()), left };
        let clip = AudioClip { start_sec: 40.0 / 75.0, end_sec: Some(2.0 + 7.0 / 75.0), file_dur_sec: 3.0 };
        for clip in [None, Some(clip)] {
            let wav = crate::local_media::numbered_test_wav();
            let len = Some(wav.len() as u64);
            check(
                move |left| {
                    let wav = WavAudioReader::from_reader(Box::new(share(&wav, left)), len).ok()?;
                    match clip {
                        Some(clip) => wav.with_clip(clip).ok(),
                        None => Some(wav),
                    }
                },
                60_000,
            );
            let flac = synthesize_seektableless_flac(2_500, false);
            check(
                move |left| {
                    let source = Box::new(share(&flac, left));
                    let ogg = OggAudioReader::from_media_source(source, &Hint::new(), None).ok()?;
                    match clip {
                        Some(clip) => ogg.with_clip(AudioClip { end_sec: Some(200.0), ..clip }).ok(),
                        None => Some(ogg),
                    }
                },
                12_000,
            );
        }
    }

    #[test]
    fn a_source_that_would_leave_a_gap_or_changed_its_format_is_not_joined() {
        /// Starts 500 frames after where it is sent, or has another rate.
        struct Other(Counter, u32);
        impl PcmReader for Other {
            fn read(&mut self, out: &mut Vec<f32>) -> Result<OggReadChunk, String> {
                let chunk = self.0.read(out)?;
                Ok(match chunk {
                    OggReadChunk::Data { frames, src_ch, sample_start_sec, .. } => {
                        OggReadChunk::Data { frames, src_sr: self.1, src_ch, sample_start_sec }
                    }
                    end => end,
                })
            }
            fn seek(&mut self, target_sec: f64) -> Result<(), String> {
                self.0.seek(target_sec + if self.1 == RATE { 0.5 } else { 0.0 })
            }
            fn ch_positions(&self) -> &[u32] {
                &[4]
            }
        }
        let joint = Joint { sec: 1.0, src_sr: RATE, src_ch: 1 };
        let mut buf = Vec::new();
        assert!(joint.resume(&mut Other(counter(5_000), RATE), &mut buf).is_none());
        assert!(joint.resume(&mut Other(counter(5_000), 2 * RATE), &mut buf).is_none());
        assert!(joint.resume(&mut counter(900), &mut buf).is_none());
        assert!(matches!(
            joint.resume(&mut counter(1_000), &mut buf),
            Some(OggReadChunk::EndOfStream)
        ));
        assert!(joint.resume(&mut counter(5_000), &mut buf).is_some());
        assert_eq!(buf[0], 1_000.0);
    }

    #[test]
    fn a_decoder_that_panics_ends_the_wait() {
        struct Broken;
        impl PcmReader for Broken {
            fn read(&mut self, _: &mut Vec<f32>) -> Result<OggReadChunk, String> {
                std::panic::resume_unwind(Box::new("damaged"))
            }
            fn seek(&mut self, _: f64) -> Result<(), String> {
                Ok(())
            }
            fn ch_positions(&self) -> &[u32] {
                &[]
            }
        }
        let mut ahead = DecodeAhead::new(Broken).unwrap();
        assert!(ahead.read(&mut Vec::new(), || true).unwrap().is_err());
        assert!(ahead.seek_to(1.0).is_err());
    }
}
