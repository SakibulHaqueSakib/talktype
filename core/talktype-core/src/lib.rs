//! Model-independent dictation policy and editor sink contract.

use std::{collections::VecDeque, ops::Range};

pub type EditorId = u64;
pub type Seq = u64;
/// Milliseconds on the same audio clock for the recognizer and wake detector.
pub type AudioTime = u64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextOp {
    pub seq: Seq,
    pub editor: EditorId,
    pub kind: TextOpKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextOpKind {
    Tentative(String),
    Commit {
        stable: String,
        rest: String,
    },
    Clear,
    Erase {
        range: Range<usize>,
        expected: String,
    },
    Reinsert {
        text: String,
        after: String,
    },
    Key(Key),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    ShiftEnter,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SinkAck {
    /// For a commit, `delivered` is the final text applied to the editor.
    Ack { seq: Seq, delivered: String },
    Fail {
        seq: Seq,
        delivered_prefix: String,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub timestamps: Option<Range<AudioTime>>,
    pub first_seen: AudioTime,
}

impl Word {
    fn end(&self) -> AudioTime {
        self.timestamps
            .as_ref()
            .map_or(self.first_seen, |time| time.end)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Full hypothesis for the current utterance. Adapters must preserve the
    /// positions of already committed words, whose text may still change.
    Hypothesis(Vec<Word>),
    Endpoint,
    Stop,
    Cancel,
    EditorChanged(EditorId),
    CmdDown(AudioTime),
    WakeFired(AudioTime),
    /// Publish relevant wake detections before advancing this watermark.
    WakeProcessed(AudioTime),
    Sink(SinkAck),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeClearance {
    pub max_phrase_duration: AudioTime,
    pub detector_latency: AudioTime,
}

impl WakeClearance {
    fn clears(self, end: AudioTime, processed: AudioTime) -> bool {
        processed
            .checked_sub(self.max_phrase_duration)
            .and_then(|time| time.checked_sub(self.detector_latency))
            .is_some_and(|time| end <= time)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Bengali,
    Spanish,
    Mandarin,
    Cantonese,
}

impl Language {
    fn separator(self) -> &'static str {
        match self {
            Self::Mandarin | Self::Cantonese => "",
            _ => " ",
        }
    }

    fn boundary(self, before: &str, text: &str) -> &'static str {
        if !before.is_empty()
            && !text.is_empty()
            && !before.ends_with(char::is_whitespace)
            && !text.starts_with(char::is_whitespace)
        {
            self.separator()
        } else {
            ""
        }
    }

    fn append(self, output: &mut String, text: &str) {
        output.push_str(self.boundary(output, text));
        output.push_str(text);
    }

    fn join(self, before: &str, text: &str) -> String {
        [self.boundary(before, text), text].concat()
    }

    fn words(self, words: &[Word]) -> String {
        words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(self.separator())
    }
}

/// Receives acknowledged text, the raw stable chunk, and raw lookahead.
/// Returns the formatted stable chunk without a leading segment separator.
pub type Format = fn(&str, &str, &str) -> String;
pub type Translate = fn(&str) -> String;

#[derive(Clone, Copy)]
pub struct Translation {
    pub target: Language,
    pub translate: Translate,
}

#[derive(Clone, Copy, Default)]
pub struct Config {
    pub language: Language,
    pub wake: Option<WakeClearance>,
    pub type_at_pause_only: bool,
    pub format: Option<Format>,
    pub translation: Option<Translation>,
}

#[derive(Default)]
struct Segment {
    words: Vec<Word>,
    committed: usize,
    agreed: usize,
    closed: bool,
}

impl Segment {
    fn update(&mut self, hypothesis: Vec<Word>) {
        let mut words: Vec<_> = hypothesis.into_iter().skip(self.committed).collect();
        self.agreed = 0;
        for (old, new) in self.words.iter().zip(&mut words) {
            if old.text != new.text {
                break;
            }
            new.first_seen = new.first_seen.min(old.first_seen);
            self.agreed += 1;
        }
        self.words = words;
    }
}

/// Feed events in order and apply each returned op exactly once. The sink must
/// reject ops for stale editors. At most one op per editor is awaiting an ack.
pub struct CommitPolicy {
    config: Config,
    editor: EditorId,
    next_seq: Seq,
    segments: VecDeque<Segment>,
    wake_processed: AudioTime,
    owned: String,
    pending: Option<TextOp>,
    ledger: String,
    translated_source: String,
    undelivered: Vec<String>,
    typing_stopped: bool,
    failure: Option<String>,
}

impl CommitPolicy {
    pub fn new(editor: EditorId, config: Config) -> Self {
        Self {
            config,
            editor,
            next_seq: 1,
            segments: VecDeque::new(),
            wake_processed: 0,
            owned: String::new(),
            pending: None,
            ledger: String::new(),
            translated_source: String::new(),
            undelivered: Vec::new(),
            typing_stopped: false,
            failure: None,
        }
    }

    /// Confirmed final text for the current editor, including any reported
    /// prefix of a failed delivery. The sink handles read-back verification.
    pub fn ledger(&self) -> &str {
        &self.ledger
    }

    /// Text retained for Copy after editor changes or sink failures.
    pub fn undelivered(&self) -> &[String] {
        &self.undelivered
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn preview(&self) -> String {
        let mut preview = self.translated_source.clone();
        self.config
            .language
            .append(&mut preview, &self.queued_text());
        preview
    }

    pub fn handle(&mut self, event: Event) -> Option<TextOp> {
        match event {
            Event::Hypothesis(words) if !self.typing_stopped => {
                if self.segments.back().is_none_or(|segment| segment.closed) {
                    self.segments.push_back(Segment::default());
                }
                self.segments.back_mut().unwrap().update(words);
            }
            Event::Endpoint => self.close_segment(),
            Event::Stop => {
                self.close_segment();
                self.typing_stopped = true;
            }
            Event::Cancel => {
                self.segments.clear();
                self.typing_stopped = true;
            }
            Event::EditorChanged(editor) if editor != self.editor => self.change_editor(editor),
            // A straddling word belongs to the command side. Without timestamps
            // the first observation is the conservative cutoff.
            Event::CmdDown(at) | Event::WakeFired(at) => self.cut_at(at),
            Event::WakeProcessed(at) => self.wake_processed = self.wake_processed.max(at),
            Event::Sink(ack) => self.acknowledge(ack),
            _ => {}
        }
        self.advance()
    }

    fn close_segment(&mut self) {
        if let Some(segment) = self.segments.back_mut() {
            segment.closed = true;
        }
    }

    fn cut_at(&mut self, at: AudioTime) {
        self.close_segment();
        for (index, segment) in self.segments.iter_mut().enumerate() {
            if let Some(first_excluded) = segment.words.iter().position(|word| word.end() > at) {
                segment.words.truncate(first_excluded);
                self.segments.truncate(index + 1);
                break;
            }
        }
    }

    fn queued_text(&self) -> String {
        let mut text = String::new();
        for segment in &self.segments {
            self.config
                .language
                .append(&mut text, &self.config.language.words(&segment.words));
        }
        text
    }

    fn remember_undelivered(&mut self, final_chunk: &str, prefix: &str) {
        let missing = &final_chunk[prefix.len()..];
        let queued = self.queued_text();
        let mut text = missing.to_owned();
        if self.config.translation.is_some() {
            // Preserve target output and queued source independently for Copy.
            if !text.is_empty() {
                self.undelivered.push(text);
            }
            text = queued;
        } else if !queued.is_empty() {
            let before = if final_chunk.is_empty() {
                &self.ledger
            } else {
                final_chunk
            };
            text.push_str(&self.config.language.join(before, &queued));
        }
        if !text.is_empty() {
            self.undelivered.push(text);
        }
        self.segments.clear();
    }

    fn change_editor(&mut self, editor: EditorId) {
        let pending = self.pending.take();
        let final_chunk = match pending.as_ref().map(|op| &op.kind) {
            Some(TextOpKind::Commit { stable, .. }) => stable,
            _ => "",
        };
        self.remember_undelivered(final_chunk, "");
        self.editor = editor;
        self.owned.clear();
        self.ledger.clear();
        self.translated_source.clear();
    }

    fn acknowledge(&mut self, ack: SinkAck) {
        let (seq, delivered, mut failure) = match ack {
            SinkAck::Ack { seq, delivered } => (seq, delivered, None),
            SinkAck::Fail {
                seq,
                delivered_prefix,
                reason,
            } => (seq, delivered_prefix, Some(reason)),
        };
        if self.pending.as_ref().is_none_or(|op| op.seq != seq) {
            return;
        }
        let op = self.pending.take().unwrap();
        let mut stable_text = "";
        let mut prefix = "";
        if let TextOpKind::Commit { stable, .. } = &op.kind {
            stable_text = stable;
            if stable.starts_with(&delivered) {
                prefix = &delivered;
                self.ledger.push_str(prefix);
            }
            if prefix != stable && failure.is_none() {
                failure = Some("sink acknowledged incomplete or unexpected commit text".into());
            }
        }
        if failure.is_some() {
            self.failure = failure;
            self.typing_stopped = true;
            self.remember_undelivered(stable_text, prefix);
        }
    }

    fn advance(&mut self) -> Option<TextOp> {
        if self.pending.is_some() || self.failure.is_some() {
            return None;
        }
        while self
            .segments
            .front()
            .is_some_and(|segment| segment.closed && segment.words.is_empty())
        {
            self.segments.pop_front();
        }

        let kind = match self.segments.front() {
            Some(segment) => {
                let count = self.stable_words(segment);
                if count > 0 {
                    self.commit(count)
                } else if self.config.translation.is_some() {
                    return None;
                } else {
                    self.update_owned(
                        self.config
                            .language
                            .join(&self.ledger, &self.config.language.words(&segment.words)),
                    )?
                }
            }
            None => self.update_owned(String::new())?,
        };

        self.owned = match &kind {
            TextOpKind::Tentative(text) | TextOpKind::Commit { rest: text, .. } => text.clone(),
            _ => String::new(),
        };
        let op = TextOp {
            seq: self.next_seq,
            editor: self.editor,
            kind,
        };
        self.next_seq += 1;
        self.pending = Some(op.clone());
        Some(op)
    }

    fn update_owned(&self, text: String) -> Option<TextOpKind> {
        if text == self.owned {
            None
        } else if text.is_empty() {
            Some(TextOpKind::Clear)
        } else {
            Some(TextOpKind::Tentative(text))
        }
    }

    fn stable_words(&self, segment: &Segment) -> usize {
        let cleared = segment
            .words
            .iter()
            .take_while(|word| {
                self.config
                    .wake
                    .is_none_or(|wake| wake.clears(word.end(), self.wake_processed))
            })
            .count();

        if segment.closed {
            // An endpoint supplies the final hypothesis and flushes it as a batch.
            if cleared == segment.words.len() {
                cleared
            } else {
                0
            }
        } else if self.config.type_at_pause_only || self.config.translation.is_some() {
            0
        } else {
            cleared
                .min(segment.agreed)
                .min(segment.words.len().saturating_sub(2))
        }
    }

    fn commit(&mut self, count: usize) -> TextOpKind {
        let segment = self.segments.front_mut().unwrap();
        let (stable, tail) = segment.words.split_at(count);
        let raw = self.config.language.words(stable);
        let tail = self.config.language.words(tail);
        let context = if self.config.translation.is_some() {
            &self.translated_source
        } else {
            &self.ledger
        };
        let formatted = self
            .config
            .format
            .map_or_else(|| raw.clone(), |format| format(context, &raw, &tail));
        let (stable, rest) = if let Some(translation) = self.config.translation {
            self.config
                .language
                .append(&mut self.translated_source, &formatted);
            let translated = (translation.translate)(&formatted);
            (
                translation.target.join(&self.ledger, &translated),
                String::new(),
            )
        } else {
            let stable = self.config.language.join(&self.ledger, &formatted);
            let before_tail = if stable.is_empty() {
                &self.ledger
            } else {
                &stable
            };
            let rest = self.config.language.join(before_tail, &tail);
            (stable, rest)
        };

        segment.words.drain(..count);
        segment.committed += count;
        segment.agreed -= segment.agreed.min(count);
        TextOpKind::Commit { stable, rest }
    }
}
