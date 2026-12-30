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
    quit: bool,
    worker_attached: bool,
    worker_gone: bool,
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
                decode(reader, &worker);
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
            if !g.started || g.ended {
                g.started = true;
                g.ended = false;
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

fn decode(mut reader: impl PcmReader, shared: &Shared) {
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
    let mut g = shared.lock();
    loop {
        if g.quit {
            return;
        }
        if let Some(target_sec) = g.seek.take() {
            drop(g);
            let done = reader.seek(target_sec);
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
        let chunk = reader.read(&mut pcm);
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
