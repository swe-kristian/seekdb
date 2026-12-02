// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Deterministic synthetic corpus generator. Wikipedia dumps are too large to
//! fetch in this sandbox, so the corpus is labeled synthetic: documents are
//! built from a fixed vocabulary with Zipf-distributed word frequencies and
//! sentence templates that mimic encyclopedic prose, plus a numeric year and
//! a category for range and boolean queries. Output is JSON Lines.

use serde_json::{json, Value};
use std::io::Write;

pub struct CorpusGenerator {
    state: u64,
    vocabulary: Vec<String>,
    categories: Vec<&'static str>,
    titles: Vec<String>,
}

impl CorpusGenerator {
    pub fn new(seed: u64) -> Self {
        let vocabulary = default_vocabulary();
        let titles = default_titles();
        CorpusGenerator {
            state: seed.max(1),
            vocabulary,
            categories: vec![
                "science",
                "history",
                "art",
                "technology",
                "nature",
                "music",
                "sport",
                "politics",
            ],
            titles,
        }
    }

    fn next(&mut self) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        self.state
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// Zipf-like draw: the bucket index is the number of leading zero bits
    /// of a uniform draw, which concentrates mass on the first vocabulary items.
    fn zipf(&mut self) -> usize {
        let bits = (self.next() | 1).leading_zeros() as usize;
        (bits * 7 + self.below(8)).min(self.vocabulary.len() - 1)
    }

    fn word(&mut self) -> String {
        let index = self.zipf();
        self.vocabulary[index].clone()
    }

    fn sentence(&mut self) -> String {
        let len = 6 + self.below(10);
        let words: Vec<String> = (0..len).map(|_| self.word()).collect();
        let text = words.join(" ");
        let start = text.find(char::is_alphabetic).unwrap_or(0);
        let first = text[start..]
            .chars()
            .next()
            .unwrap_or('a')
            .to_uppercase()
            .to_string();
        let text = format!("{}{}{}", &text[..start], first, &text[start + 1..]);
        if self.below(4) == 0 {
            format!("{text}, said the {} of the {}.", self.word(), self.word())
        } else {
            format!("{text}.")
        }
    }

    pub fn document(&mut self, id: u32) -> Value {
        let category_index = self.below(self.categories.len());
        let category = self.categories[category_index];
        let year = 1900 + self.below(126) as u32;
        let title_index = self.below(self.titles.len());
        let title = format!(
            "{} {} {}",
            self.titles[title_index].clone(),
            self.word(),
            match self.below(6) {
                0 => format!("({category})"),
                1 => format!("of {}", self.word()),
                _ => String::new(),
            }
        );
        let sentences = 2 + self.below(3);
        let body: Vec<String> = (0..sentences).map(|_| self.sentence()).collect();
        let tags: Vec<String> = (0..1 + self.below(3)).map(|_| self.word()).collect();
        json!({
            "id": id,
            "title": title.trim(),
            "body": body.join(" "),
            "category": category,
            "year": year,
            "tags": tags,
        })
    }
}

fn default_vocabulary() -> Vec<String> {
    let common = "the of and to in is was for on with as by at from this that these those it its an be are were which or not but have has had can could will would may might about into over under between during before after above below up down out off again further then once here there when where why how all any both each few more most other some such no nor only own same so than too very"
        .split_whitespace();
    let topics = "river mountain forest ocean desert island valley glacier canyon volcano delta plateau reef coast harbor lighthouse compass voyage expedition map atlas telescope microscope laboratory experiment theory equation particle quantum genome species mammal bird insect fossil mineral crystal element molecule protein neuron cortex memory language grammar poetry novel theater canvas sculpture symphony melody rhythm guitar piano violin camera cinema archive museum library cathedral castle bridge railway engine turbine reactor satellite rocket planet comet galaxy nebula universe gravity energy photon electron proton atom"
        .split_whitespace();
    let verbs = "describes explains measures records preserves restores discovers invents designs builds launches observes compares predicts influences transforms accelerates reduces expands generates regulates maintains supports produces requires enables allows prevents protects reveals confirms"
        .split_whitespace();
    let adjectives = "ancient modern ancient rural urban coastal polar tropical dense remote vast intricate subtle remarkable precise durable efficient fragile transparent opaque magnetic electric thermal acoustic optical chemical biological geological historical cultural political economic legal military naval civic sacred secular"
        .split_whitespace();
    common
        .chain(topics)
        .chain(verbs)
        .chain(adjectives)
        .map(String::from)
        .collect()
}

fn default_titles() -> Vec<String> {
    "History of Introduction to Principles of Origins of Geography of Ecology of Architecture of Foundations of Handbook of Atlas of Chronicle of Encyclopedia of Methods in Studies in Advances in Review of Survey of Guide to"
        .split_whitespace()
        .map(String::from)
        .collect()
}

pub fn write_corpus(path: &std::path::Path, docs: u32, seed: u64) -> crate::error::Result<u64> {
    let mut gen = CorpusGenerator::new(seed);
    let file = std::fs::File::create(path)
        .map_err(|e| crate::error::SeekError::io(path.display().to_string(), e))?;
    let mut writer = std::io::BufWriter::new(file);
    let mut bytes = 0u64;
    for id in 1..=docs {
        let line = serde_json::to_string(&gen.document(id))
            .map_err(|e| crate::error::SeekError::InvalidArgument(e.to_string()))?;
        bytes += line.len() as u64 + 1;
        writer
            .write_all(line.as_bytes())
            .and_then(|_| writer.write_all(b"\n"))
            .map_err(|e| crate::error::SeekError::io(path.display().to_string(), e))?;
    }
    writer
        .flush()
        .map_err(|e| crate::error::SeekError::io(path.display().to_string(), e))?;
    Ok(bytes)
}

/// Reads a JSON Lines file into parsed documents (used by tests and bench).
pub fn read_corpus(
    path: &std::path::Path,
    limit: Option<usize>,
) -> crate::error::Result<Vec<Value>> {
    let file = std::fs::File::open(path)
        .map_err(|e| crate::error::SeekError::io(path.display().to_string(), e))?;
    let reader = std::io::BufReader::new(file);
    let mut docs = Vec::new();
    for line in std::io::BufRead::lines(reader) {
        let line = line.map_err(|e| crate::error::SeekError::io(path.display().to_string(), e))?;
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(&line).map_err(|e| {
            crate::error::SeekError::corrupt(
                path.display().to_string(),
                format!("bad JSON line: {e}"),
            )
        })?;
        docs.push(value);
        if limit.map(|l| docs.len() >= l).unwrap_or(false) {
            break;
        }
    }
    Ok(docs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_realistic() {
        let mut a = CorpusGenerator::new(7);
        let mut b = CorpusGenerator::new(7);
        for _ in 0..50 {
            assert_eq!(a.document(1), b.document(1));
        }
        let doc = a.document(5);
        assert_eq!(doc["id"], 5);
        let body = doc["body"].as_str().unwrap();
        assert!(body.len() > 80 && body.ends_with('.'));
        assert!(doc["year"].as_u64().unwrap() >= 1900);
        assert!(!doc["tags"].as_array().unwrap().is_empty());
        let dir = std::env::temp_dir().join(format!("seekdb-corpus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("c.jsonl");
        let bytes = write_corpus(&path, 100, 3).unwrap();
        assert!(bytes > 100 * 150);
        let docs = read_corpus(&path, Some(10)).unwrap();
        assert_eq!(docs.len(), 10);
        assert_eq!(read_corpus(&path, None).unwrap().len(), 100);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
