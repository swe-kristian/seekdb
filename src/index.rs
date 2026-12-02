// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! The index: a single writer with a RAM buffer, immutable mmap-backed
//! segments, a commit manifest (`meta.json`, replaced atomically), deletion
//! tombstones per segment, and snapshot isolation for readers.
//!
//! Directory layout:
//! `settings.json | meta.json | write.lock | seg_<id>.dat ...`

use crate::bitset::BitSet;
use crate::builder::SegmentBuilder;
use crate::error::{Result, SeekError};
use crate::merge::{merge_segments, MergePolicy, SegmentInfo};
use crate::query::QueryNode;
use crate::schema::{IndexSettings, InputDocument};
use crate::searcher::{SearchOptions, SearchResult, Searcher};
use crate::segment::Segment;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const META_FILE: &str = "meta.json";
const SETTINGS_FILE: &str = "settings.json";
const LOCK_FILE: &str = "write.lock";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SegmentManifest {
    pub id: u64,
    pub docs: u32,
    #[serde(default)]
    pub deletes: Vec<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub commit: u64,
    pub next_segment_id: u64,
    pub segments: Vec<SegmentManifest>,
}

pub struct Snapshot {
    pub segments: Vec<Arc<Segment>>,
    pub deleted: Vec<BitSet>,
    pub settings: IndexSettings,
    pub commit: u64,
    pub pending_deletes: usize,
}

impl Snapshot {
    pub fn doc_count(&self) -> u64 {
        self.segments
            .iter()
            .zip(&self.deleted)
            .map(|(s, d)| u64::from(s.doc_count()) - d.count() as u64)
            .sum()
    }

    pub fn raw_doc_count(&self) -> u64 {
        self.segments.iter().map(|s| u64::from(s.doc_count())).sum()
    }

    pub fn deleted_count(&self) -> u64 {
        self.deleted.iter().map(|d| d.count() as u64).sum::<u64>() + self.pending_deletes as u64
    }

    pub fn searcher(&self) -> Searcher<'_> {
        Searcher {
            segments: &self.segments,
            deleted: &self.deleted,
            settings: &self.settings,
        }
    }

    pub fn document(&self, id: u32) -> Option<Value> {
        for segment in &self.segments {
            if let Some(local) = segment.local_of(id) {
                return segment.document(local as u32).ok();
            }
        }
        None
    }

    pub fn is_deleted(&self, id: u32) -> bool {
        for (segment, deleted) in self.segments.iter().zip(&self.deleted) {
            if let Some(local) = segment.local_of(id) {
                return deleted.get(local);
            }
        }
        false
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CommitReport {
    pub commit: u64,
    pub docs_indexed: u64,
    pub docs_total: u64,
    pub segments: usize,
    pub merges: usize,
    pub took_ms: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct IndexStats {
    pub commit: u64,
    pub documents: u64,
    pub deleted: u64,
    pub segments: usize,
    pub bytes_on_disk: u64,
    pub pending_docs: usize,
    pub text_fields: Vec<String>,
    pub numeric_fields: Vec<String>,
    pub stop_words: bool,
    pub stem: bool,
}

struct LockFile {
    path: PathBuf,
}

impl Drop for LockFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub struct Index {
    dir: PathBuf,
    settings: IndexSettings,
    _lock: LockFile,
    segments: Vec<Arc<Segment>>,
    deleted: Vec<BitSet>,
    segment_ids: Vec<u64>,
    next_segment_id: u64,
    commit: u64,
    buffer: SegmentBuilder,
    buffer_deletes: Vec<u32>,
    max_buffer_docs: usize,
    policy: MergePolicy,
    auto_merge: bool,
    pending: u64,
}

impl Index {
    /// Creates a new index directory or opens an existing one. `settings` is
    /// used only when creating; existing indexes keep their stored settings.
    pub fn open(dir: impl AsRef<Path>, settings: IndexSettings) -> Result<Index> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir).map_err(|e| SeekError::io(dir.display().to_string(), e))?;
        let settings_path = dir.join(SETTINGS_FILE);
        let settings = if settings_path.exists() {
            let text = std::fs::read_to_string(&settings_path)
                .map_err(|e| SeekError::io(settings_path.display().to_string(), e))?;
            serde_json::from_str(&text).map_err(|e| {
                SeekError::corrupt(
                    settings_path.display().to_string(),
                    format!("invalid settings: {e}"),
                )
            })?
        } else {
            settings.validate()?;
            let text = serde_json::to_string_pretty(&settings)
                .map_err(|e| SeekError::InvalidArgument(e.to_string()))?;
            std::fs::write(&settings_path, text)
                .map_err(|e| SeekError::io(settings_path.display().to_string(), e))?;
            settings
        };
        settings.validate()?;
        let lock_path = dir.join(LOCK_FILE);
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    SeekError::Locked(dir.display().to_string())
                } else {
                    SeekError::io(lock_path.display().to_string(), e)
                }
            })?;
        drop(lock);
        let buffer = SegmentBuilder::new(settings.clone())?;
        let mut index = Index {
            _lock: LockFile { path: lock_path },
            segments: Vec::new(),
            deleted: Vec::new(),
            segment_ids: Vec::new(),
            next_segment_id: 1,
            commit: 0,
            buffer,
            buffer_deletes: Vec::new(),
            max_buffer_docs: 50_000,
            policy: MergePolicy::default(),
            auto_merge: true,
            pending: 0,
            settings,
            dir,
        };
        let meta_path = index.dir.join(META_FILE);
        if meta_path.exists() {
            index.load_manifest()?;
        } else {
            index.write_manifest()?;
        }
        Ok(index)
    }

    pub fn open_reader(dir: impl AsRef<Path>) -> Result<Arc<Snapshot>> {
        let dir = dir.as_ref();
        let settings_path = dir.join(SETTINGS_FILE);
        let text = std::fs::read_to_string(&settings_path)
            .map_err(|e| SeekError::io(settings_path.display().to_string(), e))?;
        let settings: IndexSettings = serde_json::from_str(&text).map_err(|e| {
            SeekError::corrupt(
                settings_path.display().to_string(),
                format!("invalid settings: {e}"),
            )
        })?;
        let meta_path = dir.join(META_FILE);
        let text = std::fs::read_to_string(&meta_path)
            .map_err(|e| SeekError::io(meta_path.display().to_string(), e))?;
        let manifest: Manifest = serde_json::from_str(&text).map_err(|e| {
            SeekError::corrupt(
                meta_path.display().to_string(),
                format!("invalid manifest: {e}"),
            )
        })?;
        let mut segments = Vec::new();
        let mut deleted = Vec::new();
        for entry in &manifest.segments {
            let segment = Segment::open_file(&dir.join(format!("seg_{}.dat", entry.id)))?;
            if segment.doc_count() != entry.docs {
                return Err(SeekError::corrupt(
                    dir.display().to_string(),
                    format!("segment {} doc count mismatch", entry.id),
                ));
            }
            let mut bits = BitSet::from_sorted(&entry.deletes, segment.doc_count() as usize);
            let _ = &mut bits;
            deleted.push(bits);
            segments.push(Arc::new(segment));
        }
        Ok(Arc::new(Snapshot {
            segments,
            deleted,
            settings,
            commit: manifest.commit,
            pending_deletes: 0,
        }))
    }

    pub fn settings(&self) -> &IndexSettings {
        &self.settings
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn set_max_buffer_docs(&mut self, docs: usize) {
        self.max_buffer_docs = docs.max(1);
    }

    pub fn set_auto_merge(&mut self, enabled: bool) {
        self.auto_merge = enabled;
    }

    pub fn set_merge_policy(&mut self, policy: MergePolicy) {
        self.policy = policy;
    }

    fn load_manifest(&mut self) -> Result<()> {
        let path = self.dir.join(META_FILE);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| SeekError::io(path.display().to_string(), e))?;
        let manifest: Manifest = serde_json::from_str(&text).map_err(|e| {
            SeekError::corrupt(path.display().to_string(), format!("invalid manifest: {e}"))
        })?;
        for entry in &manifest.segments {
            let segment = Segment::open_file(&self.dir.join(format!("seg_{}.dat", entry.id)))?;
            if segment.doc_count() != entry.docs {
                return Err(SeekError::corrupt(
                    self.dir.display().to_string(),
                    format!("segment {} doc count mismatch", entry.id),
                ));
            }
            self.segments.push(Arc::new(segment));
            self.deleted
                .push(BitSet::from_sorted(&entry.deletes, entry.docs as usize));
            self.segment_ids.push(entry.id);
        }
        self.next_segment_id = manifest.next_segment_id;
        self.commit = manifest.commit;
        Ok(())
    }

    fn write_manifest(&self) -> Result<()> {
        let segments = self
            .segments
            .iter()
            .zip(&self.deleted)
            .zip(&self.segment_ids)
            .map(|((s, d), id)| SegmentManifest {
                id: *id,
                docs: s.doc_count(),
                deletes: d.to_sorted_vec(),
            })
            .collect();
        let manifest = Manifest {
            commit: self.commit,
            next_segment_id: self.next_segment_id,
            segments,
        };
        let tmp = self.dir.join("meta.json.tmp");
        let text = serde_json::to_string_pretty(&manifest)
            .map_err(|e| SeekError::InvalidArgument(e.to_string()))?;
        std::fs::write(&tmp, text).map_err(|e| SeekError::io(tmp.display().to_string(), e))?;
        std::fs::rename(&tmp, self.dir.join(META_FILE))
            .map_err(|e| SeekError::io(tmp.display().to_string(), e))?;
        Ok(())
    }

    fn contains_id(&self, id: u32) -> bool {
        self.segments.iter().any(|s| s.local_of(id).is_some()) || self.buffer.contains_id(id)
    }

    pub fn parse_documents(&self, docs: &[Value]) -> Result<Vec<InputDocument>> {
        docs.iter()
            .map(|d| self.settings.schema.parse_document(d))
            .collect()
    }

    /// Adds documents to the RAM buffer, flushing a segment when the buffer
    /// reaches `max_buffer_docs`. Nothing is visible to readers until commit.
    pub fn add_documents(&mut self, docs: &[InputDocument]) -> Result<u64> {
        let mut added = 0u64;
        for doc in docs {
            if self.contains_id(doc.id) {
                return Err(SeekError::Document(
                    u64::from(doc.id),
                    "duplicate document id".into(),
                ));
            }
            self.buffer.add(doc)?;
            self.pending += 1;
            added += 1;
            if self.buffer.len() >= self.max_buffer_docs {
                self.flush_buffer()?;
            }
        }
        Ok(added)
    }

    /// Marks documents deleted; they disappear from new snapshots at commit.
    pub fn delete_documents(&mut self, ids: &[u32]) -> Result<usize> {
        let mut count = 0;
        for &id in ids {
            let mut found = false;
            for (segment, deleted) in self.segments.iter().zip(&mut self.deleted) {
                if let Some(local) = segment.local_of(id) {
                    if !deleted.get(local) {
                        deleted.set(local);
                        count += 1;
                    }
                    found = true;
                    break;
                }
            }
            if !found && self.buffer.contains_id(id) {
                if !self.buffer_deletes.contains(&id) {
                    self.buffer_deletes.push(id);
                    count += 1;
                }
                found = true;
            }
            if !found {
                return Err(SeekError::Document(
                    u64::from(id),
                    "document not found".into(),
                ));
            }
        }
        Ok(count)
    }

    fn flush_buffer(&mut self) -> Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let builder = std::mem::replace(
            &mut self.buffer,
            SegmentBuilder::new(self.settings.clone())?,
        );
        let data = builder.finish();
        let docs = data.doc_count();
        let id = self.next_segment_id;
        self.next_segment_id += 1;
        let path = self.dir.join(format!("seg_{id}.dat"));
        std::fs::write(&path, data.encode())
            .map_err(|e| SeekError::io(path.display().to_string(), e))?;
        let segment = Segment::open_file(&path)?;
        let mut bits = BitSet::with_len(docs as usize);
        for id in self.buffer_deletes.drain(..) {
            if let Some(local) = segment.local_of(id) {
                bits.set(local);
            }
        }
        self.segments.push(Arc::new(segment));
        self.deleted.push(bits);
        self.segment_ids.push(id);
        Ok(())
    }

    /// Flushes the buffer and atomically publishes a new manifest. Returns the
    /// commit number; readers opened before this call keep their snapshot.
    pub fn commit(&mut self) -> Result<CommitReport> {
        let started = std::time::Instant::now();
        self.flush_buffer()?;
        let indexed = self.pending;
        self.pending = 0;
        self.commit += 1;
        self.write_manifest()?;
        let merges = if self.auto_merge {
            self.run_merges()?
        } else {
            0
        };
        Ok(CommitReport {
            commit: self.commit,
            docs_indexed: indexed,
            docs_total: self.snapshot().doc_count(),
            segments: self.segments.len(),
            merges,
            took_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    pub fn merge_all(&mut self) -> Result<CommitReport> {
        let started = std::time::Instant::now();
        self.flush_buffer()?;
        let before = self.segments.len();
        if self.segments.len() >= 2 || self.deleted.iter().any(|d| d.count() > 0) {
            let ids: Vec<u64> = self.segment_ids.clone();
            self.merge_group(&ids)?;
            self.commit += 1;
            self.write_manifest()?;
        }
        Ok(CommitReport {
            commit: self.commit,
            docs_indexed: 0,
            docs_total: self.snapshot().doc_count(),
            segments: self.segments.len(),
            merges: before.saturating_sub(self.segments.len()),
            took_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    fn run_merges(&mut self) -> Result<usize> {
        let infos: Vec<SegmentInfo> = self
            .segments
            .iter()
            .zip(&self.deleted)
            .zip(&self.segment_ids)
            .map(|((s, d), id)| SegmentInfo {
                id: *id,
                docs: s.doc_count(),
                deletes: d.count() as u32,
            })
            .collect();
        let plan = self.policy.plan(&infos);
        let mut count = 0;
        for group in plan {
            self.merge_group(&group)?;
            count += 1;
        }
        if count > 0 {
            self.commit += 1;
            self.write_manifest()?;
        }
        Ok(count)
    }

    fn merge_group(&mut self, ids: &[u64]) -> Result<()> {
        let positions: Vec<usize> = ids
            .iter()
            .filter_map(|id| self.segment_ids.iter().position(|s| s == id))
            .collect();
        if positions.is_empty() {
            return Ok(());
        }
        let sources: Vec<(&Segment, &BitSet)> = positions
            .iter()
            .map(|&p| (self.segments[p].as_ref(), &self.deleted[p]))
            .collect();
        let data = merge_segments(&sources, &self.settings.schema, &self.settings.bm25)?;
        let docs = data.doc_count();
        let new_id = self.next_segment_id;
        self.next_segment_id += 1;
        let path = self.dir.join(format!("seg_{new_id}.dat"));
        std::fs::write(&path, data.encode())
            .map_err(|e| SeekError::io(path.display().to_string(), e))?;
        let segment = Arc::new(Segment::open_file(&path)?);
        for &p in positions.iter().rev() {
            let old_id = self.segment_ids[p];
            let _ = std::fs::remove_file(self.dir.join(format!("seg_{old_id}.dat")));
            self.segments.remove(p);
            self.deleted.remove(p);
            self.segment_ids.remove(p);
        }
        self.segments.push(segment);
        self.deleted.push(BitSet::with_len(docs as usize));
        self.segment_ids.push(new_id);
        Ok(())
    }

    /// Committed state as an immutable snapshot; unaffected by later commits.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        Arc::new(Snapshot {
            segments: self.segments.clone(),
            deleted: self.deleted.clone(),
            settings: self.settings.clone(),
            commit: self.commit,
            pending_deletes: self.buffer_deletes.len(),
        })
    }

    pub fn stats(&self) -> Result<IndexStats> {
        let mut bytes = 0u64;
        for id in &self.segment_ids {
            let meta = std::fs::metadata(self.dir.join(format!("seg_{id}.dat")))
                .map_err(|e| SeekError::io(self.dir.display().to_string(), e))?;
            bytes += meta.len();
        }
        let snapshot = self.snapshot();
        Ok(IndexStats {
            commit: self.commit,
            documents: snapshot.doc_count(),
            deleted: snapshot.deleted_count(),
            segments: self.segments.len(),
            bytes_on_disk: bytes,
            pending_docs: self.buffer.len(),
            text_fields: self
                .settings
                .schema
                .text_fields
                .iter()
                .map(|f| f.name.clone())
                .collect(),
            numeric_fields: self.settings.schema.numeric_fields.clone(),
            stop_words: self.settings.stop_words,
            stem: self.settings.stem,
        })
    }

    pub fn search(&self, query: &QueryNode, opts: &SearchOptions) -> Result<SearchResult> {
        self.snapshot().searcher().search(query, opts)
    }
}

/// Convenience for read-only processes: open a snapshot and query it.
pub fn search_directory(
    dir: impl AsRef<Path>,
    query: &str,
    opts: &SearchOptions,
) -> Result<SearchResult> {
    let snapshot = Index::open_reader(dir)?;
    let node = crate::query::parse_query(query)?;
    snapshot.searcher().search(&node, opts)
}
