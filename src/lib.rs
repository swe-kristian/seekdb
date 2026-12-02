// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

#![allow(
    clippy::len_without_is_empty,
    clippy::borrowed_box,
    clippy::explicit_counter_loop,
    clippy::if_same_then_else,
    clippy::ptr_arg
)]

//! seekdb is a full-text search engine built from scratch: an inverted index
//! with delta-coded postings and skip lists, a front-coded term dictionary,
//! BM25 with field boosts and coordination, block-max WAND for top-k queries,
//! tiered in-memory and mmap-backed on-disk segments, a commit log with
//! tombstones and snapshot isolation, a columnar document store with
//! highlighting, a boolean query language, an HTTP API, and a CLI.

pub mod bench;
pub mod bitset;
pub mod bm25;
pub mod builder;
pub mod cli;
pub mod codec;
pub mod collector;
pub mod corpus;
pub mod dictionary;
pub mod docstore;
pub mod error;
pub mod highlight;
pub mod http;
pub mod index;
pub mod merge;
pub mod postings;
pub mod query;
pub mod schema;
pub mod scorer;
pub mod searcher;
pub mod segment;
pub mod tokenizer;

pub use bm25::{Bm25, FieldStats};
pub use error::{Result, SeekError};
pub use index::{Index, Snapshot};
pub use query::parse_query;
pub use schema::{IndexSettings, Schema};
pub use searcher::{SearchOptions, SearchResult, Searcher};
pub use tokenizer::Tokenizer;
