//! Microphone capture into a lock-free ring buffer, resampled to 16 kHz mono.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use sherpa_onnx::LinearResampler;

use crate::Result;

pub const SAMPLE_RATE: u32 = 16_000;
/// Capacity of the ring: how long the decoder or the typing may stall.
const RING_SECONDS: usize = 30;

pub struct Mic {
    _stream: cpal::Stream,
    ring: rtrb::Consumer<f32>,
    resampler: LinearResampler,
    overflowed: Arc<AtomicBool>,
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
        let overflowed = Arc::new(AtomicBool::new(false));
        let flag = overflowed.clone();
        let stream = match format {
            SampleFormat::F32 => capture::<f32>(&device, config, producer, flag)?,
            SampleFormat::I16 => capture::<i16>(&device, config, producer, flag)?,
            SampleFormat::I32 => capture::<i32>(&device, config, producer, flag)?,
            SampleFormat::U8 => capture::<u8>(&device, config, producer, flag)?,
            other => return Err(format!("unsupported sample format {other}").into()),
        };
        stream.play()?;
        Ok(Self {
            _stream: stream,
            ring,
            resampler: resampler(rate)?,
            overflowed,
        })
    }

    /// Everything captured since the last call. `flush` also drains the
    /// resampler's tail; use it once, at the end.
    pub fn read(&mut self, flush: bool) -> Vec<f32> {
        if self.overflowed.swap(false, Ordering::Relaxed) {
            eprintln!("\naudio buffer overflowed; some speech was lost");
        }
        let mut samples = Vec::with_capacity(self.ring.slots());
        while let Ok(sample) = self.ring.pop() {
            samples.push(sample);
        }
        self.resampler.resample(&samples, flush)
    }
}

fn resampler(rate: u32) -> Result<LinearResampler> {
    LinearResampler::create(rate as i32, SAMPLE_RATE as i32)
        .ok_or_else(|| format!("cannot resample from {rate} Hz").into())
}

fn capture<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut ring: rtrb::Producer<f32>,
    overflowed: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    Ok(device.build_input_stream(
        config,
        // Real-time thread: no allocation, no locks.
        move |data: &[T], _: &_| {
            for frame in data.chunks_exact(channels) {
                let sum: f32 = frame.iter().map(|&s| f32::from_sample_(s)).sum();
                if ring.push(sum / channels as f32).is_err() {
                    overflowed.store(true, Ordering::Relaxed);
                }
            }
        },
        |err| eprintln!("\naudio stream: {err}"),
        None,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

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
