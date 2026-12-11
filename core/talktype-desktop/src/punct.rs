//! English punctuation and casing (sherpa-onnx online CNN-BiLSTM), plugged
//! into core's `format` hook: a chunk is decided once, when it commits.

use std::path::Path;
use std::sync::OnceLock;

use sherpa_onnx::{OnlinePunctuation, OnlinePunctuationConfig};

use crate::Result;

/// Words after the chunk that the model may see (plan §2.4).
const LOOKAHEAD: usize = 2;
/// Committed words the model sees before the chunk.
const CONTEXT: usize = 30;
const SENTENCE_END: [char; 3] = ['.', '?', '!'];

/// Global because core's `format` hook is a plain function pointer.
static MODEL: OnceLock<OnlinePunctuation> = OnceLock::new();

pub fn load(dir: &Path) -> Result<()> {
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
    let model = OnlinePunctuation::create(&config).ok_or("could not create the punctuator")?;
    let _ = MODEL.set(model);
    Ok(())
}

/// Core's `format` hook: `before` is the text already typed, `stable` the raw
/// words committing now, `after` the raw words heard after them.
pub fn format(before: &str, stable: &str, after: &str) -> String {
    format_with(
        |text| MODEL.get().and_then(|model| model.add_punctuation(text)),
        before,
        stable,
        after,
    )
}

fn format_with(
    punctuate: impl Fn(&str) -> Option<String>,
    before: &str,
    stable: &str,
    after: &str,
) -> String {
    // The model takes lower-case words without punctuation.
    let plain = |text: &str| -> Vec<String> {
        text.split_whitespace()
            .map(|word| {
                word.trim_matches(|c| matches!(c, '.' | ',' | '?' | '!'))
                    .to_lowercase()
            })
            .filter(|word| !word.is_empty())
            .collect()
    };
    let mut window = plain(before);
    window.drain(..window.len().saturating_sub(CONTEXT));
    let start = window.len();
    let chunk = plain(stable);
    let end = start + chunk.len();
    window.extend(chunk);
    window.extend(plain(after).into_iter().take(LOOKAHEAD));

    let marked = punctuate(&window.join(" "));
    let marked: Vec<&str> = marked.as_deref().unwrap_or("").split_whitespace().collect();
    // If the model failed or re-split the words, type them unmarked.
    let marked: Vec<String> = if marked.len() == window.len() {
        marked.iter().map(|word| word.to_string()).collect()
    } else {
        window.iter().map(|word| capital_i(word)).collect()
    };
    let mut words = marked[start..end].to_vec();

    // The first word's case has to agree with the punctuation already typed,
    // which can no longer change.
    if let Some(first) = words.first_mut() {
        let before = before.trim_end();
        if before.is_empty() || before.ends_with(SENTENCE_END) {
            let mut chars = first.chars();
            if let Some(c) = chars.next() {
                *first = c.to_uppercase().chain(chars).collect();
            }
        } else if start > 0 && marked[start - 1].ends_with(SENTENCE_END) {
            *first = capital_i(&first.to_lowercase());
        }
    }
    words.join(" ")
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
        let model = |text: &str| {
            let mut capital = true;
            let words = text.split(' ').map(|word| {
                let mut word = word.to_owned();
                if std::mem::replace(&mut capital, word == "done") {
                    word[..1].make_ascii_uppercase();
                }
                if word.eq_ignore_ascii_case("done") {
                    word.push('.');
                }
                word
            });
            Some(words.collect::<Vec<_>>().join(" "))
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
}
