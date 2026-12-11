//! Golden tests for intent → op (plan §4.4, §4.5): what is erased, and when
//! core refuses. A simulated editor applies every op the way a verifying sink
//! does, so the ledger can be compared with the text actually there.

use talktype_core::{
    Capture, CommitPolicy, Config, Event, Intent, Language, Refusal, SinkAck, TextOp, TextOpKind,
    Translation, Word,
};

const EDITOR: u64 = 1;

struct Test {
    policy: CommitPolicy,
    /// What the editor holds before the caret.
    editor: String,
    /// Whether the sink reads typed text back and reports it verified.
    reads_back: bool,
    /// The seq of the last op delivered.
    last_seq: u64,
}

fn config(language: Language) -> Config {
    Config {
        language,
        ..Config::default()
    }
}

fn word(text: &str) -> Word {
    Word {
        text: text.into(),
        timestamps: None,
        first_seen: 0,
    }
}

impl Test {
    fn new(language: Language) -> Self {
        Self::with(config(language))
    }

    fn with(config: Config) -> Self {
        Self {
            policy: CommitPolicy::new(EDITOR, config),
            editor: String::new(),
            reads_back: true,
            last_seq: 0,
        }
    }

    /// Dictate one utterance, as recognized words, and end it.
    fn say(&mut self, words: &[&str]) {
        let capture: Capture = self.policy.capture();
        let hypothesis = Event::Hypothesis(capture, words.iter().map(|w| word(w)).collect());
        for event in [hypothesis, Event::Endpoint(capture.generation)] {
            let op = self.policy.handle(event);
            self.deliver(op);
        }
    }

    /// Apply ops as a sink that verifies would, reporting back to core.
    /// Returns the kinds of the ops, in order.
    fn deliver(&mut self, mut next: Option<TextOp>) -> Vec<TextOpKind> {
        let mut kinds = Vec::new();
        while let Some(op) = next {
            let before = self.policy.ledger().to_owned();
            let mut delivered = String::new();
            let mut confirm = None;
            match &op.kind {
                TextOpKind::Commit { stable, .. } => {
                    self.editor.push_str(stable);
                    delivered = stable.clone();
                }
                TextOpKind::Erase { range, expected } => {
                    assert_eq!(&before[range.clone()], expected);
                    assert_eq!(range.end, before.len());
                    assert!(
                        self.editor.ends_with(expected),
                        "{:?} {expected:?}",
                        self.editor
                    );
                    self.editor.truncate(self.editor.len() - expected.len());
                    confirm = Some(before[..range.start].to_owned());
                }
                TextOpKind::Reinsert { text, after } => {
                    assert_eq!(after, &before);
                    assert!(self.editor.ends_with(after.as_str()));
                    self.editor.push_str(text);
                    confirm = Some(before.clone() + text);
                }
                TextOpKind::Key(_) => self.editor.push('\n'),
                TextOpKind::Tentative(_) | TextOpKind::Clear => {}
            }
            kinds.push(op.kind.clone());
            self.last_seq = op.seq;
            next = self.policy.handle(Event::Sink(SinkAck::Ack {
                seq: op.seq,
                delivered,
            }));
            let verifying = self.reads_back;
            if let Some(after) = confirm.filter(|_| verifying) {
                let more = self.policy.handle(Event::EditConfirmed {
                    editor: EDITOR,
                    before,
                    after,
                });
                next = next.or(more);
            } else if verifying && !matches!(op.kind, TextOpKind::Tentative(_) | TextOpKind::Clear)
            {
                let tail = self.policy.ledger().to_owned();
                let more = self.policy.handle(Event::Verified {
                    editor: EDITOR,
                    seq: op.seq,
                    tail,
                });
                next = next.or(more);
            }
        }
        kinds
    }

    /// Say what the sink read back for the commit that was just acknowledged.
    fn verify_last(&mut self, tail: &str) {
        let seq = self.last_seq;
        self.policy.handle(Event::Verified {
            editor: EDITOR,
            seq,
            tail: tail.into(),
        });
    }

    fn edit(&mut self, intent: Intent) -> Result<Vec<TextOpKind>, Refusal> {
        let op = self.policy.edit(intent)?;
        Ok(self.deliver(Some(op)))
    }

    #[track_caller]
    fn ends(&self, ledger: &str) {
        assert_eq!(self.policy.ledger(), ledger);
        assert_eq!(self.editor, ledger, "the editor and the ledger agree");
    }

    #[track_caller]
    fn refuses(&mut self, intent: Intent, why: Refusal) {
        let (ledger, editor) = (self.policy.ledger().to_owned(), self.editor.clone());
        assert_eq!(self.policy.edit(intent).unwrap_err(), why, "{intent:?}");
        assert_eq!(
            (self.policy.ledger(), &self.editor),
            (ledger.as_str(), &editor)
        );
    }
}

fn erase(range: std::ops::Range<usize>, expected: &str) -> TextOpKind {
    TextOpKind::Erase {
        range,
        expected: expected.into(),
    }
}

use Intent::*;

#[test]
fn deletes_the_last_words_with_their_spacing_and_undo_puts_them_back() {
    let mut t = Test::new(Language::English);
    t.say(&["Hello", "brave", "new", "world."]);
    t.ends("Hello brave new world.");
    assert_eq!(t.edit(DeleteWords(1)).unwrap(), [erase(15..22, " world.")]);
    t.ends("Hello brave new");
    assert_eq!(
        t.edit(DeleteWords(2)).unwrap(),
        [erase(5..15, " brave new")]
    );
    t.ends("Hello");
    assert_eq!(
        t.edit(Undo).unwrap(),
        [TextOpKind::Reinsert {
            text: " brave new".into(),
            after: "Hello".into()
        }]
    );
    t.ends("Hello brave new");
    // The first erase can come back too: it is the one before.
    assert_eq!(t.edit(Undo).unwrap().len(), 1);
    t.ends("Hello brave new world.");
    t.refuses(Undo, Refusal::NothingToUndo);
}

#[test]
fn delete_segment_takes_the_whole_last_utterance_and_undo_restores_the_boundary() {
    let mut t = Test::new(Language::English);
    t.say(&["Good", "morning."]);
    t.say(&["How", "are", "you?"]);
    t.ends("Good morning. How are you?");
    assert_eq!(
        t.edit(DeleteSegment).unwrap(),
        [erase(13..26, " How are you?")]
    );
    t.ends("Good morning.");
    t.edit(Undo).unwrap();
    t.ends("Good morning. How are you?");
    // The boundary is back: deleting that again takes the same segment.
    assert_eq!(
        t.edit(DeleteSegment).unwrap(),
        [erase(13..26, " How are you?")]
    );
    assert_eq!(
        t.edit(DeleteSegment).unwrap(),
        [erase(0..13, "Good morning.")]
    );
    t.ends("");
    t.refuses(DeleteSegment, Refusal::Nothing);
    t.refuses(DeleteWords(1), Refusal::Nothing);
}

#[test]
fn an_utterance_in_several_commits_is_still_one_segment() {
    let mut t = Test::new(Language::English);
    t.say(&["One", "two", "three", "four", "five"]);
    // Core commits an utterance's words as they stabilize; here, all at its end.
    t.say(&["Six", "seven"]);
    assert_eq!(t.edit(DeleteSegment).unwrap().len(), 1);
    t.ends("One two three four five");
    assert_eq!(t.edit(DeleteSegment).unwrap().len(), 1);
    t.ends("");
}

#[test]
fn refuses_when_asked_for_more_than_is_there_or_confirmed() {
    let mut t = Test::new(Language::English);
    t.say(&["Only", "three", "words"]);
    t.refuses(DeleteWords(4), Refusal::TooShort { have: 3, asked: 4 });
    t.refuses(DeleteWords(20), Refusal::TooShort { have: 3, asked: 20 });
    t.edit(DeleteWords(3)).unwrap();
    t.ends("");
}

#[test]
fn text_that_was_never_read_back_is_never_erased() {
    let mut t = Test::new(Language::English);
    t.reads_back = false;
    t.say(&["Typed", "blind."]);
    t.refuses(DeleteWords(1), Refusal::Unverified);
    t.refuses(DeleteSegment, Refusal::Unverified);
    // A later verified commit confirms the tail, not what came before it:
    // the sink's read-back covers only "later words."
    t.reads_back = true;
    t.say(&["Later", "words."]);
    t.refuses(DeleteWords(3), Refusal::TooShort { have: 2, asked: 3 });
    t.edit(DeleteSegment).unwrap();
    t.ends("Typed blind.");
    t.refuses(DeleteSegment, Refusal::Unverified);
    t.refuses(DeleteWords(1), Refusal::Unverified);
}

#[test]
fn a_word_cut_by_the_unverified_edge_is_not_erased() {
    let mut t = Test::new(Language::English);
    t.reads_back = false;
    t.say(&["alpha", "beta", "gamma"]);
    // Only "ta gamma" was read back: "beta" is cut through.
    t.verify_last("ta gamma");
    t.reads_back = true;
    t.refuses(DeleteWords(2), Refusal::TooShort { have: 1, asked: 2 });
    t.edit(DeleteWords(1)).unwrap();
    t.ends("alpha beta");
}

#[test]
fn text_already_there_when_the_session_began_is_not_ours() {
    let mut t = Test::new(Language::English);
    t.policy.seed_ledger("Earlier text.");
    t.editor = "Earlier text.".into();
    t.refuses(DeleteWords(1), Refusal::Unverified);
    t.say(&["Now", "this."]);
    t.ends("Earlier text. Now this.");
    t.refuses(DeleteWords(3), Refusal::TooShort { have: 2, asked: 3 });
    t.edit(DeleteWords(2)).unwrap();
    t.ends("Earlier text.");
    t.refuses(DeleteWords(1), Refusal::Unverified);
}

#[test]
fn a_refused_edit_distrusts_everything_typed_before_it() {
    let mut t = Test::new(Language::English);
    t.say(&["One", "two", "three."]);
    let op = t.policy.edit(DeleteWords(1)).unwrap();
    // The sink found the text changed.
    t.policy.handle(Event::Sink(SinkAck::Fail {
        seq: op.seq,
        delivered_prefix: String::new(),
        reason: "Can't erase here: the text changed".into(),
    }));
    assert_eq!(
        t.policy.refusal(),
        Some("Can't erase here: the text changed")
    );
    assert_eq!(t.policy.failure(), None, "dictation goes on");
    t.refuses(DeleteWords(1), Refusal::Unverified);
    t.refuses(Undo, Refusal::NothingToUndo);
    // New dictation, read back, is erasable again, and only that.
    t.say(&["Four", "five."]);
    t.refuses(DeleteWords(3), Refusal::TooShort { have: 2, asked: 3 });
    t.edit(DeleteWords(2)).unwrap();
    assert_eq!(t.policy.ledger(), "One two three.");
}

#[test]
fn an_edit_that_is_never_confirmed_blocks_the_next_one() {
    let mut t = Test::new(Language::English);
    t.say(&["One", "two."]);
    let op = t.policy.edit(DeleteWords(1)).unwrap();
    t.policy.handle(Event::Sink(SinkAck::Ack {
        seq: op.seq,
        delivered: String::new(),
    }));
    assert_eq!(t.policy.ledger(), "One two.", "not trusted until confirmed");
    t.refuses(DeleteWords(1), Refusal::Unconfirmed);
    t.refuses(DeleteWords(1), Refusal::Unverified);
}

#[test]
fn a_confirmation_that_is_not_the_edit_distrusts_the_ledger() {
    let mut t = Test::new(Language::English);
    t.say(&["One", "two", "three."]);
    let op = t.policy.edit(DeleteWords(1)).unwrap();
    t.policy.handle(Event::Sink(SinkAck::Ack {
        seq: op.seq,
        delivered: String::new(),
    }));
    t.policy.handle(Event::EditConfirmed {
        editor: EDITOR,
        before: "One two three.".into(),
        // Not what erasing " three." would leave.
        after: "One two three".into(),
    });
    assert_eq!(t.policy.ledger(), "One two three");
    t.refuses(DeleteWords(1), Refusal::Unverified);
    t.refuses(Undo, Refusal::NothingToUndo);
}

#[test]
fn new_commits_end_undo_and_a_focus_change_forgets_everything() {
    let mut t = Test::new(Language::English);
    t.say(&["One", "two", "three."]);
    t.edit(DeleteWords(1)).unwrap();
    t.say(&["Four."]);
    t.ends("One two Four.");
    t.refuses(Undo, Refusal::NothingToUndo);
    let op = t.policy.handle(Event::EditorChanged(2));
    assert!(op.is_none());
    t.refuses(DeleteWords(1), Refusal::Nothing);
    t.refuses(DeleteSegment, Refusal::Nothing);
}

#[test]
fn line_breaks_are_keys_and_undo_removes_them() {
    let mut t = Test::new(Language::English);
    t.say(&["Dear", "Sam,"]);
    assert_eq!(t.edit(NewLine).unwrap().len(), 1);
    t.ends("Dear Sam,\n");
    t.say(&["Hello."]);
    // No space after a line break.
    t.ends("Dear Sam,\nHello.");
    t.refuses(Undo, Refusal::NothingToUndo);
    assert_eq!(t.edit(NewParagraph).unwrap().len(), 2, "two Shift+Enter");
    t.ends("Dear Sam,\nHello.\n\n");
    assert_eq!(t.edit(Undo).unwrap(), [erase(16..18, "\n\n")]);
    t.ends("Dear Sam,\nHello.");
    t.refuses(Undo, Refusal::NothingToUndo);
    // A line break without a read-back is typed, but can't be undone.
    t.reads_back = false;
    t.edit(NewLine).unwrap();
    t.ends("Dear Sam,\nHello.\n");
    t.refuses(Undo, Refusal::Unverified);
}

#[test]
fn delete_word_after_a_line_break_keeps_the_break() {
    let mut t = Test::new(Language::English);
    t.say(&["Line", "one."]);
    t.edit(NewLine).unwrap();
    t.say(&["Line"]);
    t.say(&["two."]);
    t.ends("Line one.\nLine two.");
    t.edit(DeleteWords(1)).unwrap();
    t.ends("Line one.\nLine");
    t.edit(DeleteWords(1)).unwrap();
    // The break before "Line" stays; only the word goes.
    t.ends("Line one.\n");
}

#[test]
fn bengali_conjuncts_and_emoji_sequences_are_erased_whole() {
    let mut t = Test::new(Language::Bengali);
    t.say(&["আমি", "ব্যবহার", "করি।"]);
    t.ends("আমি ব্যবহার করি।");
    assert_eq!(t.edit(DeleteWords(2)).unwrap().len(), 1);
    t.ends("আমি");
    t.edit(Undo).unwrap();
    t.ends("আমি ব্যবহার করি।");
    t.say(&["👨\u{200d}👩\u{200d}👧", "ok"]);
    t.edit(DeleteWords(1)).unwrap();
    t.ends("আমি ব্যবহার করি। 👨\u{200d}👩\u{200d}👧");
    t.edit(DeleteWords(1)).unwrap();
    t.ends("আমি ব্যবহার করি।");
}

#[test]
fn spanish_counts_words_by_spaces() {
    let mut t = Test::new(Language::Spanish);
    t.say(&["¿Cómo", "estás", "hoy?"]);
    t.edit(DeleteWords(2)).unwrap();
    t.ends("¿Cómo");
}

#[test]
fn chinese_counts_dictionary_words_without_spaces() {
    for language in [Language::Mandarin, Language::Cantonese] {
        let mut t = Test::new(language);
        t.say(&["今天", "天气", "很好"]);
        t.ends("今天天气很好");
        // The recognizer's tokens are not the words: ICU's dictionary is.
        assert_eq!(t.edit(DeleteWords(1)).unwrap(), [erase(12..18, "很好")]);
        t.edit(DeleteWords(1)).unwrap();
        t.ends("今天");
        t.edit(Undo).unwrap();
        t.ends("今天天气");
        t.say(&["我们", "去", "公园。"]);
        t.edit(DeleteSegment).unwrap();
        t.ends("今天天气");
        t.refuses(DeleteWords(3), Refusal::TooShort { have: 2, asked: 3 });
    }
}

#[test]
fn a_translated_segment_is_erased_as_one() {
    let translate: fn(&str) -> Option<String> = |text| {
        Some(match text {
            "hello world" => "hola mundo".into(),
            other => other.to_uppercase(),
        })
    };
    let mut t = Test::with(Config {
        translation: Some(Translation {
            target: Language::Spanish,
            translate,
        }),
        ..config(Language::English)
    });
    t.say(&["hello", "world"]);
    t.say(&["good", "night"]);
    t.ends("hola mundo GOOD NIGHT");
    assert_eq!(
        t.edit(DeleteSegment).unwrap(),
        [erase(10..21, " GOOD NIGHT")]
    );
    t.ends("hola mundo");
    t.edit(Undo).unwrap();
    t.ends("hola mundo GOOD NIGHT");
    t.edit(DeleteWords(2)).unwrap();
    t.ends("hola mundo");
}

#[test]
fn nothing_is_edited_while_text_is_in_flight_or_after_stop() {
    let mut t = Test::new(Language::English);
    t.say(&["One", "two."]);
    // A hypothesis not yet committed.
    let capture = t.policy.capture();
    t.policy.handle(Event::Hypothesis(
        capture,
        vec![word("more"), word("words")],
    ));
    t.refuses(DeleteWords(1), Refusal::Busy);
    t.policy.handle(Event::Cancel);
    t.refuses(DeleteWords(1), Refusal::Stopped);
}

#[test]
fn a_later_read_back_never_promotes_an_earlier_unconfirmed_commit() {
    let mut t = Test::new(Language::English);
    t.reads_back = false;
    t.say(&["alpha", "beta."]);
    t.reads_back = true;
    t.say(&["gamma", "delta."]);
    // The sink swears the whole text is there, matching what it sees. It is
    // only entitled to the text of the op it confirms.
    t.verify_last("alpha beta. gamma delta.");
    t.refuses(DeleteWords(4), Refusal::TooShort { have: 2, asked: 4 });
    t.refuses(DeleteWords(3), Refusal::TooShort { have: 2, asked: 3 });
    t.edit(DeleteWords(2)).unwrap();
    t.ends("alpha beta.");
    t.refuses(DeleteWords(1), Refusal::Unverified);
}

#[test]
fn a_read_back_confirms_only_the_op_it_names_and_only_once() {
    let mut t = Test::new(Language::English);
    t.reads_back = false;
    t.say(&["one", "two."]);
    let first = t.last_seq;
    t.say(&["three."]);
    // A late confirmation of the first commit, after the second was typed.
    t.policy.handle(Event::Verified {
        editor: EDITOR,
        seq: first,
        tail: "one two. three.".into(),
    });
    t.refuses(DeleteWords(1), Refusal::Unverified);
    // The right seq, but for another editor, or with a tail that is not there.
    let seq = t.last_seq;
    for (editor, tail) in [(EDITOR + 1, "three."), (EDITOR, "four.")] {
        t.policy.handle(Event::Verified {
            editor,
            seq,
            tail: tail.into(),
        });
        t.refuses(DeleteWords(1), Refusal::Unverified);
    }
    t.verify_last(" three.");
    // Used up: a second report can't widen it.
    t.verify_last("one two. three.");
    t.refuses(DeleteWords(2), Refusal::TooShort { have: 1, asked: 2 });
    t.reads_back = true;
    t.edit(DeleteWords(1)).unwrap();
    t.ends("one two.");
}

#[test]
fn a_line_break_typed_on_its_own_is_never_erased_with_text() {
    let mut t = Test::new(Language::English);
    t.say(&["alpha"]);
    t.edit(NewLine).unwrap();
    t.ends("alpha\n");
    // "alpha" would take the break with it: refused, nothing changed.
    t.refuses(DeleteWords(1), Refusal::LineBreak);
    t.refuses(DeleteSegment, Refusal::LineBreak);
    // Undo takes the break, and only it.
    assert_eq!(t.edit(Undo).unwrap(), [erase(5..6, "\n")]);
    t.ends("alpha");
    t.say(&["beta", "gamma."]);
    t.edit(NewLine).unwrap();
    t.say(&["delta"]);
    t.ends("alpha beta gamma.\ndelta");
    // Words before the break are out of reach: it stops there.
    t.refuses(DeleteWords(2), Refusal::LineBreak);
    t.refuses(DeleteWords(5), Refusal::TooShort { have: 4, asked: 5 });
    t.edit(DeleteWords(1)).unwrap();
    t.ends("alpha beta gamma.\n");
    t.refuses(DeleteWords(1), Refusal::LineBreak);
    t.edit(Undo).unwrap();
    t.ends("alpha beta gamma.\ndelta");
}

#[test]
fn words_are_those_of_the_text_that_was_typed_not_of_what_was_said() {
    // English said, Mandarin typed: no spaces, so whitespace is no guide.
    let translate: fn(&str) -> Option<String> = |_| Some("今天天气很好".into());
    let mut t = Test::with(Config {
        translation: Some(Translation {
            target: Language::Mandarin,
            translate,
        }),
        ..config(Language::English)
    });
    t.say(&["it", "is", "a", "nice", "day"]);
    t.ends("今天天气很好");
    assert_eq!(t.edit(DeleteWords(1)).unwrap(), [erase(12..18, "很好")]);
    t.ends("今天天气");
    t.edit(DeleteWords(1)).unwrap();
    t.ends("今天");
    // And the other way: Spanish typed from Mandarin keeps its spaces.
    let translate: fn(&str) -> Option<String> = |_| Some("hola buen mundo".into());
    let mut t = Test::with(Config {
        translation: Some(Translation {
            target: Language::Spanish,
            translate,
        }),
        ..config(Language::Mandarin)
    });
    t.say(&["你好"]);
    t.edit(DeleteWords(2)).unwrap();
    t.ends("hola");
}

#[test]
fn flags_are_not_cut_in_half_whatever_the_context_before_them() {
    // 17 regional indicators, then one more in the next segment: the last two
    // are one flag. A window of a few bytes sees the pairs the wrong way.
    let flag = "\u{1F1E6}";
    // (No spaces between Chinese segments; English puts one there.)
    let mut t = Test::new(Language::Mandarin);
    t.say(&[&flag.repeat(17)]);
    t.say(&[flag]);
    t.refuses(DeleteSegment, Refusal::Unverified);
    // One word is one whole flag, the last pair.
    let mut t = Test::new(Language::Mandarin);
    t.say(&[&flag.repeat(17)]);
    t.say(&[flag]);
    let erased = t.edit(DeleteWords(1)).unwrap();
    assert_eq!(erased, [erase(64..72, &flag.repeat(2))]);
    // 16, then 2: the cut falls between flags.
    let mut t = Test::new(Language::Mandarin);
    t.say(&[&flag.repeat(16)]);
    t.say(&[&flag.repeat(2)]);
    t.edit(DeleteSegment).unwrap();
    t.ends(&flag.repeat(16));
}

#[test]
fn delete_words_outside_one_to_twenty_is_refused_not_a_panic() {
    let mut t = Test::new(Language::English);
    t.say(&["one", "two"]);
    t.refuses(DeleteWords(0), Refusal::BadCount);
    t.refuses(DeleteWords(21), Refusal::BadCount);
    t.refuses(DeleteWords(usize::MAX), Refusal::BadCount);
    t.edit(DeleteWords(1)).unwrap();
    // Nothing typed at all.
    let mut t = Test::new(Language::English);
    t.refuses(DeleteWords(0), Refusal::BadCount);
}
