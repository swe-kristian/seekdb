// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Typed errors for seekdb. Every fallible public API returns [`SeekError`]
//! instead of panicking; callers at the CLI and HTTP boundaries turn these
//! into exit codes and status codes.

use thiserror::Error;

pub type Result<T> = std::result::Result<T, SeekError>;

#[derive(Debug, Error)]
pub enum SeekError {
    #[error("i/o error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("corrupt data in {path}: {reason}")]
    Corrupt { path: String, reason: String },
    #[error("unsupported format version {found}, expected {expected}")]
    UnsupportedVersion { found: u32, expected: u32 },
    #[error("query parse error at {line}:{column}: {message}")]
    QueryParse {
        message: String,
        line: usize,
        column: usize,
        offset: usize,
    },
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("document {0}: {1}")]
    Document(u64, String),
    #[error("index at {0} is locked by another writer")]
    Locked(String),
    #[error("schema mismatch: {0}")]
    Schema(String),
    #[error("http {status}: {message}")]
    Http { status: u16, message: String },
    #[error("mmap failed for {path}: {source}")]
    Mmap {
        path: String,
        source: std::io::Error,
    },
}

impl SeekError {
    pub fn io(path: impl Into<String>, source: std::io::Error) -> Self {
        SeekError::Io {
            path: path.into(),
            source,
        }
    }

    pub fn corrupt(path: impl Into<String>, reason: impl Into<String>) -> Self {
        SeekError::Corrupt {
            path: path.into(),
            reason: reason.into(),
        }
    }

    pub fn http(status: u16, message: impl Into<String>) -> Self {
        SeekError::Http {
            status,
            message: message.into(),
        }
    }
}

/// A byte range plus the path it came from, used to attach context to decode failures.
#[derive(Clone, Copy, Debug)]
pub struct Ctx<'a> {
    pub path: &'a str,
}

impl Ctx<'_> {
    pub fn truncate(&self) -> SeekError {
        self.corrupt("unexpected end of data")
    }

    pub fn corrupt(&self, reason: impl Into<String>) -> SeekError {
        SeekError::corrupt(self.path, reason)
    }
}
