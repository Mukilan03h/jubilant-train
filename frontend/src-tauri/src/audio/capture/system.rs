use std::pin::Pin;
use std::task::{Context, Poll};
use futures_util::{Stream, StreamExt};
use anyhow::Result;
use cpal::traits::{DeviceTrait, HostTrait};


#[cfg(target_os = "macos")]
use futures_channel::mpsc;
#[cfg(target_os = "macos")]
use super::core_audio::CoreAudioCapture;
#[cfg(target_os = "macos")]
use log::info;

/// System audio capture using Core Audio tap (macOS) or CPAL (other platforms)
pub struct SystemAudioCapture {
    _host: cpal::Host,
}

impl SystemAudioCapture {
    pub fn new() -> Result<Self> {
        let host = cpal::default_host();
        Ok(Self { _host: host })
    }

    pub fn list_system_devices() -> Result<Vec<String>> {
        // See ALSA_GLOBAL_LOCK doc comment in devices/platform/linux.rs: any
        // alsa-lib enumeration must be serialized on Linux.
        #[cfg(target_os = "linux")]
        let _guard = crate::audio::devices::platform::linux::ALSA_GLOBAL_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let host = cpal::default_host();
        let devices = host.output_devices()
            .map_err(|e| anyhow::anyhow!("Failed to enumerate output devices: {}", e))?;

        let mut device_names = Vec::new();
        for device in devices {
            if let Ok(name) = device.name() {
                device_names.push(name);
            }
        }

        Ok(device_names)
    }

    pub fn start_system_audio_capture(&self) -> Result<SystemAudioStream> {
        #[cfg(target_os = "macos")]
        {
            info!("Starting Core Audio system capture (macOS)");
            // Use Core Audio tap for system audio capture
            let core_audio = CoreAudioCapture::new()?;
            let core_audio_stream = core_audio.stream()?;
            let sample_rate = core_audio_stream.sample_rate();

            // Convert CoreAudioStream to SystemAudioStream
            let (tx, rx) = mpsc::unbounded::<Vec<f32>>();
            let (drop_tx, drop_rx) = std::sync::mpsc::channel::<()>();

            // Spawn task to forward Core Audio samples
            tokio::spawn(async move {
                use futures_util::StreamExt;
                let mut stream = core_audio_stream;
                let mut buffer = Vec::new();
                let chunk_size = 1024;

                loop {
                    // Check if we should stop
                    if drop_rx.try_recv().is_ok() {
                        break;
                    }

                    // Poll the Core Audio stream
                    match stream.next().await {
                        Some(sample) => {
                            buffer.push(sample);
                            if buffer.len() >= chunk_size {
                                if tx.unbounded_send(buffer.clone()).is_err() {
                                    break;
                                }
                                buffer.clear();
                            }
                        }
                        None => break,
                    }
                }

                // Send any remaining samples
                if !buffer.is_empty() {
                    let _ = tx.unbounded_send(buffer);
                }
            });

            let receiver = rx.map(futures_util::stream::iter).flatten();

            info!("Core Audio system capture started successfully");

            Ok(SystemAudioStream {
                drop_tx,
                sample_rate,
                receiver: Box::pin(receiver),
            })
        }

        // Fork: Linux uses the same PulseAudio/PipeWire monitor capture as recording (audio/stream.rs),
        // on the server's default output, downmixed to mono at 48 kHz.
        #[cfg(target_os = "linux")]
        {
            start_linux_monitor_capture()
        }

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            // Recording on Windows captures system audio through audio/stream.rs; this helper is macOS/Linux only.
            anyhow::bail!("System audio capture not yet implemented for this platform")
        }
    }

    pub fn check_system_audio_permissions() -> bool {
        // See ALSA_GLOBAL_LOCK doc comment in devices/platform/linux.rs.
        #[cfg(target_os = "linux")]
        let _guard = crate::audio::devices::platform::linux::ALSA_GLOBAL_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // Check if we can enumerate audio devices
        match cpal::default_host().output_devices() {
            Ok(_) => true,
            Err(_) => false,
        }
    }
}

#[cfg(target_os = "linux")]
fn start_linux_monitor_capture() -> Result<SystemAudioStream> {
    use super::pulse_linux::{default_sink, PulseCapture};
    use std::sync::atomic::Ordering;

    let sink = default_sink()?.ok_or_else(|| anyhow::anyhow!("No audio output device found to capture from"))?;
    let capture = PulseCapture::new_system(&sink.monitor_source_name)?;
    let channels = capture.channels().max(1) as usize;
    let sample_rate = capture.sample_rate();
    let stop = capture.stop_handle();
    let (tx, rx) = futures_channel::mpsc::unbounded::<Vec<f32>>();
    let (drop_tx, drop_rx) = std::sync::mpsc::channel::<()>();

    let capture_stop = stop.clone();
    std::thread::Builder::new().name("system-audio-monitor".into()).spawn(move || {
        let result = capture.run(|samples| {
            let mono: Vec<f32> = samples.chunks(channels).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect();
            if tx.unbounded_send(mono).is_err() {
                capture_stop.store(true, Ordering::Release);
            }
        });
        if let Err(e) = result {
            log::error!("System audio monitor capture failed: {}", e);
        }
    })?;
    // Stop the capture when the stream is dropped (or its sender goes away).
    std::thread::Builder::new().name("system-audio-monitor-stop".into()).spawn(move || {
        let _ = drop_rx.recv();
        stop.store(true, Ordering::Release);
    })?;

    Ok(SystemAudioStream {
        drop_tx,
        sample_rate,
        receiver: Box::pin(rx.map(futures_util::stream::iter).flatten()),
    })
}

pub struct SystemAudioStream {
    drop_tx: std::sync::mpsc::Sender<()>,
    sample_rate: u32,
    receiver: Pin<Box<dyn Stream<Item = f32> + Send + Sync>>,
}

impl Drop for SystemAudioStream {
    fn drop(&mut self) {
        let _ = self.drop_tx.send(());
    }
}

impl Stream for SystemAudioStream {
    type Item = f32;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.receiver.as_mut().poll_next_unpin(cx)
    }
}

impl SystemAudioStream {
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

/// Public interface for system audio capture
pub async fn start_system_audio_capture() -> Result<SystemAudioStream> {
    let capture = SystemAudioCapture::new()?;
    capture.start_system_audio_capture()
}

pub fn list_system_audio_devices() -> Result<Vec<String>> {
    SystemAudioCapture::list_system_devices()
}

pub fn check_system_audio_permissions() -> bool {
    SystemAudioCapture::check_system_audio_permissions()
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    /// Needs a PulseAudio/PipeWire server with audio playing on the default output.
    #[tokio::test]
    #[ignore]
    async fn captures_the_default_output_monitor() {
        let mut stream = start_system_audio_capture().await.expect("capture starts");
        assert_eq!(stream.sample_rate(), 48000);
        let mut n = 0usize;
        let mut energy = 0f64;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while n < 48000 && std::time::Instant::now() < deadline {
            if let Ok(Some(v)) = tokio::time::timeout(std::time::Duration::from_millis(500), stream.next()).await {
                n += 1;
                energy += (v as f64) * (v as f64);
            }
        }
        assert!(n >= 48000, "got {} samples", n);
        assert!(energy / n as f64 > 1e-6, "expected sound from the playing output");
        drop(stream);
    }
}
