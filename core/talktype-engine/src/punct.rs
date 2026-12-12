//! Punctuation and casing, plugged into core's `format` hook: a chunk is
//! decided once, when it commits. Two backends: the 47-language model (plan
//! §2.4) and sherpa-onnx's English-only one.

use std::path::Path;
use std::sync::{PoisonError, RwLock};

use sherpa_onnx::{OnlinePunctuation, OnlinePunctuationConfig};

use crate::{Result, punct47::Punct47};

/// Words after the chunk that the model may see (plan §2.4, raised to 4 for
/// G11 comma accuracy). A Chinese character counts as a word, as the
/// recognizers emit them.
pub const LOOKAHEAD: usize = 4;
/// Committed words the model sees before the chunk.
const CONTEXT: usize = 30;
const SENTENCE_END: [char; 10] = ['.', '?', '!', '।', '。', '？', '！', '؟', '።', '፧'];
const OTHER_MARKS: [char; 9] = [',', ';', '¿', '，', '、', '・', '；', '،', '፣'];

#[derive(Clone, Copy)]
pub enum Backend {
    /// punct_cap_seg_47_language through ONNX Runtime.
    Multi,
    /// sherpa-onnx online CNN-BiLSTM, English only.
    English,
}

enum Model {
    Multi(Punct47),
    English(OnlinePunctuation),
}

/// Global because core's `format` hook is a plain function pointer.
static MODEL: RwLock<Option<Model>> = RwLock::new(None);

/// Free the model, for a language that punctuates itself.
pub fn unload() {
    *MODEL.write().unwrap_or_else(PoisonError::into_inner) = None;
}

/// Does nothing if a model is loaded already.
pub fn load(backend: Backend, cache: &Path) -> Result<()> {
    load_from(backend, cache, None)
}

pub(crate) fn load_from(backend: Backend, cache: &Path, fallback: Option<&Path>) -> Result<()> {
    let resolve = |id: &str| talktype_models::model_dir(cache, fallback, id, Path::new(id));
    let mut loaded = MODEL.write().unwrap_or_else(PoisonError::into_inner);
    if loaded.is_some() {
        return Ok(());
    }
    let model = match backend {
        Backend::Multi => Model::Multi(Punct47::load(&resolve("punct47"))?),
        Backend::English => {
            let dir = resolve("sherpa-onnx-online-punct-en-2024-08-06");
            let file = |name: &str| -> Result<Option<String>> {
                let path = dir.join(name);
                if !path.is_file() {
                    return Err(format!("missing model file {}", path.display()).into());
                }
                Ok(Some(
                    path.to_str().ok_or("model path must be UTF-8")?.into(),
                ))
            };
            let mut config = OnlinePunctuationConfig::default();
            config.model.cnn_bilstm = file("model.int8.onnx")?;
            config.model.bpe_vocab = file("bpe.vocab")?;
            Model::English(
                OnlinePunctuation::create(&config).ok_or("could not create the punctuator")?,
            )
        }
    };
    *loaded = Some(model);
    Ok(())
}

/// Mark plain words: one marked word out for each word in, or None on failure.
pub fn mark(words: &[String]) -> Option<Vec<String>> {
    match MODEL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()?
    {
        Model::Multi(model) => model
            .mark(words)
            .map_err(|e| eprintln!("punctuation failed: {e}"))
            .ok(),
        Model::English(model) => {
            let marked = model.add_punctuation(&words.join(" "))?;
            Some(marked.split_whitespace().map(str::to_owned).collect())
        }
    }
}

/// Core's `format` hook: `before` is the text already typed, `stable` the raw
/// words committing now, `after` the raw words heard after them.
pub fn format(before: &str, stable: &str, after: &str) -> String {
    crate::perf::measure(crate::perf::Stage::Punctuation, || {
        format_with(mark, before, stable, after)
    })
}

fn format_with(
    punctuate: impl Fn(&[String]) -> Option<Vec<String>>,
    before: &str,
    stable: &str,
    after: &str,
) -> String {
    let mut window = words(before);
    window.drain(..window.len().saturating_sub(CONTEXT));
    let start = window.len();
    let chunk = words(stable);
    let end = start + chunk.len();
    window.extend(chunk);
    window.extend(words(after).into_iter().take(LOOKAHEAD));

    // If the model failed or re-split the words, type them unmarked.
    let marked = punctuate(&window)
        .filter(|marked| marked.len() == window.len())
        .unwrap_or_else(|| window.iter().map(|word| capital_i(word)).collect());
    let mut chunk = marked[start..end].to_vec();

    // The first word's case has to agree with the punctuation already typed,
    // which can no longer change.
    if let Some(first) = chunk.first_mut() {
        let before = before.trim_end();
        if before.is_empty() || before.ends_with(SENTENCE_END) {
            // Skips a leading "¿".
            if let Some((at, c)) = first.char_indices().find(|(_, c)| c.is_alphanumeric()) {
                let upper: String = c.to_uppercase().collect();
                first.replace_range(at..at + c.len_utf8(), &upper);
            }
        } else if start > 0 && marked[start - 1].ends_with(SENTENCE_END) {
            *first = capital_i(&first.to_lowercase());
        }
    }
    // A space between two English words in Chinese text is part of the chunk:
    // core adds none.
    let space = if stable.starts_with(' ') { " " } else { "" };
    format!("{space}{}", join(&chunk))
}

/// The models take lower-case words without punctuation. Each Chinese
/// character is a word of its own.
fn words(text: &str) -> Vec<String> {
    let mark = |c| SENTENCE_END.contains(&c) || OTHER_MARKS.contains(&c);
    let mut out = Vec::new();
    for token in text.split_whitespace() {
        // Marks inside a word stay ("3.5"); Chinese text has no spaces to
        // split at, so cut at its characters and full-width marks.
        let mut rest = token;
        while !rest.is_empty() {
            let cut = rest
                .char_indices()
                .find(|&(_, c)| is_han(c) || (mark(c) && !c.is_ascii()));
            let (head, tail) = rest.split_at(cut.map_or(rest.len(), |(at, _)| at));
            let head = head.trim_matches(mark);
            if !head.is_empty() {
                out.push(head.to_lowercase());
            }
            let mut tail = tail.chars();
            if let Some(c) = tail.next()
                && is_han(c)
            {
                out.push(c.into());
            }
            rest = tail.as_str();
        }
    }
    out
}

pub fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

/// Whether a space goes between two words: not between Chinese characters.
pub fn spaced(left: &str, right: &str) -> bool {
    !(left.chars().any(is_han) && right.chars().next().is_some_and(is_han))
}

pub fn join(words: &[String]) -> String {
    let mut text = String::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 && spaced(&words[i - 1], word) {
            text.push(' ');
        }
        text.push_str(word);
    }
    text
}

/// Capitalise the pronoun "I" and its contractions in a lower-case word.
fn capital_i(word: &str) -> String {
    match word.strip_prefix('i') {
        Some(rest) if !rest.starts_with(char::is_alphanumeric) => format!("I{rest}"),
        _ => word.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_only_the_chunk_and_agrees_with_typed_text() {
        // A model that ends a sentence after "done" and capitalises the next word.
        let model = |words: &[String]| {
            let mut capital = true;
            let marked = words.iter().map(|word| {
                let mut word = word.clone();
                if std::mem::replace(&mut capital, word == "done") {
                    word[..1].make_ascii_uppercase();
                }
                if word.eq_ignore_ascii_case("done") {
                    word.push('.');
                }
                word
            });
            Some(marked.collect())
        };
        let run = |before, stable, after| format_with(model, before, stable, after);
        assert_eq!(run("", "WE ARE DONE", "NOW GO HOME"), "We are done.");
        assert_eq!(run("We are done.", "NOW GO", ""), "Now go");
        // The sentence end was not typed, so the next word stays lower-case.
        assert_eq!(run("We are done", "NOW GO", ""), "now go");
        // Typed sentence end that this run of the model does not see.
        assert_eq!(run("Stop.", "NOW", ""), "Now");
        assert_eq!(
            format_with(|_| None, "so,", "I'M SURE IT IS", ""),
            "I'm sure it is"
        );
    }

    #[test]
    fn chinese_characters_are_words() {
        assert_eq!(
            words("你好，世界。OK 3.5, ¿qué?"),
            ["你", "好", "世", "界", "ok", "3.5", "qué"]
        );
        let echo = |words: &[String]| {
            // The lookahead is four characters, not the whole tail.
            assert_eq!(join(words), "他来了我们走吧好吗");
            Some(words.to_vec())
        };
        assert_eq!(
            format_with(echo, "他来了。", "我们", "走吧好吗现在"),
            "我们"
        );
        let echo = |words: &[String]| Some(words.to_vec());
        assert_eq!(format_with(echo, "我说 ok", " go", ""), " go");
    }
}
