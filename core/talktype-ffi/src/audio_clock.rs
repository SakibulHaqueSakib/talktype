use std::collections::VecDeque;

use talktype_engine::{Mark, SAMPLE_RATE};

use crate::TimedKey;

const NS_PER_SAMPLE: u64 = 1_000_000_000 / SAMPLE_RATE as u64;

#[derive(Default)]
pub struct CaptureClock {
    /// The next sample index in the current session.
    pub position: i64,
    captured_ns: Option<u64>,
    keys: VecDeque<TimedKey>,
}

impl CaptureClock {
    pub fn key(&mut self, key: TimedKey) -> Option<(i64, Mark)> {
        if let Some(captured) = self.captured_ns
            && key.at_ns <= captured
        {
            let late = captured - key.at_ns;
            let at = (self.position - (late / NS_PER_SAMPLE) as i64).max(0);
            // The engine sees the original position and can cancel a down
            // that arrived too late to keep its audio out of dictation.
            #[cfg(target_os = "android")]
            talktype_engine::perf::log(&format!(
                "edge={:?} sample={at} consumed_sample={} late_ms={:.2}",
                key.action,
                self.position,
                late as f64 / 1_000_000.0,
            ));
            return Some((at, key.mark()));
        }
        self.keys.push_back(key);
        None
    }

    pub fn frame(&mut self, count: usize, captured_ns: u64) -> Vec<(i64, Mark)> {
        let start = captured_ns.saturating_sub(count as u64 * NS_PER_SAMPLE);
        let mut marks = Vec::new();
        while self
            .keys
            .front()
            .is_some_and(|key| key.at_ns <= captured_ns)
        {
            let key = self.keys.pop_front().unwrap();
            let offset = key.at_ns.saturating_sub(start).div_ceil(NS_PER_SAMPLE);
            let at = self.position + offset as i64;
            #[cfg(target_os = "android")]
            talktype_engine::perf::log(&format!(
                "edge={:?} sample={at} chunk_end_sample={} late_ms=0",
                key.action,
                self.position + count as i64,
            ));
            marks.push((at, key.mark()));
        }
        self.position += count as i64;
        self.captured_ns = Some(captured_ns);
        marks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CommandAction;

    fn key(action: CommandAction, sample: u64) -> TimedKey {
        TimedKey {
            action,
            at_ns: sample * NS_PER_SAMPLE,
            editor: 1,
            said: None,
        }
    }

    #[test]
    fn edges_wait_for_the_frame_and_land_inside_it() {
        let mut clock = CaptureClock::default();
        assert!(clock.key(key(CommandAction::Down, 650)).is_none());
        assert!(clock.frame(400, 400 * NS_PER_SAMPLE).is_empty());
        assert!(clock.key(key(CommandAction::Up, 800)).is_none());
        let marks = clock.frame(400, 800 * NS_PER_SAMPLE);
        assert!(matches!(
            marks.as_slice(),
            [(650, Mark::Down { .. }), (800, Mark::Up { .. })]
        ));
    }

    #[test]
    fn a_late_edge_retains_its_original_sample_index() {
        let mut clock = CaptureClock::default();
        clock.frame(400, 400 * NS_PER_SAMPLE);
        assert!(matches!(
            clock.key(key(CommandAction::Cancel, 398)),
            Some((398, Mark::Cancel))
        ));
    }
}
