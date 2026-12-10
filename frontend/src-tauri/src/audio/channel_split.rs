//! Mic/system channel split (FR-4.1, FR-4.2).
//!
//! Upstream mixes microphone and system audio and runs one VAD on the mix. With the split on, the
//! pipeline still mixes for the recording (`audio.mp4` is unchanged) but runs one VAD per role on
//! the same aligned windows, so both channels share the recording timeline. Microphone segments are
//! the local user ("you"); system segments are the remote participants and go to diarization.
//!
//! The system channel is also written to `system_audio.wav` (16 kHz mono PCM) in the meeting folder,
//! the input for post-meeting diarization.

use super::recording_state::DeviceType;
use super::vad::{ContinuousVadProcessor, SpeechSegment};
use anyhow::{bail, Context, Result};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const CHANNEL_MIC: &str = "mic";
pub const CHANNEL_SYSTEM: &str = "system";
/// Speaker id of every microphone segment (FR-4.2); renameable in the UI.
pub const SPEAKER_YOU: &str = "you";
pub const SYSTEM_TRACK_FILE: &str = "system_audio.wav";
pub const SYSTEM_TRACK_RATE: u32 = 16_000;

/// Silero confirms speech only after `min_speech_time` (250 ms) and back-dates the start by the
/// pre-speech pad (300 ms). A microphone segment is held until the system VAD has run this far past
/// its end, so overlapping system speech has been seen.
const CONFIRM_MS: f64 = 700.0;
/// A microphone segment is never held longer than this behind continuous system speech.
const MAX_HOLD_MS: f64 = 15_000.0;
/// Slack used when deciding whether open system speech could overlap a held microphone segment
/// (the echo guard's own overlap tolerance).
const OVERLAP_SLACK_MS: f64 = crate::diarization::echo_guard::OVERLAP_TOLERANCE_S * 1000.0;

static SPLIT_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Set when a recording starts: true only if the preference is on and both devices are present.
pub fn set_active(active: bool) {
    SPLIT_ACTIVE.store(active, Ordering::SeqCst);
}

pub fn is_active() -> bool {
    SPLIT_ACTIVE.load(Ordering::SeqCst)
}

/// `(channel, speaker_id)` for a live transcription chunk; `(None, None)` when audio is mixed.
pub fn labels_for(device_type: &DeviceType) -> (Option<String>, Option<String>) {
    if !is_active() {
        return (None, None);
    }
    match device_type {
        DeviceType::Microphone => (Some(CHANNEL_MIC.into()), Some(SPEAKER_YOU.into())),
        DeviceType::System => (Some(CHANNEL_SYSTEM.into()), None),
    }
}

/// Speech segments from one call of [`ChannelVad`], in send order, plus any VAD errors.
#[derive(Default)]
pub struct ChannelVadOutput {
    pub segments: Vec<(DeviceType, SpeechSegment)>,
    pub errors: Vec<anyhow::Error>,
}

/// One VAD per role over aligned windows.
///
/// Output order: a microphone segment is released only after every system segment that could
/// overlap it, so the (single) transcription worker sees the system copy first and the live echo
/// guard can drop the microphone copy (FR-4.3).
pub struct ChannelVad {
    mic: ContinuousVadProcessor,
    system: ContinuousVadProcessor,
    pending_mic: VecDeque<SpeechSegment>,
    /// Milliseconds of audio processed so far (both VADs see the same windows).
    processed_ms: f64,
    sample_rate: u32,
}

impl ChannelVad {
    pub fn new(sample_rate: u32, redemption_time_ms: u32) -> Result<Self> {
        Ok(Self {
            mic: ContinuousVadProcessor::new(sample_rate, redemption_time_ms)?,
            system: ContinuousVadProcessor::new(sample_rate, redemption_time_ms)?,
            pending_mic: VecDeque::new(),
            processed_ms: 0.0,
            sample_rate,
        })
    }

    /// Feed one aligned window of each role (equal lengths).
    pub fn process(&mut self, mic: &[f32], system: &[f32]) -> ChannelVadOutput {
        let mut out = ChannelVadOutput::default();
        self.processed_ms += mic.len().max(system.len()) as f64 * 1000.0 / self.sample_rate as f64;
        match self.system.process_audio(system) {
            Ok(segments) => out.segments.extend(segments.into_iter().map(|s| (DeviceType::System, s))),
            Err(e) => out.errors.push(e),
        }
        match self.mic.process_audio(mic) {
            Ok(segments) => self.pending_mic.extend(segments),
            Err(e) => out.errors.push(e),
        }
        let released = release_ready(&mut self.pending_mic, self.processed_ms, self.system.open_speech_start_ms());
        out.segments.extend(released.into_iter().map(|s| (DeviceType::Microphone, s)));
        out
    }

    /// End of recording: flush both VADs, system first, then every held microphone segment.
    pub fn flush(&mut self) -> ChannelVadOutput {
        let mut out = ChannelVadOutput::default();
        match self.system.flush() {
            Ok(segments) => out.segments.extend(segments.into_iter().map(|s| (DeviceType::System, s))),
            Err(e) => out.errors.push(e),
        }
        match self.mic.flush() {
            Ok(segments) => self.pending_mic.extend(segments),
            Err(e) => out.errors.push(e),
        }
        out.segments.extend(self.pending_mic.drain(..).map(|s| (DeviceType::Microphone, s)));
        out
    }
}

/// Pops, in order, the held microphone segments that no system speech can still overlap.
fn release_ready(pending: &mut VecDeque<SpeechSegment>, processed_ms: f64, system_open_start_ms: Option<f64>) -> Vec<SpeechSegment> {
    let mut released = Vec::new();
    while let Some(front) = pending.front() {
        let end = front.end_timestamp_ms;
        let waited = processed_ms - end;
        let confirmed = waited >= CONFIRM_MS
            && system_open_start_ms.map_or(true, |start| start > end + OVERLAP_SLACK_MS);
        if !(confirmed || waited >= MAX_HOLD_MS) {
            break;
        }
        released.push(pending.pop_front().unwrap());
    }
    released
}

/// Integer-factor decimating low-pass FIR (windowed sinc, Blackman), stateful across calls.
struct Decimator {
    factor: usize,
    taps: Vec<f32>,
    buffer: Vec<f32>,
}

impl Decimator {
    fn new(factor: usize) -> Self {
        let len = 16 * factor + 1;
        let cutoff = 0.45 / factor as f64; // cycles per input sample, under the output Nyquist
        let mid = (len - 1) as f64 / 2.0;
        let mut taps: Vec<f64> = (0..len)
            .map(|i| {
                let x = i as f64 - mid;
                let sinc = if x == 0.0 { 2.0 * cutoff } else { (2.0 * std::f64::consts::PI * cutoff * x).sin() / (std::f64::consts::PI * x) };
                let n = i as f64 / (len - 1) as f64;
                let blackman = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * n).cos() + 0.08 * (4.0 * std::f64::consts::PI * n).cos();
                sinc * blackman
            })
            .collect();
        let sum: f64 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t /= sum);
        // Prime with the filter's group delay so output sample k lines up with input sample k*factor.
        let buffer = vec![0.0; len / 2];
        Self { factor, taps: taps.into_iter().map(|t| t as f32).collect(), buffer }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.buffer.extend_from_slice(input);
        let n = self.taps.len();
        let mut i = 0;
        while i + n <= self.buffer.len() {
            out.push(self.buffer[i..i + n].iter().zip(&self.taps).map(|(x, h)| x * h).sum());
            i += self.factor;
        }
        self.buffer.drain(..i);
    }

    /// Pushes the tail out with zeros so the last input samples are represented.
    fn finish(&mut self, out: &mut Vec<f32>) {
        let pad = vec![0.0; self.taps.len() / 2];
        self.process(&pad, out);
    }
}

/// Streams the system channel to a 16 kHz mono 16-bit WAV. The header is rewritten about once a
/// second, so a crash leaves a playable file covering everything up to the last second.
pub struct SystemTrackWriter {
    file: BufWriter<File>,
    path: PathBuf,
    decimator: Decimator,
    scratch: Vec<f32>,
    data_bytes: u64,
    bytes_since_header: u64,
}

impl SystemTrackWriter {
    pub fn create(folder: &Path, input_rate: u32) -> Result<Self> {
        if input_rate % SYSTEM_TRACK_RATE != 0 || input_rate == 0 {
            bail!("system track needs an input rate that is a multiple of 16 kHz, got {input_rate} Hz");
        }
        let path = folder.join(SYSTEM_TRACK_FILE);
        let mut file = BufWriter::new(File::create(&path).with_context(|| format!("creating {}", path.display()))?);
        file.write_all(&wav_header(0))?;
        file.flush()?;
        Ok(Self {
            file,
            path,
            decimator: Decimator::new((input_rate / SYSTEM_TRACK_RATE) as usize),
            scratch: Vec::new(),
            data_bytes: 0,
            bytes_since_header: 0,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends samples at the input rate.
    pub fn write(&mut self, samples: &[f32]) -> Result<()> {
        let mut out = std::mem::take(&mut self.scratch);
        out.clear();
        self.decimator.process(samples, &mut out);
        self.write_pcm(&out)?;
        self.scratch = out;
        if self.bytes_since_header >= SYSTEM_TRACK_RATE as u64 * 2 {
            self.update_header()?;
        }
        Ok(())
    }

    /// Flushes the filter tail and writes the final header.
    pub fn finalize(mut self) -> Result<PathBuf> {
        let mut out = Vec::new();
        self.decimator.finish(&mut out);
        self.write_pcm(&out)?;
        self.update_header()?;
        self.file.get_ref().sync_all()?;
        Ok(self.path)
    }

    fn write_pcm(&mut self, samples: &[f32]) -> Result<()> {
        for &s in samples {
            let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
            self.file.write_all(&v.to_le_bytes())?;
        }
        let bytes = samples.len() as u64 * 2;
        self.data_bytes += bytes;
        self.bytes_since_header += bytes;
        Ok(())
    }

    fn update_header(&mut self) -> Result<()> {
        self.file.flush()?;
        let file = self.file.get_mut();
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&wav_header(self.data_bytes))?;
        file.seek(SeekFrom::End(0))?;
        self.bytes_since_header = 0;
        Ok(())
    }
}

fn wav_header(data_bytes: u64) -> [u8; 44] {
    let data = data_bytes.min(u32::MAX as u64 - 36) as u32;
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&SYSTEM_TRACK_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(SYSTEM_TRACK_RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start: f64, end: f64) -> SpeechSegment {
        SpeechSegment { samples: vec![0.0; 16], start_timestamp_ms: start, end_timestamp_ms: end, confidence: 0.9 }
    }

    #[test]
    fn mic_is_held_until_system_vad_has_confirmed_past_its_end() {
        let mut pending: VecDeque<_> = [seg(0.0, 2000.0)].into();
        assert!(release_ready(&mut pending, 2500.0, None).is_empty());
        assert_eq!(release_ready(&mut pending, 2700.0, None).len(), 1);
    }

    #[test]
    fn mic_is_held_while_overlapping_system_speech_is_open() {
        let mut pending: VecDeque<_> = [seg(0.0, 2000.0)].into();
        assert!(release_ready(&mut pending, 5000.0, Some(1500.0)).is_empty());
        // System speech that starts well after the mic segment cannot overlap it.
        assert_eq!(release_ready(&mut pending, 5000.0, Some(4000.0)).len(), 1);
    }

    #[test]
    fn mic_hold_is_bounded() {
        let mut pending: VecDeque<_> = [seg(0.0, 2000.0), seg(3000.0, 4000.0)].into();
        let released = release_ready(&mut pending, 17_000.0, Some(100.0));
        assert_eq!(released.len(), 1);
        assert_eq!(pending.len(), 1);
    }

    #[test]
    fn release_preserves_order() {
        let mut pending: VecDeque<_> = [seg(0.0, 1000.0), seg(1500.0, 3000.0)].into();
        let released = release_ready(&mut pending, 3200.0, None);
        assert_eq!(released.len(), 1);
        assert_eq!(released[0].start_timestamp_ms, 0.0);
    }

    #[test]
    fn labels_follow_the_active_flag() {
        set_active(false);
        assert_eq!(labels_for(&DeviceType::Microphone), (None, None));
        set_active(true);
        assert_eq!(labels_for(&DeviceType::Microphone), (Some("mic".into()), Some("you".into())));
        assert_eq!(labels_for(&DeviceType::System), (Some("system".into()), None));
        set_active(false);
    }

    #[test]
    fn decimator_keeps_length_and_passband_and_removes_alias() {
        let rate = 48_000.0;
        let tone = |f: f64, n: usize| -> Vec<f32> { (0..n).map(|i| (2.0 * std::f64::consts::PI * f * i as f64 / rate).sin() as f32 * 0.5).collect() };
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();

        // Fed in odd-sized pieces to exercise the carried state.
        let input = tone(1000.0, 48_000);
        let mut d = Decimator::new(3);
        let mut out = Vec::new();
        for piece in input.chunks(1237) {
            d.process(piece, &mut out);
        }
        d.finish(&mut out);
        assert_eq!(out.len(), 16_000);
        let pass = rms(&out[1000..15_000]);
        assert!((pass - 0.5 / 2f32.sqrt()).abs() < 0.01, "passband rms {pass}");

        let mut d = Decimator::new(3);
        let mut out = Vec::new();
        d.process(&tone(12_000.0, 48_000), &mut out);
        assert!(rms(&out[1000..]) < 0.005, "12 kHz must not alias into the 16 kHz track");
    }

    #[test]
    fn decimator_is_aligned_with_the_input_timeline() {
        let mut input = vec![0.0f32; 4800];
        input[2400] = 1.0; // impulse at 50 ms
        let mut d = Decimator::new(3);
        let mut out = Vec::new();
        d.process(&input, &mut out);
        d.finish(&mut out);
        let peak = out.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(peak, 800);
    }

    #[test]
    fn system_track_is_a_valid_wav_at_every_header_update() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = SystemTrackWriter::create(dir.path(), 48_000).unwrap();
        w.write(&vec![0.25; 48_000 * 2]).unwrap(); // 2 s: at least one header update
        // Simulated crash: read the file while the writer is still open.
        let bytes = std::fs::read(w.path()).unwrap();
        let declared = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        assert!(declared > 0 && declared <= bytes.len() - 44);
        assert_eq!(declared % 2, 0);

        let path = w.finalize().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        let declared = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        assert_eq!(declared, bytes.len() - 44);
        assert_eq!(declared / 2, 32_000);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize, bytes.len() - 8);
    }

    /// Real Silero VAD on real speech (public FLEURS clips; set `CHANNEL_SPLIT_TEST_CLIPS` to a folder
    /// of 16 kHz WAVs). System speaks at 1 s, the user at 20 s; the mic also hears the system at -20 dB.
    #[test]
    fn real_speech_is_split_by_role_on_one_timeline() {
        let Ok(dir) = std::env::var("CHANNEL_SPLIT_TEST_CLIPS") else {
            eprintln!("skipping: CHANNEL_SPLIT_TEST_CLIPS not set");
            return;
        };
        let mut clips: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        clips.sort();
        let load = |p: &Path| crate::audio::decoder::decode_audio_file(p).unwrap().to_whisper_format();
        let (far, near) = (load(&clips[0]), load(&clips[1]));
        let up = |x: &[f32]| -> Vec<f32> { x.iter().flat_map(|v| [*v; 3]).collect() };
        let total = 48_000 * 40;
        let mut system = vec![0.0f32; total];
        let mut mic = vec![0.0f32; total];
        let far48 = up(&far);
        let near48 = up(&near);
        let far_at = 48_000;
        let near_at = 48_000 * 20;
        system[far_at..far_at + far48.len()].copy_from_slice(&far48);
        for (i, v) in far48.iter().enumerate() {
            mic[far_at + i] += v * 0.1; // bleed
        }
        mic[near_at..near_at + near48.len()].copy_from_slice(&near48);

        let mut vad = ChannelVad::new(48_000, 500).unwrap();
        let mut out = Vec::new();
        for (m, s) in mic.chunks(4800).zip(system.chunks(4800)) {
            let o = vad.process(m, s);
            assert!(o.errors.is_empty());
            out.extend(o.segments);
        }
        out.extend(vad.flush().segments);

        let spans: Vec<(bool, f64, f64)> =
            out.iter().map(|(r, s)| (matches!(r, DeviceType::Microphone), s.start_timestamp_ms / 1000.0, s.end_timestamp_ms / 1000.0)).collect();
        eprintln!("{spans:?}");
        let far_end = (far_at + far48.len()) as f64 / 48_000.0;
        let near_end = (near_at + near48.len()) as f64 / 48_000.0;
        let sys: Vec<_> = spans.iter().filter(|s| !s.0).collect();
        assert!(!sys.is_empty() && sys.iter().all(|s| s.1 >= 0.5 && s.2 <= far_end + 1.0), "system segments sit on the far clip");
        // The user's own speech is on the mic, at its real position.
        assert!(spans.iter().any(|s| s.0 && s.1 >= 19.5 && s.1 <= 21.0 && s.2 <= near_end + 1.0));
        // Any mic segment overlapping system speech (bleed) comes after that system segment.
        for (i, m) in spans.iter().enumerate().filter(|(_, s)| s.0) {
            for (j, y) in spans.iter().enumerate().filter(|(_, s)| !s.0) {
                if m.1 <= y.2 + 1.0 && y.1 <= m.2 + 1.0 {
                    assert!(j < i, "mic segment {i} was sent before overlapping system segment {j}");
                }
            }
        }
    }

    #[test]
    fn rejects_non_integer_rates() {
        let dir = tempfile::tempdir().unwrap();
        assert!(SystemTrackWriter::create(dir.path(), 44_100).is_err());
    }
}

/// End-to-end Linux capture through the app's real recording streams (PulseAudio/PipeWire), as used when
/// both a microphone and a system device are recorded. Needs a sound server with two devices and audio playing
/// on both, set up as in docs/ARCHITECTURE_NOTES.md ("Linux audio check"):
/// `LINUX_CAPTURE_TEST_MIC=<source name> LINUX_CAPTURE_TEST_SYSTEM=<sink name> cargo test -- --ignored linux_recording`
#[cfg(all(test, target_os = "linux"))]
mod linux_recording_tests {
    use crate::audio::devices::configuration::{AudioDevice, DeviceType as Role};
    use crate::audio::recording_state::{DeviceType, RecordingState};
    use crate::audio::stream::AudioStreamManager;
    use std::sync::Arc;

    #[tokio::test]
    #[ignore]
    async fn linux_recording_delivers_mic_and_system_separately() {
        let (Ok(mic), Ok(system)) = (std::env::var("LINUX_CAPTURE_TEST_MIC"), std::env::var("LINUX_CAPTURE_TEST_SYSTEM")) else {
            eprintln!("skipping: LINUX_CAPTURE_TEST_MIC / LINUX_CAPTURE_TEST_SYSTEM not set");
            return;
        };
        let state = RecordingState::new();
        state.start_recording().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        state.set_audio_sender(tx);
        let mut manager = AudioStreamManager::new(state.clone());
        manager
            .start_streams(Some(Arc::new(AudioDevice::new(mic, Role::Input))), Some(Arc::new(AudioDevice::new(system, Role::Output))), None)
            .await
            .expect("both streams start");

        let opened = tokio::time::Instant::now();
        let mut stats = [(0usize, 0f64, 0u32); 2]; // samples, energy, sample rate
        let mut first = [None::<std::time::Duration>; 2];
        let mut take = |chunk: crate::audio::recording_state::AudioChunk, first: &mut [Option<std::time::Duration>; 2]| {
            let i = if chunk.device_type == DeviceType::Microphone { 0 } else { 1 };
            first[i].get_or_insert(opened.elapsed());
            stats[i].0 += chunk.data.len();
            stats[i].1 += chunk.data.iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
            stats[i].2 = chunk.sample_rate;
        };
        let deadline = opened + std::time::Duration::from_secs(6);
        while let Ok(Some(chunk)) = tokio::time::timeout_at(deadline, rx.recv()).await {
            take(chunk, &mut first);
        }
        manager.stop_streams().await.unwrap();
        let open_for = opened.elapsed().as_secs_f64();
        // Audio still in flight when the streams stopped (closeout flushes it).
        while let Ok(Some(chunk)) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv()).await {
            take(chunk, &mut first);
        }
        state.stop_recording();

        for (i, name) in ["microphone", "system"].iter().enumerate() {
            let (n, energy, rate) = stats[i];
            let secs = n as f64 / rate.max(1) as f64;
            eprintln!(
                "{name}: first audio after {:?}, {secs:.2} s of audio for {open_for:.2} s open, rms {:.4}",
                first[i],
                (energy / n.max(1) as f64).sqrt()
            );
        }
        for (i, name) in ["microphone", "system"].iter().enumerate() {
            let (n, energy, rate) = stats[i];
            assert_eq!(rate, 48000, "{name}: sample rate");
            let secs = n as f64 / rate as f64;
            // Virtual devices may deliver less than real time (on the test container `parec` itself gets ~4 s in 6 s
            // from null sinks), so only require a substantial amount; the app adds no loss of its own.
            assert!(secs > 0.5 * open_for, "{name}: {secs:.2} s of audio for {open_for:.2} s open");
            assert!(energy / n as f64 > 1e-6, "{name}: expected sound");
        }
    }
}
