use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use ring::digest::{self, SHA256};

use crate::{Artifact, Catalogue, ModelFile, Progress, Result};

impl Catalogue {
    /// Install the hosted artifacts that are missing from a pack. Staging is
    /// on the same filesystem as the destination so publish is a single rename.
    pub fn download_pack(
        &self,
        root: &Path,
        fallback: Option<&Path>,
        pack: &str,
        progress: impl Fn(Progress<'_>),
    ) -> Result<()> {
        if !self.packs.contains_key(pack) {
            return Err("unknown model pack".into());
        }
        let _lock = lock(root)?;
        let missing: Vec<_> = self
            .required(pack)
            .filter(|model| model.downloadable() && model.resolve(root, fallback).is_none())
            .collect();
        let total: u64 = missing.iter().map(|model| model.size()).sum();
        if total == 0 {
            return Err("no downloadable artifacts are missing from this pack".into());
        }
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(45))
            .build();
        let mut done = 0;
        let report = |completed_bytes| {
            progress(Progress {
                pack,
                completed_bytes,
                total_bytes: total,
            });
        };
        report(done);
        for model in missing {
            install(&agent, root, model, &|bytes| report(done + bytes))?;
            done += model.size();
            report(done);
        }
        Ok(())
    }

    pub fn delete_pack(&self, root: &Path, pack: &str) -> Result<()> {
        if !self.packs.contains_key(pack) {
            return Err("unknown model pack".into());
        }
        let _lock = lock(root)?;
        for model in self.required(pack) {
            remove_installed(root, model)?;
            remove_dir(&staging(root, model))?;
        }
        Ok(())
    }
}

fn lock(root: &Path) -> Result<File> {
    fs::create_dir_all(root)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".catalogue.lock"))?;
    lock.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => "another model operation is running".into(),
        std::fs::TryLockError::Error(error) => {
            Box::new(error) as Box<dyn std::error::Error + Send + Sync>
        }
    })?;
    Ok(lock)
}

fn staging(root: &Path, model: &Artifact) -> std::path::PathBuf {
    root.join(".downloads").join(&model.id).join(&model.version)
}

fn remove_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn remove_installed(root: &Path, model: &Artifact) -> io::Result<()> {
    let stage = staging(root, model);
    fs::create_dir_all(&stage)?;
    let trash = stage.join("removed");
    remove_dir(&trash)?;
    match fs::rename(model.destination(root), &trash) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    }
    remove_dir(&trash)
}

fn install(
    agent: &ureq::Agent,
    root: &Path,
    model: &Artifact,
    progress: &impl Fn(u64),
) -> Result<()> {
    let stage = staging(root, model);
    let files = stage.join("files");
    fs::create_dir_all(&files)?;
    let mut completed = 0;

    let mut archives = BTreeMap::<&str, Vec<&ModelFile>>::new();
    for file in &model.files {
        let url = file.url.as_deref().ok_or("missing model URL")?;
        if file.member.is_some() {
            archives.entry(url).or_default().push(file);
            continue;
        }
        let path = files.join(&file.name);
        receive(agent, url, &path, Some(file.size), |bytes, _| {
            progress(completed + bytes);
        })?;
        if let Err(error) = verify_file(file, &path) {
            fs::remove_file(&path)?;
            return Err(error);
        }
        completed += file.size;
    }
    for (index, (url, members)) in archives.into_iter().enumerate() {
        let path = stage.join(format!("archive-{index}.part"));
        let size: u64 = members.iter().map(|file| file.size).sum();
        receive(agent, url, &path, None, |bytes, total| {
            if let Some(total) = total.filter(|&total| total > 0) {
                progress(completed + ((size as u128 * bytes as u128) / total as u128) as u64);
            }
        })?;
        let result = unpack(&path, &files, &members);
        fs::remove_file(path)?;
        result?;
        completed += size;
        progress(completed);
    }
    let destination = model.destination(root);
    fs::create_dir_all(destination.parent().ok_or("invalid model path")?)?;
    if destination.exists() {
        remove_installed(root, model)?;
    }
    fs::rename(files, destination)?;
    remove_dir(&stage)?;
    Ok(())
}

fn unpack(path: &Path, directory: &Path, files: &[&ModelFile]) -> Result<()> {
    let mut archive = tar::Archive::new(bzip2::read::BzDecoder::new(File::open(path)?));
    let mut remaining: BTreeMap<_, _> = files
        .iter()
        .map(|file| (file.member.as_deref().expect("archive member"), *file))
        .collect();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = entry.path()?;
        let name = name.strip_prefix(".").unwrap_or(&name);
        let Some(file) = remaining.remove(name) else {
            continue;
        };
        if !entry.header().entry_type().is_file() || entry.size() != file.size {
            return Err(format!("invalid archive member {}", file.name).into());
        }
        // Create only the signed destination file. Tar paths and links never
        // control where data is written.
        let output = directory.join(&file.name);
        let mut out = File::create(&output)?;
        io::copy(&mut entry, &mut out)?;
        out.sync_all()?;
        verify_file(file, &output)?;
        if remaining.is_empty() {
            return Ok(());
        }
    }
    Err("model archive is missing signed members".into())
}

fn verify_file(file: &ModelFile, path: &Path) -> Result<()> {
    let mut input = File::open(path)?;
    let mut hash = digest::Context::new(&SHA256);
    let mut size = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hash.update(&buffer[..n]);
    }
    if size != file.size || hex::encode(hash.finish()) != file.sha256 {
        return Err(format!("size or SHA-256 mismatch for {}", file.name).into());
    }
    Ok(())
}

fn content_range(value: &str) -> Option<(u64, u64, u64)> {
    let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

fn receive(
    agent: &ureq::Agent,
    url: &str,
    path: &Path,
    expected: Option<u64>,
    progress: impl Fn(u64, Option<u64>),
) -> Result<()> {
    let mut offset = path.metadata().map_or(0, |metadata| metadata.len());
    if Some(offset) == expected {
        return Ok(());
    }
    if expected.is_some_and(|size| offset > size) {
        fs::remove_file(path)?;
        offset = 0;
    }

    let request = || agent.get(url).set("Accept-Encoding", "identity");
    let response = if offset == 0 {
        request().call()?
    } else {
        match request().set("Range", &format!("bytes={offset}-")).call() {
            Ok(response) => response,
            Err(ureq::Error::Status(416, response)) => {
                let length = response
                    .header("Content-Range")
                    .and_then(|range| range.strip_prefix("bytes */"))
                    .and_then(|size| size.parse().ok());
                if length == Some(offset) && expected.is_none_or(|size| size == offset) {
                    return Ok(());
                }
                offset = 0;
                request().call()?
            }
            Err(error) => return Err(error.into()),
        }
    };

    let length = response
        .header("Content-Length")
        .and_then(|n| n.parse().ok());
    let total = match response.status() {
        200 => {
            offset = 0;
            length.or(expected)
        }
        206 => {
            let (start, end, total) = response
                .header("Content-Range")
                .and_then(content_range)
                .ok_or("missing or invalid Content-Range")?;
            if offset == 0
                || start != offset
                || end.checked_add(1) != Some(total)
                || start >= total
                || length.is_some_and(|n| n != total - start)
            {
                return Err("server returned an unexpected byte range".into());
            }
            Some(total)
        }
        status => return Err(format!("unexpected HTTP status {status}").into()),
    };
    if expected.is_some_and(|size| Some(size) != total) {
        return Err("server returned an unexpected model size".into());
    }
    let mut output = OpenOptions::new()
        .create(true)
        .write(true)
        .append(offset > 0)
        .truncate(offset == 0)
        .open(path)?;
    let mut input = response.into_reader();
    let mut bytes = offset;
    let mut buffer = [0; 64 * 1024];
    let mut last = Instant::now();
    progress(bytes, total);
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if total.is_some_and(|total| bytes > total) {
            return Err("model transfer exceeded the reported size".into());
        }
        output.write_all(&buffer[..n])?;
        if last.elapsed() >= Duration::from_millis(100) {
            progress(bytes, total);
            last = Instant::now();
        }
    }
    if total.is_some_and(|total| bytes != total) {
        return Err("model transfer ended early".into());
    }
    output.sync_all()?;
    progress(bytes, total);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    fn server(responses: Vec<(&'static str, &'static str)>) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let thread = thread::spawn(move || {
            for (range, reply) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    headers.push(line.to_ascii_lowercase());
                }
                let actual = headers.iter().find_map(|line| line.strip_prefix("range: "));
                assert_eq!(actual.map(str::trim).unwrap_or(""), range);
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        (url, thread)
    }

    fn manifest(url: String, data: &[u8]) -> Catalogue {
        Catalogue {
            schema: 1,
            packs: BTreeMap::from([("core".into(), "Core".into())]),
            artifacts: vec![Artifact {
                id: "vad".into(),
                version: "1".into(),
                name: "VAD".into(),
                pack: "core".into(),
                licence: "MIT".into(),
                attribution: "Silero".into(),
                ledger: "vad".into(),
                required: true,
                available: true,
                reason: None,
                legacy_path: None,
                files: vec![ModelFile {
                    name: "model".into(),
                    size: data.len() as u64,
                    sha256: hex::encode(digest::digest(&SHA256, data)),
                    hosted: true,
                    url: Some(url),
                    member: None,
                }],
            }],
        }
    }

    #[test]
    fn interruption_resumes_with_range_then_publishes_and_deletes() {
        let (url, server) = server(vec![
            (
                "",
                "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nabcd",
            ),
            (
                "bytes=4-",
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-7/8\r\nContent-Length: 4\r\nConnection: close\r\n\r\nefgh",
            ),
        ]);
        let catalogue = manifest(url, b"abcdefgh");
        let root = tempfile::tempdir().unwrap();
        let model = &catalogue.artifacts[0];
        let destination = model.destination(root.path());
        assert!(
            catalogue
                .download_pack(root.path(), None, "core", |_| {})
                .is_err()
        );
        assert!(!destination.exists());
        assert_eq!(
            fs::read(staging(root.path(), model).join("files/model")).unwrap(),
            b"abcd"
        );
        let progress = std::cell::Cell::new(0);
        catalogue
            .download_pack(root.path(), None, "core", |p| {
                progress.set(p.completed_bytes)
            })
            .unwrap();
        assert_eq!(progress.get(), 8);
        assert_eq!(fs::read(destination.join("model")).unwrap(), b"abcdefgh");
        assert!(!staging(root.path(), model).exists());
        catalogue.delete_pack(root.path(), "core").unwrap();
        assert!(!destination.exists());
        server.join().unwrap();
    }

    #[test]
    fn server_ignoring_range_restarts_and_bad_hash_never_installs() {
        let (url, server) = server(vec![(
            "bytes=4-",
            "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nabcdefgh",
        )]);
        let catalogue = manifest(url, b"abcd1234");
        let root = tempfile::tempdir().unwrap();
        let model = &catalogue.artifacts[0];
        let stage = staging(root.path(), model).join("files");
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("model"), b"abcd").unwrap();
        let result = catalogue.download_pack(root.path(), None, "core", |_| {});
        assert!(result.unwrap_err().to_string().contains("SHA-256 mismatch"));
        assert!(!model.destination(root.path()).exists());
        assert!(!stage.join("model").exists());
        server.join().unwrap();
    }

    #[test]
    fn extracts_only_signed_archive_members() {
        let root = tempfile::tempdir().unwrap();
        let archive_path = root.path().join("model.tar.bz2");
        let encoder = bzip2::write::BzEncoder::new(
            File::create(&archive_path).unwrap(),
            bzip2::Compression::fast(),
        );
        let mut archive = tar::Builder::new(encoder);
        for (name, content) in [("dir/unlisted", b"junk"), ("dir/model", b"data")] {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            archive
                .append_data(&mut header, name, &content[..])
                .unwrap();
        }
        archive.into_inner().unwrap().finish().unwrap();
        let mut catalogue = manifest(String::new(), b"data");
        let file = &mut catalogue.artifacts[0].files[0];
        file.member = Some("dir/model".into());
        unpack(&archive_path, root.path(), &[file]).unwrap();
        assert_eq!(fs::read(root.path().join("model")).unwrap(), b"data");
        assert!(!root.path().join("dir").exists());
    }

    #[test]
    fn operations_on_the_same_root_are_serialized() {
        let root = tempfile::tempdir().unwrap();
        let held = lock(root.path()).unwrap();
        assert!(lock(root.path()).is_err());
        drop(held);
        assert!(lock(root.path()).is_ok());
    }
}
