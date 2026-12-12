//! Audio and hotwords used only by the held-command path.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::Path;

use talktype_core::Commands;

use crate::{Lang, Result, SAMPLE_RATE};

const PRE_ROLL_SAMPLES: usize = SAMPLE_RATE as usize * 400 / 1_000;

/// Keep a copy of the latest dictation frames for a command that starts early.
#[derive(Default)]
pub struct PreRoll(VecDeque<f32>);

impl PreRoll {
    pub fn push(&mut self, samples: &[f32]) {
        let tail = &samples[samples.len().saturating_sub(PRE_ROLL_SAMPLES)..];
        let excess = (self.0.len() + tail.len()).saturating_sub(PRE_ROLL_SAMPLES);
        self.0.drain(..excess);
        self.0.extend(tail);
    }

    pub fn take(&mut self) -> Vec<f32> {
        self.0.drain(..).collect()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Sherpa's transducer accepts hotwords as lines of space-separated model tokens.
/// The shipped models have a token vocabulary but no SentencePiece model.
pub fn hotwords(lang: Lang, dir: &Path, commands: &Commands) -> Result<Option<Vec<u8>>> {
    if !matches!(lang, Lang::En | Lang::Bn | Lang::Zh) {
        return Ok(None);
    }
    let vocab = fs::read_to_string(dir.join("tokens.txt"))?;
    let vocab: HashSet<_> = vocab
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    let mut lines = Vec::new();
    for phrase in commands.spoken_phrases() {
        let phrase = if lang == Lang::En {
            phrase.to_uppercase()
        } else {
            phrase.to_owned()
        };
        let pieces = format!("▁{}", phrase.replace(' ', "▁"));
        if let Some(tokens) = tokenize(&pieces, &vocab) {
            lines.push(tokens.join(" "));
        }
    }
    lines.sort_unstable();
    lines.dedup();
    if lines.is_empty() {
        return Err("no command phrase could be encoded with the ASR tokens".into());
    }
    Ok(Some(lines.join("\n").into_bytes()))
}

/// Find a segmentation of the full phrase, preferring fewer pieces, then a
/// longer piece at the start. Skip phrases the model cannot represent.
fn tokenize<'a>(text: &'a str, vocab: &HashSet<&str>) -> Option<Vec<&'a str>> {
    let mut offsets: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
    offsets.push(text.len());
    let end = offsets.len() - 1;
    let mut best = vec![None; offsets.len()];
    best[end] = Some((0, end));
    for start in (0..end).rev() {
        best[start] = (start + 1..=end)
            .rev()
            .filter_map(|next| {
                let (remaining, _) = best[next]?;
                vocab
                    .contains(&text[offsets[start]..offsets[next]])
                    .then_some((remaining + 1, next))
            })
            .min_by_key(|&(count, _)| count);
    }
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < end {
        let (_, next) = best[start]?;
        pieces.push(&text[offsets[start]..offsets[next]]);
        start = next;
    }
    Some(pieces)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_a_complete_vocabulary_segmentation() {
        let vocab = HashSet::from(["▁AB", "▁A", "BC", "新", "行"]);
        assert_eq!(tokenize("▁ABC", &vocab), Some(vec!["▁A", "BC"]));
        assert_eq!(tokenize("新行", &vocab), Some(vec!["新", "行"]));
        assert_eq!(tokenize("▁ABX", &vocab), None);
    }

    #[test]
    fn pre_roll_keeps_only_the_latest_frames_and_drains_on_hold() {
        let mut roll = PreRoll::default();
        roll.push(&[1.0; PRE_ROLL_SAMPLES]);
        roll.push(&[2.0; 320]);
        let samples = roll.take();
        assert_eq!(samples.len(), PRE_ROLL_SAMPLES);
        assert_eq!(
            &samples[..PRE_ROLL_SAMPLES - 320],
            &[1.0; PRE_ROLL_SAMPLES - 320]
        );
        assert_eq!(&samples[PRE_ROLL_SAMPLES - 320..], &[2.0; 320]);
        assert!(roll.take().is_empty());
    }
}
