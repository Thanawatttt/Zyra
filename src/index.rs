use crate::{wire::Cancel, workspace::Workspace};
use anyhow::Result;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
    sync::OnceLock,
    time::UNIX_EPOCH,
};

#[derive(Clone, Debug)]
struct Entry {
    size: u64,
    mtime: u64,
    hash: String,
    imports: Vec<String>,
    tokens: HashSet<String>,
}

#[derive(Default)]
pub struct Index {
    entries: BTreeMap<String, Entry>,
    inbound: HashMap<String, usize>,
}

impl Index {
    pub fn refresh(&mut self, workspace: &Workspace, cancel: &Cancel) -> Result<(usize, usize)> {
        let mut seen = HashSet::new();
        let mut updated = 0usize;
        let mut reused = 0usize;
        for entry in workspace.walk(None)? {
            cancel.check()?;
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_some_and(|k| k.is_file()) {
                continue;
            }
            let Some(rel) = workspace.relative(entry.path()) else {
                continue;
            };
            if seen.len() >= 100_000 {
                break;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            let size = meta.len();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            seen.insert(rel.clone());
            if let Some(existing) = self.entries.get(&rel)
                && existing.size == size
                && existing.mtime == mtime
            {
                reused += 1;
                continue;
            }
            let Ok(bytes) = workspace.read(&rel) else {
                continue;
            };
            let hash = crate::editing::revision(&bytes);
            if let Some(existing) = self.entries.get_mut(&rel)
                && existing.hash == hash
            {
                existing.size = size;
                existing.mtime = mtime;
                reused += 1;
                continue;
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            if text.contains('\0') {
                continue;
            }
            let imports = extract_imports(&rel, text);
            let tokens = tokenize(&rel, text);
            self.entries.insert(
                rel,
                Entry {
                    size,
                    mtime,
                    hash,
                    imports,
                    tokens,
                },
            );
            updated += 1;
        }
        self.entries.retain(|path, _| seen.contains(path));
        self.recompute_inbound();
        Ok((updated, reused))
    }

    fn recompute_inbound(&mut self) {
        self.inbound.clear();
        let stems: HashMap<String, Vec<String>> = {
            let mut map: HashMap<String, Vec<String>> = HashMap::new();
            for path in self.entries.keys() {
                let p = Path::new(path);
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    map.entry(stem.to_ascii_lowercase())
                        .or_default()
                        .push(path.clone());
                }
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    map.entry(name.to_ascii_lowercase())
                        .or_default()
                        .push(path.clone());
                }
            }
            map
        };
        for (source, entry) in &self.entries {
            let mut targets = HashSet::new();
            for import in &entry.imports {
                let key = import
                    .rsplit(['/', ':', '.'])
                    .find(|s| !s.is_empty())
                    .unwrap_or(import)
                    .to_ascii_lowercase();
                if let Some(candidates) = stems.get(&key) {
                    for candidate in candidates {
                        if candidate != source {
                            targets.insert(candidate);
                        }
                    }
                }
            }
            for target in targets {
                *self.inbound.entry(target.clone()).or_default() += 1;
            }
        }
    }

    pub fn rank(&self, query: &str, limit: usize) -> Value {
        let terms: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|t| t.len() > 1)
            .map(str::to_ascii_lowercase)
            .collect();
        let mut ranked: Vec<(usize, usize, &str)> = self
            .entries
            .iter()
            .map(|(path, entry)| {
                let lower = path.to_ascii_lowercase();
                let path_hits = terms.iter().filter(|t| lower.contains(t.as_str())).count();
                let token_hits = terms
                    .iter()
                    .filter(|t| entry.tokens.contains(t.as_str()))
                    .count();
                let deps = self.inbound.get(path).copied().unwrap_or(0);
                let score = path_hits * 5 + token_hits * 2 + deps.min(20);
                (score, deps, path.as_str())
            })
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(b.2)));
        let items: Vec<Value> = ranked
            .into_iter()
            .take(limit)
            .map(|(score, deps, path)| json!({"path": path, "score": score, "inbound": deps}))
            .collect();
        json!({"indexed_files": self.entries.len(), "results": items})
    }

    pub fn dependencies(&self, path: &str) -> Value {
        let imports = self
            .entries
            .get(path)
            .map(|e| e.imports.clone())
            .unwrap_or_default();
        let inbound = self.inbound.get(path).copied().unwrap_or(0);
        json!({"path": path, "imports": imports, "inbound_count": inbound})
    }
}

fn tokenize(path: &str, text: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    for piece in path
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .chain(
            text.split(|c: char| !c.is_alphanumeric() && c != '_')
                .take(4096),
        )
    {
        if piece.len() >= 2 && piece.len() <= 64 {
            set.insert(piece.to_ascii_lowercase());
            if set.len() >= 1024 {
                break;
            }
        }
    }
    set
}

fn extract_imports(path: &str, text: &str) -> Vec<String> {
    static RUST_RE: OnceLock<Regex> = OnceLock::new();
    static PY_RE: OnceLock<Regex> = OnceLock::new();
    static JS_RE: OnceLock<Regex> = OnceLock::new();
    static C_RE: OnceLock<Regex> = OnceLock::new();
    static ZIG_RE: OnceLock<Regex> = OnceLock::new();
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut out = Vec::new();
    let re = match ext.as_str() {
        "rs" => RUST_RE.get_or_init(|| {
            Regex::new(r"(?m)^\s*(?:pub\s+)?(?:mod|use)\s+([A-Za-z0-9_:]+)").unwrap()
        }),
        "py" => PY_RE
            .get_or_init(|| Regex::new(r"(?m)^\s*(?:from|import)\s+([A-Za-z0-9_\.]+)").unwrap()),
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" => JS_RE
            .get_or_init(|| Regex::new(r#"(?m)(?:from|require\()\s*['"]([^'"]+)['"]"#).unwrap()),
        "c" | "h" | "hpp" | "cc" | "cpp" | "cxx" => {
            C_RE.get_or_init(|| Regex::new(r#"(?m)^\s*#include\s+[<"]([^>"]+)[>"]"#).unwrap())
        }
        "zig" => ZIG_RE.get_or_init(|| Regex::new(r#"@import\("([^"]+)"\)"#).unwrap()),
        _ => return out,
    };
    for cap in re.captures_iter(text).take(128) {
        if let Some(m) = cap.get(1) {
            out.push(m.as_str().to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_index_reuses_unchanged_and_ranks_dependencies() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("core.rs"), "pub fn compute() {}\n").unwrap();
        fs::write(
            dir.path().join("a.rs"),
            "use crate::core;\npub fn run_a() {}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("b.rs"),
            "use crate::core;\npub fn run_b() {}\n",
        )
        .unwrap();
        let ws = Workspace::open(dir.path(), vec![]).unwrap();
        let cancel = Cancel::default();
        let mut index = Index::default();
        let (updated, reused) = index.refresh(&ws, &cancel).unwrap();
        assert_eq!((updated, reused), (3, 0));
        let (updated, reused) = index.refresh(&ws, &cancel).unwrap();
        assert_eq!((updated, reused), (0, 3));
        let ranked = index.rank("compute", 10);
        assert_eq!(ranked["results"][0]["path"], "core.rs");
        assert_eq!(ranked["results"][0]["inbound"], 2);
        let deps = index.dependencies("a.rs");
        assert_eq!(deps["imports"][0], "crate::core");
    }
}
