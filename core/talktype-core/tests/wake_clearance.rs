//! Golden tests for wake clearance (plan §3.2) with the real "Hey TalkType" detector's
//! `W` and `D` (G9, `tools/wake/README.md`): the phrase is never typed, and nothing is typed
//! before the detector has had its say, on a clock in milliseconds like the engine's.

use talktype_core::{
    Capture, CommitPolicy, Config, Event, Language, SinkAck, TextOpKind, WakeClearance, Word,
};

const WAKE: WakeClearance = WakeClearance::HEY_TALKTYPE;
const STEP: u64 = 80;
/// Words as (text, start, end) in ms: dictation, a pause, the phrase, then the next dictation.
const SPEECH: [(&str, u64, u64); 5] = [
    ("keep", 0, 450),
    ("this", 450, 900),
    ("hey", 1_500, 1_800),
    ("talktype", 1_800, 2_500),
    ("after", 4_000, 4_400),
];
const PHRASE_START: u64 = 1_500;
const PHRASE_END: u64 = 2_500;

/// Run the clock to `until`, with a detector that fires `latency` after the phrase ends (if
/// `says_it`) and a recognizer that gives timestamps (or, if not, shows each word `lag` after
/// it ends). Returns (everything committed, the clock at each commit).
fn drive(
    latency: u64,
    says_it: bool,
    timestamps: bool,
    lag: u64,
    until: u64,
) -> (String, Vec<(u64, String)>) {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: Some(WAKE),
            language: Language::English,
            ..Config::default()
        },
    );
    let mut commits = Vec::new();
    // When the engine restarted its recognizer: it hears only what comes after.
    let mut restart = None;
    let mut t = 0;
    let deliver =
        |policy: &mut CommitPolicy, at: u64, event: Event, commits: &mut Vec<(u64, String)>| {
            let mut next = policy.handle(event);
            while let Some(op) = next {
                let delivered = match &op.kind {
                    TextOpKind::Commit { stable, .. } => {
                        commits.push((at, stable.clone()));
                        stable.clone()
                    }
                    _ => String::new(),
                };
                next = policy.handle(Event::Sink(SinkAck::Ack {
                    seq: op.seq,
                    delivered,
                }));
            }
        };
    while t <= until {
        t += STEP;
        // The detector first: a fire is published before the watermark passes it.
        if says_it && restart.is_none() && t >= PHRASE_END + latency {
            restart = Some(t);
            deliver(&mut policy, t, Event::WakeFired(PHRASE_START), &mut commits);
        }
        // The recognizer has heard what is over (and, without timestamps, a little later).
        let seen = if timestamps { 0 } else { lag };
        let capture: Capture = policy.capture();
        let words: Vec<Word> = SPEECH
            .iter()
            .skip(capture.committed_words)
            .filter(|(_, start, end)| end + seen <= t && restart.is_none_or(|from| *start >= from))
            .map(|&(text, start, end)| Word {
                text: text.into(),
                timestamps: timestamps.then_some(start..end),
                first_seen: end + seen,
            })
            .collect();
        deliver(
            &mut policy,
            t,
            Event::Hypothesis(capture, words),
            &mut commits,
        );
        deliver(&mut policy, t, Event::WakeProcessed(t), &mut commits);
    }
    deliver(&mut policy, t, Event::Stop, &mut commits);
    deliver(&mut policy, t, Event::WakeDrained, &mut commits);
    (policy.ledger().trim().to_owned(), commits)
}

#[test]
fn the_constants_are_the_measured_ones() {
    // From tools/wake/eval_g9.py on held-out synthetic voices; the engine reads the same pair from wake.bin.
    assert_eq!(WAKE.max_phrase_duration, 1_530);
    assert_eq!(WAKE.detector_latency, 330);
}

#[test]
fn the_phrase_is_never_typed_whenever_the_detector_fires_within_d() {
    // Fast (one step), the median (130 ms), the p99 (D) and its worst allowed case.
    for latency in [0, STEP, 130, 290, WAKE.detector_latency] {
        for (timestamps, lag) in [(true, 0), (false, 100), (false, 400)] {
            let (typed, commits) = drive(latency, true, timestamps, lag, 7_000);
            let all: String = commits.iter().map(|(_, text)| text.as_str()).collect();
            assert!(
                !all.contains("hey") && !all.contains("talktype"),
                "latency {latency}, timestamps {timestamps}: typed {all:?}"
            );
            assert_eq!(
                typed, "keep this after",
                "latency {latency}, timestamps {timestamps}"
            );
        }
    }
}

#[test]
fn nothing_is_typed_before_the_detector_has_covered_the_word_and_a_phrase_after_it() {
    let (_, commits) = drive(130, true, true, 0, 7_000);
    for (at, text) in &commits {
        // Every word committed ended by 900 ms at the latest: the clock must have passed it + W + D.
        let last_end = if text.contains("this") { 900 } else { 450 };
        assert!(
            *at >= last_end + WAKE.max_phrase_duration + WAKE.detector_latency,
            "{text:?} was typed at {at} ms"
        );
    }
}

#[test]
fn without_the_wake_word_the_same_speech_is_typed_in_full_and_sooner() {
    let (typed, commits) = drive(130, false, true, 0, 7_000);
    assert_eq!(typed, "keep this hey talktype after");
    // The phrase is dictation when nothing fired, and it waited its W + D too.
    assert!(
        commits
            .iter()
            .all(|(at, _)| *at >= 450 + WAKE.max_phrase_duration + WAKE.detector_latency)
    );
}

#[test]
fn a_late_fire_is_what_clearance_guards_against() {
    // Past D the rule no longer holds: with a detector 1.5 s late, "hey" and "talktype" can be typed first.
    let (_, commits) = drive(2_000, true, true, 0, 7_000);
    let all: String = commits.iter().map(|(_, text)| text.as_str()).collect();
    assert!(all.contains("hey"), "{all:?}");
}

#[test]
fn a_resumed_session_starts_its_clock_where_the_parked_policy_left_it() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: Some(WAKE),
            ..Config::default()
        },
    );
    policy.handle(Event::WakeProcessed(61_000));
    policy.handle(Event::WakeProcessed(500)); // a clock that restarted at 0 would not move it back
    assert_eq!(policy.wake_watermark(), 61_000);
}
