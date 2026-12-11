//! The cpal output device: 48 kHz stereo s16, pulled from the jitter buffer.
//! One implementation covers WASAPI (Windows) and CoreAudio (macOS).
//!
//! A cpal stream is not `Send`, so the device stream is built, played and
//! dropped on one worker thread; the [`AudioSink`] is only its handle.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};

use crate::buffer::{JitterBuffer, CHANNELS, SAMPLE_RATE};
use crate::sink::SharedBuffer;

pub fn create(buffer: SharedBuffer) -> Result<Box<dyn crate::sink::AudioSink>, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let muted = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let stop_worker = stop.clone();
    let muted_worker = muted.clone();
    let worker = std::thread::Builder::new()
        .name("audio-device".into())
        .spawn(move || {
            // The stream is built, played and dropped on this one thread;
            // cpal streams are not Send.
            let stream = build_stream(&buffer, &muted_worker);
            if tx
                .send(stream.as_ref().map(|_| ()).map_err(|e| e.clone()))
                .is_err()
            {
                return; // the caller went away
            }
            let Ok(stream) = stream else { return };
            if let Err(e) = stream.play() {
                log::warn!("audio: start failed ({e})");
                return;
            }
            // Poll until stopped; dropping the stream (here, on its own
            // thread) ends playback.
            while !stop_worker.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
            }
            drop(stream);
        })
        .map_err(|e| format!("audio thread: {e}"))?;

    let result = rx
        .recv()
        .map_err(|_| "audio thread ended early".to_string())
        .and_then(|r| r);
    if result.is_err() {
        stop.store(true, Relaxed); // the worker exits on its next poll
        let _ = worker;
    }
    result?;
    Ok(Box::new(CpalSink { stop, muted }))
}

fn build_stream(buffer: &SharedBuffer, muted: &Arc<AtomicBool>) -> Result<Stream, String> {
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        return Err("no audio output device found".into());
    };
    // Ask for the buffer's layout; the device may offer a different one.
    let wanted_rate = cpal::SampleRate(SAMPLE_RATE);
    let configs = device
        .supported_output_configs()
        .map_err(|e| format!("audio device: {e}"))?
        .collect::<Vec<_>>();
    // Prefer an exact-rate stereo config; else any stereo config at 48 kHz.
    let supported = configs
        .iter()
        .find(|c| {
            c.channels() == CHANNELS as u16
                && c.min_sample_rate() <= wanted_rate
                && c.max_sample_rate() >= wanted_rate
        })
        .or_else(|| configs.iter().find(|c| c.channels() == CHANNELS as u16))
        .or_else(|| configs.first())
        .ok_or("audio device: no usable output format")?;
    let format = supported.sample_format();
    let cfg: StreamConfig = (*supported).with_sample_rate(wanted_rate).into();

    let err_fn = |e| log::warn!("audio: stream error {e}");
    let stream = match format {
        SampleFormat::I16 => {
            let buffer = buffer.clone();
            let muted = muted.clone();
            device
                .build_output_stream(
                    &cfg,
                    move |out: &mut [i16], _| {
                        fill(out, &buffer);
                        if muted.load(Relaxed) {
                            out.fill(0);
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("audio stream: {e}"))?
        }
        SampleFormat::F32 => {
            let buffer = buffer.clone();
            let muted = muted.clone();
            device
                .build_output_stream(
                    &cfg,
                    move |out: &mut [f32], _| {
                        let mut s16 = vec![0i16; out.len()];
                        fill(&mut s16, &buffer);
                        if muted.load(Relaxed) {
                            out.fill(0.0);
                        } else {
                            for (o, s) in out.iter_mut().zip(s16) {
                                *o = f32::from(s) / 32768.0;
                            }
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("audio stream: {e}"))?
        }
        other => return Err(format!("audio stream: unsupported sample format {other:?}")),
    };
    log::info!(
        "audio: {} Hz, {} ch, {format:?}",
        cfg.sample_rate.0,
        cfg.channels
    );
    Ok(stream)
}

/// Fills one device callback from the jitter buffer (silence on starvation).
fn fill(out: &mut [i16], buffer: &Arc<Mutex<JitterBuffer>>) {
    // The feed thread holds the lock briefly; a missed lock plays silence.
    if let Ok(mut jb) = buffer.try_lock() {
        jb.pull(out);
    }
}

/// A handle to the running output stream.
struct CpalSink {
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
}

impl crate::sink::AudioSink for CpalSink {
    fn run(self: Box<Self>) {
        // Park while the session wants sound; `halt` wakes this thread.
        loop {
            if self.stop.load(Relaxed) {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(200));
        }
    }

    fn halt(&mut self) {
        self.stop.store(true, Relaxed);
    }

    fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Relaxed);
    }

    fn is_muted(&self) -> bool {
        self.muted.load(Relaxed)
    }
}
