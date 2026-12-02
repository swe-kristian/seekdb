// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Hand-rolled CLI: `index`, `search`, `serve`, `bench`, `merge`, `generate`.
//! No argument-parsing crate is needed for six subcommands and ~15 flags.

use crate::error::{Result, SeekError};
use crate::schema::{IndexSettings, Schema};

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Index {
        dir: String,
        corpus: String,
        text: Vec<String>,
        numeric: Vec<String>,
        default_field: Option<String>,
        ram_docs: usize,
        no_merge: bool,
        stop_words: bool,
        stem: bool,
        batch: usize,
        limit: Option<usize>,
    },
    Search {
        dir: String,
        query: String,
        k: usize,
        json: bool,
        highlight: bool,
        track_total: bool,
    },
    Serve {
        dir: String,
        host: String,
        port: u16,
        text: Vec<String>,
        numeric: Vec<String>,
        default_field: Option<String>,
    },
    Bench {
        dir: String,
        k: usize,
        iterations: usize,
        warmup: usize,
        json: bool,
        queries: Option<String>,
    },
    Merge {
        dir: String,
    },
    Generate {
        out: String,
        docs: u32,
        seed: u64,
    },
}

fn usage() -> String {
    "seekdb 1.0.0\n\n\
     USAGE:\n\
         seekdb index   --dir DIR --corpus FILE [--text a,b] [--numeric a,b] [--default FIELD]\n\
                        [--ram-docs N] [--batch N] [--limit N] [--no-merge] [--no-stop-words] [--no-stem]\n\
         seekdb search  --dir DIR --query QUERY [--k N] [--json] [--highlight] [--track-total]\n\
         seekdb serve   --dir DIR [--host H] [--port P] [--text a,b] [--numeric a,b] [--default FIELD]\n\
         seekdb bench   --dir DIR [--k N] [--iterations N] [--warmup N] [--queries FILE] [--json]\n\
         seekdb merge   --dir DIR\n\
         seekdb generate --out FILE --docs N [--seed N]\n\
         seekdb --help | --version"
        .to_string()
}

struct P {
    items: Vec<String>,
    pos: usize,
}

impl P {
    fn peek(&self) -> Option<&str> {
        self.items.get(self.pos).map(String::as_str)
    }

    fn value(&mut self, flag: &str) -> Result<String> {
        self.pos += 1;
        let value = self
            .items
            .get(self.pos)
            .cloned()
            .ok_or_else(|| SeekError::InvalidArgument(format!("flag {flag} needs a value")));
        self.pos += 1;
        value
    }

    fn flag(&mut self, name: &str) -> Result<Option<String>> {
        if self.peek() == Some(name) {
            Ok(Some(self.value(name)?))
        } else {
            Ok(None)
        }
    }

    fn boolean(&mut self, name: &str) -> bool {
        if self.peek() == Some(name) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn list(&mut self, name: &str) -> Result<Vec<String>> {
        match self.flag(name)? {
            Some(v) if v.is_empty() => Ok(Vec::new()),
            Some(v) => Ok(v
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()),
            None => Ok(Vec::new()),
        }
    }

    fn number(&mut self, name: &str, default: usize) -> Result<usize> {
        match self.flag(name)? {
            Some(v) => v
                .parse()
                .map_err(|_| SeekError::InvalidArgument(format!("flag {name} needs a number"))),
            None => Ok(default),
        }
    }

    fn dir(&mut self) -> Result<String> {
        Ok(self
            .flag("--dir")?
            .unwrap_or_else(|| "./seekdb-index".into()))
    }
}

pub fn parse(args: &[String]) -> Result<Command> {
    let mut p = P {
        items: args.to_vec(),
        pos: 0,
    };
    let subcommand = p
        .peek()
        .ok_or_else(|| SeekError::InvalidArgument(usage()))?
        .to_string();
    p.pos = 1;
    match subcommand.as_str() {
        "index" => Ok(Command::Index {
            dir: p.dir()?,
            corpus: p
                .flag("--corpus")?
                .ok_or_else(|| SeekError::InvalidArgument("--corpus is required".into()))?,
            text: p.list("--text")?,
            numeric: p.list("--numeric")?,
            default_field: p.flag("--default")?,
            ram_docs: p.number("--ram-docs", 50_000)?,
            no_merge: p.boolean("--no-merge"),
            stop_words: !p.boolean("--no-stop-words"),
            stem: !p.boolean("--no-stem"),
            batch: p.number("--batch", 5_000)?,
            limit: {
                let n = p.number("--limit", 0)?;
                if n > 0 {
                    Some(n)
                } else {
                    None
                }
            },
        }),
        "search" => Ok(Command::Search {
            dir: p.dir()?,
            query: p
                .flag("--query")?
                .or_else(|| p.peek().map(str::to_string))
                .ok_or_else(|| SeekError::InvalidArgument("--query is required".into()))?,
            k: p.number("--k", 10)?,
            json: p.boolean("--json"),
            highlight: p.boolean("--highlight"),
            track_total: p.boolean("--track-total"),
        }),
        "serve" => Ok(Command::Serve {
            dir: p.dir()?,
            host: p.flag("--host")?.unwrap_or_else(|| "127.0.0.1".into()),
            port: p
                .flag("--port")?
                .map(|v| v.parse::<u16>())
                .transpose()
                .map_err(|_| SeekError::InvalidArgument("--port needs a number".into()))?
                .unwrap_or(8080),
            text: p.list("--text")?,
            numeric: p.list("--numeric")?,
            default_field: p.flag("--default")?,
        }),
        "bench" => Ok(Command::Bench {
            dir: p.dir()?,
            k: p.number("--k", 10)?,
            iterations: p.number("--iterations", 200)?,
            warmup: p.number("--warmup", 20)?,
            json: p.boolean("--json"),
            queries: p.flag("--queries")?,
        }),
        "merge" => Ok(Command::Merge { dir: p.dir()? }),
        "generate" => Ok(Command::Generate {
            out: p
                .flag("--out")?
                .ok_or_else(|| SeekError::InvalidArgument("--out is required".into()))?,
            docs: p.number("--docs", 1_000_000)? as u32,
            seed: p.number("--seed", 42)? as u64,
        }),
        "--help" | "help" | "-h" => Err(SeekError::InvalidArgument(usage())),
        "--version" | "-V" => Err(SeekError::InvalidArgument("seekdb 1.0.0".into())),
        other => Err(SeekError::InvalidArgument(format!(
            "unknown subcommand {other:?}\n\n{}",
            usage()
        ))),
    }
}

/// Builds the default schema used by the CLI when `--text`/`--numeric` are not
/// given: title (boost 2), body (default field), year numeric.
pub fn settings_from_flags(
    text: &[String],
    numeric: &[String],
    default_field: Option<String>,
    stop_words: bool,
    stem: bool,
) -> Result<IndexSettings> {
    let text_fields: Vec<(String, f32)> = if text.is_empty() {
        vec![("title".to_string(), 2.0), ("body".to_string(), 1.0)]
    } else {
        let mut fields = Vec::new();
        for t in text {
            match t.split_once(':') {
                Some((name, boost)) => {
                    let boost = boost
                        .parse::<f32>()
                        .map_err(|_| SeekError::InvalidArgument(format!("bad boost in {t:?}")))?;
                    fields.push((name.to_string(), boost));
                }
                None => fields.push((t.to_string(), 1.0)),
            }
        }
        fields
    };
    let numeric_fields = if numeric.is_empty() && text.is_empty() {
        vec!["year".to_string()]
    } else {
        numeric.to_vec()
    };
    let default_field = default_field.or_else(|| {
        text_fields
            .get(1)
            .or_else(|| text_fields.first())
            .map(|f| f.0.clone())
    });
    let schema = Schema::new(text_fields, numeric_fields, default_field)?;
    IndexSettings::new(schema, stop_words, stem, Default::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_subcommands_and_flags() {
        let cmd = parse(&s(&[
            "index",
            "--dir",
            "d",
            "--corpus",
            "c.jsonl",
            "--text",
            "title:3,body",
            "--numeric",
            "year",
            "--ram-docs",
            "1000",
            "--no-stem",
        ]))
        .unwrap();
        match cmd {
            Command::Index {
                dir,
                text,
                ram_docs,
                stem,
                ..
            } => {
                assert_eq!(dir, "d");
                assert_eq!(text, ["title:3", "body"]);
                assert_eq!(ram_docs, 1000);
                assert!(!stem);
            }
            other => panic!("{other:?}"),
        }
        let settings =
            settings_from_flags(&s(&["title:3", "body"]), &s(&["year"]), None, true, true).unwrap();
        assert_eq!(settings.schema.text_fields[0].boost, 3.0);
        assert_eq!(settings.schema.default_field(), "body");
        assert_eq!(
            parse(&s(&["search", "--dir", "d", "--query", "fox"])).unwrap(),
            Command::Search {
                dir: "d".into(),
                query: "fox".into(),
                k: 10,
                json: false,
                highlight: false,
                track_total: false
            }
        );
        assert!(parse(&s(&["bogus"])).is_err());
        assert!(parse(&s(&["index", "--dir"])).is_err());
        assert!(parse(&s(&[])).is_err());
    }
}
