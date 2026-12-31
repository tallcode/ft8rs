//! Automatic model discovery and user-initiated downloads to managed locations.
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

pub(super) const REPOSITORY: &str = "https://github.com/jasiek/ft8-nn";
const SOURCE: &str = "https://raw.githubusercontent.com/jasiek/ft8-nn/de15e4b282a570567ef390f794e3dc02dda01c24/models/v5";
const NETWORK: &str = "Download failed. Check your connection to GitHub and retry.";
const INVALID: &str = "Downloaded model failed verification. Retry the download.";
const WRITE: &str = "Cannot save the models. Check folder permissions and free space.";
const WORKER: &str = "Download interrupted. Please retry.";

// Pin both upstream artifacts independently of the decoder's checks at load time.
#[derive(Clone, Copy)]
struct Artifact {
    name: &'static str,
    len: u64,
    digest: &'static str,
}

const MAIN: Artifact = Artifact {
    name: "ft8nn.onnx",
    len: 10_493_573,
    digest: "ef3ee35c731b57eb7a8dfdc87a29b7bdfb6737c0acc1a87cde6aaec469ad1b6a",
};
const SCREEN: Artifact = Artifact {
    name: "screener.onnx",
    len: 235_979,
    digest: "106dbe9da9b714ea1f4bf5d51cd4dabca86965c36f09e67e4dfdac66616e8e16",
};

impl Artifact {
    fn valid(self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.len && hex::encode(Sha256::digest(bytes)) == self.digest
    }

    fn local(self, path: &Path) -> Option<Vec<u8>> {
        let meta = path.metadata().ok()?;
        if !meta.is_file() || meta.len() != self.len {
            return None;
        }
        let mut bytes = Vec::with_capacity(self.len as usize);
        File::open(path)
            .ok()?
            .take(self.len + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        self.valid(&bytes).then_some(bytes)
    }

    fn fetch(self, agent: &ureq::Agent) -> Result<Vec<u8>, &'static str> {
        let mut response = agent
            .get(format!("{SOURCE}/{}", self.name))
            .call()
            .map_err(|_| NETWORK)?;
        if response.status() != 200 {
            return Err(NETWORK);
        }
        response
            .body_mut()
            .with_config()
            .limit(self.len)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::BodyExceedsLimit(_) => INVALID,
                _ => NETWORK,
            })
    }
}

fn has_screener(main: &Path) -> bool {
    SCREEN.local(&main.with_file_name(SCREEN.name)).is_some()
}

pub(super) fn legacy_path() -> PathBuf {
    crate::storage::storage_dir(crate::APP_ID)
        .unwrap_or_default()
        .join("models")
        .join(MAIN.name)
}

fn directories() -> impl Iterator<Item = PathBuf> {
    let program = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_owned));
    program
        .into_iter()
        .chain(crate::storage::storage_dir(crate::APP_ID))
        .map(|p| p.join("models/ft8-nn/v5"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Missing,
    Invalid,
    MainOnly,
    Ready,
}

impl Status {
    pub(super) fn usable(self) -> bool {
        matches!(self, Self::Ready | Self::MainOnly)
    }
}

/// Prefer a verified pair over a standalone main model. A previously saved
/// path (including a pre-downloader installation) is a read-only candidate.
pub(super) fn discover(path: &mut String) -> Status {
    let mut candidates: Vec<_> = directories().map(|dir| dir.join(MAIN.name)).collect();
    for file in [PathBuf::from(path.trim()), legacy_path()] {
        if !candidates.contains(&file) {
            candidates.push(file);
        }
    }
    find_model(path, candidates)
}

fn find_model(path: &mut String, candidates: Vec<PathBuf>) -> Status {
    let mut status = Status::Missing;
    for candidate in candidates {
        let Some(name) = candidate.to_str() else {
            continue;
        };
        if ft8rs::stream::validation::validate_hybrid_nn_model(&candidate).is_ok() {
            if has_screener(&candidate) {
                *path = name.to_owned();
                return Status::Ready;
            }
            if status != Status::MainOnly {
                *path = name.to_owned();
                status = Status::MainOnly;
            }
        } else if status == Status::Missing && candidate.exists() {
            status = Status::Invalid;
        }
    }
    status
}

type Outcome = Result<String, &'static str>;

fn install(
    selected: &Path,
    dirs: &[PathBuf],
    fetch: impl Fn(Artifact) -> Result<Vec<u8>, &'static str>,
) -> Outcome {
    // Reuse valid local files, even when just the optional screener needs repair.
    // Finish both transfers and checks before replacing anything on disk.
    let mut files = Vec::new();
    for file in [MAIN, SCREEN] {
        let source = if file.name == MAIN.name {
            selected.to_owned()
        } else {
            selected.with_file_name(file.name)
        };
        let bytes = match file
            .local(&source)
            .or_else(|| dirs.iter().find_map(|dir| file.local(&dir.join(file.name))))
        {
            Some(bytes) => bytes,
            None => {
                let bytes = fetch(file)?;
                if !file.valid(&bytes) {
                    return Err(INVALID);
                }
                bytes
            }
        };
        files.push((file, bytes));
    }
    for dir in dirs {
        if let Some(path) = dir.join(MAIN.name).to_str() {
            if save(dir, &files).is_ok() {
                return Ok(path.to_owned());
            }
        }
    }
    Err(WRITE)
}

fn save(dir: &Path, files: &[(Artifact, Vec<u8>)]) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut staged = Vec::new();
    for (file, bytes) in files {
        let dest = dir.join(file.name);
        if file.local(&dest).is_some() {
            continue;
        }
        let mut tmp = NamedTempFile::new_in(dir)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        staged.push((tmp, dest));
    }
    // Publish the main model last. A failed write never truncates an existing file.
    for (tmp, dest) in staged.into_iter().rev() {
        tmp.persist(dest)?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Download {
    pending: Option<Receiver<Outcome>>,
    pub(super) error: Option<&'static str>,
}

impl Download {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn start(&mut self, selected: &str) {
        if self.busy() {
            return;
        }
        let selected = PathBuf::from(selected.trim());
        let (tx, rx) = mpsc::channel();
        self.error = None;
        match std::thread::Builder::new()
            .name("ft8-nn-download".into())
            .spawn(move || {
                let agent = super::https_agent(Duration::from_secs(120));
                let result = install(&selected, &directories().collect::<Vec<_>>(), |file| {
                    file.fetch(&agent)
                });
                let _ = tx.send(result);
            }) {
            Ok(_) => self.pending = Some(rx),
            Err(_) => self.error = Some(WORKER),
        }
    }

    pub(super) fn poll(&mut self) -> Option<String> {
        let result = match self.pending.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(WORKER),
        };
        self.pending = None;
        match result {
            Ok(path) => Some(path),
            Err(reason) => {
                self.error = Some(reason);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_verification_matches_a_pinned_sha256_digest() {
        let artifact = Artifact {
            name: "fixture",
            len: 3,
            digest: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        assert!(artifact.valid(b"abc"));
        assert!(!artifact.valid(b"abd"));
    }

    #[test]
    fn missing_or_bad_models_do_not_pass_and_failed_download_preserves_files() {
        let root = tempfile::tempdir().unwrap();
        let dirs = [root.path().to_owned()];
        let main = root.path().join(MAIN.name);
        let mut selected = String::new();
        assert_eq!(
            find_model(&mut selected, vec![main.clone()]),
            Status::Missing
        );
        fs::write(&main, b"old").unwrap();
        assert_eq!(
            find_model(&mut selected, vec![main.clone()]),
            Status::Invalid
        );
        assert_eq!(install(&main, &dirs, |_| Err(NETWORK)), Err(NETWORK));
        assert_eq!(
            install(&main, &dirs, |file| Ok(vec![0; file.len as usize])),
            Err(INVALID)
        );
        assert_eq!(fs::read(main).unwrap(), b"old");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn worker_failure_allows_a_retry_and_repeated_clicks_are_ignored() {
        let (tx, rx) = mpsc::channel();
        let mut download = Download {
            pending: Some(rx),
            error: None,
        };
        download.start("unused");
        assert!(download.poll().is_none());
        assert!(download.busy());
        drop(tx);
        assert!(download.poll().is_none());
        assert!(!download.busy());
        assert_eq!(download.error, Some(WORKER));
    }

    #[test]
    #[ignore = "fetches the pinned v5 models from GitHub into a temporary directory"]
    fn upstream_install_and_repair() {
        let root = tempfile::tempdir().unwrap();
        let blocked = root.path().join("read-only");
        fs::write(&blocked, b"not a directory").unwrap();
        let dirs = [blocked.join("models"), root.path().join("settings/models")];
        let agent = super::super::https_agent(Duration::from_secs(120));
        let fetch = |file: Artifact| file.fetch(&agent);
        let path = install(&root.path().join("missing"), &dirs, fetch).unwrap();
        let main = Path::new(&path);
        assert_eq!(main, dirs[1].join(MAIN.name));
        let mut found = String::new();
        let candidates = || dirs.iter().map(|dir| dir.join(MAIN.name)).collect();
        assert_eq!(find_model(&mut found, candidates()), Status::Ready);
        assert_eq!(found, path);
        ft8rs::stream::validation::validate_hybrid_nn_model(main).unwrap();
        assert!(has_screener(main));
        install(main, &dirs, |_| panic!("valid files should be reused")).unwrap();
        fs::write(main.with_file_name(SCREEN.name), b"damaged").unwrap();
        assert!(!has_screener(main));
        assert_eq!(find_model(&mut found, candidates()), Status::MainOnly);
        install(main, &dirs, |file| {
            assert_eq!(file.name, SCREEN.name);
            fetch(file)
        })
        .unwrap();
        assert!(has_screener(main));
        fs::write(main, b"damaged").unwrap();
        install(main, &dirs, |file| {
            assert_eq!(file.name, MAIN.name);
            fetch(file)
        })
        .unwrap();
        assert_eq!(find_model(&mut found, candidates()), Status::Ready);
    }
}
