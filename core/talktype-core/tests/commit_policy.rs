use talktype_core::{
    CommitPolicy, Config, Event, Language, SinkAck, TextOpKind, Translation, WakeClearance, Word,
};

const WAKE: Option<WakeClearance> = Some(WakeClearance {
    max_phrase_duration: 100,
    detector_latency: 20,
});

fn plain(words: &str, first_seen: u64) -> Event {
    Event::Hypothesis(
        words
            .split_whitespace()
            .map(|text| Word {
                text: text.into(),
                timestamps: None,
                first_seen,
            })
            .collect(),
    )
}

fn timed(words: &str) -> Event {
    Event::Hypothesis(
        words
            .split_whitespace()
            .enumerate()
            .map(|(index, text)| {
                let start = index as u64 * 10;
                Word {
                    text: text.into(),
                    timestamps: Some(start..start + 10),
                    first_seen: 100,
                }
            })
            .collect(),
    )
}

fn tent(text: &str) -> TextOpKind {
    TextOpKind::Tentative(text.into())
}

fn commit(stable: &str, rest: &str) -> TextOpKind {
    TextOpKind::Commit {
        stable: stable.into(),
        rest: rest.into(),
    }
}

fn run(policy: &mut CommitPolicy, events: impl IntoIterator<Item = Event>) -> Vec<TextOpKind> {
    let mut output = Vec::new();
    for event in events {
        let mut next = policy.handle(event);
        while let Some(op) = next {
            let delivered = match &op.kind {
                TextOpKind::Commit { stable, .. } => stable.clone(),
                _ => String::new(),
            };
            output.push(op.kind);
            next = policy.handle(Event::Sink(SinkAck::Ack {
                seq: op.seq,
                delivered,
            }));
        }
    }
    output
}

#[test]
fn timestamps_use_audio_end_two_hypotheses_and_two_words_of_lookahead() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: WAKE,
            ..Config::default()
        },
    );
    assert_eq!(
        run(
            &mut policy,
            [
                Event::WakeProcessed(129),
                timed("one two three"),
                timed("one two three"),
            ]
        ),
        [tent("one two three")]
    );
    assert_eq!(
        run(
            &mut policy,
            [
                Event::WakeProcessed(130),
                Event::WakeProcessed(200),
                Event::Endpoint,
            ]
        ),
        [commit("one", " two three"), commit(" two three", "")]
    );
}

#[test]
fn timestamp_free_clearance_keeps_the_first_observation() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: WAKE,
            ..Config::default()
        },
    );
    assert_eq!(
        run(
            &mut policy,
            [
                plain("one two three", 100),
                plain("one two three", 150),
                Event::WakeProcessed(219),
            ]
        ),
        [tent("one two three")]
    );
    assert_eq!(
        run(&mut policy, [Event::WakeProcessed(220), Event::Endpoint]),
        [commit("one", " two three"), commit(" two three", "")]
    );
}

#[test]
fn re_decode_replaces_tail_and_never_rewrites_committed_words() {
    let mut policy = CommitPolicy::new(1, Config::default());
    assert_eq!(
        run(
            &mut policy,
            [
                plain("we saw red cars", 10),
                plain("we saw blue cars", 20),
                plain("they saw black birds", 30),
                plain("they saw black birds today", 40),
                Event::Endpoint,
            ]
        ),
        [
            tent("we saw red cars"),
            commit("we saw", " blue cars"),
            tent(" black birds"),
            commit(" black", " birds today"),
            commit(" birds today", ""),
        ]
    );
    assert_eq!(policy.ledger(), "we saw black birds today");
}

#[test]
fn short_final_hypothesis_commits_after_clearance() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: WAKE,
            ..Config::default()
        },
    );
    assert_eq!(
        run(
            &mut policy,
            [
                timed("Yes"),
                timed("Yes."),
                Event::Endpoint,
                Event::WakeProcessed(129),
            ]
        ),
        [tent("Yes"), tent("Yes.")]
    );
    assert_eq!(
        run(&mut policy, [Event::WakeProcessed(130)]),
        [commit("Yes.", "")]
    );
}

#[test]
fn punctuation_hook_sees_lookahead_and_prior_commit() {
    fn format(prior: &str, stable: &str, tail: &str) -> String {
        match (prior, stable, tail) {
            ("", "hello", "next sentence") => "Hello.".into(),
            ("Hello.", "next sentence", "") => "Next sentence.".into(),
            _ => stable.into(),
        }
    }
    let mut policy = CommitPolicy::new(
        1,
        Config {
            format: Some(format),
            ..Config::default()
        },
    );
    assert_eq!(
        run(
            &mut policy,
            [
                plain("hello next sentence", 10),
                plain("hello next sentence", 20),
                Event::Endpoint,
            ]
        ),
        [
            tent("hello next sentence"),
            commit("Hello.", " next sentence"),
            commit(" Next sentence.", ""),
        ]
    );
    assert_eq!(policy.ledger(), "Hello. Next sentence.");
}

#[test]
fn wake_at_start_clears_owned_span() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: WAKE,
            ..Config::default()
        },
    );
    assert_eq!(
        run(
            &mut policy,
            [
                timed("hey talktype pause"),
                Event::WakeFired(0),
                Event::WakeProcessed(200),
            ]
        ),
        [tent("hey talktype pause"), TextOpKind::Clear]
    );
    assert!(policy.ledger().is_empty());
}

#[test]
fn wake_in_middle_replaces_owned_span_and_preserves_only_preceding_words() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: WAKE,
            ..Config::default()
        },
    );
    assert_eq!(
        run(
            &mut policy,
            [
                timed("keep this hey talktype pause"),
                Event::WakeFired(20),
                Event::WakeProcessed(139),
                Event::WakeProcessed(140),
            ]
        ),
        [
            tent("keep this hey talktype pause"),
            tent("keep this"),
            commit("keep this", "")
        ]
    );
}

#[test]
fn wake_at_end_trims_a_closed_segment_waiting_for_clearance() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: WAKE,
            ..Config::default()
        },
    );
    assert_eq!(
        run(
            &mut policy,
            [
                timed("keep this hey talktype"),
                timed("keep this hey talktype"),
                Event::WakeProcessed(130),
                Event::Endpoint,
                Event::WakeFired(20),
                Event::WakeProcessed(140),
            ]
        ),
        [
            tent("keep this hey talktype"),
            commit("keep", " this hey talktype"),
            tent(" this"),
            commit(" this", ""),
        ]
    );
    assert_eq!(policy.ledger(), "keep this");
}

#[test]
fn stop_waits_for_clearance_and_then_ends_dictation() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: WAKE,
            ..Config::default()
        },
    );
    assert_eq!(
        run(
            &mut policy,
            [
                timed("stop here"),
                Event::Stop,
                timed("ignore this"),
                Event::WakeProcessed(139),
                Event::WakeProcessed(140),
            ]
        ),
        [tent("stop here"), commit("stop here", "")]
    );
}

#[test]
fn cancel_removes_only_tentative_text() {
    let mut policy = CommitPolicy::new(1, Config::default());
    assert_eq!(
        run(
            &mut policy,
            [
                timed("keep drop this"),
                timed("keep drop this"),
                Event::Cancel,
                Event::Endpoint,
            ]
        ),
        [
            tent("keep drop this"),
            commit("keep", " drop this"),
            TextOpKind::Clear
        ]
    );
    assert_eq!(policy.ledger(), "keep");
}

#[test]
fn editor_change_preserves_preview_and_ignores_stale_ack() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(&mut policy, [timed("previous"), Event::Endpoint]);
    let old = policy.handle(timed("copy this")).unwrap();
    assert_eq!(old.editor, 1);
    assert_eq!(policy.ledger(), "previous");
    assert_eq!(policy.handle(Event::EditorChanged(2)), None);
    assert_eq!(policy.undelivered(), [" copy this"]);
    assert_eq!(policy.ledger(), "");

    let new = policy.handle(timed("here")).unwrap();
    assert_eq!(new.editor, 2);
    assert!(new.seq > old.seq);
    assert_eq!(
        policy.handle(Event::Sink(SinkAck::Ack {
            seq: old.seq,
            delivered: " copy this".into(),
        })),
        None
    );
    assert_eq!(policy.handle(Event::Endpoint), None);
    let op = policy
        .handle(Event::Sink(SinkAck::Ack {
            seq: new.seq,
            delivered: "here".into(),
        }))
        .unwrap();
    assert_eq!(op.kind, commit("here", ""));
    assert_eq!(policy.ledger(), "");
}

#[test]
fn translation_routes_source_to_preview_and_only_commits_target_text() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            translation: Some(Translation {
                target: Language::Mandarin,
                translate: |text| {
                    if text == "Hello friend today" {
                        "你好"
                    } else {
                        "再見"
                    }
                    .into()
                },
            }),
            ..Config::default()
        },
    );
    assert!(
        run(
            &mut policy,
            [timed("Hello friend today"), timed("Hello friend today")]
        )
        .is_empty()
    );
    assert_eq!(policy.preview(), "Hello friend today");
    assert_eq!(
        run(
            &mut policy,
            [Event::Endpoint, timed("Goodbye"), Event::Endpoint]
        ),
        [commit("你好", ""), commit("再見", "")]
    );
    assert_eq!(policy.preview(), "Hello friend today Goodbye");
    assert_eq!(policy.ledger(), "你好再見");
}

#[test]
fn command_key_commits_only_whole_words_before_the_cut() {
    let mut policy = CommitPolicy::new(1, Config::default());
    assert_eq!(
        run(
            &mut policy,
            [
                timed("keep this truncated command"),
                Event::CmdDown(25),
                timed("resume"),
                Event::Endpoint,
            ]
        ),
        [
            tent("keep this truncated command"),
            commit("keep this", ""),
            tent(" resume"),
            commit(" resume", "")
        ]
    );
}

#[test]
fn pause_only_defers_stable_words_and_uses_language_spacing() {
    for (language, boundary) in [
        (Language::English, " "),
        (Language::Mandarin, ""),
        (Language::Cantonese, ""),
    ] {
        let mut policy = CommitPolicy::new(
            1,
            Config {
                language,
                type_at_pause_only: true,
                ..Config::default()
            },
        );
        let first = ["a", "b", "c"].join(boundary);
        let second = format!("{boundary}d");
        assert_eq!(
            run(
                &mut policy,
                [
                    timed("a b c"),
                    timed("a b c"),
                    Event::Endpoint,
                    timed("d"),
                    Event::Endpoint,
                ]
            ),
            [
                tent(&first),
                commit(&first, ""),
                tent(&second),
                commit(&second, "")
            ]
        );
    }
}

#[test]
fn commit_batches_reconstruct_every_word_exactly_once() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: WAKE,
            ..Config::default()
        },
    );
    let ops = run(
        &mut policy,
        [
            timed("one two three"),
            timed("one two three"),
            Event::WakeProcessed(130),
            Event::Endpoint,
            timed("four five"),
            Event::Endpoint,
            Event::WakeProcessed(150),
        ],
    );
    assert_eq!(
        ops,
        [
            tent("one two three"),
            commit("one", " two three"),
            commit(" two three", ""),
            commit(" four five", ""),
        ]
    );
    let (mut final_text, mut owned) = (String::new(), String::new());
    for op in ops {
        match op {
            TextOpKind::Tentative(text) => owned = text,
            TextOpKind::Commit { stable, rest } => {
                final_text.push_str(&stable);
                owned = rest;
            }
            other => panic!("unexpected op {other:?}"),
        }
    }
    assert_eq!(final_text, "one two three four five");
    assert!(owned.is_empty());
    assert_eq!(policy.ledger(), final_text);
}

#[test]
fn partial_delivery_records_only_confirmed_prefix_and_stops_typing() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(&mut policy, [timed("café tail words")]);
    let op = policy.handle(timed("café tail words")).unwrap();
    assert_eq!(op.kind, commit("café", " tail words"));
    assert_eq!(policy.ledger(), "");
    assert_eq!(policy.handle(timed("café newer tail")), None);
    assert_eq!(
        policy.handle(Event::Sink(SinkAck::Fail {
            seq: op.seq,
            delivered_prefix: "caf".into(),
            reason: "injection failed".into(),
        })),
        None
    );
    assert_eq!(policy.ledger(), "caf");
    assert_eq!(policy.undelivered(), ["é newer tail"]);
    assert_eq!(policy.failure(), Some("injection failed"));
    assert!(run(&mut policy, [Event::Endpoint, timed("ignore")]).is_empty());
}

#[test]
fn failed_tentative_delivery_saves_all_text_without_ledger_entry() {
    let mut policy = CommitPolicy::new(1, Config::default());
    let op = policy.handle(timed("copy me")).unwrap();
    assert_eq!(policy.handle(Event::Endpoint), None);
    assert_eq!(
        policy.handle(Event::Sink(SinkAck::Fail {
            seq: op.seq,
            delivered_prefix: "copy".into(),
            reason: "editor unavailable".into(),
        })),
        None
    );
    assert_eq!(policy.ledger(), "");
    assert_eq!(policy.undelivered(), ["copy me"]);
}

#[test]
fn wrong_ack_payload_cannot_enter_the_ledger() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            translation: Some(Translation {
                target: Language::English,
                translate: |_| "Hello".into(),
            }),
            ..Config::default()
        },
    );
    policy.handle(timed("Hola"));
    let op = policy.handle(Event::Endpoint).unwrap();
    assert_eq!(
        policy.handle(Event::Sink(SinkAck::Ack {
            seq: op.seq,
            delivered: "unexpected".into(),
        })),
        None
    );
    assert_eq!(policy.ledger(), "");
    assert_eq!(policy.undelivered(), ["Hello"]);
    assert!(policy.failure().is_some());
}
