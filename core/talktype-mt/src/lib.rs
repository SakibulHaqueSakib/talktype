//! Offline translation between TalkType's languages: Bergamot models, OpenCC
//! script conversion, and the route between any two of them (plan §2.5).

mod ffi;

pub use ffi::OpenCc;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

#[derive(Debug)]
pub enum Error {
    MissingModel { path: PathBuf, detail: String },
    AccessDenied { path: PathBuf, source: io::Error },
    Io { path: PathBuf, source: io::Error },
    Script(String),
    Model(String),
    InvalidLanguage(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingModel { path, detail } => {
                write!(f, "missing translation model {}: {detail}", path.display())
            }
            Self::AccessDenied { path, source } => {
                write!(f, "cannot access translation model {}: {source}", path.display())
            }
            Self::Io { path, source } => {
                write!(f, "cannot read translation model {}: {source}", path.display())
            }
            Self::Script(msg) | Self::Model(msg) | Self::InvalidLanguage(msg) => {
                f.write_str(msg)
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::AccessDenied { source, .. } | Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Es,
    Bn,
    /// Mandarin in Simplified characters.
    ZhHans,
    /// Mandarin in Traditional characters.
    ZhHant,
    /// As a source, colloquial Cantonese. As a target, standard written
    /// Chinese in Hong Kong Traditional characters.
    Yue,
}

impl Lang {
    /// The name in model directories.
    fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Es => "es",
            Self::Bn => "bn",
            Self::ZhHans => "zh-Hans",
            Self::ZhHant => "zh-Hant",
            Self::Yue => "yue",
        }
    }
}

impl FromStr for Lang {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self> {
        match name {
            "zh" => Ok(Self::ZhHans),
            _ => [
                Self::En,
                Self::Es,
                Self::Bn,
                Self::ZhHans,
                Self::ZhHant,
                Self::Yue,
            ]
            .into_iter()
            .find(|lang| lang.code() == name)
            .ok_or_else(|| {
                Error::InvalidLanguage(format!(
                    "unknown language {name:?}: use en, es, bn, zh (zh-Hans), zh-Hant or yue"
                ))
            }),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Script conversion with this OpenCC config.
    Script(&'static str),
    /// Colloquial Cantonese words to their written Chinese ones.
    Lexicon,
    /// Bergamot, from one language to another.
    Model(Lang, Lang),
}

/// The steps from `from` to `to`: direct if one side is English, else through
/// English. Between the Chinese forms it is script conversion only.
fn route(from: Lang, to: Lang) -> Vec<Step> {
    use Lang::*;
    let mut steps = Vec::new();
    if from == to {
        return steps;
    }
    // Cantonese source (route R-a): from here on it is Traditional Chinese.
    let from = if from == Yue {
        steps.extend([Step::Script("hk2t.json"), Step::Lexicon]);
        ZhHant
    } else {
        from
    };
    match (from, to) {
        (ZhHans, ZhHant) => steps.push(Step::Script("s2t.json")),
        (ZhHans, Yue) => steps.push(Step::Script("s2hk.json")),
        (ZhHant, ZhHans) => steps.push(Step::Script("t2s.json")),
        (ZhHant, Yue) => steps.push(Step::Script("t2hk.json")),
        (ZhHant, ZhHant) => {}
        _ => {
            let model_target = if to == Yue { ZhHant } else { to };
            if from == En || model_target == En {
                steps.push(Step::Model(from, model_target));
            } else {
                steps.extend([Step::Model(from, En), Step::Model(En, model_target)]);
            }
            if to == Yue {
                steps.push(Step::Script("t2hk.json"));
            }
        }
    }
    steps
}

/// Task 16's probe lexicon. Not context-aware.
fn lexicon(text: &str) -> String {
    [("佢", "他"), ("嘅", "的"), ("唔", "不"), ("咗", "了")]
        .iter()
        .fold(text.to_owned(), |text, (from, to)| text.replace(from, to))
}

enum Loaded {
    Script(OpenCc),
    Lexicon,
    Model(ffi::Model),
}

/// One translation direction, with its models loaded.
pub struct Translator(Vec<Loaded>);

impl Translator {
    /// `models` holds one directory per Bergamot direction, such as `en_es`.
    pub fn load(models: &Path, from: Lang, to: Lang) -> Result<Self> {
        Self::load_from(from, to, |from, to| models.join(format!("{from}_{to}")))
    }

    /// Resolve each direction independently, including both legs of a pivot.
    pub fn load_from(
        from: Lang,
        to: Lang,
        directory: impl Fn(&str, &str) -> std::path::PathBuf,
    ) -> Result<Self> {
        route(from, to)
            .into_iter()
            .map(|step| {
                Ok(match step {
                    Step::Script(config) => Loaded::Script(OpenCc::open(config)?),
                    Step::Lexicon => Loaded::Lexicon,
                    Step::Model(from, to) => {
                        let dir = directory(from.code(), to.code());
                        Loaded::Model(ffi::Model::load(&config(&dir)?)?)
                    }
                })
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    /// Translate a sentence, or a few.
    pub fn translate(&self, text: &str) -> Result<String> {
        self.0.iter().try_fold(text.to_owned(), |text, step| {
            Ok(match step {
                Loaded::Script(opencc) => opencc.convert(&text)?,
                Loaded::Lexicon => lexicon(&text),
                Loaded::Model(model) => model.translate(&text)?,
            })
        })
    }
}

/// The Marian config for the model files in `dir` (Firefox's names).
fn config(dir: &Path) -> Result<String> {
    let entries = std::fs::read_dir(dir).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => Error::MissingModel {
            path: dir.to_path_buf(),
            detail: source.to_string(),
        },
        io::ErrorKind::PermissionDenied => Error::AccessDenied {
            path: dir.to_path_buf(),
            source,
        },
        _ => Error::Io {
            path: dir.to_path_buf(),
            source,
        },
    })?;
    let files: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.path().to_str().map(str::to_owned))
        .collect();
    let find = |prefix: &str| {
        files.iter().find(|path| {
            Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix))
        })
    };
    let need = |prefix: &str| {
        find(prefix).ok_or_else(|| Error::MissingModel {
            path: dir.to_path_buf(),
            detail: format!("no {prefix}* file"),
        })
    };
    let (source_vocab, target_vocab) = match find("vocab.") {
        Some(shared) => (shared, shared),
        None => (need("srcvocab.")?, need("trgvocab.")?),
    };
    // A quoted Rust string is a quoted YAML string.
    Ok(format!(
        "models: [{:?}]
vocabs: [{source_vocab:?}, {target_vocab:?}]
shortlist: [{:?}, 'false']
beam-size: 1
normalize: 1.0
word-penalty: 0
max-length-break: 128
mini-batch-words: 1024
workspace: 128
max-length-factor: 2.0
skip-cost: true
cpu-threads: 1
quiet: true
quiet-translation: true
gemm-precision: int8shiftAlphaAll
alignment: soft
ssplit-mode: sentence
",
        need("model.")?,
        need("lex.")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Lang::*;

    #[test]
    fn routes() {
        use Step::{Lexicon, Model, Script};
        assert_eq!(route(En, Es), [Model(En, Es)]);
        assert_eq!(route(Bn, En), [Model(Bn, En)]);
        assert_eq!(route(Es, Bn), [Model(Es, En), Model(En, Bn)]);
        // Chinese to Chinese is never translation.
        assert_eq!(route(ZhHans, ZhHant), [Script("s2t.json")]);
        assert_eq!(route(ZhHant, ZhHans), [Script("t2s.json")]);
        assert_eq!(route(ZhHans, Yue), [Script("s2hk.json")]);
        // Cantonese output is Traditional Chinese in Hong Kong characters.
        assert_eq!(route(En, Yue), [Model(En, ZhHant), Script("t2hk.json")]);
        // Cantonese input is normalised first, then goes on as zh-Hant.
        assert_eq!(
            route(Yue, Es),
            [
                Script("hk2t.json"),
                Lexicon,
                Model(ZhHant, En),
                Model(En, Es)
            ]
        );
        assert_eq!(route(Yue, ZhHant), [Script("hk2t.json"), Lexicon]);
        assert_eq!(route(En, En), []);
    }

    #[test]
    fn opencc_converts_by_phrase() {
        // 发 is 髮 in "hair" and 發 in "develop".
        let hk = OpenCc::open("s2hk.json").unwrap();
        assert_eq!(hk.convert("头发发展 OK").unwrap(), "頭髮發展 OK");
        assert!(OpenCc::open("no-such.json").is_err());
    }

    #[test]
    fn script_conversion_needs_no_model() {
        let convert = |from, to, text| {
            Translator::load(Path::new("/nonexistent"), from, to)
                .unwrap()
                .translate(text)
                .unwrap()
        };
        assert_eq!(convert(ZhHans, ZhHant, "汉语"), "漢語");
        assert_eq!(convert(ZhHant, ZhHans, "漢語"), "汉语");
        assert_eq!(convert(Yue, ZhHans, "佢唔嚟咗"), "他不嚟了");
    }

    #[test]
    fn config_distinguishes_missing_files_from_access_denied() {
        let base = std::env::temp_dir().join(format!(
            "talktype-mt-cfg-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let missing = base.join("does-not-exist");
        assert!(matches!(config(&missing), Err(Error::MissingModel { .. })));

        // Existing pack directory missing `model.*` must still report MissingModel.
        let incomplete = base.join("incomplete");
        std::fs::create_dir_all(&incomplete).unwrap();
        std::fs::write(incomplete.join("vocab.en.spm"), b"v").unwrap();
        std::fs::write(incomplete.join("lex.s2t.bin"), b"l").unwrap();
        assert!(matches!(config(&incomplete), Err(Error::MissingModel { .. })));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = base.join("locked");
            std::fs::create_dir_all(&locked).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            let err = config(&locked);
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(matches!(err, Err(Error::AccessDenied { .. })), "{err:?}");
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
