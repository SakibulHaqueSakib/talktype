//! Microphone capture into a lock-free ring buffer, resampled to 16 kHz mono.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use sherpa_onnx::LinearResampler;

use crate::Result;

pub use talktype_engine::SAMPLE_RATE;
/// Capacity of the ring: how long the decoder or the typing may stall.
const RING_SECONDS: usize = 30;

/// Where the stream's samples were on this machine's clock, so that events
/// from elsewhere (a key press) can be placed among them. The capture callback
/// writes it, once per block, and nobody else does; a sequence number lets a
/// reader tell when it saw half an update.
struct Clock {
    base: Instant,
    seq: AtomicU64,
    /// Samples (at 16 kHz) captured up to the end of the last block.
    end: AtomicU64,
    /// When that was, in nanoseconds after `base`.
    at: AtomicU64,
}

impl Clock {
    fn set(&self, end: u64, at: Duration) {
        self.seq.fetch_add(1, Ordering::AcqRel);
        self.end.store(end, Ordering::Release);
        self.at.store(at.as_nanos() as u64, Ordering::Release);
        self.seq.fetch_add(1, Ordering::AcqRel);
    }

    fn get(&self) -> Option<(u64, u64)> {
        loop {
            let before = self.seq.load(Ordering::Acquire);
            if before == 0 {
                return None;
            }
            let pair = (
                self.end.load(Ordering::Acquire),
                self.at.load(Ordering::Acquire),
            );
            if before.is_multiple_of(2) && self.seq.load(Ordering::Acquire) == before {
                return Some(pair);
            }
            std::hint::spin_loop();
        }
    }

    /// The index of the sample captured at `when`, which may be one that has
    /// not reached us yet (past the end of what was read) or one before the
    /// stream began (negative).
    fn index_at(&self, when: Instant) -> Option<i64> {
        let (end, at) = self.get()?;
        let nanos = match when.checked_duration_since(self.base) {
            Some(after) => after.as_nanos() as i128,
            None => -(self.base.duration_since(when).as_nanos() as i128),
        };
        // 16 samples per millisecond.
        Some((i128::from(end) + (nanos - i128::from(at)) / 62_500) as i64)
    }
}

pub struct Mic {
    _stream: cpal::Stream,
    ring: rtrb::Consumer<f32>,
    resampler: LinearResampler,
    /// The device's rate.
    rate: u32,
    /// Frames the ring had no room for, since `read` last said.
    lost: Arc<AtomicU64>,
    clock: Arc<Clock>,
}

impl Mic {
    /// Open the default input device and start capturing.
    pub fn open() -> Result<Self> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or("no default input device")?;
        let supported = device.default_input_config()?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let rate = config.sample_rate;
        let (producer, ring) = rtrb::RingBuffer::new(rate as usize * RING_SECONDS);
        let lost = Arc::new(AtomicU64::new(0));
        let flag = lost.clone();
        let clock = Arc::new(Clock {
            base: Instant::now(),
            seq: AtomicU64::new(0),
            end: AtomicU64::new(0),
            at: AtomicU64::new(0),
        });
        let stamps = clock.clone();
        let stream = match format {
            SampleFormat::F32 => capture::<f32>(&device, config, producer, flag, stamps)?,
            SampleFormat::I16 => capture::<i16>(&device, config, producer, flag, stamps)?,
            SampleFormat::I32 => capture::<i32>(&device, config, producer, flag, stamps)?,
            SampleFormat::U8 => capture::<u8>(&device, config, producer, flag, stamps)?,
            other => return Err(format!("unsupported sample format {other}").into()),
        };
        stream.play()?;
        Ok(Self {
            _stream: stream,
            ring,
            resampler: resampler(rate)?,
            rate,
            lost,
            clock,
        })
    }

    /// Where the sample captured at `when` is among those that `read` has
    /// returned and will return, counting from the first. None before the
    /// first block has come in.
    pub fn index_at(&self, when: Instant) -> Option<i64> {
        self.clock.index_at(when)
    }

    /// Everything captured since the last call, and how many samples (at
    /// 16 kHz) were lost after it because the ring was full. The clock counts
    /// the lost ones too: the caller adds them to its own count, so that both
    /// stay on one timeline. `flush` also drains the resampler's tail; use it
    /// once, at the end.
    pub fn read(&mut self, flush: bool) -> (Vec<f32>, u64) {
        let (samples, frames) = drain(&mut self.ring, &self.lost, || {});
        let lost = lost_samples(frames, self.rate);
        if lost > 0 {
            eprintln!("\naudio buffer overflowed; some speech was lost");
        }
        (self.resampler.resample(&samples, flush), lost)
    }
}

/// What is in the ring now, and then the frames lost since the last call.
/// A gap only opens when the ring is full, so it comes after everything in
/// the ring then; what the callback pushes once the reader has made room comes
/// after the gap. So: take no more than was there to begin with, and count the
/// gap afterwards. (The other way round, samples pushed after the gap could be
/// returned before it.) `popped` runs after each sample taken.
fn drain(
    ring: &mut rtrb::Consumer<f32>,
    lost: &AtomicU64,
    mut popped: impl FnMut(),
) -> (Vec<f32>, u64) {
    let mut samples = Vec::with_capacity(ring.slots());
    for _ in 0..ring.slots() {
        let Ok(sample) = ring.pop() else { break };
        samples.push(sample);
        popped();
    }
    (samples, lost.swap(0, Ordering::Relaxed))
}

/// Frames at the device's rate, as samples at 16 kHz.
fn lost_samples(frames: u64, rate: u32) -> u64 {
    frames * u64::from(SAMPLE_RATE) / u64::from(rate)
}

/// Mix `data` down to mono into the ring. How many frames did not fit.
fn fill<T: SizedSample>(ring: &mut rtrb::Producer<f32>, data: &[T], channels: usize) -> u64
where
    f32: FromSample<T>,
{
    let mut lost = 0;
    for frame in data.chunks_exact(channels) {
        let sum: f32 = frame.iter().map(|&s| f32::from_sample_(s)).sum();
        if ring.push(sum / channels as f32).is_err() {
            lost += 1;
        }
    }
    lost
}

fn resampler(rate: u32) -> Result<LinearResampler> {
    LinearResampler::create(rate as i32, SAMPLE_RATE as i32)
        .ok_or_else(|| format!("cannot resample from {rate} Hz").into())
}

fn capture<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut ring: rtrb::Producer<f32>,
    lost: Arc<AtomicU64>,
    clock: Arc<Clock>,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let rate = u64::from(config.sample_rate);
    let mut frames = 0_u64;
    Ok(device.build_input_stream(
        config,
        // Real-time thread: no allocation, no locks.
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let dropped = fill(&mut ring, data, channels);
            if dropped > 0 {
                lost.fetch_add(dropped, Ordering::Relaxed);
            }
            // Counts what was lost too: this is the timeline of the clock.
            frames += (data.len() / channels) as u64;
            // The block was captured `delay` before this call.
            let stamp = info.timestamp();
            let delay = stamp.callback.duration_since(stamp.capture);
            let captured = Instant::now()
                .checked_sub(delay)
                .unwrap_or_else(Instant::now);
            clock.set(
                frames * u64::from(SAMPLE_RATE) / rate,
                captured.saturating_duration_since(clock.base),
            );
        },
        |err| eprintln!("\naudio stream: {err}"),
        None,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_that_do_not_fit_are_counted_and_the_clock_counts_them_too() {
        let (mut producer, mut ring) = rtrb::RingBuffer::new(4);
        // Stereo, 3 frames fit (a ring of 4 takes 4 samples: all 3 do), then 3 more.
        let block = [0.5_f32, 0.5, 0.5, 0.5, 0.5, 0.5];
        assert_eq!(fill(&mut producer, &block, 2), 0);
        assert_eq!(fill(&mut producer, &block, 2), 2, "one fits, two do not");
        let mut kept = 0;
        while ring.pop().is_ok() {
            kept += 1;
        }
        assert_eq!(kept, 4);
        // 480 of 48 kHz frames are 160 samples at 16 kHz.
        assert_eq!(lost_samples(480, 48_000), 160);
        assert_eq!(lost_samples(441, 44_100), 160);
        assert_eq!(lost_samples(0, 48_000), 0);
    }

    #[test]
    fn samples_pushed_after_a_gap_are_never_returned_before_it() {
        let (mut producer, mut ring) = rtrb::RingBuffer::new(4);
        let lost = AtomicU64::new(0);
        // The ring fills, and two more frames are dropped: a gap after 1..=4.
        lost.fetch_add(
            fill(&mut producer, &[1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0], 1),
            Ordering::Relaxed,
        );
        assert_eq!(lost.load(Ordering::Relaxed), 2);
        // The reader is popping when the callback, with room now, pushes 7.
        let mut pushed = false;
        let (samples, frames) = drain(&mut ring, &lost, || {
            if !pushed {
                pushed = true;
                assert_eq!(fill(&mut producer, &[7.0_f32], 1), 0);
            }
        });
        assert_eq!((samples, frames), (vec![1.0, 2.0, 3.0, 4.0], 2));
        // 7 comes with the next read, after the gap, and nothing was lost then.
        assert_eq!(drain(&mut ring, &lost, || {}), (vec![7.0], 0));
    }

    #[test]
    fn the_clock_places_an_instant_among_the_samples() {
        let base = Instant::now();
        let clock = Clock {
            base,
            seq: AtomicU64::new(0),
            end: AtomicU64::new(0),
            at: AtomicU64::new(0),
        };
        assert_eq!(clock.index_at(base), None);
        // 16000 samples (one second) were in by 1.5 s after the start.
        clock.set(16_000, Duration::from_millis(1500));
        let at = |ms: u64| clock.index_at(base + Duration::from_millis(ms));
        assert_eq!(at(1500), Some(16_000));
        assert_eq!(at(1000), Some(8_000));
        assert_eq!(at(1600), Some(17_600), "not arrived yet");
        assert_eq!(at(0), Some(-8_000), "before the stream began");
    }

    fn tone(hz: f32, rate: u32) -> Vec<f32> {
        (0..rate)
            .map(|i| (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin() * 0.5)
            .collect()
    }

    /// Resample one second in uneven chunks, as the capture loop does.
    fn run(input: &[f32], rate: u32) -> Vec<f32> {
        let resampler = resampler(rate).unwrap();
        let mut out = Vec::new();
        for chunk in input.chunks(1237) {
            out.extend(resampler.resample(chunk, false));
        }
        out.extend(resampler.resample(&[], true));
        out
    }

    fn rms(samples: &[f32]) -> f32 {
        // Skip the filter's edges.
        let middle = &samples[1000..samples.len() - 1000];
        (middle.iter().map(|s| s * s).sum::<f32>() / middle.len() as f32).sqrt()
    }

    #[test]
    fn resamples_to_16k_keeping_speech_and_removing_aliases() {
        let expected = 0.5 / 2.0_f32.sqrt();
        for rate in [16_000, 44_100, 48_000] {
            let out = run(&tone(440.0, rate), rate);
            assert!(out.len().abs_diff(16_000) <= 2, "{rate}: {}", out.len());
            assert!((rms(&out) - expected).abs() < 0.01, "{rate}: {}", rms(&out));
            let crossings = out.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            assert!(crossings.abs_diff(440) <= 1, "{rate}: {crossings} Hz");
        }
        // 12 kHz is above the 8 kHz Nyquist limit and must not fold back.
        let alias = run(&tone(12_000.0, 48_000), 48_000);
        assert!(rms(&alias) < 0.02, "alias rms {}", rms(&alias));
    }
}
