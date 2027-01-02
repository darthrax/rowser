//! The audio output seat v0 (leg 187 — D195): the Phase 5 decoder/output
//! leg's output half (the D8 locked audio stack — cpal; the plan §2 crate
//! table's Tier-A reservation for `rowser-media`).
//!
//! The seat's shape:
//!
//! - [`AudioSink`] — the sink surface the host's tick pushes decoded
//!   frames through (the app owns the sink's lifetime; the playback
//!   element's PCM rides the pipeline's payload view — the gain the
//!   element's volume/mute posture carries is applied at the push side).
//! - [`CpalSink`] — the cpal-backed sink (the D8 locked choice): a
//!   bounded sample queue sits between the pushing thread and the audio
//!   callback (the known-good cpal-docs pattern — a monomorphized stream
//!   builder per device sample format, `FromSample<f32>` carrying the
//!   conversion; underrun rides silence).
//! - The open fails closed ([`AudioSinkError`] — no device / no default
//!   config / stream build or start failure): the host degrades honestly
//!   (the element clock still advances — the D26 report-and-continue
//!   posture the tick rides).
//!
//! The queue bound ([`MAX_QUEUED_SAMPLES`]) keeps the memory posture
//! honest (the D171 size-cap discipline): the overflow band drops the
//! incoming frames — the producer is a real-time 1× source, so the drop
//! band rides a stalled device (recorded refinement).
//!
//! The device path itself rides no unit pin (the AGENTS.md hermetic
//! posture — no IO in unit tests): the pure queue logic rides the module
//! pins below; the device open is verified by the leg's manual probe (the
//! D130 measure-before-derive record — the ALSA default device, F32
//! 44.1 kHz stereo, the stream build + play + pause).
//!
//! # Examples
//!
//! ```
//! use rowser_media::output::AudioSink;
//!
//! /// A recording sink (the test-double shape — the real device rides
//! /// [`CpalSink::open_default`]).
//! struct Recorder(Vec<f32>);
//!
//! impl AudioSink for Recorder {
//!     fn write_samples(&mut self, samples: &[f32]) {
//!         self.0.extend_from_slice(samples);
//!     }
//!
//!     fn flush(&mut self) {
//!         self.0.clear();
//!     }
//! }
//!
//! let mut sink = Recorder(Vec::new());
//! sink.write_samples(&[0.5, -0.5, 0.25]);
//! assert_eq!(sink.0, vec![0.5, -0.5, 0.25]);
//! sink.flush();
//! assert!(sink.0.is_empty());
//! ```

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// The queue bound in samples (≈2 s of stereo 48 kHz — the D171
/// size-cap discipline's seat): the overflow band drops the incoming
/// frames (the producer is a real-time 1× source; the drop rides a
/// stalled device — recorded refinement).
pub(crate) const MAX_QUEUED_SAMPLES: usize = 192_000;

/// Why the audio output seat could not open (the fail-closed D56/D57
/// posture — a failed open never becomes a partial playback session;
/// the host degrades honestly: the element clock still advances).
#[derive(Debug)]
pub enum AudioSinkError {
    /// The host carries no default output device, or the device carries
    /// no default output config (the device-less band — the message
    /// carries the cpal context).
    NoDevice(String),
    /// The output stream could not be built or started (the device's
    /// sample format has no v0 conversion band, or the backend failed —
    /// the message carries the cpal context).
    Stream(String),
}

impl fmt::Display for AudioSinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice(message) => f.write_str(message),
            Self::Stream(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for AudioSinkError {}

/// The sink surface the host's playback tick pushes decoded frames
/// through (the D8 output seat): the host owns the sink's lifetime; the
/// element's volume/mute gain is applied at the push side (the sink
/// receives the samples exactly as they should sound). The real device
/// rides [`CpalSink::open_default`]; the test-double shape rides the
/// surface (the module doctest's recorder).
pub trait AudioSink {
    /// Queues interleaved `f32` samples for playback (the bounded queue
    /// drops the overflow band — [`MAX_QUEUED_SAMPLES`]).
    fn write_samples(&mut self, samples: &[f32]);

    /// Drops the queued audio (the seek/loop/pause seat — the device
    /// rides silence until the next push).
    fn flush(&mut self);
}

/// The bounded sample queue (the pure layer — the D167/D168 pure-layer
/// discipline: the device glue rides [`CpalSink`]; the queue logic is
/// unit-testable without a device).
pub(crate) struct SampleQueue {
    samples: VecDeque<f32>,
}

impl SampleQueue {
    /// Builds the empty queue.
    fn new() -> Self {
        Self {
            samples: VecDeque::new(),
        }
    }

    /// Appends up to the bound; returns the number of samples accepted
    /// (the overflow drops — the recorded device-stall band).
    fn push_bounded(&mut self, samples: &[f32]) -> usize {
        let room = MAX_QUEUED_SAMPLES.saturating_sub(self.samples.len());
        let accepted = room.min(samples.len());
        self.samples.extend(samples.iter().take(accepted).copied());
        accepted
    }

    /// Pops the next sample (silence on underrun — the callback's
    /// honest shape; the per-slot drain the typed stream callbacks
    /// ride).
    fn next_sample(&mut self) -> f32 {
        self.samples.pop_front().unwrap_or(0.0)
    }

    /// Drops the queued audio (the flush seat).
    fn flush(&mut self) {
        self.samples.clear();
    }

    /// The queued sample count (the pins' read).
    #[cfg(test)]
    fn len(&self) -> usize {
        self.samples.len()
    }
}

/// The cpal-backed sink (the D8 locked choice): a bounded sample queue
/// sits between the pushing thread (the host's playback tick) and the
/// audio callback (the known-good cpal-docs pattern — a monomorphized
/// stream builder per device sample format, [`cpal::FromSample<f32>`]
/// carrying the conversion; underrun rides silence).
pub struct CpalSink {
    queue: Arc<Mutex<SampleQueue>>,
    // The stream must stay alive for the device to keep draining the
    // queue (the drop stops the audio — the honest lifecycle).
    _stream: cpal::Stream,
}

impl AudioSink for CpalSink {
    fn write_samples(&mut self, samples: &[f32]) {
        // The poison-recovery shape: a panicked producer/consumer must
        // not silence the output seat (the queue data stays sound —
        // f32 carries no invariant beyond the bound).
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push_bounded(samples);
    }

    fn flush(&mut self) {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.flush();
    }
}

impl CpalSink {
    /// Opens the host's default output device and starts the stream (the
    /// D8 seat): every failure shape fails closed ([`AudioSinkError`]) —
    /// the host degrades honestly (the element clock still advances —
    /// the D26 report-and-continue posture the tick rides).
    pub fn open_default() -> Result<Self, AudioSinkError> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| {
            AudioSinkError::NoDevice("the audio host carries no default output device".to_owned())
        })?;
        let config = device.default_output_config().map_err(|err| {
            AudioSinkError::NoDevice(format!(
                "the default output device carries no default output config: {err}"
            ))
        })?;
        let queue = Arc::new(Mutex::new(SampleQueue::new()));
        let stream = build_output_stream(&device, &config, Arc::clone(&queue))?;
        stream.play().map_err(|err| {
            AudioSinkError::Stream(format!("the output stream could not start: {err}"))
        })?;
        Ok(Self {
            queue,
            _stream: stream,
        })
    }
}

/// Builds the typed output stream for the device's sample format (the
/// known-good cpal-docs pattern — the per-format monomorphization with
/// the `FromSample<f32>` conversion band; an unknown format fails
/// closed).
fn build_output_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<Mutex<SampleQueue>>,
) -> Result<cpal::Stream, AudioSinkError> {
    let stream_config = config.config();
    let err = |err: cpal::StreamError| {
        eprintln!("rowser-media: the audio output stream errored: {err}");
    };
    match config.sample_format() {
        cpal::SampleFormat::F32 => {
            build_typed_stream::<f32, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        cpal::SampleFormat::F64 => {
            build_typed_stream::<f64, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        cpal::SampleFormat::I16 => {
            build_typed_stream::<i16, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        cpal::SampleFormat::U16 => {
            build_typed_stream::<u16, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        cpal::SampleFormat::I32 => {
            build_typed_stream::<i32, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        cpal::SampleFormat::U32 => {
            build_typed_stream::<u32, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        cpal::SampleFormat::I64 => {
            build_typed_stream::<i64, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        cpal::SampleFormat::U64 => {
            build_typed_stream::<u64, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        cpal::SampleFormat::I8 => {
            build_typed_stream::<i8, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        cpal::SampleFormat::U8 => {
            build_typed_stream::<u8, _>(device, &stream_config, Arc::clone(&queue), err)
        }
        other => Err(AudioSinkError::Stream(format!(
            "the device's sample format {other:?} has no v0 conversion band"
        ))),
    }
}

/// The typed stream builder (the generic core of the per-format
/// monomorphization: the callback drains the shared queue into the
/// device-format buffer, converting through `FromSample<f32>`; underrun
/// rides silence).
fn build_typed_stream<T, E>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    queue: Arc<Mutex<SampleQueue>>,
    err: E,
) -> Result<cpal::Stream, AudioSinkError>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
    E: Fn(cpal::StreamError) + Send + 'static,
{
    device
        .build_output_stream::<T, _, _>(
            config,
            move |data: &mut [T], _| {
                let mut queue = queue
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                for slot in data.iter_mut() {
                    *slot = T::from_sample(queue.next_sample());
                }
            },
            err,
            None,
        )
        .map_err(|err| {
            AudioSinkError::Stream(format!("the output stream could not be built: {err}"))
        })
}

#[cfg(test)]
mod tests {
    // The pins reference the absent surface (the D42/D51/D55 red-first
    // shape) — they compile once the module lands.
    use super::{AudioSink, AudioSinkError, MAX_QUEUED_SAMPLES, SampleQueue};

    #[test]
    fn should_bound_the_queue_at_the_sample_cap() {
        let mut queue = SampleQueue::new();
        let oversized = vec![0.5f32; MAX_QUEUED_SAMPLES + 1_000];
        let accepted = queue.push_bounded(&oversized);
        assert_eq!(
            accepted, MAX_QUEUED_SAMPLES,
            "the overflow band drops the incoming frames (the D171 \
             size-cap posture — the bound holds)"
        );
        assert_eq!(queue.len(), MAX_QUEUED_SAMPLES);
    }

    #[test]
    fn should_drain_the_queue_with_silence_on_underrun() {
        let mut queue = SampleQueue::new();
        queue.push_bounded(&[0.25, -0.25, 0.75]);
        // The per-slot drain the typed stream callbacks ride (the
        // underrun band rides silence — the honest shape).
        let drained: Vec<f32> = (0..5).map(|_| queue.next_sample()).collect();
        assert_eq!(
            drained,
            [0.25, -0.25, 0.75, 0.0, 0.0],
            "the underrun band rides silence (the callback's honest shape)"
        );
        assert_eq!(queue.len(), 0);
    }

    #[test]
    fn should_flush_drop_the_queued_audio() {
        let mut queue = SampleQueue::new();
        queue.push_bounded(&[1.0, 2.0, 3.0]);
        queue.flush();
        assert_eq!(
            queue.len(),
            0,
            "the flush drops the queued audio (the seek/loop/pause seat)"
        );
    }

    #[test]
    fn should_carry_the_meaningful_open_failure_messages() {
        let no_device = AudioSinkError::NoDevice("no default output device".to_owned());
        assert_eq!(no_device.to_string(), "no default output device");
        let stream = AudioSinkError::Stream("build failed".to_owned());
        assert_eq!(stream.to_string(), "build failed");
    }

    #[test]
    fn should_expose_the_sink_surface_over_a_test_double() {
        struct Recorder(Vec<f32>);
        impl AudioSink for Recorder {
            fn write_samples(&mut self, samples: &[f32]) {
                self.0.extend_from_slice(samples);
            }
            fn flush(&mut self) {
                self.0.clear();
            }
        }
        let mut sink: Box<dyn AudioSink> = Box::new(Recorder(Vec::new()));
        sink.write_samples(&[0.5, -0.5]);
        sink.flush();
        // The trait object shape rides (the host holds `Box<dyn AudioSink>`).
    }

    // The device path rides no hermetic pin (the AGENTS.md no-IO posture
    // — unit tests stay FS/IO-free): the open's success band is verified
    // by the leg's manual probe (the D130 record — the ALSA default
    // device, F32 44.1 kHz stereo, the stream build + play + pause); the
    // fail-closed band rides the error-taxonomy pin above.
}
