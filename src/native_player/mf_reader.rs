//! Media Foundation as a [`PcmReader`]: MP3, AAC, ALAC, WMA and whatever else Windows decodes.

use super::decode_ahead::PcmReader;
use super::encoder_gaps::{self, EncoderGaps};
use super::*;
use crate::ogg_decoder::OggReadChunk;
use windows::Win32::Media::MediaFoundation::IMFMediaBuffer;

const MAX_CONSECUTIVE_EMPTY_READS: usize = 32;
const MAX_CONSECUTIVE_STREAM_TICKS: usize = 256;
const STREAM: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

pub(super) struct MfPcmReader {
    reader: IMFSourceReader,
    /// Read together with a change of format, which is reported first.
    held: Option<(IMFMediaBuffer, f64)>,
    src_sr: u32,
    src_ch: usize,
    ch_positions: Vec<u32>,
    source_url_or_path: String,
    stream: ResolvedAudioStream,
    cut: CutState,
}

/// Takes the encoder's silence off.
struct CutState {
    gaps: Option<EncoderGaps>,
    /// Decoded frame that comes next, from the start of the file; unknown after a seek.
    next_frame: Option<u64>,
    /// Off when `next_frame` is too vague to tell the last notes from the silence behind them.
    end_known: bool,
    /// What was taken off before the song, until its first notes show that it was silence.
    before_start: Vec<f32>,
    /// What came behind the end of the song so far.
    behind_end: Vec<f32>,
    src_ch: usize,
}

const SILENCE: f32 = 0.05;

// SAFETY: the reader is created in the multithreaded apartment, whose objects may be called from
// all of its threads, and `attach_thread` puts the decoder's thread into it.
unsafe impl Send for MfPcmReader {}

/// COM and Media Foundation for one thread.
struct MfThread {
    com: bool,
    mf: bool,
}

impl Drop for MfThread {
    fn drop(&mut self) {
        unsafe {
            if self.mf {
                let _ = MFShutdown();
            }
            if self.com {
                CoUninitialize();
            }
        }
    }
}

impl CutState {
    fn new(gaps: Option<EncoderGaps>, src_ch: usize) -> Self {
        Self {
            gaps,
            next_frame: Some(0),
            end_known: true,
            before_start: Vec::new(),
            behind_end: Vec::new(),
            src_ch,
        }
    }

    /// After a seek to `target_sec` of the song.
    fn moved(&mut self, target_sec: f64) {
        let from_start = target_sec <= 0.0;
        self.next_frame = from_start.then_some(0);
        self.end_known = from_start || self.gaps.is_some_and(|g| g.exact_seeks);
        self.before_start.clear();
        self.behind_end.clear();
    }

    /// Takes the encoder's silence off `out`, whose first frame belongs at `start_sec` of the
    /// file. Returns where what is left belongs in the song, `None` when nothing is.
    fn cut_gaps(&mut self, start_sec: f64, out: &mut Vec<f32>) -> Option<f64> {
        let Some(gaps) = self.gaps else {
            return Some(start_sec);
        };
        let ch = self.src_ch;
        let start = match self.next_frame {
            Some(n) => n,
            None if start_sec >= 0.0 => (start_sec * f64::from(gaps.rate)).round() as u64,
            None => {
                self.gaps = None;
                return Some(start_sec);
            }
        };
        let frames = (out.len() / ch) as u64;
        self.next_frame = Some(start + frames);
        let song_end = if self.end_known { gaps.lead + gaps.valid } else { u64::MAX };
        let end = song_end.saturating_sub(start).min(frames) as usize;
        let lead = gaps.lead.saturating_sub(start).min(end as u64) as usize;
        self.behind_end.extend_from_slice(&out[end * ch..]);
        out.truncate(end * ch);
        let mut at = start + lead as u64;
        if self.behind_end.len() / ch > gaps.rate as usize / 4 {
            // Joined or edited without a new header: the song goes on.
            self.gaps = None;
            at = at.min(song_end);
            out.append(&mut self.behind_end);
        }
        self.before_start.extend(out.drain(..lead * ch));
        if out.is_empty() {
            return None;
        }
        let mut before = std::mem::take(&mut self.before_start);
        if !Self::is_silence(&before, out, gaps.lead as usize * ch) {
            // Not what the file says: play it as it is.
            self.gaps = None;
            let at = at.saturating_sub((before.len() / ch) as u64);
            before.append(out);
            *out = before;
            return Some(at as f64 / f64::from(gaps.rate));
        }
        Some(at.saturating_sub(gaps.lead) as f64 / f64::from(gaps.rate))
    }

    /// Whether `before` is silence of the encoder's, `lead` samples in full, and not the start of
    /// `song`. A loud start is heard before it, faintly but for the very end.
    fn is_silence(before: &[f32], song: &[f32], lead: usize) -> bool {
        let peak = |part: &[f32]| part.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        let loudest = peak(&before[..before.len().saturating_sub(lead / 8)]);
        loudest < SILENCE || loudest < peak(song) / 2.0
    }
}

impl MfPcmReader {
    pub(super) fn new(
        reader: IMFSourceReader,
        (src_sr, src_ch): (u32, usize),
        ch_positions: Vec<u32>,
        file_dur_sec: f64,
        source_url_or_path: &str,
        stream: &ResolvedAudioStream,
    ) -> Self {
        let gaps = find_gaps(source_url_or_path).filter(|g| {
            let expected = (g.lead + g.valid) as f64 / f64::from(g.rate);
            g.rate == src_sr && (file_dur_sec - expected).abs() < 0.5
        });
        Self {
            cut: CutState::new(gaps, src_ch),
            reader,
            held: None,
            src_sr,
            src_ch,
            ch_positions,
            source_url_or_path: source_url_or_path.to_string(),
            stream: stream.clone(),
        }
    }

    /// Length of the song itself, where its file says how much silence is around it.
    pub(super) fn duration_without_gaps(&self) -> Option<f64> {
        self.cut.gaps.map(|g| g.valid as f64 / f64::from(g.rate))
    }

    fn lead_sec(&self) -> f64 {
        self.cut.gaps.map_or(0.0, |g| g.lead as f64 / f64::from(g.rate))
    }

    fn read_error(&self, hr: u32, detail: &str) -> String {
        format_mf_decode_error(
            &self.source_url_or_path,
            &self.stream,
            hr,
            "音频流读取中断",
            detail,
        )
    }

    /// The new sample rate and channel count, when they are others than before.
    unsafe fn changed_format(&mut self) -> Option<(u32, usize)> {
        let mut out_type = self.reader.GetCurrentMediaType(STREAM).ok()?;
        if out_type.GetGUID(&MF_MT_SUBTYPE).ok() != Some(MFAudioFormat_Float) {
            if let Ok(float) = MFCreateMediaType() {
                let _ = float.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
                let _ = float.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float);
                if self.reader.SetCurrentMediaType(STREAM, None, &float).is_ok() {
                    out_type = self.reader.GetCurrentMediaType(STREAM).ok()?;
                }
            }
        }
        let ch = out_type
            .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
            .unwrap_or(self.src_ch as u32)
            .max(1) as usize;
        let sr = out_type
            .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
            .unwrap_or(self.src_sr)
            .max(8000);
        if (sr, ch) == (self.src_sr, self.src_ch) {
            return None;
        }
        if sr != self.src_sr {
            self.cut.gaps = None;
        }
        self.cut.src_ch = ch;
        self.cut.before_start.clear();
        self.cut.behind_end.clear();
        (self.src_sr, self.src_ch) = (sr, ch);
        self.ch_positions.clear();
        Some((sr, ch))
    }

    /// Copies the samples of `buf`; `None` when there is nothing to play in it.
    unsafe fn take_samples(
        &mut self,
        buf: &IMFMediaBuffer,
        sample_start_sec: f64,
        out: &mut Vec<f32>,
    ) -> Option<OggReadChunk> {
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        buf.Lock(&mut ptr, None, Some(&mut len)).ok()?;
        let frames = if ptr.is_null() { 0 } else { len as usize / 4 / self.src_ch };
        out.clear();
        if frames > 0 {
            out.extend_from_slice(std::slice::from_raw_parts(
                ptr as *const f32,
                frames * self.src_ch,
            ));
        }
        let _ = buf.Unlock();
        if frames == 0 {
            return None;
        }
        let sample_start_sec = self.cut.cut_gaps(sample_start_sec, out)?;
        Some(OggReadChunk::Data {
            frames: out.len() / self.src_ch,
            src_sr: self.src_sr,
            src_ch: self.src_ch,
            sample_start_sec,
        })
    }

    unsafe fn read_sample(&mut self, out: &mut Vec<f32>) -> Result<OggReadChunk, String> {
        if let Some((buf, sample_start_sec)) = self.held.take() {
            if let Some(chunk) = self.take_samples(&buf, sample_start_sec, out) {
                return Ok(chunk);
            }
        }
        let (mut empty_reads, mut stream_ticks) = (0usize, 0usize);
        loop {
            let mut flags = 0u32;
            let mut ts_100ns: i64 = -1;
            let mut sample = None;
            self.reader
                .ReadSample(
                    STREAM,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts_100ns),
                    Some(&mut sample),
                )
                .map_err(|e| self.read_error(e.code().0 as u32, &e.to_string()))?;
            let mut format = None;
            match classify_mf_read_flags(flags) {
                MfReadFlagAction::Error => {
                    return Err(self.read_error(0, "MF_SOURCE_READERF_ERROR"))
                }
                MfReadFlagAction::EndOfStream => return Ok(OggReadChunk::EndOfStream),
                MfReadFlagAction::MediaTypeChanged => format = self.changed_format(),
                MfReadFlagAction::StreamTick if sample.is_none() => {
                    stream_ticks += 1;
                    if stream_ticks >= MAX_CONSECUTIVE_STREAM_TICKS {
                        return Err("音频流持续空帧（STREAMTICK），已中止当前解码".to_string());
                    }
                    continue;
                }
                MfReadFlagAction::StreamTick | MfReadFlagAction::Data => {}
            }
            let buf = sample.and_then(|s| s.ConvertToContiguousBuffer().ok());
            // Negative when the source gives none.
            let sample_start_sec =
                if ts_100ns >= 0 { ts_100ns as f64 / TICKS_PER_SEC } else { -1.0 };
            if let Some((src_sr, src_ch)) = format {
                self.held = buf.map(|b| (b, sample_start_sec));
                return Ok(OggReadChunk::FormatChanged { src_sr, src_ch });
            }
            if let Some(chunk) = buf.and_then(|b| self.take_samples(&b, sample_start_sec, out)) {
                return Ok(chunk);
            }
            empty_reads += 1;
            if empty_reads >= MAX_CONSECUTIVE_EMPTY_READS {
                return Err("音频流解码无进展，已中止当前解码以避免卡死".to_string());
            }
        }
    }
}

fn find_gaps(source_url_or_path: &str) -> Option<EncoderGaps> {
    if is_http_media_url(Path::new(source_url_or_path)) {
        let mut source =
            crate::ogg_decoder::LoopbackHttpRangeMediaSource::open(source_url_or_path).ok()?;
        encoder_gaps::find(&mut source)
    } else {
        encoder_gaps::find(&mut std::io::BufReader::new(File::open(source_url_or_path).ok()?))
    }
}

impl PcmReader for MfPcmReader {
    fn attach_thread(&self) -> Option<Box<dyn std::any::Any>> {
        unsafe {
            Some(Box::new(MfThread {
                com: CoInitializeEx(None, COINIT_MULTITHREADED).is_ok(),
                mf: MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok(),
            }))
        }
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<OggReadChunk, String> {
        unsafe { self.read_sample(out) }
    }

    fn seek(&mut self, target_sec: f64) -> Result<(), String> {
        let file_sec = if target_sec > 0.0 { target_sec + self.lead_sec() } else { 0.0 };
        let ticks = (file_sec * TICKS_PER_SEC).round() as i64;
        unsafe {
            self.reader
                .SetCurrentPosition(&GUID_NULL, &make_i64_propvariant(ticks))
                .map_err(|e| e.to_string())?;
        }
        self.held = None;
        self.cut.moved(target_sec);
        Ok(())
    }

    fn ch_positions(&self) -> &[u32] {
        &self.ch_positions
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode_ahead::DecodeAhead;
    use super::*;
    use windows::core::{s, w};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    /// 1.5 s of 44.1 kHz stereo; every frame holds its own number.
    fn numbered_wav(frames: usize) -> Vec<u8> {
        let data: Vec<u8> = (0..frames)
            .flat_map(|n| [(n % 30_000) as i16, (n / 30_000) as i16])
            .flat_map(i16::to_le_bytes)
            .collect();
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
        wav.extend(44_100u32.to_le_bytes());
        wav.extend((44_100u32 * 4).to_le_bytes());
        wav.extend(b"\x04\0\x10\0data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        wav
    }

    #[test]
    fn media_foundation_decodes_and_seeks_on_the_decoders_thread() {
        const FRAMES: usize = 66_150;
        let path = std::env::temp_dir().join(format!("amlight_mf_{}.wav", std::process::id()));
        fs::write(&path, numbered_wav(FRAMES)).unwrap();
        let url = path.to_string_lossy().into_owned();
        let _thread = MfThread {
            com: unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok(),
            mf: unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.is_ok(),
        };
        let open = || unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(url.as_str()), None).ok()?;
            let float = MFCreateMediaType().ok()?;
            float.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).ok()?;
            float.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).ok()?;
            reader.SetCurrentMediaType(STREAM, None, &float).ok()?;
            Some(reader)
        };
        let Some(reader) = open() else {
            eprintln!("no Media Foundation here");
            return;
        };
        let stream = ResolvedAudioStream::default();
        let mut ahead = DecodeAhead::new(MfPcmReader::new(
            reader,
            (44_100, 2),
            Vec::new(),
            0.0,
            &url,
            &stream,
        ))
        .unwrap();
        for from in [0usize, 44_100, 22_050] {
            if from > 0 {
                ahead.seek_to(from as f64 / 44_100.0).unwrap();
            }
            let mut buf = Vec::new();
            let mut next = None;
            loop {
                match ahead.read(&mut buf, || true).unwrap().unwrap() {
                    OggReadChunk::Data { frames, src_sr, src_ch, sample_start_sec } => {
                        assert_eq!((src_sr, src_ch, buf.len()), (44_100, 2, frames * 2));
                        let at = (sample_start_sec * 44_100.0).round() as usize;
                        let first = *next.get_or_insert(at);
                        assert!(first.abs_diff(at) <= 1, "{at} after {first}");
                        for (i, lr) in buf.chunks_exact(2).enumerate() {
                            let n = (lr[1] * 32_768.0).round() as usize * 30_000
                                + (lr[0] * 32_768.0).round() as usize;
                            assert_eq!(n, first + i);
                        }
                        next = Some(first + frames);
                    }
                    OggReadChunk::FormatChanged { .. } => panic!("the format never changes"),
                    OggReadChunk::EndOfStream => break,
                }
            }
            assert_eq!(next, Some(FRAMES));
        }
        drop(ahead);
        let _ = fs::remove_file(path);
    }

    /// Runs `file`, which is mono, through `state` in parts of 100 frames.
    fn cut(state: &mut CutState, rate: f64, from: usize, file: &[f32]) -> (f64, Vec<f32>) {
        let (mut song, mut first) = (Vec::new(), None);
        for (i, part) in file[from..].chunks(100).enumerate() {
            let mut part = part.to_vec();
            if let Some(at) = state.cut_gaps((from + i * 100) as f64 / rate, &mut part) {
                first.get_or_insert(at);
                song.extend(part);
            }
        }
        (first.unwrap(), song)
    }

    #[test]
    fn only_silence_and_only_a_little_is_cut_off() {
        let gaps = EncoderGaps { rate: 8_000, lead: 150, valid: 1_000, exact_seeks: true };
        let state = || CutState::new(Some(gaps), 1);
        // The song is 1.0, silence 0.0.
        let file = |lead: usize, song: usize, tail: usize| {
            [vec![0.0f32; lead], vec![1.0; song], vec![0.0; tail]].concat()
        };
        let whole = file(150, 1_000, 330);
        assert_eq!(cut(&mut state(), 8_000.0, 0, &whole), (0.0, vec![1.0; 1_000]));
        // The song starts much sooner than the header says.
        assert_eq!(cut(&mut state(), 8_000.0, 0, &file(20, 1_000, 0)).1.len(), 1_020);
        // A loud start is heard faintly before it.
        let faint = [vec![0.2; 100], whole[100..].to_vec()].concat();
        assert_eq!(cut(&mut state(), 8_000.0, 0, &faint), (0.0, vec![1.0; 1_000]));
        // A decoder that leaves out a part of the silence itself.
        assert_eq!(cut(&mut state(), 8_000.0, 0, &whole[60..]).1.len(), 90 + 1_000 + 330);
        // Much more follows than the header knows of.
        let joined = file(150, 5_000, 0);
        assert_eq!(cut(&mut state(), 8_000.0, 0, &joined), (0.0, vec![1.0; 5_000]));

        let mut sought = state();
        sought.moved(0.05);
        assert_eq!(cut(&mut sought, 8_000.0, 550, &whole), (0.05, vec![1.0; 600]));
        // Where the place is only roughly known, nothing is taken off the end.
        let mut sought = CutState::new(Some(EncoderGaps { exact_seeks: false, ..gaps }), 1);
        sought.moved(0.05);
        assert_eq!(cut(&mut sought, 8_000.0, 550, &whole).1.len(), 930);
        sought.moved(0.0);
        assert_eq!(cut(&mut sought, 8_000.0, 0, &whole), (0.0, vec![1.0; 1_000]));
    }

    /// 12,000 frames of a tone that starts and ends at full level, as LAME and FFmpeg wrote them.
    #[test]
    fn mp3_and_aac_songs_begin_and_end_where_the_recording_did() {
        const FRAMES: usize = 12_000;
        let tone = |n: usize| (n as f64 * 440.0 / 44_100.0 * std::f64::consts::TAU).cos() * 0.5;
        let _thread = MfThread {
            com: unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok(),
            mf: unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.is_ok(),
        };
        let on_wine = unsafe {
            GetModuleHandleW(w!("ntdll.dll"))
                .is_ok_and(|ntdll| GetProcAddress(ntdll, s!("wine_get_version")).is_some())
        };
        let files: [(&str, &[u8]); 2] = [
            ("mp3", include_bytes!("testdata/tone.mp3")),
            ("m4a", include_bytes!("testdata/tone.m4a")),
        ];
        for (kind, bytes) in files {
            let path =
                std::env::temp_dir().join(format!("amlight_gaps_{}.{kind}", std::process::id()));
            fs::write(&path, bytes).unwrap();
            let url = path.to_string_lossy().into_owned();
            let opened = unsafe { open_mf_source_reader(&url, &ResolvedAudioStream::default()) };
            let Ok(mut opened) = opened else {
                eprintln!("no decoder for {kind} here");
                continue;
            };
            let ch = opened.src_ch;
            assert_eq!((opened.file_dur_sec * 44_100.0).round() as usize, FRAMES, "{kind}");
            let rest = |reader: &mut DecodeAhead| {
                let (mut first, mut all, mut buf) = (None, Vec::new(), Vec::new());
                loop {
                    match reader.read(&mut buf, || true).unwrap().unwrap() {
                        OggReadChunk::Data { frames, sample_start_sec, .. } => {
                            first.get_or_insert((sample_start_sec * 44_100.0).round() as usize);
                            all.extend(buf[..frames * ch].iter().step_by(ch).copied());
                        }
                        _ => return (first.unwrap(), all),
                    }
                }
            };
            let off = |all: &[f32], first: usize, part: std::ops::Range<usize>| {
                let n = part.len() as f64;
                let sum: f64 =
                    part.map(|i| (f64::from(all[i]) - tone(first + i)).powi(2)).sum::<f64>();
                (sum / n).sqrt()
            };
            let (first, all) = rest(&mut opened.reader);
            if on_wine {
                // Its decoders treat the silence otherwise; nothing of the song may be missing.
                assert!(all.len() >= FRAMES, "{kind}: {}", all.len());
                drop(opened);
                let _ = fs::remove_file(path);
                continue;
            }
            assert_eq!((first, all.len()), (0, FRAMES), "{kind}");
            for part in [0..200, 200..11_800, 11_800..FRAMES] {
                let off = off(&all, 0, part.clone());
                assert!(off < 0.1, "{kind} {part:?}: {off}");
            }
            opened.reader.seek_to(0.1).unwrap();
            let (first, all) = rest(&mut opened.reader);
            let off = off(&all, first, 2_500..5_000);
            if kind == "m4a" {
                assert!(first + all.len() == FRAMES && off < 0.1, "{first} {} {off}", all.len());
            }
            println!("{kind}: a seek to 4410 gives {first}, {} frames, off by {off}", all.len());
            assert!(first <= 4_410 && first + all.len() >= FRAMES, "{kind}");
            opened.reader.seek_to(0.0).unwrap();
            let (first, all) = rest(&mut opened.reader);
            assert_eq!((first, all.len()), (0, FRAMES), "{kind}");
            drop(opened);
            let _ = fs::remove_file(path);
        }
    }
}
