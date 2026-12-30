//! Media Foundation as a [`PcmReader`]: MP3, AAC, ALAC, WMA and whatever else Windows decodes.

use super::decode_ahead::PcmReader;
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
}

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

impl MfPcmReader {
    pub(super) fn new(
        reader: IMFSourceReader,
        (src_sr, src_ch): (u32, usize),
        ch_positions: Vec<u32>,
        source_url_or_path: &str,
        stream: &ResolvedAudioStream,
    ) -> Self {
        Self {
            reader,
            held: None,
            src_sr,
            src_ch,
            ch_positions,
            source_url_or_path: source_url_or_path.to_string(),
            stream: stream.clone(),
        }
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
        (self.src_sr, self.src_ch) = (sr, ch);
        self.ch_positions.clear();
        Some((sr, ch))
    }

    /// Copies the samples of `buf`; `None` when it holds no whole frame.
    unsafe fn take_samples(
        &self,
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
        (frames > 0).then_some(OggReadChunk::Data {
            frames,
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
        let ticks = (target_sec * TICKS_PER_SEC).round() as i64;
        unsafe {
            self.reader
                .SetCurrentPosition(&GUID_NULL, &make_i64_propvariant(ticks))
                .map_err(|e| e.to_string())?;
        }
        self.held = None;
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
}
