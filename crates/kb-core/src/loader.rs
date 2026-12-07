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
    std::fs::read_to_string(path).map_err(|e| LoadError::Io {
        path: path.display().to_string(),
        source: e,
    })
}

fn load_entries(dir: &Path, errors: &mut Vec<LoadError>) -> Result<Vec<KnowledgeEntry>, LoadError> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    let mut files = Vec::new();
    for entry in WalkDir::new(dir) {
        match entry {
            Ok(e) => {
                if e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "md") {
                    files.push(e);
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
    for f in files {
        let path = f.path();
        let text = read_file(path)?;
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
    if !dir.exists() {
        return Ok(out);
    }
    let mut files = Vec::new();
    for entry in WalkDir::new(dir) {
        match entry {
            Ok(e) => {
                if e.file_type().is_file() && e.path().extension().is_some_and(|x| x == ext) {
                    files.push(e);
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
    for f in files {
        let path = f.path();
        let text = read_file(path)?;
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
