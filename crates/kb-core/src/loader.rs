//! Loading knowledge entries / QA cases / answers from a knowledge base dir.
//!
//! Layout (created by `knowledge-base init`):
//! ```text
//! <root>/
//!   knowledge-contract.toml
//!   knowledge/*.md
//!   qa/*.yaml
//!   answers/*.yaml
//! ```

use crate::answers::Answer;
use crate::entry::{EntryError, KnowledgeEntry};
use crate::qa::QaCase;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thiserror::Error;
use walkdir::WalkDir;

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("io error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// A file that is refused without being read: symlinks (never followed)
    /// or files larger than [`MAX_FILE_BYTES`]. Reported as a diagnostic
    /// (fail closed), never silently skipped.
    #[error("refused {path}: {reason}")]
    Rejected { path: String, reason: String },
    #[error("directory walk failed at {path} (fail closed: unreadable files are reported, never skipped)")]
    Walk { path: String },
    #[error("entry {path}: {source}")]
    Entry {
        path: String,
        #[source]
        source: EntryError,
    },
    #[error("invalid yaml at {path}: {source}")]
    Yaml {
        path: String,
        #[source]
        source: serde_yaml::Error,
    },
}

impl LoadError {
    /// Path the error is about (for diagnostics and machine-readable output).
    pub fn path(&self) -> &str {
        match self {
            Self::Io { path, .. }
            | Self::Rejected { path, .. }
            | Self::Walk { path }
            | Self::Entry { path, .. }
            | Self::Yaml { path, .. } => path,
        }
    }
}

/// Per-file read cap: absurdly large files are refused as load errors
/// (fail closed) instead of being read into memory.
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct KnowledgeBase {
    pub root: PathBuf,
    pub entries: Vec<KnowledgeEntry>,
    /// Files that failed to parse (fail-closed: surfaced as diagnostics).
    pub entry_errors: Vec<LoadError>,
    pub qa_cases: Vec<QaCase>,
    pub qa_errors: Vec<LoadError>,
    pub answers: Vec<Answer>,
    pub answer_errors: Vec<LoadError>,
}

impl KnowledgeBase {
    pub fn load(root: &Path) -> Result<Self, LoadError> {
        let mut kb = Self {
            root: root.to_path_buf(),
            ..Default::default()
        };
        kb.entries = load_entries(&root.join("knowledge"), &mut kb.entry_errors)?;
        kb.qa_cases = load_yaml_dir(&root.join("qa"), "yaml", &mut kb.qa_errors)?;
        kb.answers = load_yaml_dir(&root.join("answers"), "yaml", &mut kb.answer_errors)?;
        Ok(kb)
    }

    /// Index entries by id (first occurrence wins; duplicates are KB011).
    pub fn index(&self) -> BTreeMap<&str, &KnowledgeEntry> {
        let mut map = BTreeMap::new();
        for e in &self.entries {
            if !e.id().is_empty() {
                map.entry(e.id()).or_insert(e);
            }
        }
        map
    }
}

fn read_file(path: &Path) -> Result<String, LoadError> {
    // `symlink_metadata` (not `metadata`/`is_file`, which follow links)
    // inspects the link itself so a symlink can never slip through.
    let meta = std::fs::symlink_metadata(path).map_err(|e| LoadError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    if meta.file_type().is_symlink() {
        return Err(LoadError::Rejected {
            path: path.display().to_string(),
            reason: "symlink entries are refused (fail closed: links are never followed)"
                .to_string(),
        });
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(LoadError::Rejected {
            path: path.display().to_string(),
            reason: format!(
                "file size {} bytes exceeds cap of {MAX_FILE_BYTES} bytes",
                meta.len()
            ),
        });
    }
    std::fs::read_to_string(path).map_err(|e| LoadError::Io {
        path: path.display().to_string(),
        source: e,
    })
}

/// Fail-closed candidate collection: symlinks are refused as load errors
/// (WalkDir never follows them, so without this they would be silently
/// skipped); only regular files with the wanted extension are returned.
///
/// KB-R15: the symlink check runs BEFORE extension filtering so that
/// extensionless symlinks (e.g. a symlinked directory `subdir` with no
/// extension) are refused instead of vanishing silently. Dangling symlinks
/// are refused too: `symlink_metadata` inspects the link itself and never
/// follows it, so a dangling link still reports `is_symlink`. WalkDir is
/// never asked to follow links anywhere (including a symlinked root dir,
/// which WalkDir would otherwise descend into).
fn collect_files(dir: &Path, ext: &str, errors: &mut Vec<LoadError>) -> Vec<walkdir::DirEntry> {
    let mut files = Vec::new();
    // Fail closed on a symlinked root: WalkDir would otherwise descend into
    // the link target and load files through the link. A dangling root
    // symlink must also be a diagnostic, not a silent empty result
    // (`Path::exists` follows links, so it reports false for dangling
    // links). A genuinely missing dir stays a silent empty result.
    //
    // KB-R25: only `NotFound` (missing dir) is a silent empty result.
    // Any other metadata failure (notably `PermissionDenied`) is an
    // explicit `Io` diagnostic: unreadable is not the same as absent,
    // and must never look like an empty knowledge set.
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return files,
        Err(e) => {
            errors.push(LoadError::Io {
                path: dir.display().to_string(),
                source: e,
            });
            return files;
        }
        Ok(m) if m.file_type().is_symlink() => {
            errors.push(LoadError::Rejected {
                path: dir.display().to_string(),
                reason: "symlink entries are refused (fail closed: links are never followed)"
                    .to_string(),
            });
            return files;
        }
        Ok(_) => {}
    }
    for entry in WalkDir::new(dir) {
        match entry {
            Ok(e) => {
                // Symlink check BEFORE extension filtering (KB-R15): an
                // extensionless symlink (e.g. a symlinked dir `subdir`)
                // must be refused, not skipped by the extension filter.
                // `symlink_metadata` (not `metadata`/`is_file`, which follow
                // links) detects the link itself, so dangling links are
                // refused here too; `file_type` is checked as well since
                // WalkDir reports the entry without following links.
                let is_link = e.file_type().is_symlink()
                    || std::fs::symlink_metadata(e.path())
                        .map(|m| m.file_type().is_symlink())
                        .unwrap_or(false);
                if is_link {
                    errors.push(LoadError::Rejected {
                        path: e.path().display().to_string(),
                        reason:
                            "symlink entries are refused (fail closed: links are never followed)"
                                .to_string(),
                    });
                } else if !e.path().extension().is_some_and(|x| x == ext) {
                    continue;
                } else if e.file_type().is_file() {
                    files.push(e);
                } else {
                    // F-OPT-1: FIFOs/sockets/devices must not vanish silently;
                    // refuse them like symlinks (a stalled FIFO read would
                    // otherwise hang validation with no diagnostic).
                    errors.push(LoadError::Rejected {
                        path: e.path().display().to_string(),
                        reason: "non-regular file entries are refused (fail closed)".to_string(),
                    });
                }
            }
            Err(e) => errors.push(LoadError::Walk {
                path: e
                    .path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| dir.display().to_string()),
            }),
        }
    }
    files.sort_by_key(|e| e.path().to_path_buf());
    files
}

/// Read a candidate file, routing refusal errors (symlink/size) into the
/// diagnostics bucket. Genuine I/O failures keep the previous fatal
/// behaviour and abort the load.
fn read_candidate(path: &Path, errors: &mut Vec<LoadError>) -> Result<Option<String>, LoadError> {
    match read_file(path) {
        Ok(text) => Ok(Some(text)),
        Err(LoadError::Rejected { path, reason }) => {
            errors.push(LoadError::Rejected { path, reason });
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn load_entries(dir: &Path, errors: &mut Vec<LoadError>) -> Result<Vec<KnowledgeEntry>, LoadError> {
    let mut out = Vec::new();
    for f in collect_files(dir, "md", errors) {
        let path = f.path();
        let Some(text) = read_candidate(path, errors)? else {
            continue;
        };
        match KnowledgeEntry::parse(&path.display().to_string(), &text) {
            Ok(e) => out.push(e),
            Err(source) => errors.push(LoadError::Entry {
                path: path.display().to_string(),
                source,
            }),
        }
    }
    Ok(out)
}

fn load_yaml_dir<T>(dir: &Path, ext: &str, errors: &mut Vec<LoadError>) -> Result<Vec<T>, LoadError>
where
    T: serde::de::DeserializeOwned,
{
    let mut out = Vec::new();
    for f in collect_files(dir, ext, errors) {
        let path = f.path();
        let Some(text) = read_candidate(path, errors)? else {
            continue;
        };
        match serde_yaml::from_str::<T>(&text) {
            Ok(v) => out.push(v),
            Err(source) => errors.push(LoadError::Yaml {
                path: path.display().to_string(),
                source,
            }),
        }
    }
    Ok(out)
}
