//! The signed model manifest shared by the companion and dictation engine.

#[cfg(feature = "download")]
mod download;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const JSON: &str = include_str!("../../../models/catalog.json");
const SIGNATURE: &str = include_str!("../../../models/catalog.sig");
const PUBLIC_KEY: &str = "e915a7b7a98f9ee66b5728960e70b5a8289b71b8ff931d12af2febe5073a3cd4";

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Deserialize)]
pub struct Catalogue {
    schema: u32,
    packs: BTreeMap<String, String>,
    artifacts: Vec<Artifact>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Artifact {
    id: String,
    version: String,
    name: String,
    pack: String,
    licence: String,
    attribution: String,
    ledger: String,
    available: bool,
    required: bool,
    reason: Option<String>,
    legacy_path: Option<PathBuf>,
    files: Vec<ModelFile>,
}

#[derive(Deserialize)]
struct ModelFile {
    name: String,
    size: u64,
    sha256: String,
    hosted: bool,
    url: Option<String>,
    member: Option<PathBuf>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pack {
    pub id: String,
    label: String,
    size_bytes: u64,
    installed_bytes: u64,
    pub download_bytes: u64,
    pub installed: bool,
    deletable: bool,
    unavailable: Vec<String>,
    licences: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress<'a> {
    pub pack: &'a str,
    pub completed_bytes: u64,
    pub total_bytes: u64,
}

/// Sort object keys explicitly so canonicalization is independent of serde_json
/// feature unification in the app. The manifest uses UTF-8 and integer sizes.
fn canonical(value: &Value) -> Result<String> {
    match value {
        Value::Object(object) => {
            let ordered: BTreeMap<_, _> = object.iter().collect();
            let fields = ordered
                .into_iter()
                .map(|(key, val)| {
                    Ok(format!(
                        "{}:{}",
                        serde_json::to_string(key)?,
                        canonical(val)?
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(format!("{{{}}}", fields.join(",")))
        }
        Value::Array(values) => {
            let elements = values.iter().map(canonical).collect::<Result<Vec<_>>>()?;
            Ok(format!("[{}]", elements.join(",")))
        }
        _ => Ok(serde_json::to_string(value)?),
    }
}

fn filename(value: &str) -> bool {
    !value.is_empty()
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(name) if name.to_str().is_some_and(filename)))
}

pub fn embedded() -> Result<&'static Catalogue> {
    static CATALOGUE: OnceLock<std::result::Result<Catalogue, String>> = OnceLock::new();
    CATALOGUE
        .get_or_init(|| {
            Catalogue::verify(JSON, SIGNATURE, PUBLIC_KEY).map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|error| error.clone().into())
}

impl Catalogue {
    fn verify(json: &str, signature: &str, public_key: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(json)?;
        ring::signature::UnparsedPublicKey::new(
            &ring::signature::ED25519,
            hex::decode(public_key)?,
        )
        .verify(
            canonical(&value)?.as_bytes(),
            &hex::decode(signature.trim())?,
        )
        .map_err(|_| "model catalogue signature is invalid")?;
        let catalogue: Self = serde_json::from_value(value)?;
        catalogue.validate()?;
        Ok(catalogue)
    }

    fn validate(&self) -> Result<()> {
        if self.schema != 1 {
            return Err("unsupported model catalogue schema".into());
        }
        let mut ids = BTreeSet::new();
        for artifact in &self.artifacts {
            if !filename(&artifact.id)
                || !ids.insert(&artifact.id)
                || !filename(&artifact.version)
                || artifact.ledger != artifact.id
                || !self.packs.contains_key(&artifact.pack)
                || artifact
                    .legacy_path
                    .as_deref()
                    .is_some_and(|p| !relative(p))
                || artifact.files.is_empty()
            {
                return Err(format!("invalid model entry {}", artifact.id).into());
            }
            let mut names = BTreeSet::new();
            for file in &artifact.files {
                if !filename(&file.name)
                    || !names.insert(&file.name)
                    || file.size == 0
                    || hex::decode(&file.sha256)?.len() != 32
                    || file.member.as_deref().is_some_and(|p| !relative(p))
                    || (file.hosted && file.url.is_none())
                    || file
                        .url
                        .as_ref()
                        .is_some_and(|url| !url.starts_with("https://"))
                    || (!artifact.available && file.url.is_some())
                {
                    return Err(format!("invalid model file {}/{}", artifact.id, file.name).into());
                }
            }
        }
        if self
            .packs
            .keys()
            .any(|id| self.required(id).next().is_none())
        {
            return Err("model pack has no required artifacts".into());
        }
        Ok(())
    }

    fn required<'a>(&'a self, pack: &'a str) -> impl Iterator<Item = &'a Artifact> {
        self.artifacts
            .iter()
            .filter(move |a| a.pack == pack && a.required)
    }

    pub fn packs(&self, root: &Path, fallback: Option<&Path>) -> Vec<Pack> {
        self.packs
            .iter()
            .map(|(id, label)| {
                let mut pack = Pack {
                    id: id.clone(),
                    label: label.clone(),
                    installed: true,
                    deletable: false,
                    size_bytes: 0,
                    download_bytes: 0,
                    installed_bytes: 0,
                    unavailable: Vec::new(),
                    licences: Vec::new(),
                };
                for artifact in self.required(id) {
                    let size = artifact.size();
                    pack.size_bytes += size;
                    pack.deletable |= artifact.destination(root).is_dir();
                    pack.licences
                        .push(format!("{} · {}", artifact.licence, artifact.attribution));
                    if artifact.resolve(root, fallback).is_some() {
                        pack.installed_bytes += size;
                    } else {
                        pack.installed = false;
                        if artifact.downloadable() {
                            pack.download_bytes += size;
                        } else {
                            pack.unavailable.push(format!(
                                "{} {} ({})",
                                artifact.name,
                                if artifact.available {
                                    "is not yet downloadable"
                                } else {
                                    "is unavailable for download"
                                },
                                artifact.reason.as_deref().unwrap_or("no download source")
                            ));
                        }
                    }
                }
                pack.licences.sort();
                pack.licences.dedup();
                pack
            })
            .collect()
    }
}

/// Resolve a signed catalogue artifact, then its existing flat development
/// layout. Older development files keep their original paths.
pub fn model_dir(root: &Path, fallback: Option<&Path>, id: &str, legacy: &Path) -> PathBuf {
    embedded()
        .ok()
        .and_then(|catalogue| catalogue.artifacts.iter().find(|entry| entry.id == id))
        .and_then(|entry| entry.resolve(root, fallback))
        .unwrap_or_else(|| root.join(legacy))
}

impl Artifact {
    fn destination(&self, root: &Path) -> PathBuf {
        root.join(&self.id).join(&self.version)
    }

    fn complete(&self, path: &Path) -> bool {
        self.files.iter().all(|file| {
            path.join(&file.name)
                .metadata()
                .is_ok_and(|data| data.is_file() && data.len() == file.size)
        })
    }

    fn resolve(&self, root: &Path, fallback: Option<&Path>) -> Option<PathBuf> {
        let installed = self.destination(root);
        if self.complete(&installed) {
            return Some(installed);
        }
        let legacy = self.legacy_path.as_deref().unwrap_or(Path::new(""));
        [Some(root), fallback]
            .into_iter()
            .flatten()
            .map(|root| root.join(legacy))
            .find(|dir| self.complete(dir))
    }

    fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    fn downloadable(&self) -> bool {
        self.available && self.files.iter().all(|f| f.hosted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn verifies_the_embedded_signature_and_rejects_tampering() {
        embedded().unwrap();
        let changed = JSON.replace("Voice activity detection", "Other model");
        assert!(Catalogue::verify(&changed, SIGNATURE, PUBLIC_KEY).is_err());
        assert!(Catalogue::verify(JSON, PUBLIC_KEY, PUBLIC_KEY).is_err());
    }

    #[test]
    fn reports_hosting_and_uses_legacy_or_versioned_models() {
        let catalogue = embedded().unwrap();
        let root = tempfile::tempdir().unwrap();
        let dev = tempfile::tempdir().unwrap();
        let packs = || catalogue.packs(root.path(), Some(dev.path()));
        let core = packs().into_iter().find(|p| p.id == "core").unwrap();
        assert_eq!(core.download_bytes, 643_854);
        assert!(!core.installed);
        assert!(core.unavailable[0].contains("pending upload"));
        let yue = packs().into_iter().find(|p| p.id == "asr-yue").unwrap();
        assert_eq!(yue.download_bytes, 0);
        assert!(yue.unavailable[0].contains("gate G4"));

        let model = catalogue
            .artifacts
            .iter()
            .find(|m| m.id == "silero-vad")
            .unwrap();
        let vad = dev.path().join("silero_vad.onnx");
        fs::File::create(vad).unwrap().set_len(643_854).unwrap();
        let resolve = || model_dir(root.path(), Some(dev.path()), &model.id, Path::new(""));
        assert_eq!(resolve(), dev.path());
        let destination = model.destination(root.path());
        fs::create_dir_all(&destination).unwrap();
        assert_eq!(resolve(), dev.path());
        fs::File::create(destination.join("silero_vad.onnx"))
            .unwrap()
            .set_len(643_854)
            .unwrap();
        assert_eq!(resolve(), destination);
    }
}
