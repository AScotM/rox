// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded Linux pseudo-filesystem reads. No device or FIFO is intentionally
//! opened. Roots are trusted, quiescent trees, not a hostile mount sandbox.

use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

pub const GENERAL_LIMIT: usize = 4 * 1024 * 1024;
pub const SMALL_LIMIT: usize = 64 * 1024;
pub const MAX_DIRECTORY_ENTRIES: usize = 131_072;

// Linux O_NONBLOCK on the x86, aarch64 and other asm-generic targets.
// The unusual Linux architectures with different flags are not targeted.
const O_NONBLOCK: i32 = 0o4000;

#[derive(Debug)]
pub struct SourceError {
    pub kind: io::ErrorKind,
    pub message: String,
}

impl SourceError {
    fn new(kind: io::ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    fn from_io(error: io::Error) -> Self {
        // Do not export the selected absolute root or local username.
        Self::new(error.kind(), error.to_string())
    }

    pub fn missing(&self) -> bool {
        self.kind == io::ErrorKind::NotFound
    }
}

#[derive(Clone, Debug)]
pub struct Root {
    path: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectId {
    pub device: u64,
    pub inode: u64,
}

impl ObjectId {
    pub fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }

    pub fn label(self) -> String {
        format!("{}:{}", self.device, self.inode)
    }
}

impl Root {
    pub fn open(path: &Path) -> Result<Self, SourceError> {
        let path = path.canonicalize().map_err(SourceError::from_io)?;
        if !path.is_dir() {
            return Err(SourceError::new(
                io::ErrorKind::InvalidInput,
                "root is not a directory",
            ));
        }
        Ok(Self { path })
    }

    /// Reject absolute or parent components. Resolve existing internal
    /// symlinks, but refuse all paths which resolve outside the selected root.
    fn resolve(&self, relative: &Path) -> Result<PathBuf, SourceError> {
        if relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(SourceError::new(
                io::ErrorKind::InvalidInput,
                "invalid relative path",
            ));
        }
        let resolved = self
            .path
            .join(relative)
            .canonicalize()
            .map_err(SourceError::from_io)?;
        if !resolved.starts_with(&self.path) {
            return Err(SourceError::new(
                io::ErrorKind::PermissionDenied,
                "path escapes collection root",
            ));
        }
        Ok(resolved)
    }

    fn regular(&self, relative: &Path) -> Result<File, SourceError> {
        let path = self.resolve(relative)?;
        let before = fs::metadata(&path).map_err(SourceError::from_io)?;
        if !before.is_file() {
            return Err(SourceError::new(
                io::ErrorKind::InvalidData,
                "non-regular source refused",
            ));
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(&path)
            .map_err(SourceError::from_io)?;
        let after = file.metadata().map_err(SourceError::from_io)?;
        if !after.is_file() || ObjectId::from_metadata(&before) != ObjectId::from_metadata(&after) {
            return Err(SourceError::new(
                io::ErrorKind::InvalidData,
                "source changed during open",
            ));
        }
        Ok(file)
    }

    pub fn read(&self, relative: impl AsRef<Path>, limit: usize) -> Result<String, SourceError> {
        let mut bytes = Vec::new();
        self.regular(relative.as_ref())?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(SourceError::from_io)?;
        if bytes.len() > limit {
            return Err(SourceError::new(
                io::ErrorKind::InvalidData,
                "source exceeds read limit",
            ));
        }
        // Linux process comm may contain arbitrary non-UTF-8 bytes.
        // Replacing invalid bytes preserves valid JSON without interpreting
        // labels as commands. Process identity does not depend on comm.
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn directory_id(&self, relative: impl AsRef<Path>) -> Result<ObjectId, SourceError> {
        let path = self.resolve(relative.as_ref())?;
        let meta = fs::metadata(path).map_err(SourceError::from_io)?;
        if !meta.is_dir() {
            return Err(SourceError::new(
                io::ErrorKind::InvalidData,
                "not a directory",
            ));
        }
        Ok(ObjectId::from_metadata(&meta))
    }

    pub fn canonical_relative(&self, relative: impl AsRef<Path>) -> Result<PathBuf, SourceError> {
        let path = self.resolve(relative.as_ref())?;
        Ok(path
            .strip_prefix(&self.path)
            .expect("resolved path rooted")
            .to_path_buf())
    }

    pub fn entries(
        &self,
        relative: impl AsRef<Path>,
        limit: usize,
    ) -> Result<Entries, SourceError> {
        let path = self.resolve(relative.as_ref())?;
        let iter = fs::read_dir(path).map_err(SourceError::from_io)?;
        let limit = limit.min(MAX_DIRECTORY_ENTRIES);
        let mut result = Entries::default();
        for (index, item) in iter.enumerate() {
            if index >= limit {
                result.truncated = true;
                break;
            }
            match item {
                Ok(entry) => match entry.file_name().into_string() {
                    Ok(name) => result.names.push(name),
                    Err(_) => result.failed += 1,
                },
                Err(_) => result.failed += 1,
            }
        }
        result.names.sort();
        Ok(result)
    }
}

#[derive(Default)]
pub struct Entries {
    pub names: Vec<String>,
    pub failed: usize,
    pub truncated: bool,
}
