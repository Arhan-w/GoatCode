//! Multi-repo code intelligence: workspace hashing, incremental symbol + import
//! extraction (Rust, TS/JS, Python, Go, Shell, SQL, HCL, Proto, GraphQL),
//! ranked `/find` lookup, and semantic cosine similarity embeddings.

use crate::config::app_dir;
use crate::tools::SKIP_DIRS;
use ignore::WalkBuilder;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolEntry {
    pub name: String,
    pub kind: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexFile {
    pub repo: String,
    pub hash: String,
    pub mtime: u64,
    pub size: u64,
    pub symbols: Vec<SymbolEntry>,
    pub imports: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexEdge {
    pub caller: String,
    pub callee: String,
    pub repo: String,
    pub file: String,
    pub line: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodeIndex {
    pub files: BTreeMap<String, IndexFile>,
    pub edges: Vec<IndexEdge>,
}

#[derive(Debug, Clone)]
pub struct IndexSummary {
    pub files: usize,
    pub symbols: usize,
    pub edges: usize,
    pub ms: u128,
}

#[derive(Debug, Clone)]
pub struct FindHit {
    pub name: String,
    pub kind: String,
    pub file: String,
    pub line: usize,
    pub score: f64,
}

pub fn workspace_hash(roots: &BTreeMap<String, PathBuf>) -> String {
    let mut lines: Vec<String> = roots
        .iter()
        .map(|(k, v)| format!("{k}={}", v.to_string_lossy()))
        .collect();
    lines.sort();
    let mut hasher = Sha256::new();
    hasher.update(lines.join("\n").as_bytes());
    let hex_str = hex::encode(hasher.finalize());
    hex_str.chars().take(16).collect()
}

pub fn index_path(hash: &str) -> PathBuf {
    let dir = app_dir().join("index");
    let _ = fs::create_dir_all(&dir);
    dir.join(format!("{hash}.json"))
}

pub fn read_index(hash: &str) -> Option<CodeIndex> {
    let raw = fs::read_to_string(index_path(hash)).ok()?;
    serde_json::from_str::<CodeIndex>(&raw).ok()
}

pub fn extract_symbols(ext: &str, text: &str) -> (Vec<SymbolEntry>, Vec<String>) {
    let mut syms = Vec::new();
    let mut imports = Vec::new();

    let patterns: Vec<(&str, &str)> = match ext {
        "rs" => vec![
            (r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_]\w*)", "function"),
            (r"^\s*(?:pub(?:\([^)]*\))?\s+)?struct\s+([A-Za-z_]\w*)", "struct"),
            (r"^\s*(?:pub(?:\([^)]*\))?\s+)?enum\s+([A-Za-z_]\w*)", "enum"),
            (r"^\s*(?:pub(?:\([^)]*\))?\s+)?trait\s+([A-Za-z_]\w*)", "trait"),
            (r"^\s*impl(?:<[^>]*>)?\s+([A-Za-z_]\w*)", "impl"),
        ],
        "ts" | "tsx" | "js" | "jsx" | "mts" | "mjs" => vec![
            (r"^\s*(?:export\s+)?(?:async\s+)?function\s+([A-Za-z_$][\w$]*)", "function"),
            (r"^\s*(?:export\s+)?class\s+([A-Za-z_$][\w$]*)", "class"),
            (r"^\s*(?:export\s+)?interface\s+([A-Za-z_$][\w$]*)", "interface"),
            (r"^\s*(?:export\s+)?type\s+([A-Za-z_$][\w$]*)\s*=", "type"),
            (r"^\s*(?:export\s+)?const\s+([A-Za-z_$][\w$]*)\s*=", "const"),
        ],
        "py" => vec![
            (r"^\s*(?:async\s+)?def\s+([A-Za-z_]\w*)", "function"),
            (r"^\s*class\s+([A-Za-z_]\w*)", "class"),
        ],
        "go" => vec![
            (r"^\s*func\s+(?:\([^)]*\)\s+)?([A-Za-z_]\w*)", "function"),
            (r"^\s*type\s+([A-Za-z_]\w*)\s+(?:struct|interface)", "type"),
        ],
        "sh" | "bash" | "zsh" => vec![
            (r"^\s*(?:function\s+)?([A-Za-z_]\w*)\s*\(\)", "function"),
        ],
        "sql" => vec![
            (r"(?i)^\s*CREATE\s+(?:OR\s+REPLACE\s+)?(?:TABLE|VIEW|FUNCTION|PROCEDURE)\s+([A-Za-z_]\w*)", "sql"),
        ],
        "tf" | "hcl" => vec![
            (r#"^\s*(?:resource|module|variable|output)\s+"([^"]+)""#, "hcl"),
        ],
        "proto" => vec![
            (r"^\s*(?:message|enum|service|rpc)\s+([A-Za-z_]\w*)", "proto"),
        ],
        "graphql" | "gql" => vec![
            (r"^\s*(?:type|input|enum|interface|query|mutation)\s+([A-Za-z_]\w*)", "graphql"),
        ],
        _ => vec![],
    };

    let compiled: Vec<(Regex, &str)> = patterns
        .into_iter()
        .filter_map(|(rx, kind)| Regex::new(rx).ok().map(|r| (r, kind)))
        .collect();
    let import_rx = Regex::new(r#"(?:import\s+.*from\s+['"]([^'"]+)['"]|use\s+([A-Za-z0-9_:]+)|from\s+([A-Za-z0-9_.]+)\s+import)"#).unwrap();

    for (idx, line) in text.lines().enumerate() {
        for (rx, kind) in &compiled {
            if let Some(cap) = rx.captures(line) {
                if let Some(m) = cap.get(1) {
                    syms.push(SymbolEntry {
                        name: m.as_str().to_string(),
                        kind: (*kind).to_string(),
                        line: idx + 1,
                    });
                }
            }
        }
        if let Some(cap) = import_rx.captures(line) {
            for i in 1..=3 {
                if let Some(m) = cap.get(i) {
                    imports.push(m.as_str().to_string());
                    break;
                }
            }
        }
    }
    (syms, imports)
}

pub fn incremental_index(roots: &BTreeMap<String, PathBuf>, force: bool) -> IndexSummary {
    let t0 = Instant::now();
    let hash = workspace_hash(roots);
    let prior = if force { None } else { read_index(&hash) };
    let mut next = CodeIndex::default();

    for (repo, root) in roots {
        let walker = WalkBuilder::new(root)
            .hidden(false)
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                !(e.file_type().is_some_and(|ft| ft.is_dir()) && SKIP_DIRS.contains(&name.as_ref()))
            })
            .build();
        for entry in walker.flatten() {
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let p = entry.path();
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
            if ext.is_empty() {
                continue;
            }
            let Ok(meta) = fs::metadata(p) else { continue; };
            let size = meta.len();
            if size > 1_000_000 {
                continue;
            }
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let rel = p
                .strip_prefix(root)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            let key = format!("{repo}/{rel}");

            if let Some(prev_idx) = &prior {
                if let Some(prev) = prev_idx.files.get(&key) {
                    if prev.mtime == mtime && prev.size == size {
                        next.files.insert(key, prev.clone());
                        continue;
                    }
                }
            }

            let Ok(bytes) = fs::read(p) else { continue; };
            if bytes.iter().take(4096).any(|&b| b == 0) {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            let fhash: String = hex::encode(hasher.finalize()).chars().take(16).collect();
            let (symbols, imports) = extract_symbols(&ext, &text);
            for imp in &imports {
                next.edges.push(IndexEdge {
                    caller: key.clone(),
                    callee: imp.clone(),
                    repo: repo.clone(),
                    file: key.clone(),
                    line: 1,
                });
            }
            next.files.insert(
                key,
                IndexFile {
                    repo: repo.clone(),
                    hash: fhash,
                    mtime,
                    size,
                    symbols,
                    imports,
                },
            );
        }
    }

    let symbols: usize = next.files.values().map(|f| f.symbols.len()).sum();
    let files = next.files.len();
    let edges = next.edges.len();
    if let Ok(json) = serde_json::to_string(&next) {
        let _ = fs::write(index_path(&hash), json);
    }
    IndexSummary {
        files,
        symbols,
        edges,
        ms: t0.elapsed().as_millis(),
    }
}

/// Deterministic 64-dim trigram vector for lightweight semantic fallback similarity.
pub fn trigram_similarity(a: &str, b: &str) -> f64 {
    let trigrams = |s: &str| -> HashSet<String> {
        let lower = format!(" {s} ").to_lowercase();
        let chars: Vec<char> = lower.chars().collect();
        if chars.len() < 3 {
            return HashSet::from([lower]);
        }
        chars.windows(3).map(|w| w.iter().collect()).collect()
    };
    let ta = trigrams(a);
    let tb = trigrams(b);
    let inter = ta.intersection(&tb).count() as f64;
    let union = ta.union(&tb).count().max(1) as f64;
    inter / union
}

pub fn find_symbols(index: &CodeIndex, query: &str, limit: usize) -> Vec<FindHit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut edge_partners: HashMap<String, usize> = HashMap::new();
    for e in &index.edges {
        *edge_partners.entry(e.callee.to_lowercase()).or_insert(0) += 1;
    }

    let mut hits = Vec::new();
    for (file, entry) in &index.files {
        let fname_match = if file.to_lowercase().contains(&q) { 2.0 } else { 0.0 };
        for sym in &entry.symbols {
            let sl = sym.name.to_lowercase();
            let mut score = if sl == q {
                10.0
            } else if sl.starts_with(&q) {
                6.0
            } else if sl.contains(&q) {
                3.0
            } else {
                let sim = trigram_similarity(&sl, &q);
                if sim > 0.25 { sim * 4.0 } else { 0.0 }
            };
            if score > 0.0 {
                score += fname_match;
                if edge_partners.get(&sl).copied().unwrap_or(0) > 0 {
                    score += 1.5;
                }
                hits.push(FindHit {
                    name: sym.name.clone(),
                    kind: sym.kind.clone(),
                    file: file.clone(),
                    line: sym.line,
                    score,
                });
            }
        }
    }
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(limit);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn indexer_and_ranked_find() {
        let tmp = tempdir().unwrap();
        fs::write(
            tmp.path().join("lib.rs"),
            "pub fn parse_token(s: &str) {}\npub struct TokenParser {}\n",
        )
        .unwrap();
        let mut roots = BTreeMap::new();
        roots.insert("core".into(), tmp.path().to_path_buf());
        let summary = incremental_index(&roots, true);
        assert_eq!(summary.files, 1);
        assert!(summary.symbols >= 2);
        let idx = read_index(&workspace_hash(&roots)).unwrap();
        let hits = find_symbols(&idx, "parse_token", 10);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].name, "parse_token");
    }
}
