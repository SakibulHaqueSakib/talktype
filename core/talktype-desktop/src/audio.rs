//! Microphone capture into a lock-free ring buffer, resampled to 16 kHz mono.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use sherpa_onnx::LinearResampler;

use crate::Result;

pub use talktype_engine::SAMPLE_RATE;
/// Capacity of the ring: how long the decoder or the typing may stall.
const RING_SECONDS: usize = 30;

/// What the capture callback publishes besides the samples: the count of
/// hardware frames captured so far, and whether an anchor could not be queued.
struct Clock {
    base: Instant,
    /// Hardware frames captured up to the end of the last block.
    frames: AtomicU64,
    lost: AtomicBool,
}

/// One block as the callback saw it: where its first sample is on the 16 kHz
/// timeline and when, on this machine's clock, it was captured.
#[derive(Clone, Copy)]
struct Anchor {
    start: u64,
    period_ns: u64,
    /// Nanoseconds after the clock's base, or `NO_STAMP`.
    at: i64,
}

const NO_STAMP: i64 = i64::MIN;
/// Allowed difference between a block's timestamp and the frame count's
/// prediction, on top of the block, and the same margin for filter latency.
const SLACK: Duration = Duration::from_millis(5);
/// How far past the last block a time is still placed by its clock. The
/// capture loop reads the keyboard some time after it reads the microphone.
const AHEAD: Duration = Duration::from_millis(250);
/// Blocks kept: far more than the FIFO holds.
const RETAINED: usize = 512;
/// One 16 kHz sample.
const SAMPLE_NS: i128 = 62_500;

struct Placed {
    start: u64,
    period_ns: i64,
    at: Option<i64>,
    /// The timestamp does not follow from the previous block's by the frames
    /// between them (or is missing, or an anchor was lost before it): time
    /// before and after cannot be joined.
    jump: bool,
}

/// The timestamps of the retained blocks, so that events from elsewhere (a key
/// press) are placed by the block they fell in and never by a later one.
pub struct SampleClock {
    base: Instant,
    anchors: std::collections::VecDeque<Placed>,
    lost: bool,
}

impl SampleClock {
    fn new(base: Instant) -> Self {
        Self {
            base,
            anchors: Default::default(),
            lost: false,
        }
    }

    fn push(&mut self, anchor: Anchor, lost: bool) {
        let at = (anchor.at != NO_STAMP).then_some(anchor.at);
        let period_ns = anchor.period_ns as i64;
        let tolerance = |previous: &Placed| previous.period_ns + SLACK.as_nanos() as i64;
        let jump = std::mem::take(&mut self.lost)
            || lost
            || match (self.anchors.back(), at) {
                (_, None) => true,
                (None, Some(_)) => false,
                (Some(previous), Some(at)) => previous.at.is_none_or(|before| {
                    (at - before - previous.period_ns).abs() > tolerance(previous)
                }),
            };
        self.anchors.push_back(Placed {
            start: anchor.start,
            period_ns,
            at,
            jump,
        });
        if self.anchors.len() > RETAINED {
            self.anchors.pop_front();
        }
    }

    /// CPAL backends expose one timestamp per block. Include the block's
    /// duration and the resampling filter margin in the uncertain interval.
    pub fn uncertainty(&self) -> Duration {
        self.anchors.back().map_or(Duration::ZERO, |last| {
            Duration::from_nanos(last.period_ns as u64) + SLACK
        })
    }

    fn nanos(&self, when: Instant) -> i128 {
        nanos_from(self.base, when)
    }

    /// The block `when` (nanoseconds after the base) falls in, if it can be
    /// projected from it.
    fn block(&self, when: i128) -> Option<usize> {
        let i = self
            .anchors
            .iter()
            .rposition(|block| block.at.is_some_and(|at| i128::from(at) <= when))?;
        let block = &self.anchors[i];
        let past = when - i128::from(block.at?);
        let ahead = block.period_ns as i128 + AHEAD.as_nanos() as i128;
        (i + 1 < self.anchors.len() || past <= ahead).then_some(i)
    }

    fn project(&self, block: usize, when: i128) -> Option<u64> {
        let block = &self.anchors[block];
        let index = i128::from(block.start) + (when - i128::from(block.at?)).div_euclid(SAMPLE_NS);
        u64::try_from(index).ok()
    }

    /// Whether the blocks from `lo` to `hi` and the one after join up.
    fn continuous(&self, lo: usize, hi: usize) -> bool {
        let end = (hi + 1).min(self.anchors.len() - 1);
        !self.anchors.range(lo + 1..=end).any(|block| block.jump)
    }

    /// The samples an edge at `at` may be at, given the source's own `error`:
    /// the first and the last. None when its time is before the stream, past
    /// what the clock supports, or next to a discontinuity.
    pub fn place(&self, at: Instant, error: Duration) -> Option<(u64, u64)> {
        let at = self.nanos(at);
        let own = Duration::from_nanos(self.anchors[self.block(at)?].period_ns as u64) + SLACK;
        let margin = (error + own).as_nanos() as i128;
        let (first, last) = (at - margin, at + margin + SAMPLE_NS - 1);
        let (lo, hi) = (self.block(first)?, self.block(last)?);
        self.continuous(lo, hi)
            .then(|| Some((self.project(lo, first)?, self.project(hi, last)?)))
            .flatten()
    }

    /// The sample being captured at `when`, if it can be placed.
    pub fn index_at(&self, when: Instant) -> Option<u64> {
        let when = self.nanos(when);
        let block = self.block(when)?;
        self.continuous(block, block)
            .then(|| self.project(block, when))
            .flatten()
    }
}

fn nanos_from(base: Instant, when: Instant) -> i128 {
    match when.checked_duration_since(base) {
        Some(after) => after.as_nanos() as i128,
        None => -(base.duration_since(when).as_nanos() as i128),
    }
}

#[derive(Debug, PartialEq)]
pub struct AudioChunk {
    pub start: u64,
    pub samples: Vec<f32>,
    /// A loss ended here, even if it is shorter than one output sample.
    pub after_loss: bool,
}

struct Frame {
    index: u64,
    sample: f32,
}

pub struct Mic {
    _stream: cpal::Stream,
    ring: rtrb::Consumer<Frame>,
    anchors: rtrb::Consumer<Anchor>,
    stamps: SampleClock,
    resampler: LinearResampler,
    /// The device's rate.
    rate: u32,
    next_frame: u64,
    next_sample: u64,
    clock: Arc<Clock>,
    stream_failed: Arc<AtomicBool>,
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
        if rate == 0 || config.channels == 0 {
            return Err(format!(
                "invalid microphone format: {rate} Hz, {} channels",
                config.channels
            )
            .into());
        }
        let (producer, ring) = rtrb::RingBuffer::new(rate as usize * RING_SECONDS);
        let (anchor_tx, anchors) = rtrb::RingBuffer::new(4 * RETAINED);
        let clock = Arc::new(Clock {
            base: Instant::now(),
            frames: AtomicU64::new(0),
            lost: AtomicBool::new(false),
        });
        let stamps = SampleClock::new(clock.base);
        let shared = clock.clone();
        let stream_failed = Arc::new(AtomicBool::new(false));
        let failed = stream_failed.clone();
        let stream = match format {
            SampleFormat::F32 => {
                capture::<f32>(&device, config, (producer, anchor_tx), shared, failed)?
            }
            SampleFormat::I16 => {
                capture::<i16>(&device, config, (producer, anchor_tx), shared, failed)?
            }
            SampleFormat::I32 => {
                capture::<i32>(&device, config, (producer, anchor_tx), shared, failed)?
            }
            SampleFormat::U8 => {
                capture::<u8>(&device, config, (producer, anchor_tx), shared, failed)?
            }
            other => return Err(format!("unsupported sample format {other}").into()),
        };
        stream.play()?;
        Ok(Self {
            _stream: stream,
            ring,
            anchors,
            stamps,
            resampler: resampler(rate)?,
            rate,
            next_frame: 0,
            next_sample: 0,
            clock,
            stream_failed,
        })
    }

    /// Where the sample captured at `when` is among those that `read` has
    /// returned and will return, counting from the first. None before the
    /// first block has come in.
    pub fn sample_clock(&self) -> Option<&SampleClock> {
        (!self.stamps.anchors.is_empty()).then_some(&self.stamps)
    }

    /// Return contiguous blocks on the absolute 16 kHz timeline. A gap resets
    /// the filter so no output incorporates input from across the gap.
    pub fn read(&mut self, flush: bool) -> Result<Vec<AudioChunk>> {
        // Take the published counter first. All successfully inserted frames
        // below it are available to this drain, even if capture has since added
        // newer frames. This also locates any gap at the tail of the drain.
        let published = self.clock.frames.load(Ordering::Acquire);
        let lost = self.clock.lost.swap(false, Ordering::AcqRel);
        self.stamps.lost |= lost;
        while let Ok(anchor) = self.anchors.pop() {
            self.stamps.push(anchor, false);
        }
        let mut output = Vec::new();
        for block in drain(&mut self.ring, || {}) {
            if block.start != self.next_frame {
                self.skip_gap(block.start, &mut output)?;
            }
            self.next_frame = block.start + block.samples.len() as u64;
            let samples = self.resampler.resample(&block.samples, false);
            self.append(&mut output, samples);
        }
        if self.next_frame < published {
            self.skip_gap(published, &mut output)?;
        }
        if flush {
            self.flush(&mut output);
        }
        if self.stream_failed.load(Ordering::Acquire) {
            return Err("microphone reported an unindexed capture loss".into());
        }
        Ok(output)
    }

    fn skip_gap(&mut self, next: u64, output: &mut Vec<AudioChunk>) -> Result<()> {
        self.flush(output);
        self.resampler = resampler(self.rate)?;
        self.next_frame = next;
        self.next_sample = scale(next, self.rate);
        output.push(AudioChunk {
            start: self.next_sample,
            samples: Vec::new(),
            after_loss: true,
        });
        Ok(())
    }

    fn flush(&mut self, output: &mut Vec<AudioChunk>) {
        let mut tail = self.resampler.resample(&[], true);
        tail.truncate(scale(self.next_frame, self.rate).saturating_sub(self.next_sample) as usize);
        self.append(output, tail);
    }

    fn append(&mut self, output: &mut Vec<AudioChunk>, samples: Vec<f32>) {
        if !samples.is_empty() {
            let start = self.next_sample;
            self.next_sample += samples.len() as u64;
            output.push(AudioChunk {
                start,
                samples,
                after_loss: false,
            });
        }
    }
}

/// Snapshot the number of frames to drain. Only the per-frame indices describe
/// gaps: the producer can push and drop more frames while we drain.
fn drain(ring: &mut rtrb::Consumer<Frame>, mut popped: impl FnMut()) -> Vec<AudioChunk> {
    let mut blocks: Vec<AudioChunk> = Vec::new();
    for _ in 0..ring.slots() {
        let Ok(frame) = ring.pop() else { break };
        if blocks
            .last()
            .is_none_or(|b| b.start + b.samples.len() as u64 != frame.index)
        {
            blocks.push(AudioChunk {
                start: frame.index,
                samples: Vec::new(),
                after_loss: false,
            });
        }
        blocks.last_mut().unwrap().samples.push(frame.sample);
        popped();
    }
    blocks
}

fn scale(frames: u64, rate: u32) -> u64 {
    frames * u64::from(SAMPLE_RATE) / u64::from(rate)
}

/// Count hardware frames even when the ring is full.
fn fill<T: SizedSample>(
    ring: &mut rtrb::Producer<Frame>,
    data: &[T],
    channels: usize,
    next: &mut u64,
) where
    f32: FromSample<T>,
{
    for frame in data.chunks_exact(channels) {
        let sum: f32 = frame.iter().map(|&s| f32::from_sample_(s)).sum();
        let _ = ring.push(Frame {
            index: *next,
            sample: sum / channels as f32,
        });
        *next += 1;
    }
}

fn resampler(rate: u32) -> Result<LinearResampler> {
    LinearResampler::create(rate as i32, SAMPLE_RATE as i32)
        .ok_or_else(|| format!("cannot resample from {rate} Hz").into())
}

fn capture<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    (mut ring, mut anchors): (rtrb::Producer<Frame>, rtrb::Producer<Anchor>),
    clock: Arc<Clock>,
    stream_failed: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    let mut frames = 0_u64;
    Ok(device.build_input_stream(
        config,
        // Real-time thread: no allocation, no locks.
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let now = Instant::now();
            let stamp = info.timestamp();
            let delay = stamp.callback.duration_since(stamp.capture);
            let captured = (stamp.capture != cpal::StreamInstant::ZERO)
                .then(|| now.checked_sub(delay))
                .flatten();
            let first = frames;
            fill(&mut ring, data, channels, &mut frames);
            let anchor = Anchor {
                start: scale(first, rate),
                period_ns: ((frames - first) as f64 / f64::from(rate) * 1e9) as u64,
                at: captured.map_or(NO_STAMP, |at| nanos_from(clock.base, at) as i64),
            };
            if anchors.push(anchor).is_err() {
                clock.lost.store(true, Ordering::Release);
            }
            clock.frames.store(frames, Ordering::Release);
        },
        move |err| {
            stream_failed.store(true, Ordering::Release);
            eprintln!("\naudio stream: {err}");
        },
        None,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_on_both_sides_of_a_frame_pushed_during_drain() {
        let (mut producer, mut ring) = rtrb::RingBuffer::new(4);
        let mut next = 0;
        fill(&mut producer, &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0], 1, &mut next);
        let mut pushed = false;
        let first = drain(&mut ring, || {
            if !pushed {
                pushed = true;
                fill(&mut producer, &[6.0, 7.0], 1, &mut next);
            }
        });
        assert_eq!(
            first,
            [AudioChunk {
                start: 0,
                samples: vec![0.0, 1.0, 2.0, 3.0],
                after_loss: false,
            }]
        );
        fill(&mut producer, &[8.0], 1, &mut next);
        assert_eq!(
            drain(&mut ring, || {}),
            [
                AudioChunk {
                    start: 6,
                    samples: vec![6.0],
                    after_loss: false,
                },
                AudioChunk {
                    start: 8,
                    samples: vec![8.0],
                    after_loss: false,
                },
            ]
        );
        assert_eq!(next, 9);
        assert_eq!(scale(441, 44_100), 160);
    }

    /// Blocks of 160 samples (10 ms) from sample 16 000 at 1.0 s, as the
    /// callback would stamp them, with `skew_ms` added to every timestamp from
    /// block `from` on.
    fn blocks(base: Instant, n: u64, from: u64, skew_ms: i64) -> SampleClock {
        let mut clock = SampleClock::new(base);
        for i in 0..n {
            let skew = if i >= from { skew_ms * 1_000_000 } else { 0 };
            clock.push(
                Anchor {
                    start: 16_000 + 160 * i,
                    period_ns: 10_000_000,
                    at: 1_000_000_000 + 10_000_000 * i as i64 + skew,
                },
                false,
            );
        }
        clock
    }

    #[test]
    fn the_clock_places_an_instant_among_the_samples() {
        let base = Instant::now();
        let clock = blocks(base, 20, 0, 0);
        let at = |ms: u64| clock.index_at(base + Duration::from_millis(ms));
        assert_eq!(at(1000), Some(16_000));
        assert_eq!(at(1055), Some(16_880));
        assert_eq!(at(1250), Some(20_000), "not arrived yet");
        assert_eq!(at(900), None, "before the stream began");
        assert_eq!(at(1600), None, "long after the last block");
        assert_eq!(
            clock.place(base + Duration::from_millis(1100), Duration::ZERO),
            // 10 ms block and 5 ms slack each way.
            Some((17_600 - 240, 17_600 + 240))
        );
    }

    #[test]
    fn a_later_timestamp_jump_does_not_move_an_earlier_edge() {
        let base = Instant::now();
        let at = |ms: u64| base + Duration::from_millis(ms);
        // From block 15 (1.15 s) the timestamps run 80 ms late.
        let jumped = blocks(base, 30, 15, 80);
        let steady = blocks(base, 30, 99, 0);
        let early = Duration::from_millis(1);
        assert_eq!(
            jumped.place(at(1050), early),
            steady.place(at(1050), early),
            "an edge before the jump is placed by the blocks before it"
        );
        assert!(jumped.place(at(1050), early).is_some());
        // Next to the jump, or in the gap it opens, nothing is placed.
        for ms in [1140, 1145, 1150, 1170, 1220] {
            assert_eq!(jumped.place(at(ms), early), None, "{ms} ms");
        }
        // After it, the new timestamps hold.
        assert!(jumped.place(at(1300), early).is_some());
        assert_eq!(jumped.index_at(at(1170)), None);
    }

    #[test]
    fn a_missing_timestamp_or_a_lost_anchor_is_a_discontinuity() {
        let base = Instant::now();
        let mut clock = blocks(base, 10, 99, 0);
        let anchor = |i: u64, at| Anchor {
            start: 16_000 + 160 * i,
            period_ns: 10_000_000,
            at,
        };
        clock.push(anchor(10, NO_STAMP), false);
        clock.push(anchor(11, 1_110_000_000), false);
        clock.push(anchor(12, 1_120_000_000), true);
        clock.push(anchor(13, 1_130_000_000), false);
        let at = |ms: u64| base + Duration::from_millis(ms);
        assert!(clock.index_at(at(1050)).is_some());
        for ms in [1095, 1105, 1115] {
            assert_eq!(clock.index_at(at(ms)), None, "{ms} ms");
        }
        // Inside the block that follows the lost anchor, its own stamp holds.
        assert!(clock.index_at(at(1125)).is_some());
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
