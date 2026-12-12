//! Model-independent dictation policy and editor sink contract.

pub mod agc;
pub mod commands;

use std::{
    collections::{BTreeMap, VecDeque},
    fmt,
    ops::Range,
};

pub use commands::{Command, Commands, Intent, Simplify};

/// Identifies an editor input session, including its focus lifetime.
pub type EditorId = u64;
pub type Seq = u64;
pub type Generation = u64;
/// Milliseconds on the same audio clock for the recognizer and wake detector.
pub type AudioTime = u64;

/// The alignment of the open dictation segment. Retain the generation of the
/// audio being decoded. Already emitted commits reserve their words while the
/// sink acknowledgment is in flight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capture {
    pub generation: Generation,
    pub committed_words: usize,
    /// End of the last reserved word when it has timestamps.
    pub committed_audio_end: Option<AudioTime>,
}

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
    /// Supply only the suffix after the reserved text in `Capture`. Align
    /// against its audio boundary or track the corresponding text in the
    /// decoder when timestamps are unavailable. Re-segmentation of the
    /// reserved text does not change which words belong in the suffix.
    /// Keep the capture token used for alignment when publishing the result.
    Hypothesis(Capture, Vec<Word>),
    Endpoint(Generation),
    Stop,
    Cancel,
    EditorChanged(EditorId),
    /// Close the input generation and wait for a final decode clipped at the
    /// key-down boundary. Command audio goes to the command parser.
    CmdDown(AudioTime),
    /// Final aligned suffix decoded from audio ending at key-down. Use the
    /// generation and alignment that were current just before `CmdDown`.
    CmdFinalized(Generation, Vec<Word>),
    WakeFired(AudioTime),
    /// Publish relevant wake detections before advancing this watermark.
    WakeProcessed(AudioTime),
    /// After Stop, the detector has consumed all captured audio and published
    /// every wake detection it can make at end of input.
    WakeDrained,
    Sink(SinkAck),
    /// Nothing happened, but a translation that was not ready may be now.
    Poll,
    /// After a verified erase or reinsert, report the before and read-back
    /// after snapshots of the ledger text in sink order. Refusals send no
    /// confirmation. Report any earlier TextOp acknowledgments first.
    EditConfirmed {
        editor: EditorId,
        before: String,
        after: String,
    },
    /// After acknowledging a Commit or Key, report the longest tail of the
    /// ledger that the sink read back from the editor, right before the caret,
    /// and found at the place it recorded for text of ours. `seq` is the op it
    /// confirms: only the latest op can be confirmed, and the tail reaches no
    /// further back than text that was confirmed before it, so a later
    /// read-back never promotes an earlier unconfirmed commit. Without it the
    /// text stays unverified, and is never erased.
    Verified {
        editor: EditorId,
        seq: Seq,
        tail: String,
    },
}

/// Why an edit command was not turned into an op.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Text is still being typed or translated.
    Busy,
    /// Typing has stopped in this session.
    Stopped,
    /// Nothing typed here could be erased.
    Nothing,
    /// The text is not confirmed as typed here (no read-back, or a refused
    /// or failed edit since).
    Unverified,
    /// Fewer confirmed words than asked for.
    TooShort {
        have: usize,
        asked: usize,
    },
    NothingToUndo,
    /// An earlier edit was never confirmed, so the ledger is not trusted.
    Unconfirmed,
    /// The erase would also remove a line break that was typed on its own
    /// (undo removes it).
    LineBreak,
    /// "Delete N words" outside 1 to 20.
    BadCount,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("Wait: text is still being typed"),
            Self::Stopped => f.write_str("Can't edit: typing has stopped"),
            Self::Nothing => f.write_str("Nothing to erase"),
            Self::Unverified => f.write_str("Can't erase here: that text can't be confirmed"),
            Self::TooShort { have, asked } => {
                write!(f, "Can't erase {asked} words: only {have} confirmed")
            }
            Self::NothingToUndo => f.write_str("Nothing to undo"),
            Self::Unconfirmed => f.write_str("Can't erase here: the text changed"),
            Self::LineBreak => f.write_str("Can't erase past a line break; say undo to remove it"),
            Self::BadCount => write!(
                f,
                "Can't erase that many words: 1 to {}",
                commands::MAX_WORDS
            ),
        }
    }
}

enum Undo {
    /// An erase: put `text` back and the segment starts it removed.
    Reinsert { text: String, starts: Vec<usize> },
    /// Line breaks that were typed at the end.
    RemoveBreaks(usize),
}

/// What the confirmation of an edit must show, and what it changes.
enum Plan {
    Erase { start: usize, undoes_break: bool },
    Reinsert { starts: Vec<usize> },
}

/// The op whose read-back may still raise `erasable_from`, and how far back
/// it may reach: what was confirmed before the op.
struct Verify {
    seq: Seq,
    limit: usize,
}

struct PendingEdit {
    plan: Plan,
    /// How much of the ledger was erasable before the edit.
    erasable_from: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeClearance {
    pub max_phrase_duration: AudioTime,
    pub detector_latency: AudioTime,
}

impl WakeClearance {
    /// The "Hey TalkType" model (`tools/wake`, gate G9): `W` is the p99 length of the phrases it
    /// accepts and `D` its p99 latency (fire time after the phrase ends, plus the compute of one
    /// 80 ms step), both in ms. The engine checks that its model file says the same.
    pub const HEY_TALKTYPE: Self = Self {
        max_phrase_duration: 1530,
        detector_latency: 330,
    };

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
/// Translates a formatted source segment, or returns None while the translation
/// is not ready, so that it can run on another thread: the segment stays queued
/// and core asks again, with the same text, on a later event (`Event::Poll`).
pub type Translate = fn(&str) -> Option<String>;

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
    /// Minimum stable words required before a mid-utterance commit (0 or 1 commits each word).
    /// Closed segments (endpoint, stop, command) always flush everything at once.
    pub commit_batch: usize,
    pub format: Option<Format>,
    pub translation: Option<Translation>,
}

#[derive(Default)]
struct Segment {
    words: Vec<Word>,
    committed: usize,
    committed_audio_end: Option<AudioTime>,
    agreed: usize,
    closed: bool,
    command_cut: Option<(Generation, AudioTime)>,
}

impl Segment {
    fn update(&mut self, mut words: Vec<Word>) {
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

struct RetiredCommit {
    stable: String,
    tail: String,
}

/// Feed events in order and acknowledge every op, including dropped ops.
/// Synchronize the sink's application decision with Cancel and editor changes
/// by calling `can_apply` at delivery. One op may be pending for the current
/// editor while retired commits await their acknowledgments.
pub struct CommitPolicy {
    config: Config,
    editor: EditorId,
    generation: Generation,
    next_seq: Seq,
    segments: VecDeque<Segment>,
    wake_processed: AudioTime,
    stopping: bool,
    wake_drained: bool,
    owned: String,
    pending: Option<TextOp>,
    invalidated_through: Seq,
    clear_after_cancel: bool,
    retired: BTreeMap<Seq, RetiredCommit>,
    ledger: String,
    /// Ledger text before this offset is not erasable: it was not confirmed
    /// by a read-back, or it was never ours.
    erasable_from: usize,
    /// Ledger text before this offset is never erasable, whatever a read-back
    /// says: it predates the session, or an edit of it failed.
    floor: usize,
    /// Where each segment starts in the ledger (a leading separator included).
    segment_starts: Vec<usize>,
    /// Where each line break that was typed on its own is in the ledger.
    breaks: Vec<usize>,
    verify: Option<Verify>,
    /// Whether the pending commit is the first of its segment.
    pending_starts_segment: bool,
    undo: Vec<Undo>,
    edit: Option<PendingEdit>,
    /// Line breaks still to emit after the one in flight.
    breaks_left: usize,
    /// The next line break joins the undo entry of the one before it.
    merge_break: bool,
    refusal: Option<String>,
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
            generation: 0,
            next_seq: 1,
            segments: VecDeque::new(),
            wake_processed: 0,
            stopping: false,
            wake_drained: false,
            owned: String::new(),
            pending: None,
            invalidated_through: 0,
            clear_after_cancel: false,
            retired: BTreeMap::new(),
            ledger: String::new(),
            erasable_from: 0,
            floor: 0,
            segment_starts: Vec::new(),
            breaks: Vec::new(),
            verify: None,
            pending_starts_segment: false,
            undo: Vec::new(),
            edit: None,
            breaks_left: 0,
            merge_break: false,
            refusal: None,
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

    /// Record text already before the caret in the current editor, such as
    /// what an earlier session typed there, so that the next commit is spaced
    /// and formatted after it. Call right after `new` or `EditorChanged`; it
    /// does nothing once the ledger has text.
    pub fn seed_ledger(&mut self, before: &str) {
        if self.ledger.is_empty() {
            self.ledger = before.to_owned();
            // Not typed in this session, and perhaps edited since: never erased.
            self.erasable_from = self.ledger.len();
            self.floor = self.ledger.len();
        }
    }

    /// The reason the sink gave for refusing the last edit, if it did.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// Text retained for Copy after editor changes or sink failures.
    pub fn undelivered(&self) -> &[String] {
        &self.undelivered
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Start a decoder input stream using this generation. Refresh its
    /// alignment before building each suffix. A fresh generation may receive
    /// dictation after command capture has finished.
    pub fn capture(&self) -> Capture {
        let open = self.segments.back().filter(|segment| !segment.closed);
        Capture {
            generation: self.generation,
            committed_words: open.map_or(0, |segment| segment.committed),
            committed_audio_end: open.and_then(|segment| segment.committed_audio_end),
        }
    }

    /// Check immediately before applying a queued op, in the same serialized
    /// step as application. A rejected op reports Fail with an empty prefix.
    /// An op applied before cancellation still reports its actual delivery.
    pub fn can_apply(&self, op: &TextOp) -> bool {
        self.editor == op.editor
            && op.seq > self.invalidated_through
            && self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.seq == op.seq)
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
            Event::Hypothesis(capture, words)
                if !self.typing_stopped && capture == self.capture() =>
            {
                if self.segments.back().is_none_or(|segment| segment.closed) {
                    self.segments.push_back(Segment::default());
                }
                self.segments.back_mut().unwrap().update(words);
            }
            Event::Endpoint(generation) if generation == self.generation => self.close_capture(),
            Event::Stop => {
                self.close_capture();
                self.typing_stopped = true;
                self.stopping = true;
            }
            Event::Cancel => {
                self.segments.clear();
                self.generation += 1;
                self.typing_stopped = true;
                self.invalidated_through = self.next_seq - 1;
                // Dropping an op can leave the preceding owned span in place
                // even when the dropped op would have cleared it.
                self.clear_after_cancel |= self.pending.is_some() || !self.owned.is_empty();
            }
            Event::EditorChanged(editor) if editor != self.editor => self.change_editor(editor),
            Event::CmdDown(at) if !self.typing_stopped => {
                if self.segments.back().is_none_or(|segment| segment.closed) {
                    self.segments.push_back(Segment::default());
                }
                self.segments.back_mut().unwrap().command_cut = Some((self.generation, at));
                self.close_capture();
            }
            Event::CmdFinalized(generation, mut words) => {
                if let Some(segment) = self.segments.iter_mut().find(|segment| {
                    segment
                        .command_cut
                        .is_some_and(|(cut, _)| cut == generation)
                }) {
                    let (_, at) = segment.command_cut.take().unwrap();
                    // A timestamp-free word may first appear after key-down
                    // even though the decoder only heard pre-command audio.
                    words.truncate(
                        words
                            .iter()
                            .position(|word| {
                                word.timestamps.as_ref().is_some_and(|time| time.end > at)
                            })
                            .unwrap_or(words.len()),
                    );
                    segment.update(words);
                }
            }
            Event::WakeFired(at) => self.cut_at(at),
            Event::WakeProcessed(at) => self.wake_processed = self.wake_processed.max(at),
            Event::WakeDrained if self.stopping => self.wake_drained = true,
            Event::Sink(ack) => self.acknowledge(ack),
            Event::EditConfirmed {
                editor,
                before,
                after,
            } if editor == self.editor && before == self.ledger => self.confirm_edit(after),
            Event::Verified { editor, seq, tail }
                if editor == self.editor
                    && self.verify.as_ref().is_some_and(|verify| verify.seq == seq)
                    && self.ledger.ends_with(&tail) =>
            {
                let Verify { limit, .. } = self.verify.take().unwrap();
                self.erasable_from = (self.ledger.len() - tail.len()).max(limit).max(self.floor);
            }
            _ => {}
        }
        self.advance()
    }

    fn close_capture(&mut self) {
        if let Some(segment) = self.segments.back_mut() {
            segment.closed = true;
        }
        self.generation += 1;
    }

    /// How far the wake detector has reported (ms of the session's audio clock). A session that
    /// resumes this policy starts its clock here, so that times never run backwards.
    pub fn wake_watermark(&self) -> AudioTime {
        self.wake_processed
    }

    fn cut_at(&mut self, at: AudioTime) {
        self.close_capture();
        for (index, segment) in self.segments.iter_mut().enumerate() {
            if segment.command_cut.is_some_and(|(_, end)| end > at) {
                segment.command_cut = None;
            }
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

    fn copy_tail(&self, final_chunk: &str) -> String {
        let queued = self.queued_text();
        if queued.is_empty() || self.config.translation.is_some() {
            return queued;
        }
        let before = if final_chunk.is_empty() {
            &self.ledger
        } else {
            final_chunk
        };
        self.config.language.join(before, &queued)
    }

    fn save_for_copy(&mut self, missing: &str, tail: String) {
        if !missing.is_empty() && self.config.translation.is_none() {
            self.undelivered.push([missing, &tail].concat());
            return;
        }
        // Translated output and queued source stay separate.
        if !missing.is_empty() {
            self.undelivered.push(missing.to_owned());
        }
        if !tail.is_empty() {
            self.undelivered.push(tail);
        }
    }

    fn change_editor(&mut self, editor: EditorId) {
        if let Some(TextOp {
            seq,
            kind: TextOpKind::Commit { stable, .. },
            ..
        }) = self
            .pending
            .take()
            .filter(|op| op.seq > self.invalidated_through)
        {
            let tail = self.copy_tail(&stable);
            self.retired.insert(seq, RetiredCommit { stable, tail });
        } else {
            self.save_for_copy("", self.copy_tail(""));
        }
        self.segments.clear();
        self.generation += 1;
        self.editor = editor;
        self.owned.clear();
        self.clear_after_cancel = false;
        self.ledger.clear();
        self.forget_edits();
        self.translated_source.clear();
    }

    /// The ledger no longer says what the editor holds.
    fn forget_edits(&mut self) {
        self.erasable_from = 0;
        self.floor = 0;
        self.segment_starts.clear();
        self.breaks.clear();
        self.verify = None;
        self.undo.clear();
        self.edit = None;
        self.breaks_left = 0;
        self.merge_break = false;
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
        if let Some(RetiredCommit { stable, tail }) = self.retired.remove(&seq) {
            self.save_for_copy(stable.strip_prefix(&delivered).unwrap_or(&stable), tail);
            return;
        }
        if self.pending.as_ref().is_none_or(|op| op.seq != seq) {
            return;
        }
        let op = self.pending.take().unwrap();
        if matches!(
            op.kind,
            TextOpKind::Erase { .. } | TextOpKind::Reinsert { .. } | TextOpKind::Key(_)
        ) {
            self.acknowledge_edit(&op, failure);
            return;
        }
        let mut stable_text = "";
        let mut prefix = "";
        if let TextOpKind::Commit { stable, .. } = &op.kind {
            stable_text = stable;
            if stable.starts_with(&delivered) {
                prefix = &delivered;
                if !prefix.is_empty() {
                    if std::mem::take(&mut self.pending_starts_segment) {
                        self.segment_starts.push(self.ledger.len());
                    }
                    self.ledger.push_str(prefix);
                    // Typed after whatever was erased: undo has nothing to go back to.
                    self.undo.clear();
                    // Unverified until the sink reads it back (`Verified`), and
                    // then only back to what was confirmed before.
                    self.verify = Some(Verify {
                        seq,
                        limit: self.erasable_from,
                    });
                    self.erasable_from = self.ledger.len();
                }
            }
            if prefix != stable && failure.is_none() {
                failure = Some("sink acknowledged incomplete or unexpected commit text".into());
            }
        }
        if seq <= self.invalidated_through {
            return;
        }
        if failure.is_some() {
            self.failure = failure;
            self.typing_stopped = true;
            self.save_for_copy(&stable_text[prefix.len()..], self.copy_tail(stable_text));
            self.segments.clear();
        }
    }

    /// Turn a spoken edit into the op that carries it out, or say why it
    /// can't be done. Call it once the command audio has ended and the ops
    /// from the text before the command have been acknowledged. Only text
    /// that was acknowledged and confirmed by a read-back is erased, in whole
    /// words or segments; the sink checks the editor again before it edits
    /// (plan §4.5). Deliver the op like any other; then, for an erase or
    /// reinsert, send `EditConfirmed` and, for a line break, `Verified`.
    pub fn edit(&mut self, intent: Intent) -> Result<TextOp, Refusal> {
        if self.typing_stopped {
            return Err(Refusal::Stopped);
        }
        if self.pending.is_some() || self.breaks_left > 0 || !self.queued_text().is_empty() {
            return Err(Refusal::Busy);
        }
        if self.edit.take().is_some() {
            // The last erase was acknowledged but never confirmed.
            self.erasable_from = self.ledger.len();
            self.floor = self.ledger.len();
            self.undo.clear();
            return Err(Refusal::Unconfirmed);
        }
        self.refusal = None;
        let len = self.ledger.len();
        let kind = match intent {
            Intent::NewLine | Intent::NewParagraph => {
                self.breaks_left = usize::from(intent == Intent::NewParagraph);
                TextOpKind::Key(Key::ShiftEnter)
            }
            Intent::DeleteWords(n) => {
                if !(1..=commands::MAX_WORDS).contains(&n) {
                    return Err(Refusal::BadCount);
                }
                let start = self.words_start(n)?;
                self.erase(start, false)?
            }
            Intent::DeleteSegment => {
                let start = *self.segment_starts.last().ok_or(Refusal::Nothing)?;
                self.erase(start, false)?
            }
            Intent::Undo => match self.undo.last() {
                None => return Err(Refusal::NothingToUndo),
                Some(Undo::Reinsert { text, starts }) => {
                    let (text, starts) = (text.clone(), starts.clone());
                    self.edit = Some(PendingEdit {
                        plan: Plan::Reinsert { starts },
                        erasable_from: self.erasable_from,
                    });
                    TextOpKind::Reinsert {
                        text,
                        after: self.ledger.clone(),
                    }
                }
                Some(&Undo::RemoveBreaks(n)) => {
                    let start = len.saturating_sub(n);
                    if !self.ledger.ends_with(&"\n".repeat(n)) {
                        return Err(Refusal::Unconfirmed);
                    }
                    self.erase(start, true)?
                }
            },
        };
        Ok(self.emit(kind))
    }

    /// The language of the typed text: the target when translating.
    fn output_language(&self) -> Language {
        self.config
            .translation
            .map_or(self.config.language, |translation| translation.target)
    }

    /// Where the text after the last line break typed on its own starts.
    fn break_end(&self) -> usize {
        self.breaks.last().map_or(0, |at| at + 1)
    }

    /// Where the erase of the last `n` words starts in the ledger. Words are
    /// those of the typed text (the target language, when translating), and
    /// none reaches back past a line break.
    fn words_start(&self, n: usize) -> Result<usize, Refusal> {
        let starts = commands::word_starts(self.output_language(), &self.ledger);
        let count_from = |from: usize| starts.iter().filter(|&&at| at >= from).count();
        let limit = self.erasable_from.max(self.break_end());
        let (confirmed, all) = (count_from(limit), count_from(self.erasable_from));
        if confirmed < n.max(1) {
            return Err(if starts.is_empty() {
                Refusal::Nothing
            } else if all == 0 {
                Refusal::Unverified
            } else if all >= n {
                // Only the line break stands in the way.
                Refusal::LineBreak
            } else {
                Refusal::TooShort {
                    have: all,
                    asked: n,
                }
            });
        }
        let cut = commands::with_spacing(&self.ledger, starts[starts.len() - n]);
        // Spacing that was never confirmed stays.
        Ok(cut.max(limit))
    }

    fn erase(&mut self, start: usize, undoes_break: bool) -> Result<TextOpKind, Refusal> {
        let len = self.ledger.len();
        if start >= len {
            return Err(Refusal::Nothing);
        }
        if start < self.erasable_from || !commands::is_grapheme_boundary(&self.ledger, start) {
            return Err(Refusal::Unverified);
        }
        if !undoes_break && start < self.break_end() {
            return Err(Refusal::LineBreak);
        }
        self.edit = Some(PendingEdit {
            plan: Plan::Erase {
                start,
                undoes_break,
            },
            erasable_from: self.erasable_from,
        });
        Ok(TextOpKind::Erase {
            range: start..len,
            expected: self.ledger[start..].to_owned(),
        })
    }

    /// An acknowledged line break, erase or reinsert (not a commit).
    fn acknowledge_edit(&mut self, op: &TextOp, failure: Option<String>) {
        if op.seq <= self.invalidated_through {
            self.edit = None;
            self.breaks_left = 0;
            return;
        }
        if let Some(reason) = failure {
            // A refusal does not stop dictation, but nothing typed before it
            // can be trusted any more.
            self.refusal = Some(reason);
            self.edit = None;
            self.verify = None;
            self.breaks_left = 0;
            self.merge_break = false;
            self.undo.clear();
            self.erasable_from = self.ledger.len();
            self.floor = self.ledger.len();
            return;
        }
        self.refusal = None;
        self.verify = None;
        if matches!(op.kind, TextOpKind::Key(_)) {
            // In the editor now; unverified until the sink says it read it back.
            self.breaks.push(self.ledger.len());
            self.ledger.push('\n');
            self.verify = Some(Verify {
                seq: op.seq,
                limit: self.erasable_from,
            });
            match self.undo.last_mut() {
                Some(Undo::RemoveBreaks(count)) if self.merge_break => *count += 1,
                _ => self.undo.push(Undo::RemoveBreaks(1)),
            }
            self.merge_break = self.breaks_left > 0;
        }
        // Until confirmed, nothing counts as verified.
        self.erasable_from = self.ledger.len();
    }

    fn confirm_edit(&mut self, after: String) {
        let Some(PendingEdit {
            plan,
            erasable_from,
        }) = self.edit.take()
        else {
            // Nothing was asked for: take the read-back, trust nothing else.
            self.ledger = after;
            self.forget_edits();
            self.erasable_from = self.ledger.len();
            self.floor = self.ledger.len();
            return;
        };
        match plan {
            Plan::Erase {
                start,
                undoes_break,
            } if self.ledger.get(..start) == Some(&after) => {
                let erased = self.ledger.split_off(start);
                self.breaks.retain(|&at| at < start);
                let kept = self.segment_starts.partition_point(|&at| at < start);
                let removed = self.segment_starts.split_off(kept);
                if undoes_break {
                    self.undo.pop();
                } else {
                    self.undo.push(Undo::Reinsert {
                        text: erased,
                        starts: removed,
                    });
                }
                self.erasable_from = erasable_from.min(start);
            }
            Plan::Reinsert { starts }
                if matches!(self.undo.last(), Some(Undo::Reinsert { text, .. })
                    if after.strip_prefix(&self.ledger) == Some(text)) =>
            {
                self.undo.pop();
                self.ledger = after;
                self.segment_starts.extend(starts);
                self.erasable_from = erasable_from.min(self.ledger.len());
            }
            _ => {
                // The read-back is not what the edit should have made.
                self.ledger = after;
                self.forget_edits();
                self.erasable_from = self.ledger.len();
                self.floor = self.ledger.len();
            }
        }
    }

    fn advance(&mut self) -> Option<TextOp> {
        if self.pending.is_some() {
            return None;
        }
        if self.breaks_left > 0 {
            self.breaks_left -= 1;
            return Some(self.emit(TextOpKind::Key(Key::ShiftEnter)));
        }
        if std::mem::take(&mut self.clear_after_cancel) {
            return Some(self.emit(TextOpKind::Clear));
        }
        if self.failure.is_some() {
            return None;
        }
        while self.segments.front().is_some_and(|segment| {
            segment.closed && segment.words.is_empty() && segment.command_cut.is_none()
        }) {
            self.segments.pop_front();
        }

        let kind = match self.segments.front() {
            Some(segment) if segment.command_cut.is_some() => return None,
            Some(segment) => {
                let count = self.stable_words(segment, |word| {
                    self.wake_drained
                        || self
                            .config
                            .wake
                            .is_none_or(|wake| wake.clears(word.end(), self.wake_processed))
                });
                if count > 0 {
                    self.commit(count)?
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

        Some(self.emit(kind))
    }

    fn emit(&mut self, kind: TextOpKind) -> TextOp {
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
        op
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

    fn stable_words(&self, segment: &Segment, wake_clears: impl Fn(&Word) -> bool) -> usize {
        if !segment.closed && (self.config.type_at_pause_only || self.config.translation.is_some())
        {
            return 0;
        }
        let cleared = segment
            .words
            .iter()
            .take_while(|word| wake_clears(word))
            .count();

        if segment.closed {
            // An endpoint supplies the final hypothesis and flushes it as a batch.
            if cleared == segment.words.len() {
                cleared
            } else {
                0
            }
        } else {
            let lookahead = if self.config.format.is_some() { 4 } else { 2 };
            let count = cleared
                .min(segment.agreed)
                .min(segment.words.len().saturating_sub(lookahead));
            if count >= self.config.commit_batch {
                count
            } else {
                0
            }
        }
    }

    /// None if the translation is not ready; nothing is consumed then.
    fn commit(&mut self, count: usize) -> Option<TextOpKind> {
        let segment = self.segments.front_mut().unwrap();
        let (stable, tail) = segment.words.split_at(count);
        self.pending_starts_segment = segment.committed == 0;
        segment.committed_audio_end = stable
            .last()
            .and_then(|word| word.timestamps.as_ref())
            .map(|time| time.end);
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
            let translated = (translation.translate)(&formatted)?;
            self.config
                .language
                .append(&mut self.translated_source, &formatted);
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
        Some(TextOpKind::Commit { stable, rest })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn open_pause_only_and_translation_skip_wake_clearance() {
        for config in [
            Config {
                type_at_pause_only: true,
                ..Config::default()
            },
            Config {
                translation: Some(Translation {
                    target: Language::English,
                    translate: |text| Some(text.to_owned()),
                }),
                ..Config::default()
            },
        ] {
            let policy = CommitPolicy::new(1, config);
            let mut segment = Segment {
                words: vec![
                    Word {
                        text: "hello".into(),
                        timestamps: None,
                        first_seen: 10
                    };
                    100
                ],
                ..Segment::default()
            };
            let inspected = Cell::new(0);
            let wake_clears = |_: &Word| {
                inspected.set(inspected.get() + 1);
                true
            };
            assert_eq!(policy.stable_words(&segment, wake_clears), 0);
            assert_eq!(inspected.get(), 0);
            segment.closed = true;
            assert_eq!(policy.stable_words(&segment, wake_clears), 100);
            assert_eq!(inspected.get(), 100);
        }
    }
}
