use std::sync::atomic::{AtomicBool, Ordering};

use talktype_core::{
    Capture, CommitPolicy, Config, Event, Language, SinkAck, TextOpKind, Translation,
    WakeClearance, Word,
};

const WAKE: Option<WakeClearance> = Some(WakeClearance {
    max_phrase_duration: 100,
    detector_latency: 20,
});

fn plain(words: &str, first_seen: u64) -> Event {
    Event::Hypothesis(
        Capture::default(),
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
    timed_from(words, 0)
}

fn timed_from(words: &str, start: u64) -> Event {
    Event::Hypothesis(
        Capture::default(),
        words
            .split_whitespace()
            .enumerate()
            .map(|(index, text)| {
                let start = start + index as u64 * 10;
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
                Event::Endpoint(0),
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
        run(&mut policy, [Event::WakeProcessed(220), Event::Endpoint(0)]),
        [commit("one", " two three"), commit(" two three", "")]
    );
}

#[test]
fn re_decode_replaces_tail_and_never_rewrites_committed_words() {
    let mut policy = CommitPolicy::new(1, Config::default());
    let reserved = Capture {
        committed_words: 2,
        ..Capture::default()
    };
    assert_eq!(
        run(
            &mut policy,
            [
                plain("we saw red cars", 10),
                plain("we saw blue cars", 20),
                // The revised full decode starts with "they saw". The
                // supplied suffix excludes that already committed region.
                aligned(plain("black birds", 30), reserved),
                aligned(plain("black birds today", 40), reserved),
                Event::Endpoint(0),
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
                Event::Endpoint(0),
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
            ("", "hello", "next sentence right now") => "Hello.".into(),
            ("Hello.", "next sentence right now", "") => "Next sentence right now.".into(),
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
                plain("hello next sentence right now", 10),
                plain("hello next sentence right now", 20),
                Event::Endpoint(0),
            ]
        ),
        [
            tent("hello next sentence right now"),
            commit("Hello.", " next sentence right now"),
            commit(" Next sentence right now.", ""),
        ]
    );
    assert_eq!(policy.ledger(), "Hello. Next sentence right now.");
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
                Event::Endpoint(0),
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
                Event::Endpoint(0),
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
    run(&mut policy, [timed("previous"), Event::Endpoint(0)]);
    let old = policy
        .handle(aligned(timed("copy this"), policy.capture()))
        .unwrap();
    assert_eq!(old.editor, 1);
    assert_eq!(policy.ledger(), "previous");
    assert_eq!(policy.handle(Event::EditorChanged(2)), None);
    assert_eq!(policy.undelivered(), [" copy this"]);
    assert_eq!(policy.ledger(), "");

    let capture = policy.capture();
    let new = policy.handle(aligned(timed("here"), capture)).unwrap();
    assert_eq!(new.editor, 2);
    assert!(new.seq > old.seq);
    assert_eq!(
        policy.handle(Event::Sink(SinkAck::Ack {
            seq: old.seq,
            delivered: " copy this".into(),
        })),
        None
    );
    assert_eq!(policy.handle(Event::Endpoint(capture.generation)), None);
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
                    Some(
                        if text == "Hello friend today" {
                            "你好"
                        } else {
                            "再見"
                        }
                        .into(),
                    )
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
    assert_eq!(run(&mut policy, [Event::Endpoint(0)]), [commit("你好", "")]);
    let capture = policy.capture();
    assert_eq!(
        run(
            &mut policy,
            [
                aligned(timed("Goodbye"), capture),
                Event::Endpoint(capture.generation)
            ]
        ),
        [commit("再見", "")]
    );
    assert_eq!(policy.preview(), "Hello friend today Goodbye");
    assert_eq!(policy.ledger(), "你好再見");
}

#[test]
fn a_segment_waits_for_its_translation_without_holding_up_the_next() {
    static READY: AtomicBool = AtomicBool::new(false);
    let mut policy = CommitPolicy::new(
        1,
        Config {
            translation: Some(Translation {
                target: Language::Spanish,
                translate: |text| READY.load(Ordering::Relaxed).then(|| text.to_uppercase()),
            }),
            ..Config::default()
        },
    );
    assert!(run(&mut policy, [timed("one"), Event::Endpoint(0), Event::Poll]).is_empty());
    // Dictation carries on into the next segment meanwhile.
    let capture = policy.capture();
    assert!(
        run(
            &mut policy,
            [
                aligned(timed("two"), capture),
                Event::Endpoint(capture.generation),
                Event::Stop,
            ]
        )
        .is_empty()
    );
    assert_eq!(policy.preview(), "one two");
    READY.store(true, Ordering::Relaxed);
    assert_eq!(
        run(&mut policy, [Event::Poll]),
        [commit("ONE", ""), commit(" TWO", "")]
    );
    assert_eq!(policy.preview(), "one two");
}

#[test]
fn command_key_commits_only_whole_words_before_the_cut() {
    let mut policy = CommitPolicy::new(1, Config::default());
    let Event::Hypothesis(_, clipped) = timed("keep this truncated") else {
        unreachable!()
    };
    assert_eq!(
        run(
            &mut policy,
            [
                timed("keep this truncated command"),
                Event::CmdDown(25),
                Event::CmdFinalized(0, clipped),
                aligned(
                    timed_from("resume", 100),
                    Capture {
                        generation: 1,
                        ..Capture::default()
                    }
                ),
                Event::Endpoint(1),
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
                    Event::Endpoint(0),
                    aligned(
                        timed_from("d", 30),
                        Capture {
                            generation: 1,
                            ..Capture::default()
                        }
                    ),
                    Event::Endpoint(1),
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
            Event::Endpoint(0),
            aligned(
                timed_from("four five", 30),
                Capture {
                    generation: 1,
                    ..Capture::default()
                },
            ),
            Event::Endpoint(1),
            Event::WakeProcessed(170),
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
    assert_eq!(
        policy.handle(aligned(timed_from("newer tail", 10), policy.capture())),
        None
    );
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
    assert!(run(&mut policy, [Event::Endpoint(0), timed("ignore")]).is_empty());
}

#[test]
fn failed_tentative_delivery_saves_all_text_without_ledger_entry() {
    let mut policy = CommitPolicy::new(1, Config::default());
    let op = policy.handle(timed("copy me")).unwrap();
    assert_eq!(policy.handle(Event::Endpoint(0)), None);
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
                translate: |_| Some("Hello".into()),
            }),
            ..Config::default()
        },
    );
    policy.handle(timed("Hola"));
    let op = policy.handle(Event::Endpoint(0)).unwrap();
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

fn aligned(event: Event, capture: Capture) -> Event {
    let Event::Hypothesis(_, words) = event else {
        panic!("expected a hypothesis");
    };
    Event::Hypothesis(capture, words)
}

fn ack(seq: u64, delivered: &str) -> Event {
    Event::Sink(SinkAck::Ack {
        seq,
        delivered: delivered.into(),
    })
}

#[test]
fn focus_rejects_old_hypothesis_and_endpoint() {
    let mut policy = CommitPolicy::new(1, Config::default());
    let old = policy.capture();
    run(
        &mut policy,
        [timed("one two three"), timed("one two three")],
    );
    assert_eq!(policy.ledger(), "one");
    run(&mut policy, [Event::EditorChanged(2)]);
    assert!(
        run(
            &mut policy,
            [timed("one two three"), Event::Endpoint(old.generation)]
        )
        .is_empty()
    );

    let new = policy.capture();
    assert_eq!(
        run(
            &mut policy,
            [aligned(timed("here"), new), Event::Endpoint(old.generation)]
        ),
        [tent("here")]
    );
    assert_eq!(
        run(&mut policy, [Event::Endpoint(new.generation)]),
        [commit("here", "")]
    );
}

#[test]
fn wake_cut_rejects_delayed_hypothesis_and_endpoint() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            wake: WAKE,
            ..Config::default()
        },
    );
    run(
        &mut policy,
        [timed("keep this hey talktype"), Event::WakeFired(20)],
    );
    assert_eq!(
        run(
            &mut policy,
            [
                timed("keep this hey talktype"),
                Event::Endpoint(0),
                Event::WakeProcessed(200)
            ]
        ),
        [commit("keep this", "")]
    );
    let new = policy.capture();
    assert_eq!(
        run(
            &mut policy,
            [
                aligned(timed("resume"), new),
                Event::Endpoint(new.generation)
            ]
        ),
        [tent(" resume"), commit(" resume", "")]
    );
}

#[test]
fn cancelled_sink_queue_drops_an_unapplied_commit() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(&mut policy, [timed("drop this")]);
    let queued = policy.handle(Event::Endpoint(0)).unwrap();
    assert!(policy.can_apply(&queued));
    assert_eq!(policy.handle(Event::Cancel), None);
    assert!(!policy.can_apply(&queued));

    let clear = policy
        .handle(Event::Sink(SinkAck::Fail {
            seq: queued.seq,
            delivered_prefix: String::new(),
            reason: "cancelled".into(),
        }))
        .unwrap();
    assert_eq!(clear.kind, TextOpKind::Clear);
    assert!(policy.can_apply(&clear));
    assert_eq!(policy.handle(ack(clear.seq, "")), None);
    assert!(policy.ledger().is_empty());
    assert!(policy.undelivered().is_empty());
    assert!(policy.failure().is_none());
}

#[test]
fn cancelled_sink_queue_accounts_for_a_commit_already_applied() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(&mut policy, [timed("keep drop this")]);
    let queued = policy.handle(timed("keep drop this")).unwrap();
    assert!(policy.can_apply(&queued));
    assert_eq!(queued.kind, commit("keep", " drop this"));

    assert_eq!(policy.handle(Event::Cancel), None);
    assert_eq!(
        policy.handle(ack(queued.seq, "keep")).unwrap().kind,
        TextOpKind::Clear
    );
    assert_eq!(policy.ledger(), "keep");
    assert!(policy.undelivered().is_empty());
}

#[test]
fn stop_flushes_at_the_terminal_audio_boundary() {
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
            [timed("stop here"), Event::Stop, Event::WakeProcessed(20)]
        ),
        [tent("stop here")]
    );
    assert_eq!(
        run(&mut policy, [Event::WakeDrained]),
        [commit("stop here", "")]
    );
}

#[test]
fn focus_waits_for_full_delivery_before_offering_copy() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(&mut policy, [timed("hello")]);
    let queued = policy.handle(Event::Endpoint(0)).unwrap();
    assert!(policy.can_apply(&queued));
    run(&mut policy, [Event::EditorChanged(2)]);
    assert!(policy.undelivered().is_empty());
    let current = policy.capture();
    run(
        &mut policy,
        [
            aligned(timed("here"), current),
            Event::Endpoint(current.generation),
        ],
    );
    run(&mut policy, [ack(queued.seq, "hello")]);
    assert!(policy.undelivered().is_empty());
    assert_eq!(policy.ledger(), "here");
}

#[test]
fn focus_offers_only_the_missing_suffix_after_partial_delivery() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(&mut policy, [timed("café tail words")]);
    let queued = policy.handle(timed("café tail words")).unwrap();
    run(&mut policy, [Event::EditorChanged(2)]);
    assert!(policy.undelivered().is_empty());
    run(
        &mut policy,
        [Event::Sink(SinkAck::Fail {
            seq: queued.seq,
            delivered_prefix: "caf".into(),
            reason: "focus moved during delivery".into(),
        })],
    );
    assert_eq!(policy.undelivered(), ["é tail words"]);
    assert!(policy.ledger().is_empty());
    assert!(policy.failure().is_none());
}

#[test]
fn re_decode_merge_preserves_the_entire_aligned_suffix() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(
        &mut policy,
        [
            timed("ice cream melts quickly"),
            timed("ice cream melts quickly"),
        ],
    );
    assert_eq!(policy.ledger(), "ice cream");
    // The revised decode is "icecream melts quickly today". Alignment to the
    // reserved audio boundary yields "melts quickly today".
    let capture = Capture {
        committed_words: 2,
        committed_audio_end: Some(20),
        ..Capture::default()
    };
    assert_eq!(policy.capture(), capture);
    assert_eq!(
        run(
            &mut policy,
            [
                timed("icecream melts quickly today"),
                aligned(timed_from("melts quickly today", 20), capture),
                Event::Endpoint(0)
            ]
        ),
        [
            commit(" melts", " quickly today"),
            commit(" quickly today", "")
        ]
    );
    assert_eq!(policy.ledger(), "ice cream melts quickly today");
}

#[test]
fn re_decode_split_does_not_repeat_piece_of_committed_word() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(
        &mut policy,
        [
            plain("icecream melts quickly", 10),
            plain("icecream melts quickly", 20),
        ],
    );
    assert_eq!(policy.ledger(), "icecream");
    // The timestamp-free decoder resegments "icecream" as "ice cream".
    let capture = Capture {
        committed_words: 1,
        ..Capture::default()
    };
    assert_eq!(policy.capture(), capture);
    assert_eq!(
        run(
            &mut policy,
            [
                aligned(plain("melts quickly", 30), capture),
                Event::Endpoint(0)
            ]
        ),
        [commit(" melts quickly", "")]
    );
    assert_eq!(policy.ledger(), "icecream melts quickly");
}

#[test]
fn command_final_decode_keeps_words_first_seen_after_key_down() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(&mut policy, [Event::CmdDown(120)]);
    let Event::Hypothesis(_, final_words) = plain("keep this", 140) else {
        unreachable!()
    };
    assert_eq!(
        run(
            &mut policy,
            [
                plain("keep this command", 140),
                Event::Endpoint(0),
                Event::CmdFinalized(0, final_words)
            ]
        ),
        [commit("keep this", "")]
    );
    assert_eq!(policy.ledger(), "keep this");
}

#[test]
fn verified_erase_and_reinsert_update_context_for_dictation() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(&mut policy, [timed("hello"), Event::Endpoint(0)]);
    run(
        &mut policy,
        [Event::EditConfirmed {
            editor: 1,
            before: "hello".into(),
            after: String::new(),
        }],
    );
    assert!(policy.ledger().is_empty());
    let capture = policy.capture();
    assert_eq!(
        run(
            &mut policy,
            [
                aligned(timed("fresh"), capture),
                Event::Endpoint(capture.generation)
            ]
        ),
        [tent("fresh"), commit("fresh", "")]
    );
    run(
        &mut policy,
        [
            Event::EditConfirmed {
                editor: 1,
                before: "fresh".into(),
                after: String::new(),
            },
            Event::EditConfirmed {
                editor: 1,
                before: String::new(),
                after: "fresh".into(),
            },
        ],
    );
    assert_eq!(policy.ledger(), "fresh");
    let capture = policy.capture();
    assert_eq!(
        run(
            &mut policy,
            [
                aligned(timed("again"), capture),
                Event::Endpoint(capture.generation)
            ]
        ),
        [tent(" again"), commit(" again", "")]
    );
    assert_eq!(policy.ledger(), "fresh again");
}

#[test]
fn refused_edit_leaves_ledger_and_spacing_intact() {
    let mut policy = CommitPolicy::new(1, Config::default());
    run(&mut policy, [timed("hello"), Event::Endpoint(0)]);
    // A sink that refuses an edit sends no confirmation.
    assert_eq!(policy.ledger(), "hello");
    // A result for a different editor or ledger snapshot is also ignored.
    run(
        &mut policy,
        [
            Event::EditConfirmed {
                editor: 2,
                before: "hello".into(),
                after: String::new(),
            },
            Event::EditConfirmed {
                editor: 1,
                before: "changed".into(),
                after: String::new(),
            },
        ],
    );
    let capture = policy.capture();
    assert_eq!(
        run(
            &mut policy,
            [
                aligned(timed("again"), capture),
                Event::Endpoint(capture.generation)
            ]
        ),
        [tent(" again"), commit(" again", "")]
    );
}

#[test]
fn seeded_ledger_spaces_the_first_commit_after_earlier_text() {
    let mut policy = CommitPolicy::new(1, Config::default());
    policy.seed_ledger("Earlier session.");
    let capture = policy.capture();
    let words = vec![Word {
        text: "Next".into(),
        timestamps: None,
        first_seen: 0,
    }];
    policy.handle(Event::Hypothesis(capture, words));
    // The tentative op is still pending; acknowledge it to get the commit.
    policy.handle(Event::Endpoint(capture.generation));
    let op = policy
        .handle(Event::Sink(SinkAck::Ack {
            seq: 1,
            delivered: " Next".into(),
        }))
        .unwrap();
    assert_eq!(
        op.kind,
        TextOpKind::Commit {
            stable: " Next".into(),
            rest: String::new()
        }
    );
}

#[test]
fn commit_batch_holds_mid_utterance_commits_until_enough_stable_words_accrue() {
    let mut policy = CommitPolicy::new(
        1,
        Config {
            commit_batch: 3,
            ..Config::default()
        },
    );
    // 4 words agreed -> 2 stable (after 2-word lookahead), below batch of 3: stays tentative.
    assert_eq!(
        run(
            &mut policy,
            [
                plain("one two three four", 10),
                plain("one two three four", 20)
            ]
        ),
        [tent("one two three four")]
    );
    // Adding a 5th word agrees on the first 4 -> 3 stable, meets batch of 3: commits all 3 in one op.
    assert_eq!(
        run(&mut policy, [plain("one two three four five", 30)]),
        [commit("one two three", " four five")]
    );
    // Endpoint flushes the remainder immediately even though fewer than commit_batch remain.
    assert_eq!(
        run(&mut policy, [Event::Endpoint(0)]),
        [commit(" four five", "")]
    );
    assert_eq!(policy.ledger(), "one two three four five");
}
