//! Offline update verification. A trusted installed binary reads the guide
//! and the candidate as data. It never executes or replaces the candidate.
use crate::{Result, git, session};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Compare the running binary and an optional candidate with update.txt.
    Check {
        /// Local copy of the trusted HTTPS release guide. A relative path
        /// starts at the directory given by -C.
        #[arg(long)]
        guide: PathBuf,
        /// Download with its original release filename. A relative path
        /// starts at the directory given by -C.
        #[arg(long)]
        candidate: Option<PathBuf>,
    },
}

fn target() -> Result<String> {
    let arch = match env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return Err("unsupported update architecture".into()),
    };
    match env::consts::OS {
        "windows" => Ok(format!("forge-windows-{arch}.exe")),
        os @ ("macos" | "linux") => Ok(format!("forge-{os}-{arch}")),
        _ => Err("unsupported update OS".into()),
    }
}

fn version(value: &str) -> Result<[u32; 3]> {
    let mut parts = value.split('.');
    let mut result = [0; 3];
    for item in &mut result {
        let part = parts.next().ok_or("missing release version component")?;
        *item = part.parse().map_err(|_| "invalid release version")?;
        if item.to_string() != part {
            return Err("non-canonical release version".into());
        }
    }
    if parts.next().is_some() {
        return Err("expected major.minor.patch".into());
    }
    Ok(result)
}

struct Release<'a> {
    version: &'a str,
    revision: &'a str,
    directory: String,
    hashes: BTreeMap<&'a str, &'a str>,
}

impl<'a> Release<'a> {
    fn parse(raw: &'a str) -> Result<Self> {
        let mut lines = raw.lines();
        let release = lines
            .next()
            .and_then(|line| line.strip_prefix("FORGE "))
            .and_then(|line| line.strip_suffix(" — update instructions for a coding agent"))
            .ok_or("expected FORGE update.txt")?;
        let revision = lines
            .next()
            .and_then(|line| line.strip_prefix("Source revision: "))
            .ok_or("missing source revision")?;
        git::oid(revision)?;
        let directory = format!("https://forge.ekelhaft.tools/releases/{revision}/");
        if lines
            .next()
            .and_then(|line| line.strip_prefix("Release directory: "))
            != Some(&directory)
        {
            return Err("release directory does not match revision".into());
        }
        if !lines.clone().any(|line| line == "END SHA256SUMS") {
            return Err("missing checksum table terminator".into());
        }
        let mut hashes = BTreeMap::new();
        let mut inside = false;
        let mut complete = false;
        for line in lines {
            match line {
                "BEGIN SHA256SUMS" if !inside && !complete => inside = true,
                "END SHA256SUMS" if inside => {
                    inside = false;
                    complete = true;
                }
                "BEGIN SHA256SUMS" | "END SHA256SUMS" => {
                    return Err("ambiguous checksum table".into());
                }
                _ if inside => {
                    let (hash, name) = line.split_once("  ").ok_or("invalid checksum row")?;
                    if hash.len() != 64
                        || !hash
                            .bytes()
                            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                        || hashes.insert(name, hash).is_some()
                    {
                        return Err(format!("invalid or duplicate SHA-256 for {name}"));
                    }
                }
                _ => {}
            }
        }
        if !complete || hashes.is_empty() {
            return Err("missing checksum table".into());
        }
        let expected = format!("{:x}", Sha256::digest(format!("{revision}\n")));
        if hashes.get("REVISION").copied() != Some(expected.as_str()) {
            return Err("REVISION checksum mismatch".into());
        }
        Ok(Self {
            version: release,
            revision,
            directory,
            hashes,
        })
    }
}

fn checksum(path: &Path) -> Result<String> {
    let digest = || -> std::io::Result<String> {
        if !path.symlink_metadata()?.is_file() {
            return Err(std::io::Error::other("expected a regular file"));
        }
        let mut input = fs::File::open(path)?;
        let mut hasher = Sha256::new();
        std::io::copy(&mut input, &mut hasher)?;
        Ok(format!("{:x}", hasher.finalize()))
    };
    digest().map_err(|e| format!("{}: {e}", path.display()))
}

/// The running binary can be a symbolic link, as package managers and
/// `~/.local/bin` set one up. Hash the file behind it. A candidate stays
/// strict: a download is a regular file.
fn installed_checksum(path: &Path) -> Result<String> {
    checksum(&git::canonical(path)?)
}

pub fn run(dir: &Path, cmd: Command, json: bool) -> Result<()> {
    let Command::Check { guide, candidate } = cmd;
    let raw = session::read(&dir.join(guide), 64 * 1024)?;
    let release = Release::parse(&raw)?;
    let installed = env!("CARGO_PKG_VERSION");
    let available = version(release.version)?;
    let current = version(installed)?;
    if available < current {
        return Err(format!(
            "refusing downgrade: {installed} → {}",
            release.version
        ));
    }
    let name = target()?;
    let expected = release
        .hashes
        .get(name.as_str())
        .ok_or_else(|| format!("missing SHA-256 for {name}"))?;
    let path = env::current_exe().map_err(|e| e.to_string())?;
    let actual = installed_checksum(&path)?;
    let matches = actual == *expected;
    let status = match (available == current, matches) {
        (true, true) => "current",
        (true, false) => "same_version_mismatch",
        (false, true) => return Err("release version contradicts installed SHA-256".into()),
        (false, false) => "update_available",
    };
    let verified = if let Some(file) = candidate {
        if file.file_name().and_then(|s| s.to_str()) != Some(&name) {
            return Err(format!("expected candidate for this platform: {name}"));
        }
        let hash = checksum(&dir.join(file))?;
        if hash != *expected {
            return Err(format!(
                "SHA-256 mismatch for {name}: expected {expected}, got {hash}"
            ));
        }
        Some(hash)
    } else {
        None
    };
    let url = format!("{}{name}", release.directory);
    let mut text = format!(
        "{installed} → {} · {status}\n{url}\nSHA-256 {expected}",
        release.version
    );
    if verified.is_some() {
        text.push_str("\nCandidate checksum verified");
    }
    session::emit(
        json,
        json!({"status":status,"installed":installed,"path":path,"installed_sha256":actual,
        "version":release.version,"revision":release.revision,"artifact":name,"url":url,"sha256":expected,
        "candidate_sha256":verified,"candidate_verified":verified.as_ref().map(|_|true)}),
        text,
    );
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_linked_binary_is_hashed_but_a_linked_candidate_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("forge-1.0");
        let link = dir.path().join("forge");
        fs::write(&file, "binary").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let expected = format!("{:x}", Sha256::digest("binary"));
        assert_eq!(installed_checksum(&link).unwrap(), expected);
        assert_eq!(installed_checksum(&file).unwrap(), expected);
        assert!(checksum(&link).unwrap_err().contains("regular file"));
    }
}
