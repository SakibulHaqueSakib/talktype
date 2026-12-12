//! `1-800-BAD-CODE/punct_cap_seg_47_language` (Apache-2.0), int8, run on the
//! ONNX Runtime that sherpa-onnx already links statically.
//! `tools/export/punct/export.py` makes its two files.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

use crate::{
    Result,
    punct::{is_han, spaced},
};

const BOS: i64 = 1;
const EOS: i64 = 2;
const UNK: i64 = 0;
/// The model's limit is 128 tokens, including BOS and EOS.
const MAX_TOKENS: usize = 126;
/// Longest vocabulary piece in characters, and the width of `cap_preds`.
const MAX_PIECE: usize = 16;
const SPACE: char = '▁';
/// `post_labels` from the model's config.yaml; 0 is "no mark".
const POST: [&str; 16] = [
    "", ".", ",", "?", "？", "，", "。", "、", "・", "।", "؟", "،", ";", "።", "፣", "፧",
];
/// Sentence-end indices in `POST`: `.`, `?`, `？`, `。`, `।`, `؟`, `።`, `፧`.
const END_IDS: [usize; 8] = [1, 3, 4, 6, 9, 10, 13, 15];
/// Comma indices in `POST`: `,`, `，`, `、`, `،`, `፣`.
const COMMA_IDS: [usize; 5] = [2, 5, 7, 11, 14];

/// Per-script logit biases and capitalisation threshold applied when the model
/// exports `post_logits` and `cap_probs`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Thresholds {
    comma_bias: f32,
    end_bias: f32,
    cap_threshold: f32,
}

impl Thresholds {
    fn for_words(words: &[String]) -> Self {
        let mut has_han = false;
        let mut has_bn = false;
        for word in words {
            for c in word.chars() {
                if is_han(c) {
                    has_han = true;
                    break;
                }
                if ('\u{0980}'..='\u{09ff}').contains(&c) {
                    has_bn = true;
                }
            }
            if has_han {
                break;
            }
        }
        if has_han {
            Self {
                comma_bias: 0.0,
                end_bias: 0.0,
                cap_threshold: 0.5,
            }
        } else if has_bn {
            Self {
                comma_bias: 0.2,
                end_bias: -1.0,
                cap_threshold: 0.5,
            }
        } else {
            Self {
                comma_bias: 0.8,
                end_bias: 0.0,
                cap_threshold: 0.42,
            }
        }
    }

    fn pick_post(self, logits: &[f32]) -> usize {
        let mut best_id = 0;
        let mut best_val = f32::NEG_INFINITY;
        for (id, &raw) in logits.iter().enumerate() {
            let val = if COMMA_IDS.contains(&id) {
                raw + self.comma_bias
            } else if END_IDS.contains(&id) {
                raw + self.end_bias
            } else {
                raw
            };
            if val > best_val {
                best_val = val;
                best_id = id;
            }
        }
        best_id
    }
}

unsafe extern "C" {
    /// From the libonnxruntime.a that sherpa-onnx-sys links.
    fn OrtGetApiBase() -> *const ort::sys::OrtApiBase;
}

/// ort allows one environment per process, even after the first is dropped,
/// so it outlives the model: unloading frees the session, which is the memory.
static ENVIRONMENT: OnceLock<Environment> = OnceLock::new();

pub struct Punct47 {
    session: Mutex<Session>,
    vocab: Vocab,
}

/// ASR and punctuation run sequentially on the same worker thread, so both can
/// use the big-core pair on Android without competing.
pub const THREADS: usize = 2;

impl Punct47 {
    pub fn load(dir: &Path) -> Result<Self> {
        let model = dir.join("model.int8.onnx");
        let vocab = dir.join("vocab.tsv");
        for path in [&model, &vocab] {
            if !path.is_file() {
                return Err(format!(
                    "missing model file {} (make it with tools/export/punct/export.py)",
                    path.display()
                )
                .into());
            }
        }
        if ENVIRONMENT.get().is_none() {
            // SAFETY: OrtGetApiBase returns a static table, and GetApi returns
            // null or a pointer to a static OrtApi of the requested version.
            let api = unsafe {
                let api = ((*OrtGetApiBase()).GetApi)(ort::sys::ORT_API_VERSION);
                if api.is_null() {
                    return Err("the linked ONNX Runtime is too old".into());
                }
                std::ptr::read(api)
            };
            ort::set_api(api);
            let _ = ENVIRONMENT.set(ort::init().with_telemetry(false).build()?);
        }
        let environment = ENVIRONMENT.get().ok_or("no ONNX Runtime environment")?;
        let session = Session::builder(environment)?
            .with_intra_threads(THREADS)
            .map_err(|e| e.to_string())?
            .commit_from_file(&model)?;
        Ok(Self {
            session: Mutex::new(session),
            vocab: Vocab::parse(&std::fs::read_to_string(vocab)?)?,
        })
    }

    /// Punctuate and case plain words, one word out per word in.
    pub fn mark(&self, words: &[String]) -> Result<Vec<String>> {
        // The text as the tokenizer sees it; each character knows its word.
        let mut chars = Vec::new();
        let mut owner = Vec::new();
        for (i, word) in words.iter().enumerate() {
            if i == 0 || spaced(&words[i - 1], word) {
                chars.push(SPACE);
                owner.push(i);
            }
            for c in word.chars() {
                chars.push(c);
                owner.push(i);
            }
        }
        let tokens = self.vocab.encode(&chars);
        let thresholds = Thresholds::for_words(words);
        let mut out = vec![String::new(); words.len()];
        let mut session = self.session.lock().map_err(|e| e.to_string())?;
        // Only a long commit at a pause overflows one window.
        for window in tokens.chunks(MAX_TOKENS) {
            let mut ids = vec![BOS];
            ids.extend(window.iter().map(|token| token.id));
            ids.push(EOS);
            let input = Tensor::from_array(([1, ids.len()], ids))?;
            let outputs = session.run(ort::inputs!["input_ids" => input])?;
            let (_, pre) = outputs["pre_preds"].try_extract_tensor::<i64>()?;
            let post_logits = outputs
                .get("post_logits")
                .map(|v| v.try_extract_tensor::<f32>())
                .transpose()?;
            let post_preds = if post_logits.is_none() {
                Some(outputs["post_preds"].try_extract_tensor::<i64>()?)
            } else {
                None
            };
            let cap_probs = outputs
                .get("cap_probs")
                .map(|v| v.try_extract_tensor::<f32>())
                .transpose()?;
            let cap_preds = if cap_probs.is_none() {
                Some(outputs["cap_preds"].try_extract_tensor::<bool>()?)
            } else {
                None
            };
            // Position 0 is BOS.
            for (t, token) in window.iter().enumerate().map(|(i, token)| (i + 1, token)) {
                let mut first = true;
                for (k, at) in (token.start..token.end).enumerate() {
                    let c = chars[at];
                    if c == SPACE {
                        continue;
                    }
                    let word = &mut out[owner[at]];
                    if std::mem::take(&mut first) && pre[t] == 1 {
                        word.push('¿');
                    }
                    let upper = if k < MAX_PIECE {
                        if let Some((_, probs)) = &cap_probs {
                            probs[t * MAX_PIECE + k] > thresholds.cap_threshold
                        } else {
                            cap_preds.as_ref().unwrap().1[t * MAX_PIECE + k]
                        }
                    } else {
                        false
                    };
                    if upper {
                        word.extend(c.to_uppercase());
                    } else {
                        word.push(c);
                    }
                    if at + 1 == token.end {
                        let post_id = if let Some((_, logits)) = &post_logits {
                            thresholds.pick_post(&logits[t * POST.len()..(t + 1) * POST.len()])
                        } else {
                            post_preds.as_ref().unwrap().1[t] as usize
                        };
                        let label = POST.get(post_id).copied().unwrap_or("");
                        // Inside a word only an acronym's periods belong
                        // ("U.S."); the model also marks "40,000" as "40.,000".
                        let inside = owner.get(at + 1) == Some(&owner[at]);
                        if !inside
                            || (label == "."
                                && c.is_ascii_alphabetic()
                                && chars[at + 1].is_ascii_alphabetic())
                        {
                            word.push_str(label);
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

#[derive(Debug, PartialEq)]
struct Token {
    id: i64,
    /// Characters of the input it covers.
    start: usize,
    end: usize,
}

/// A SentencePiece unigram vocabulary. The model's normaliser is "identity",
/// so tokenizing is only the best-scoring split into pieces.
struct Vocab {
    pieces: HashMap<String, (i64, f32)>,
    unk_score: f32,
}

impl Vocab {
    /// Lines of "id<TAB>score<TAB>piece".
    fn parse(text: &str) -> Result<Self> {
        let mut pieces = HashMap::new();
        let mut min = 0.0_f32;
        for line in text.split_terminator('\n') {
            let mut fields = line.splitn(3, '\t');
            let (Some(id), Some(score), Some(piece)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(format!("bad vocabulary line {line:?}").into());
            };
            let score: f32 = score.parse()?;
            min = min.min(score);
            pieces.insert(piece.to_owned(), (id.parse()?, score));
        }
        Ok(Self {
            pieces,
            // SentencePiece's penalty for an unknown character.
            unk_score: min - 10.0,
        })
    }

    fn encode(&self, chars: &[char]) -> Vec<Token> {
        // best[i]: score of the best split of chars[..i], and its last token.
        let mut best = vec![(f32::NEG_INFINITY, 0, UNK); chars.len() + 1];
        best[0].0 = 0.0;
        let mut piece = String::new();
        for start in 0..chars.len() {
            piece.clear();
            for end in start + 1..=chars.len().min(start + MAX_PIECE) {
                piece.push(chars[end - 1]);
                let found = self.pieces.get(&piece).copied();
                // A character that is no piece by itself can be "unknown".
                let found = found.or((end == start + 1).then_some((UNK, self.unk_score)));
                if let Some((id, score)) = found
                    && best[start].0 + score > best[end].0
                {
                    best[end] = (best[start].0 + score, start, id);
                }
            }
        }
        let mut tokens: Vec<Token> = Vec::new();
        let mut end = chars.len();
        while end > 0 {
            let (_, start, id) = best[end];
            match tokens.last_mut() {
                // Neighbouring unknown characters make one token.
                Some(next) if id == UNK && next.id == UNK => next.start = start,
                _ => tokens.push(Token { id, start, end }),
            }
            end = start;
        }
        tokens.reverse();
        tokens
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_best_split_and_merges_unknowns() {
        let vocab =
            Vocab::parse("3\t-2\t▁\n4\t-3\t▁hell\n5\t-3\to\n6\t-9\t▁hello\n7\t-1\th\n").unwrap();
        let encode = |text: &str| -> Vec<(i64, usize, usize)> {
            let chars: Vec<char> = text.chars().collect();
            let tokens = vocab.encode(&chars);
            tokens.iter().map(|t| (t.id, t.start, t.end)).collect()
        };
        assert_eq!(encode("▁hello"), [(4, 0, 5), (5, 5, 6)]);
        assert_eq!(encode("▁xyo"), [(3, 0, 1), (UNK, 1, 3), (5, 3, 4)]);
    }

    #[test]
    fn picks_thresholds_by_script_and_biases_logits() {
        let en = Thresholds::for_words(&["hello".into(), "world".into()]);
        let bn = Thresholds::for_words(&["বাদাম".into(), "এবং".into()]);
        let zh = Thresholds::for_words(&["你".into(), "好".into()]);
        assert!(en.comma_bias > 0.0 && en.cap_threshold < 0.5);
        assert!(bn.end_bias < 0.0 && bn.comma_bias > 0.0);
        assert_eq!((zh.comma_bias, zh.end_bias), (0.0, 0.0));

        let mut logits = [0.0_f32; 16];
        logits[0] = 1.0; // <NULL>
        logits[2] = 0.5; // ',' -> 0.5 + 0.8 = 1.3 > 1.0 for Latin
        assert_eq!(en.pick_post(&logits), 2);
        assert_eq!(zh.pick_post(&logits), 0);
    }
}
