//! Voice commands (plan §4.4): exact phrase tables from `commands/<lang>.toml`,
//! the normalisation that makes a phrase comparable, and the word boundaries
//! that "delete N words" counts.

use icu_normalizer::ComposingNormalizer;
use icu_properties::{
    CodePointMapData, CodePointMapDataBorrowed,
    props::{GeneralCategory, GeneralCategoryGroup, GraphemeClusterBreak},
};
use icu_segmenter::{GraphemeClusterSegmenter, WordSegmenter};

use crate::Language;

/// An edit to the text TalkType has typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    /// The last N words (1 to 20).
    DeleteWords(usize),
    /// The last segment: an utterance, or a translated sentence.
    DeleteSegment,
    /// Put back the last erased text, or remove the last line break.
    Undo,
    NewLine,
    NewParagraph,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Edit(Intent),
    Backspace,
    DeleteSentence,
    DeleteAll,
    Redo,
    SelectWord,
    SelectSentence,
    SelectAll,
    Copy,
    Cut,
    Paste,
    Send,
    /// End capture.
    Stop,
}

pub const MAX_WORDS: usize = 20;

const FILES: [(Language, &str); 5] = [
    (Language::English, include_str!("../../../commands/en.toml")),
    (Language::Bengali, include_str!("../../../commands/bn.toml")),
    (Language::Spanish, include_str!("../../../commands/es.toml")),
    (
        Language::Mandarin,
        include_str!("../../../commands/zh.toml"),
    ),
    (
        Language::Cantonese,
        include_str!("../../../commands/yue.toml"),
    ),
];

/// Converts Chinese text to Simplified characters (OpenCC `t2s`). Core links
/// no OpenCC; the shell lends it. It is applied to the phrases as well as to
/// what is heard, so a character it turns into a variant still matches.
pub type Simplify = Box<dyn Fn(&str) -> String>;

struct Table {
    language: Language,
    reviewed: bool,
    spoken_phrases: Vec<String>,
    phrases: Vec<(String, Command)>,
    /// (before {n}, after {n})
    delete_words: Vec<(String, String)>,
}

pub struct Commands {
    own: Table,
    /// English phrases work in every language.
    english: Option<Table>,
    simplify: Simplify,
}

impl Commands {
    /// The phrases for `language`. `simplify` is used on Mandarin and
    /// Cantonese only.
    pub fn new(language: Language, simplify: Simplify) -> Self {
        // The files are bundled and tested.
        let table = |language| Table::load(language, &simplify).expect("bundled commands file");
        Self {
            own: table(language),
            english: (language != Language::English).then(|| table(Language::English)),
            simplify,
        }
    }

    /// For languages that need no `simplify`.
    pub fn plain(language: Language) -> Self {
        Self::new(language, Box::new(str::to_owned))
    }

    /// Whether a native speaker has checked this language's phrases.
    pub fn reviewed(&self) -> bool {
        self.own.reviewed
    }

    /// The ASR vocabulary, before the parser folds accents, script and numbers.
    pub fn spoken_phrases(&self) -> impl Iterator<Item = &str> {
        std::iter::once(&self.own)
            .chain(self.english.as_ref())
            .flat_map(|table| table.spoken_phrases.iter().map(String::as_str))
    }

    /// The command that `heard` says exactly, in this language or English.
    pub fn parse(&self, heard: &str) -> Option<Command> {
        self.parse_unambiguous(heard).ok().flatten()
    }

    /// Distinguish conflicting full matches from an unrecognized phrase.
    pub fn parse_unambiguous(&self, heard: &str) -> Result<Option<Command>, AmbiguousCommand> {
        let mut matched = None;
        for table in std::iter::once(&self.own).chain(self.english.as_ref()) {
            let text = normalize(table.language, heard, &self.simplify);
            let mut candidates = vec![(text.as_str(), false, false)];
            let (hesitation, polite) = edge_markers(table.language);
            let mut at = 0;
            while let Some(&(candidate, hesitated, softened)) = candidates.get(at) {
                at += 1;
                for (markers, used, next) in [
                    (hesitation, hesitated, (true, softened)),
                    (polite, softened, (hesitated, true)),
                ] {
                    if !used {
                        for marker in markers {
                            candidates.extend(
                                strip_edges(table.language, candidate, marker)
                                    .map(|text| (text, next.0, next.1)),
                            );
                        }
                    }
                }

                for command in table.find(candidate, hesitated || softened) {
                    if matched.is_some_and(|previous| previous != command) {
                        return Err(AmbiguousCommand);
                    }
                    matched = Some(command);
                }
            }
        }
        Ok(matched)
    }
}

fn file(language: Language) -> &'static str {
    FILES.iter().find(|(l, _)| *l == language).unwrap().1
}

fn chinese(language: Language) -> bool {
    matches!(language, Language::Mandarin | Language::Cantonese)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AmbiguousCommand;

fn edge_markers(language: Language) -> (&'static [&'static str], &'static [&'static str]) {
    match language {
        Language::English => (&["uh", "um"], &["please"]),
        Language::Spanish => (&["eh", "em"], &["por favor"]),
        Language::Bengali => (&["উম"], &["দয়া করে", "দয়া করে"]),
        Language::Mandarin => (&["呃", "嗯"], &["请", "請"]),
        Language::Cantonese => (&["呃", "嗯"], &["唔该", "唔該"]),
    }
}

fn strip_edges<'a>(
    language: Language,
    text: &'a str,
    marker: &str,
) -> impl Iterator<Item = &'a str> {
    let prefix = text.strip_prefix(marker);
    let suffix = text.strip_suffix(marker);
    let (prefix, suffix) = if chinese(language) {
        (prefix, suffix)
    } else {
        (
            prefix.and_then(|rest| rest.strip_prefix(' ')),
            suffix.and_then(|rest| rest.strip_suffix(' ')),
        )
    };
    prefix
        .into_iter()
        .chain(suffix)
        .filter(|rest| !rest.is_empty())
}

impl Table {
    fn load(language: Language, simplify: &Simplify) -> Result<Self, String> {
        let mut table = Self {
            language,
            reviewed: false,
            spoken_phrases: vec![],
            phrases: vec![],
            delete_words: vec![],
        };
        for (key, value) in toml_subset(file(language))? {
            let Value::List(phrases) = value else {
                let Value::Bool(reviewed) = value else {
                    unreachable!()
                };
                if key != "reviewed" {
                    return Err(format!("{key} is not a list"));
                }
                table.reviewed = reviewed;
                continue;
            };
            if key == "delete_words" {
                for phrase in &phrases {
                    table
                        .spoken_phrases
                        .extend(spoken_counts(language).map(|count| phrase.replace("{n}", count)));
                    let phrase = normalize_phrase(language, phrase, simplify);
                    let (before, after) = phrase
                        .split_once("{n}")
                        .ok_or_else(|| format!("{phrase:?} has no {{n}}"))?;
                    table.delete_words.push((before.into(), after.into()));
                }
                continue;
            }

            let command = match key.as_str() {
                "delete_word" => Command::Edit(Intent::DeleteWords(1)),
                "delete_segment" => Command::Edit(Intent::DeleteSegment),
                "undo" => Command::Edit(Intent::Undo),
                "new_line" => Command::Edit(Intent::NewLine),
                "new_paragraph" => Command::Edit(Intent::NewParagraph),
                "stop" => Command::Stop,
                "backspace" => Command::Backspace,
                "delete_sentence" => Command::DeleteSentence,
                "delete_all" => Command::DeleteAll,
                "redo" => Command::Redo,
                "select_word" => Command::SelectWord,
                "select_sentence" => Command::SelectSentence,
                "select_all" => Command::SelectAll,
                "copy" => Command::Copy,
                "cut" => Command::Cut,
                "paste" => Command::Paste,
                "send" => Command::Send,
                other => return Err(format!("unknown command {other:?}")),
            };
            table.phrases.extend(
                phrases
                    .iter()
                    .map(|phrase| (normalize_phrase(language, phrase, simplify), command)),
            );
            table.spoken_phrases.extend(phrases);
        }
        Ok(table)
    }

    fn find<'a>(&'a self, text: &'a str, stripped: bool) -> impl Iterator<Item = Command> + 'a {
        let phrases = self.phrases.iter().filter_map(move |(phrase, command)| {
            (phrase == text && !(stripped && matches!(command, Command::Send | Command::DeleteAll)))
                .then_some(*command)
        });
        let counts = self.delete_words.iter().filter_map(move |(before, after)| {
            let n = text.strip_prefix(before)?.strip_suffix(after)?;
            if n.starts_with('0') || !n.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n = n.parse().ok()?;
            (1..=MAX_WORDS)
                .contains(&n)
                .then_some(Command::Edit(Intent::DeleteWords(n)))
        });
        phrases.chain(counts)
    }
}

// --- the phrase files: a small subset of TOML ---

enum Value {
    Bool(bool),
    List(Vec<String>),
}

/// `key = true|false` and `key = ["string", ...]` (strings without escapes
/// other than \" and \\), comments, nothing else.
fn toml_subset(src: &str) -> Result<Vec<(String, Value)>, String> {
    let mut chars = src.chars().peekable();
    let mut entries = Vec::new();
    loop {
        while let Some(c) = chars.peek().copied() {
            if c == '#' {
                chars.by_ref().find(|&c| c == '\n');
            } else if c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
        if chars.peek().is_none() {
            return Ok(entries);
        }
        let mut key = String::new();
        while let Some(&c) = chars
            .peek()
            .filter(|c| c.is_ascii_alphanumeric() || **c == '_')
        {
            key.push(c);
            chars.next();
        }
        let skip_space = |chars: &mut std::iter::Peekable<std::str::Chars>| {
            while chars.next_if(|c| c.is_whitespace()).is_some() {}
        };
        skip_space(&mut chars);
        if key.is_empty() || chars.next() != Some('=') {
            return Err(format!("expected `key =` near {key:?}"));
        }
        skip_space(&mut chars);
        let value = match chars.peek() {
            Some('[') => {
                chars.next();
                let mut list = Vec::new();
                loop {
                    while chars.next_if(|c| c.is_whitespace() || *c == ',').is_some() {}
                    match chars.next() {
                        Some(']') => break,
                        Some('#') => {
                            chars.by_ref().find(|&c| c == '\n');
                        }
                        Some('"') => {
                            let mut s = String::new();
                            loop {
                                match chars.next() {
                                    Some('"') => break,
                                    Some('\\') => match chars.next() {
                                        Some(c @ ('"' | '\\')) => s.push(c),
                                        other => {
                                            return Err(format!(
                                                "{key}: unsupported escape {other:?}"
                                            ));
                                        }
                                    },
                                    Some('\n') | None => {
                                        return Err(format!("{key}: unterminated string"));
                                    }
                                    Some(c) => s.push(c),
                                }
                            }
                            list.push(s);
                        }
                        other => return Err(format!("{key}: unexpected {other:?} in list")),
                    }
                }
                Value::List(list)
            }
            _ => {
                let word: String =
                    std::iter::from_fn(|| chars.next_if(|c| c.is_ascii_alphabetic())).collect();
                match word.as_str() {
                    "true" => Value::Bool(true),
                    "false" => Value::Bool(false),
                    _ => return Err(format!("{key}: expected a list or a boolean")),
                }
            }
        };
        entries.push((key, value));
    }
}

// --- normalisation ---

fn normalize_phrase(language: Language, phrase: &str, simplify: &Simplify) -> String {
    // A control character stands in for "{n}" through normalisation.
    let text = normalize(language, &phrase.replace("{n}", "\u{1}"), simplify);
    text.replace('\u{1}', "{n}")
}

/// Case, accents (Spanish), punctuation and spacing do not count, and number
/// words become digits.
fn normalize(language: Language, text: &str, simplify: &Simplify) -> String {
    // Compatibility forms such as superscripts and circled numbers cannot
    // become part of a valid count.
    let text: String = text
        .chars()
        .map(|c| match c {
            '0'..='9' | '０'..='９' | '০'..='৯' => c,
            c if c.is_numeric() => '\u{fffd}',
            c => c,
        })
        .collect();
    let mut text = ComposingNormalizer::new_nfkc()
        .normalize(&text)
        .into_owned();
    if chinese(language) {
        text = ComposingNormalizer::new_nfkc()
            .normalize(&simplify(&text))
            .into_owned();
    }
    let categories = CodePointMapData::<GeneralCategory>::new();
    let text: String = text
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            c => c,
        })
        .collect();
    // Before punctuation becomes spacing, which would hide a sign or a point.
    let text: String = poison_numbers(&categories, language, &text)
        .chars()
        .map(|c| match c {
            '\u{9e6}'..='\u{9ef}' => char::from(b'0' + (c as u32 - 0x9e6) as u8),
            c if GeneralCategoryGroup::Punctuation.contains(categories.get(c)) => ' ',
            c => c,
        })
        .collect();
    if chinese(language) {
        let text: String = text.split_whitespace().collect();
        return chinese_numerals(&text);
    }
    let text = text
        .split_whitespace()
        .map(|token| number_word(language, token).unwrap_or_else(|| token.to_owned()))
        .collect::<Vec<_>>()
        .join(" ");
    if language == Language::Bengali {
        text.replace(" টি", "টি")
            .replace(" টা", "টা")
            .replace(" টো", "টা")
    } else {
        text
    }
}

/// A count is a whole unsigned integer or a number word. A digit run next to a
/// sign, or with other punctuation between it and another digit ("-2", "+2",
/// "2.0", "1,5", "2。0"; spaces between them do not matter), becomes U+FFFD, which no phrase has: dropping the
/// punctuation must not make it a count. In Chinese, where spaces are dropped
/// too, two digit runs with only spaces between ("2 0") are not one.
fn poison_numbers(
    categories: &CodePointMapDataBorrowed<GeneralCategory>,
    language: Language,
    text: &str,
) -> String {
    let chinese = chinese(language);
    let punct = |c: Option<char>| {
        c.is_some_and(|c| GeneralCategoryGroup::Punctuation.contains(categories.get(c)) || c == '+')
    };
    let sign = |c: char| {
        matches!(c, '+' | '\u{2212}' | '\u{b1}')
            || categories.get(c) == GeneralCategory::DashPunctuation
    };
    let chars: Vec<char> = text.chars().collect();
    // Spaces do not separate a sign or a point from its digits ("- 2", "2 . 0").
    let before = |from: usize| (0..from).rev().find(|&i| !chars[i].is_whitespace());
    let after = |from: usize| (from..chars.len()).find(|&i| !chars[i].is_whitespace());
    let at_char = |at: Option<usize>| at.and_then(|i| chars.get(i).copied());
    let number = |c: char| {
        c.is_ascii_digit()
            || ('০'..='৯').contains(&c)
            || (chinese && (c == '十' || chinese_digit(c).is_some()))
    };
    let digit = |at: Option<usize>| at_char(at).is_some_and(number);
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        if !number(chars[at]) {
            if sign(chars[at]) {
                let token: String = chars[at + 1..]
                    .iter()
                    .copied()
                    .skip_while(|c| c.is_whitespace() || punct(Some(*c)))
                    .take_while(|c| !c.is_whitespace() && !punct(Some(*c)))
                    .collect();
                if token.starts_with(number) || number_word(language, &token).is_some() {
                    out.push('\u{fffd}');
                }
            }
            out.push(chars[at]);
            at += 1;
            continue;
        }
        let start = at;
        while digit(Some(at)) {
            at += 1;
        }
        let prev_at = before(start);
        let prev = at_char(prev_at);
        let next_at = after(at);
        let next = at_char(next_at);
        let signed = prev.is_some_and(sign);
        let point_before = punct(prev)
            && (matches!(prev, Some('.' | ','))
                || digit(
                    (0..start)
                        .rev()
                        .find(|&i| !chars[i].is_whitespace() && !punct(Some(chars[i]))),
                ));
        let point_after = punct(next)
            && digit(
                (at..chars.len()).find(|&i| !chars[i].is_whitespace() && !punct(Some(chars[i]))),
            );
        let written = |c| c == '十' || chinese_digit(c).is_some();
        let same_script = |c: char| {
            c.is_ascii_digit() == chars[start].is_ascii_digit()
                && written(c) == written(chars[start])
        };
        let mixed = !chars[start..at].iter().copied().all(same_script);
        let split_run = chinese
            && [prev, next]
                .into_iter()
                .flatten()
                .any(|c| number(c) && !(written(c) && written(chars[start])));
        if signed || point_before || point_after || split_run || mixed {
            out.push('\u{fffd}');
        } else {
            out.extend(&chars[start..at]);
        }
    }
    out
}

const EN: &[(&str, u8)] = &[
    ("one", 1),
    ("two", 2),
    ("three", 3),
    ("four", 4),
    ("five", 5),
    ("six", 6),
    ("seven", 7),
    ("eight", 8),
    ("nine", 9),
    ("ten", 10),
    ("eleven", 11),
    ("twelve", 12),
    ("thirteen", 13),
    ("fourteen", 14),
    ("fifteen", 15),
    ("sixteen", 16),
    ("seventeen", 17),
    ("eighteen", 18),
    ("nineteen", 19),
    ("twenty", 20),
];
const ES: &[(&str, u8)] = &[
    ("un", 1),
    ("una", 1),
    ("uno", 1),
    ("dos", 2),
    ("tres", 3),
    ("cuatro", 4),
    ("cinco", 5),
    ("seis", 6),
    ("siete", 7),
    ("ocho", 8),
    ("nueve", 9),
    ("diez", 10),
    ("once", 11),
    ("doce", 12),
    ("trece", 13),
    ("catorce", 14),
    ("quince", 15),
    ("dieciseis", 16),
    ("diecisiete", 17),
    ("dieciocho", 18),
    ("diecinueve", 19),
    ("veinte", 20),
];
const BN: &[(&str, u8)] = &[
    ("এক", 1),
    ("দুই", 2),
    ("দু", 2),
    ("তিন", 3),
    ("চার", 4),
    ("পাঁচ", 5),
    ("পাচ", 5),
    ("ছয়", 6),
    ("সাত", 7),
    ("আট", 8),
    ("নয়", 9),
    ("দশ", 10),
    ("এগারো", 11),
    ("বারো", 12),
    ("তেরো", 13),
    ("চৌদ্দ", 14),
    ("পনেরো", 15),
    ("ষোলো", 16),
    ("সতেরো", 17),
    ("আঠারো", 18),
    ("উনিশ", 19),
    ("ঊনিশ", 19),
    ("বিশ", 20),
];
// Include both words for two, since the natural choice depends on the phrase.
const ZH_COUNTS: &[(&str, u8)] = &[
    ("一", 1),
    ("二", 2),
    ("两", 2),
    ("三", 3),
    ("四", 4),
    ("五", 5),
    ("六", 6),
    ("七", 7),
    ("八", 8),
    ("九", 9),
    ("十", 10),
    ("十一", 11),
    ("十二", 12),
    ("十三", 13),
    ("十四", 14),
    ("十五", 15),
    ("十六", 16),
    ("十七", 17),
    ("十八", 18),
    ("十九", 19),
    ("二十", 20),
];

fn spoken_counts(language: Language) -> impl Iterator<Item = &'static str> {
    let words = match language {
        Language::English => EN,
        Language::Spanish => ES,
        Language::Bengali => BN,
        Language::Mandarin | Language::Cantonese => ZH_COUNTS,
    };
    words.iter().filter_map(|&(word, count)| {
        (1..=MAX_WORDS)
            .contains(&usize::from(count))
            .then_some(match word {
                "dieciseis" => "dieciséis",
                _ => word,
            })
    })
}

/// Bengali counts things with a suffix: "তিনটি শব্দ". "টো" is the same as "টা".
const BN_SUFFIXES: [(&str, &str); 3] = [("টি", "টি"), ("টা", "টা"), ("টো", "টা")];

fn number_word(language: Language, token: &str) -> Option<String> {
    let (table, split) = match language {
        Language::English => (EN, false),
        Language::Spanish => (ES, false),
        Language::Bengali => (BN, true),
        _ => return None,
    };
    let find = |word: &str| {
        let nfkc = ComposingNormalizer::new_nfkc();
        table
            .iter()
            .find(|(key, _)| nfkc.normalize(key) == word)
            .map(|(_, n)| *n)
    };
    if let Some(n) = find(token) {
        return Some(n.to_string());
    }
    if split {
        let nfkc = ComposingNormalizer::new_nfkc();
        for (suffix, kept) in BN_SUFFIXES {
            let suffix = nfkc.normalize(suffix);
            if let Some(n) = token.strip_suffix(suffix.as_ref()).and_then(find) {
                return Some(format!("{n}{kept}"));
            }
        }
        // "দুটো" and "২টো": a digit before the suffix keeps its suffix form.
        for (suffix, kept) in BN_SUFFIXES {
            let suffix = nfkc.normalize(suffix);
            if let Some(digits) = token.strip_suffix(suffix.as_ref())
                && !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
            {
                return Some(format!("{digits}{kept}"));
            }
        }
    }
    None
}

fn chinese_digit(c: char) -> Option<u8> {
    match c {
        '零' | '〇' => Some(0),
        '一' => Some(1),
        '二' | '两' | '兩' => Some(2),
        '三' => Some(3),
        '四' => Some(4),
        '五' => Some(5),
        '六' => Some(6),
        '七' => Some(7),
        '八' => Some(8),
        '九' => Some(9),
        _ => None,
    }
}

/// Replace each run of Chinese numerals (一二两兩三…十) by its value.
fn chinese_numerals(text: &str) -> String {
    let digit = chinese_digit;
    let numeral = |c: char| c == '十' || digit(c).is_some();
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(numeral) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(|c| !numeral(c)).unwrap_or(rest.len());
        let run: Vec<char> = rest[..end].chars().collect();
        // 十, 十五, 二十, 二十五, or a single digit.
        let value = match run.as_slice() {
            [c] => digit(*c).or((*c == '十').then_some(10)),
            [
                '十',
                u @ ('一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九'),
            ] => digit(*u).map(|u| 10 + u),
            ['二', '十'] => Some(20),
            _ => None,
        };
        match value {
            Some(value) => out.push_str(&value.to_string()),
            None => out.push_str(&rest[..end]),
        }
        rest = &rest[end..];
    }
    out + rest
}

// --- word boundaries, for erase ---

fn is_word_char(categories: &CodePointMapDataBorrowed<GeneralCategory>, c: char) -> bool {
    !c.is_whitespace() && !GeneralCategoryGroup::Punctuation.contains(categories.get(c))
}

/// Byte offsets at which each word of `text` starts. Whitespace separates
/// words in every language but Chinese, which uses ICU4X's dictionary. A
/// space or tab before a word is not part of the offset; use `with_spacing`.
pub(crate) fn word_starts(language: Language, text: &str) -> Vec<usize> {
    if chinese(language) {
        let categories = CodePointMapData::<GeneralCategory>::new();
        let segmenter = WordSegmenter::new_dictionary(Default::default());
        let bounds: Vec<usize> = segmenter.segment_str(text).collect();
        return bounds
            .windows(2)
            .filter(|pair| {
                text[pair[0]..pair[1]]
                    .chars()
                    .any(|c| is_word_char(&categories, c))
            })
            .map(|pair| pair[0])
            .collect();
    }
    let mut starts = Vec::new();
    let mut previous_space = true;
    for (at, c) in text.char_indices() {
        if !c.is_whitespace() && previous_space {
            starts.push(at);
        }
        previous_space = c.is_whitespace();
    }
    starts
}

/// Where the text to erase for a word starting at `start` begins: the spaces
/// and tabs before it go too (a line break stays).
pub(crate) fn with_spacing(text: &str, start: usize) -> usize {
    text[..start].trim_end_matches([' ', '\t', '\u{a0}']).len()
}

/// Whether `at` falls between two grapheme clusters of `text`, so that a cut
/// there leaves a Bengali conjunct, an emoji sequence or a flag whole. The
/// whole text is segmented: a flag is a pair of regional indicators, and which
/// pairs are flags depends on where the run of them starts.
pub fn is_grapheme_boundary(text: &str, at: usize) -> bool {
    text.is_char_boundary(at)
        && GraphemeClusterSegmenter::new()
            .segment_str(text)
            .any(|bound| bound == at)
}

/// `is_grapheme_boundary` for text that is only a window onto a longer one,
/// when `truncated`: its first characters may be the tail of a cluster or of a
/// run of regional indicators whose start is out of sight, which decides which
/// pairs are flags. Only what follows the window's first ordinary character
/// (one that begins nothing and continues nothing) is judged; a cut before
/// that, or a window with no such character, is not a boundary we can vouch
/// for. A run of indicators longer than the window is refused that way.
pub fn is_grapheme_boundary_in_window(text: &str, truncated: bool, at: usize) -> bool {
    if !truncated {
        return is_grapheme_boundary(text, at);
    }
    let classes = CodePointMapData::<GraphemeClusterBreak>::new();
    text.char_indices()
        .find(|&(_, c)| classes.get(c) == GraphemeClusterBreak::Other)
        .is_some_and(|(start, _)| at > start && is_grapheme_boundary(&text[start..], at - start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_files_parse_and_every_phrase_survives_normalisation() {
        for (language, _) in FILES {
            let table = Table::load(language, &(Box::new(str::to_owned) as Simplify)).unwrap();
            assert!(!table.phrases.is_empty(), "{language:?}");
            assert!(
                table
                    .phrases
                    .iter()
                    .all(|(phrase, _)| !phrase.is_empty() && !phrase.contains("{n}"))
            );
            assert!(!table.delete_words.is_empty(), "{language:?}");
        }
        assert!(Commands::plain(Language::English).reviewed());
        assert!(!Commands::plain(Language::Bengali).reviewed());
    }

    #[test]
    fn spoken_phrases_include_counts_and_match_exactly() {
        for (lang, example) in [
            (Language::English, "delete twenty words"),
            (Language::Spanish, "borra dieciséis palabras"),
            (Language::Bengali, "তিনটি শব্দ মুছুন"),
            (Language::Mandarin, "删除两个词"),
            (Language::Cantonese, "删走十九个词"),
        ] {
            let commands = Commands::plain(lang);
            assert!(commands.spoken_phrases().any(|phrase| phrase == example));
            assert!(
                commands
                    .spoken_phrases()
                    .any(|phrase| phrase == "delete three words")
            );
            for phrase in commands.spoken_phrases() {
                assert!(commands.parse(phrase).is_some(), "{lang:?}: {phrase:?}");
            }
        }
    }

    #[test]
    fn a_malformed_file_is_an_error() {
        assert!(toml_subset("reviewed = maybe").is_err());
        assert!(toml_subset("a = [\"x\" \"y\"]").is_ok());
        assert!(toml_subset("a = [\"x\\n\"]").is_err());
        assert!(toml_subset("a = [\"x").is_err());
        assert!(toml_subset("= 1").is_err());
    }

    #[test]
    fn chinese_numerals_become_digits() {
        for (heard, digits) in [
            ("删除两个词", "删除2个词"),
            ("删除十个词", "删除10个词"),
            ("删除十五个词", "删除15个词"),
            ("删除二十个词", "删除20个词"),
            ("删除二十五个词", "删除二十五个词"),
            ("删除三个词", "删除3个词"),
            ("一二三", "一二三"),
        ] {
            assert_eq!(chinese_numerals(heard), digits);
        }
    }

    #[test]
    fn words_start_after_whitespace_and_clusters_stay_whole() {
        let text = "ব্যবহার করুন 👨\u{200d}👩\u{200d}👧 ok";
        let starts = word_starts(Language::Bengali, text);
        let words: Vec<&str> = starts
            .iter()
            .map(|&s| text[s..].split_whitespace().next().unwrap())
            .collect();
        assert_eq!(words, ["ব্যবহার", "করুন", "👨\u{200d}👩\u{200d}👧", "ok"]);
        assert!(starts.iter().all(|&at| is_grapheme_boundary(text, at)));
        // Inside a conjunct and inside an emoji sequence is not a boundary.
        let conjunct = text.find('্').unwrap();
        assert!(!is_grapheme_boundary(text, conjunct));
        let zwj = text.find('\u{200d}').unwrap();
        assert!(!is_grapheme_boundary(text, zwj));
        assert_eq!(with_spacing("a  b\n c", 6), 5);
        assert_eq!(with_spacing("a  b", 3), 1);
    }

    #[test]
    fn a_window_cuts_no_flag_pair_in_two() {
        let flags = "\u{1f1e9}\u{1f1ea}"; // DE
        let ri = '\u{1f1e6}';
        // Read in full: as is_grapheme_boundary says (a flag is 8 bytes).
        assert!(is_grapheme_boundary_in_window(flags, false, 8));
        assert!(!is_grapheme_boundary_in_window(flags, false, 4));
        // A window of indicators only: where the run began is unknown.
        let run: String = std::iter::repeat_n(ri, 5).collect();
        assert!(!is_grapheme_boundary_in_window(&run, true, 8));
        assert!(!is_grapheme_boundary_in_window(&run, true, 12));
        // An ordinary character in front settles it: pairs from there on.
        let text = format!("x{run}");
        assert!(is_grapheme_boundary_in_window(&text, true, 1 + 8));
        assert!(!is_grapheme_boundary_in_window(&text, true, 1 + 12));
        // Indicators cut off in front of the ordinary character don't matter.
        let text = format!("{ri}{ri}{ri}ab{run}");
        let a = 12;
        assert!(is_grapheme_boundary_in_window(&text, true, a + 2 + 8));
        assert!(!is_grapheme_boundary_in_window(&text, true, a + 2 + 12));
        // A cut at or before the first ordinary character is not judged.
        assert!(!is_grapheme_boundary_in_window(&text, true, a));
    }
}
