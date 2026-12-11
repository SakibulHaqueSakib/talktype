use crate::Result;
use icu_normalizer::ComposingNormalizer;
use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Copy)]
pub enum Metric {
    Wer,
    Cer,
}

impl Metric {
    pub fn label(self) -> &'static str {
        match self {
            Self::Wer => "WER %",
            Self::Cer => "CER %",
        }
    }

    pub fn normalize(self, text: &str) -> Result<String> {
        let mut normalized = ComposingNormalizer::new_nfc()
            .normalize(text)
            .to_lowercase();
        if matches!(self, Self::Cer) {
            // Score both Chinese scripts in Simplified using ICU's Hant-Hans transliterator.
            normalized = simplified(&normalized)?;
        }
        let categories = CodePointMapData::<GeneralCategory>::new();
        Ok(normalized
            .chars()
            .filter_map(|character| {
                if GeneralCategoryGroup::Punctuation.contains(categories.get(character)) {
                    return match self {
                        Self::Wer if !matches!(character, '\'' | '’') => Some(' '),
                        _ => None,
                    };
                }
                if matches!(self, Self::Cer) && character.is_whitespace() {
                    return None;
                }
                Some(character)
            })
            .collect())
    }

    pub fn score(self, reference: &str, hypothesis: &str) -> Result<Score> {
        let reference = self.normalize(reference)?;
        let hypothesis = self.normalize(hypothesis)?;
        let score = match self {
            Self::Wer => edit_score(
                &reference.split_whitespace().collect::<Vec<_>>(),
                &hypothesis.split_whitespace().collect::<Vec<_>>(),
            ),
            Self::Cer => edit_score(
                &reference.chars().collect::<Vec<_>>(),
                &hypothesis.chars().collect::<Vec<_>>(),
            ),
        };
        if score.units == 0 {
            return Err("reference must contain at least one scoring unit".into());
        }
        Ok(score)
    }
}

fn simplified(text: &str) -> Result<String> {
    let mut child = Command::new("uconv")
        .args(["-f", "UTF-8", "-t", "UTF-8", "-x", "Hant-Hans"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|err| format!("CER script conversion requires ICU uconv: {err}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let output = std::thread::scope(|scope| -> Result<_> {
        let write = scope.spawn(move || stdin.write_all(text.as_bytes()));
        let output = child.wait_with_output();
        write.join().unwrap()?;
        Ok(output?)
    })?;
    if !output.status.success() {
        return Err(format!("uconv script conversion failed: {}", output.status).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

pub enum References {
    Shared(String),
    PerFile(HashMap<String, String>),
}

impl References {
    pub fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)?;
        if text.trim().is_empty() {
            return Err("reference file is empty".into());
        }
        let named_tsv = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"));
        let has_wav_names =
            text.lines()
                .filter_map(|line| line.split_once('\t'))
                .any(|(name, _)| {
                    Path::new(name)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
                });
        if !named_tsv && !has_wav_names {
            return Ok(Self::Shared(text));
        }
        let mut references = HashMap::new();
        for (index, line) in text.lines().enumerate() {
            let (name, reference) = line
                .split_once('\t')
                .ok_or_else(|| format!("expected WAV name and reference on line {}", index + 1))?;
            if name.is_empty() || reference.trim().is_empty() {
                return Err(format!("empty WAV name or reference on line {}", index + 1).into());
            }
            if references
                .insert(name.to_owned(), reference.to_owned())
                .is_some()
            {
                return Err(format!("duplicate reference for {name}").into());
            }
        }
        Ok(Self::PerFile(references))
    }

    pub fn for_wav(&self, path: &Path) -> Result<&str> {
        match self {
            Self::Shared(text) => Ok(text),
            Self::PerFile(references) => path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| references.get(name))
                .map(String::as_str)
                .ok_or_else(|| format!("missing reference for {}", path.display()).into()),
        }
    }
}

pub struct Score {
    pub edits: usize,
    pub units: usize,
}

impl Score {
    pub fn rate(&self) -> f64 {
        self.edits as f64 / self.units as f64
    }
}

fn edit_score<T: Eq>(reference: &[T], hypothesis: &[T]) -> Score {
    let mut previous: Vec<_> = (0..=hypothesis.len()).collect();
    let mut current = previous.clone();
    for (row, expected) in reference.iter().enumerate() {
        current[0] = row + 1;
        for (column, actual) in hypothesis.iter().enumerate() {
            current[column + 1] = (previous[column] + usize::from(expected != actual))
                .min(previous[column + 1] + 1)
                .min(current[column] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    Score {
        edits: previous[hypothesis.len()],
        units: reference.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wer_preserves_bengali_marks_and_normalizes_case_and_punctuation() {
        let score = Metric::Wer
            .score("কি। ¡CAFÉ! Can’t", "কা cafe\u{301} cant")
            .unwrap();
        assert_eq!((score.edits, score.units), (1, 3));
    }
}
