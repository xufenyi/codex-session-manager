use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use serde::Deserialize;
use uuid::Uuid;
use walkdir::WalkDir;

use crate::session::{Rollout, Session};

const MAX_LINE: usize = 8 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct ScanIssues {
    pub unavailable: usize,
    pub unsupported_files: usize,
    pub invalid_lines: usize,
    pub partial_indexes: usize,
}

impl ScanIssues {
    pub fn can_identify_orphans(&self) -> bool {
        self.unavailable == 0 && self.unsupported_files == 0 && self.partial_indexes == 0
    }
}

#[derive(Debug)]
pub struct Catalog {
    pub root: PathBuf,
    pub sessions: Vec<Session>,
    pub issues: ScanIssues,
}

#[derive(Deserialize)]
struct TitleEntry {
    id: Uuid,
    #[serde(default)]
    thread_name: String,
    updated_at: Option<String>,
}

#[derive(Deserialize)]
struct HistoryEntry {
    session_id: Uuid,
    text: String,
}

pub fn scan(root: &Path, cancelled: impl Fn() -> bool) -> Result<Catalog> {
    let root = root
        .canonicalize()
        .with_context(|| format!("{}", root.display()))?;
    if !root.is_dir() {
        bail!("Not a directory: {}", root.display());
    }

    let mut issues = ScanIssues::default();
    let mut sessions: BTreeMap<Uuid, Session> = BTreeMap::new();
    let mut found_source = false;

    for (name, archived) in [("sessions", false), ("archived_sessions", true)] {
        let directory = root.join(name);
        match fs::symlink_metadata(&directory) {
            Ok(_) => found_source = true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                found_source = true;
                issues.unavailable += 1;
                continue;
            }
        }

        let mut files = BTreeMap::<PathBuf, (Uuid, Rollout)>::new();
        let mut walker = WalkDir::new(directory).follow_root_links(false).into_iter();
        while let Some(entry) = walker.next() {
            if cancelled() {
                bail!("Scan cancelled");
            }
            let Ok(entry) = entry else {
                issues.unavailable += 1;
                continue;
            };
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                issues.unavailable += 1;
                continue;
            };
            if is_link(&metadata) {
                if entry.file_type().is_dir() {
                    walker.skip_current_dir();
                }
                issues.unavailable += 1;
                continue;
            }
            if entry.depth() == 0 && !metadata.is_dir() {
                issues.unavailable += 1;
                continue;
            }
            if !metadata.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str() else {
                issues.unsupported_files += 1;
                continue;
            };
            if !name.ends_with(".jsonl") && !name.ends_with(".jsonl.zst") {
                continue;
            }
            let Some((thread_id, rollout_id, compressed)) = parse_name(name) else {
                issues.unsupported_files += 1;
                continue;
            };
            let key = if compressed {
                entry.path().with_extension("")
            } else {
                entry.path().to_path_buf()
            };
            if compressed && files.contains_key(&key) {
                continue;
            }
            files.insert(
                key,
                (
                    thread_id,
                    Rollout {
                        id: rollout_id,
                        path: entry.into_path(),
                        archived,
                        compressed,
                        modified: metadata
                            .modified()
                            .ok()
                            .and_then(|time| Timestamp::try_from(time).ok()),
                        size: metadata.len(),
                    },
                ),
            );
        }
        for (_, (id, file)) in files {
            let session = sessions.entry(id).or_insert_with(|| empty_session(id));
            session.updated = session.updated.max(file.modified);
            session.rollouts.push(file);
        }
    }

    let mut titles: HashMap<Uuid, (Option<Timestamp>, String)> = HashMap::new();
    found_source |= read_index::<TitleEntry>(
        &root,
        "session_index.jsonl",
        &mut issues,
        &cancelled,
        |entry| {
            let updated = entry.updated_at.and_then(|value| value.parse().ok());
            if titles
                .get(&entry.id)
                .is_none_or(|(previous, _)| updated >= *previous)
            {
                titles.insert(entry.id, (updated, entry.thread_name));
            }
        },
    );
    if cancelled() {
        bail!("Scan cancelled");
    }
    for (id, (updated, title)) in titles {
        let session = sessions.entry(id).or_insert_with(|| empty_session(id));
        if !title.trim().is_empty() {
            session.title = title.trim().to_owned();
        }
        session.updated = updated.or(session.updated);
    }

    found_source |=
        read_index::<HistoryEntry>(&root, "history.jsonl", &mut issues, &cancelled, |entry| {
            if let Some(session) = sessions.get_mut(&entry.session_id) {
                let text = entry.text.trim();
                if !text.is_empty() && session.history.len() < 3 {
                    session.history.push(text.to_owned());
                }
            }
        });
    if cancelled() {
        bail!("Scan cancelled");
    }
    if !found_source {
        bail!(
            "No session directories or indexes were found in {}",
            root.display()
        );
    }
    let mut sessions: Vec<_> = sessions.into_values().collect();
    for session in &mut sessions {
        session.rollouts.sort_by(|left, right| {
            right
                .modified
                .cmp(&left.modified)
                .then_with(|| left.path.cmp(&right.path))
        });
    }
    Ok(Catalog {
        root,
        sessions,
        issues,
    })
}

fn empty_session(id: Uuid) -> Session {
    Session {
        id,
        title: id.to_string(),
        updated: None,
        history: Vec::new(),
        rollouts: Vec::new(),
    }
}

fn parse_name(name: &str) -> Option<(Uuid, Uuid, bool)> {
    let compressed = name.ends_with(".zst");
    let plain = name
        .strip_suffix(".zst")
        .unwrap_or(name)
        .strip_suffix(".jsonl")?;
    if let Some(rollout) = plain.strip_prefix("rollout-") {
        if let Some(ids) = rollout
            .get(20..)
            .filter(|_| rollout.as_bytes().get(19) == Some(&b'-'))
        {
            let (thread, file) = ids.split_once('_').unwrap_or((ids, ids));
            return Some((
                Uuid::parse_str(thread).ok()?,
                Uuid::parse_str(file).ok()?,
                compressed,
            ));
        }
    }
    let uuid = Uuid::parse_str(plain.get(plain.len().checked_sub(36)?..)?).ok()?;
    Some((uuid, uuid, compressed))
}

fn read_index<T: for<'de> Deserialize<'de>>(
    root: &Path,
    name: &str,
    issues: &mut ScanIssues,
    cancelled: impl Fn() -> bool,
    mut visit: impl FnMut(T),
) -> bool {
    let path = root.join(name);
    let file = match open_source(root, &path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound && !path.is_symlink() => {
            return false;
        }
        Err(_) => {
            issues.partial_indexes += 1;
            return true;
        }
    };
    let result = visit_lines(BufReader::new(file), cancelled, |line| {
        match line.and_then(|line| serde_json::from_slice(line).ok()) {
            Some(entry) => visit(entry),
            None => issues.invalid_lines += 1,
        }
        true
    });
    if result.is_err() {
        issues.partial_indexes += 1;
    }
    true
}

pub(crate) fn open_source(root: &Path, path: &Path) -> io::Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    let resolved = path.canonicalize()?;
    if !metadata.is_file() || is_link(&metadata) || !resolved.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Not a regular file inside the session directory",
        ));
    }
    File::open(resolved)
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}

/// Visit complete records without allocating beyond MAX_LINE. A final record without a
/// newline is passed through so an intact offline file can still be read.
pub(crate) fn visit_lines(
    mut reader: impl BufRead,
    cancelled: impl Fn() -> bool,
    mut visit: impl FnMut(Option<&[u8]>) -> bool,
) -> io::Result<()> {
    let mut line = Vec::new();
    let mut oversized = false;
    while !cancelled() {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            if oversized || !line.is_empty() {
                visit_record(&line, oversized, &mut visit);
            }
            break;
        }
        let newline = chunk.iter().position(|byte| *byte == b'\n');
        let length = newline.unwrap_or(chunk.len());
        if !oversized && line.len() + length <= MAX_LINE {
            line.extend_from_slice(&chunk[..length]);
        } else {
            oversized = true;
        }
        reader.consume(length + usize::from(newline.is_some()));
        if newline.is_some() {
            if !visit_record(&line, oversized, &mut visit) {
                break;
            }
            oversized = false;
            line.clear();
        }
    }
    Ok(())
}

fn visit_record(
    line: &[u8],
    oversized: bool,
    visit: &mut impl FnMut(Option<&[u8]>) -> bool,
) -> bool {
    if oversized {
        return visit(None);
    }
    let line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
    line.iter().all(u8::is_ascii_whitespace) || visit(Some(line))
}

pub fn export(root: &Path, rollout: &Rollout, destination: &Path) -> Result<u64> {
    let parent = destination
        .parent()
        .and_then(|path| path.canonicalize().ok())
        .context("Destination directory is unavailable")?;
    if parent.starts_with(root) {
        bail!("Choose a destination outside the Codex directory");
    }
    let destination = parent.join(destination.file_name().context("Missing export filename")?);
    let mut source = open_source(root, &rollout.path)?;
    let size = source.metadata()?.len();
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let bytes = io::copy(&mut io::Read::take(&mut source, size), &mut temporary)?;
    if bytes != size {
        bail!("The session file shrank during export. Rescan and retry.");
    }
    temporary.flush()?;
    temporary
        .persist_noclobber(destination)
        .map_err(|error| error.error)?;
    Ok(bytes)
}
