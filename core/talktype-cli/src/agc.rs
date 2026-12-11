const TARGET_RMS: f64 = 0.04;
const MAX_GAIN: f64 = 64.0;

/// Normalize one available PCM chunk. The caller supplies finite full-scale samples.
pub fn apply(chunk: &mut [f32]) {
    let mut energy = 0.0;
    let mut peak = 0.0_f64;
    for &sample in chunk.iter() {
        let sample = f64::from(sample);
        energy += sample * sample;
        peak = peak.max(sample.abs());
    }
    if peak == 0.0 {
        return;
    }
    let rms = (energy / chunk.len() as f64).sqrt();
    let gain = (TARGET_RMS / rms).min(MAX_GAIN).min(1.0 / peak);
    for sample in chunk {
        *sample = (f64::from(*sample) * gain) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_rms_caps_gain_and_preserves_silence_and_headroom() {
        for (input, expected) in [(0.0, 0.0), (0.0001, 0.0064), (0.005, 0.04), (0.5, 0.04)] {
            let mut chunk = [input, -input];
            apply(&mut chunk);
            assert!((chunk[0] - expected).abs() < 1e-6);
            assert_eq!(chunk[1], -chunk[0]);
        }

        let mut impulse = [0.0; 1600];
        impulse[0] = 0.25;
        apply(&mut impulse);
        assert_eq!(impulse[0], 1.0);
    }
}
