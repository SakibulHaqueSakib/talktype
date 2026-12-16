//! Audio and hotwords used only by the held-command path.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::Path;

use talktype_core::{Command, Commands};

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

pub fn supports_bias(lang: Lang) -> bool {
    matches!(lang, Lang::En | Lang::Bn | Lang::Zh)
}

/// Require observed quiet at the edges and sustained signal in the interior.
/// These energy thresholds are provisional pending labeled hold recordings.
pub fn clean_hold(audio: &[f32]) -> bool {
    const FRAME: usize = SAMPLE_RATE as usize / 100;
    const MARGIN: usize = 5 * FRAME;
    const QUIET_MSQ: f32 = 0.00005;
    const SIGNAL_MSQ: f32 = 0.0002;
    let sustained = |interior: &[f32]| {
        interior.as_chunks::<FRAME>().0.windows(2).any(|pair| {
            // Require energy in both halves of each frame so a click that
            // crosses the frame boundary does not count as two active frames.
            pair.iter().all(|frame| {
                frame.as_chunks::<{ FRAME / 2 }>().0.iter().all(|half| {
                    half.iter().map(|x| x * x).sum::<f32>() / half.len() as f32 >= SIGNAL_MSQ
                })
            })
        })
    };
    let quiet = |edge: &[f32]| {
        edge.as_chunks::<FRAME>()
            .0
            .iter()
            .all(|frame| frame.iter().map(|x| x * x).sum::<f32>() / (FRAME as f32) < QUIET_MSQ)
    };
    audio.len() >= 2 * MARGIN + 2 * FRAME
        && audio.iter().all(|sample| sample.is_finite())
        && quiet(&audio[..MARGIN])
        && quiet(&audio[audio.len() - MARGIN..])
        && sustained(&audio[MARGIN..audio.len() - MARGIN])
}

/// A biased result is mandatory on languages with a configured biased decoder.
pub fn agreed_command(
    commands: &Commands,
    plain: &str,
    biased: std::result::Result<Option<&str>, &str>,
) -> std::result::Result<Option<Command>, &'static str> {
    let parse = |text| {
        commands
            .parse_unambiguous(text)
            .map_err(|_| "Command has more than one meaning")
    };
    let biased = biased.map_err(|_| "Could not run the biased command decoder")?;
    let plain = parse(plain)?;
    if let Some(text) = biased {
        match (plain, parse(text)?) {
            (Some(_), None) | (None, Some(_)) => {
                return Err("One command decoder did not recognize a command");
            }
            (left, right) if left != right => return Err("Command decoders disagreed"),
            _ => {}
        }
    }
    Ok(plain)
}

/// Sherpa's transducer accepts hotwords as lines of space-separated model tokens.
/// The shipped models have a token vocabulary but no SentencePiece model.
pub fn hotwords(lang: Lang, dir: &Path, commands: &Commands) -> Result<Option<Vec<u8>>> {
    if !supports_bias(lang) {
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
/// longer piece at the start. Fall back to UTF-8 byte tokens where no literal
/// piece leads to a complete segmentation.
fn tokenize<'a>(text: &str, vocab: &HashSet<&'a str>) -> Option<Vec<&'a str>> {
    let mut offsets: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
    offsets.push(text.len());
    let end = offsets.len() - 1;
    let mut best = vec![None; offsets.len()];
    let mut byte_fallback = vec![None; end];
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
        if best[start].is_none()
            && let Some((remaining, _)) = best[start + 1]
        {
            let bytes = text[offsets[start]..offsets[start + 1]]
                .bytes()
                .map(|byte| vocab.get(format!("<0x{byte:02X}>").as_str()).copied())
                .collect::<Option<Vec<_>>>();
            if let Some(bytes) = bytes {
                best[start] = Some((remaining + bytes.len(), start + 1));
                byte_fallback[start] = Some(bytes);
            }
        }
    }
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < end {
        let (_, next) = best[start]?;
        if let Some(bytes) = byte_fallback[start].take() {
            pieces.extend(bytes);
        } else {
            pieces.push(*vocab.get(&text[offsets[start]..offsets[next]])?);
        }
        start = next;
    }
    Some(pieces)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_decoders_must_recognize_the_same_intent_and_count() {
        use talktype_core::{Intent, Language};

        let commands = Commands::plain(Language::English);
        for (plain, biased) in [
            ("delete 2", Ok(Some(""))),
            ("", Ok(Some("delete 2"))),
            ("delete 2", Ok(Some("delete twelve words"))),
            ("delete 2", Ok(Some("delete that"))),
            ("delete 2", Err("decoder unavailable")),
        ] {
            assert!(agreed_command(&commands, plain, biased).is_err());
        }
        assert_eq!(
            agreed_command(&commands, "delete 2", Ok(Some("erase two words"))),
            Ok(Some(Command::Edit(Intent::DeleteWords(2))))
        );
        assert_eq!(agreed_command(&commands, "", Ok(Some(""))), Ok(None));
    }

    #[test]
    fn agreement_refuses_ambiguous_decodes() {
        use talktype_core::Language;

        let commands = Commands::new(
            Language::Mandarin,
            Box::new(|text| {
                if text == "undo" {
                    "换行".into()
                } else {
                    text.into()
                }
            }),
        );
        assert!(agreed_command(&commands, "undo", Ok(Some("undo"))).is_err());
        assert!(agreed_command(&commands, "换行", Ok(Some("undo"))).is_err());
    }

    #[test]
    fn a_hold_needs_sustained_energy_and_quiet_edges() {
        const FRAME: usize = SAMPLE_RATE as usize / 100;
        let mut audio = [0.0; 20 * FRAME];
        assert!(!clean_hold(&audio));
        audio[8 * FRAME - 1..8 * FRAME + 1].fill(0.5);
        assert!(!clean_hold(&audio));
        audio[8 * FRAME - 1..8 * FRAME + 1].fill(0.0);
        audio[8 * FRAME..9 * FRAME].fill(0.1);
        assert!(!clean_hold(&audio));
        audio[9 * FRAME..11 * FRAME].fill(0.1);
        assert!(clean_hold(&audio));
        audio[19 * FRAME] = 1.0;
        assert!(!clean_hold(&audio));
        audio[19 * FRAME] = 0.0;
        audio[0] = 1.0;
        assert!(!clean_hold(&audio));
    }

    #[test]
    fn uses_a_complete_vocabulary_segmentation() {
        let vocab = HashSet::from(["▁AB", "▁A", "BC", "新", "行"]);
        assert_eq!(tokenize("▁ABC", &vocab), Some(vec!["▁A", "BC"]));
        assert_eq!(tokenize("新行", &vocab), Some(vec!["新", "行"]));
        assert_eq!(tokenize("▁ABX", &vocab), None);
    }

    #[test]
    fn mandarin_erase_phrases_use_byte_tokens_in_the_hotword_buffer() {
        use talktype_core::Language;

        let dir = std::env::temp_dir().join(format!("talktype-hotwords-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        // Relevant entries from the Mandarin model's vocabulary. 删 is
        // represented by the three UTF-8 byte tokens.
        fs::write(
            dir.join("tokens.txt"),
            "<0xE5> 232\n<0x88> 139\n<0xA0> 163\n▁ 259\n除 1434\n二 1894\n十 1925\n个 1991\n词 1031\n",
        )
        .unwrap();
        let buffer = hotwords(Lang::Zh, &dir, &Commands::plain(Language::Mandarin));
        fs::remove_dir_all(dir).unwrap();
        let buffer = String::from_utf8(buffer.unwrap().unwrap()).unwrap();
        for phrase in [
            "▁ <0xE5> <0x88> <0xA0> 除",
            "▁ <0xE5> <0x88> <0xA0> 除 二 十 个 词",
        ] {
            assert!(buffer.lines().any(|line| line == phrase), "{phrase}");
        }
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
