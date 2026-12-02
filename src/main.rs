// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

use seekdb::bench::{self, BenchOptions};
use seekdb::cli::{self, Command};
use seekdb::error::Result;
use seekdb::highlight::Highlighter;
use seekdb::http::HttpServer;
use seekdb::index::Index;
use seekdb::parse_query;
use seekdb::searcher::SearchOptions;
use std::io::Write;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("seekdb: {e}");
        std::process::exit(2);
    }
}

fn run(args: &[String]) -> Result<()> {
    match cli::parse(args)? {
        Command::Index {
            dir,
            corpus,
            text,
            numeric,
            default_field,
            ram_docs,
            no_merge,
            stop_words,
            stem,
            batch,
            limit,
        } => {
            let settings =
                cli::settings_from_flags(&text, &numeric, default_field, stop_words, stem)?;
            let mut index = Index::open(&dir, settings)?;
            index.set_max_buffer_docs(ram_docs);
            index.set_auto_merge(!no_merge);
            let started = Instant::now();
            let mut total = 0u64;
            let docs = seekdb::corpus::read_corpus(std::path::Path::new(&corpus), limit)?;
            for chunk in docs.chunks(batch.max(1)) {
                let parsed = index.parse_documents(chunk)?;
                total += index.add_documents(&parsed)?;
                if total % 100_000 < chunk.len() as u64 {
                    print_indexed(total, started);
                }
            }
            let report = index.commit()?;
            let elapsed = started.elapsed().as_secs_f64();
            let stats = index.stats()?;
            println!(
                "indexed {total} documents in {elapsed:.2}s ({:.0} docs/s), commit {}, {} segments, {:.1} MiB on disk, {} merges",
                total as f64 / elapsed,
                report.commit,
                stats.segments,
                stats.bytes_on_disk as f64 / 1048576.0,
                report.merges
            );
            Ok(())
        }
        Command::Search {
            dir,
            query,
            k,
            json,
            highlight,
            track_total,
        } => {
            let snapshot = Index::open_reader(&dir)?;
            let node = parse_query(&query)?;
            let opts = SearchOptions {
                k,
                track_total,
                highlight,
                highlighter: Highlighter::default(),
            };
            let result = snapshot.searcher().search(&node, &opts)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "query": query,
                        "total": result.total,
                        "total_is_exact": result.total_is_exact,
                        "took_ms": result.took_ms,
                        "hits": result.hits.iter().map(|h| serde_json::json!({"score": h.score, "doc": h.doc})).collect::<Vec<_>>(),
                    }))
                    .map_err(|e| seekdb::SeekError::InvalidArgument(e.to_string()))?
                );
            } else {
                println!(
                    "{} hits{} in {:.2} ms ({} segments, matched terms: {})",
                    result.total,
                    if result.total_is_exact { "" } else { "+" },
                    result.took_ms,
                    result.segments_searched,
                    result.matched_terms.join(" ")
                );
                for (rank, hit) in result.hits.iter().enumerate() {
                    let title = hit.doc.get("title").and_then(|t| t.as_str()).unwrap_or("");
                    println!(
                        "{:>2}. {:>7.3} id={} {}",
                        rank + 1,
                        hit.score,
                        hit.doc["id"],
                        title
                    );
                    if highlight {
                        if let Some(h) = hit.doc.get("_highlight") {
                            for (field, snippet) in
                                h.as_object().map(|o| o.iter()).into_iter().flatten()
                            {
                                println!("     {field}: {snippet}");
                            }
                        }
                    }
                }
            }
            Ok(())
        }
        Command::Serve {
            dir,
            host,
            port,
            text,
            numeric,
            default_field,
        } => {
            let settings = cli::settings_from_flags(&text, &numeric, default_field, true, true)?;
            let index = Index::open(&dir, settings)?;
            let server = HttpServer::new(index);
            println!("seekdb serving on http://{host}:{port} (GET /health, GET /stats, POST /index, POST /search)");
            let _ = std::io::stdout().flush();
            server.serve(&host, port, |_| {})?;
            Ok(())
        }
        Command::Bench {
            dir,
            k,
            iterations,
            warmup,
            json,
            queries,
        } => {
            let snapshot = Index::open_reader(&dir)?;
            let queries = match queries {
                Some(path) => {
                    let text = std::fs::read_to_string(&path)
                        .map_err(|e| seekdb::SeekError::io(path.clone(), e))?;
                    text.lines()
                        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
                        .map(|l| ("custom".to_string(), l.trim().to_string()))
                        .collect()
                }
                None => bench::default_queries(),
            };
            let results = bench::run(
                &snapshot,
                &BenchOptions {
                    k,
                    iterations,
                    warmup,
                    queries,
                },
            )?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&results.to_json())
                        .map_err(|e| seekdb::SeekError::InvalidArgument(e.to_string()))?
                );
            } else {
                print!("{}", results.to_table());
            }
            Ok(())
        }
        Command::Merge { dir } => {
            let mut index = Index::open(&dir, seekdb::schema::IndexSettings::default())?;
            let report = index.merge_all()?;
            println!(
                "merged into {} segments at commit {}",
                report.segments, report.commit
            );
            Ok(())
        }
        Command::Generate { out, docs, seed } => {
            let bytes = seekdb::corpus::write_corpus(std::path::Path::new(&out), docs, seed)?;
            println!(
                "wrote {docs} documents ({:.1} MiB) to {out}",
                bytes as f64 / 1048576.0
            );
            Ok(())
        }
    }
}

fn print_indexed(total: u64, started: Instant) {
    let elapsed = started.elapsed().as_secs_f64();
    eprintln!(
        "  indexed {total} documents ({:.0} docs/s)",
        total as f64 / elapsed.max(0.001)
    );
}
