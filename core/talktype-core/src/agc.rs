//! Smoothed streaming gain for quiet microphones. Feed it 100 ms chunks of
//! 16 kHz mono audio, one `Agc` per stream.

const TARGET_RMS: f64 = 0.04;
const MAX_GAIN: f64 = 64.0;
const NOISE_FLOOR: f64 = 0.00012;
const HEALTHY_PEAK: f64 = 0.020;

pub struct Agc {
    gain: f64,
    recent_peak: f64,
}

impl Default for Agc {
    fn default() -> Self {
        Self {
            gain: 1.0,
            recent_peak: 0.0,
        }
    }
}

impl Agc {
    /// Adapt once per 100 ms PCM chunk and ramp the gain across its samples.
    pub fn apply(&mut self, chunk: &mut [f32]) {
        let mut energy = 0.0;
        let mut peak = 0.0_f64;
        for &sample in chunk.iter() {
            let sample = f64::from(sample);
            energy += sample * sample;
            peak = peak.max(sample.abs());
        }
        let rms = (energy / chunk.len() as f64).sqrt();
        self.recent_peak = (self.recent_peak * 0.99).max(peak);
        let desired = if rms >= NOISE_FLOOR && self.recent_peak < HEALTHY_PEAK {
            (TARGET_RMS / rms).clamp(1.0, MAX_GAIN)
        } else {
            1.0
        };
        let rate = if desired > self.gain { 0.5 } else { 0.25 };
        let previous = self.gain.min(1.0 / peak);
        self.gain = (self.gain + rate * (desired - self.gain)).min(1.0 / peak);
        let step = (self.gain - previous) / chunk.len() as f64;
        for (index, sample) in chunk.iter_mut().enumerate() {
            let gain = previous + step * (index + 1) as f64;
            *sample = (f64::from(*sample) * gain) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gates_noise_and_ramps_quiet_speech_with_headroom() {
        let mut agc = Agc::default();
        let mut noise = [0.00001; 1600];
        agc.apply(&mut noise);
        assert_eq!(noise, [0.00001; 1600]);

        let mut quiet = [0.0005; 1600];
        agc.apply(&mut quiet);
        assert!(quiet[0] < 0.001 && quiet[1599] > 0.01);

        let mut loud = [0.8; 1600];
        agc.apply(&mut loud);
        assert!(loud.iter().all(|&sample| sample <= 1.0));
        assert_eq!(loud[1599], 1.0);
    }
}
