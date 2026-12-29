use crate::config::PasteConfig;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use unicode_segmentation::UnicodeSegmentation;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn content_fingerprint(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

pub fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    text.lines().count().max(1)
}

pub fn estimate_tokens(byte_size: usize) -> usize {
    byte_size.div_ceil(3)
}

pub fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn format_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Strip terminal escape sequences and unsafe control chars for display only.
pub fn strip_terminal_escapes(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut out = String::with_capacity(text.len());
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.next() {
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(next) = chars.next() {
                        if next == '\x07' || (next == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if ch == '\r' {
            // Skip CR in display; raw storage preserves CRLF verbatim.
        } else if ch == '\t' {
            out.push_str("    ");
        } else if ch == '\n' || !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

pub fn detect_language(text: &str) -> Option<String> {
    let sample = crate::workspace::preview(text, 4096);
    let trimmed = sample.trim_start();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<serde_json::Value>(text).is_ok()
    {
        return Some("json".into());
    }
    let has = |needle: &str| sample.contains(needle);
    if has("fn main(")
        || (has("fn ") && (has("->") || has("() {")))
        || has("pub fn ")
        || has("impl ")
        || has("let mut ")
    {
        Some("rust".into())
    } else if has("def ") && has(":") || has("import ") && has("from ") {
        Some("python".into())
    } else if has("function ") || has("const ") && has("=>") || has("export default ") {
        if has(": string") || has(": number") || has("interface ") {
            Some("typescript".into())
        } else {
            Some("javascript".into())
        }
    } else if has("package main") || has("func ") && has(" := ") {
        Some("go".into())
    } else if has("#include <") || has("#include \"") {
        Some(if has("std::") || has("class ") {
            "cpp".into()
        } else {
            "c".into()
        })
    } else if has("@import(\"") && has("pub fn ") {
        Some("zig".into())
    } else if has("public class ") || has("System.out.println") {
        Some("java".into())
    } else if trimmed.starts_with("#!/bin/") || trimmed.starts_with("#!/usr/bin/env") {
        Some("shell".into())
    } else if has("SELECT ") && has("FROM ") {
        Some("sql".into())
    } else if has("error[E") && has("--> ") {
        Some("compiler-error".into())
    } else {
        None
    }
}

#[derive(Clone, Debug)]
pub enum ContentSource {
    Memory(Arc<str>),
    Disk { path: PathBuf, byte_size: usize },
}

impl ContentSource {
    pub fn from_text(text: String, threshold_bytes: usize, spill_dir: Option<&Path>) -> Self {
        let len = text.len();
        if len >= threshold_bytes
            && let Some(dir) = spill_dir
            && fs::create_dir_all(dir).is_ok()
        {
            let name = format!("zyra-paste-{}.txt", crate::store::id());
            let path = dir.join(name);
            if let Ok(mut file) = fs::File::create(&path)
                && file.write_all(text.as_bytes()).is_ok()
                && file.flush().is_ok()
            {
                return Self::Disk {
                    path,
                    byte_size: len,
                };
            }
        }
        Self::Memory(Arc::from(text))
    }

    pub fn byte_size(&self) -> usize {
        match self {
            Self::Memory(s) => s.len(),
            Self::Disk { byte_size, .. } => *byte_size,
        }
    }

    pub fn read_full(&self) -> Result<String> {
        match self {
            Self::Memory(s) => Ok(s.to_string()),
            Self::Disk { path, .. } => fs::read_to_string(path).context("read spilled paste file"),
        }
    }

    pub fn read_line_range(&self, start_line: usize, count: usize) -> Result<Vec<String>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        match self {
            Self::Memory(s) => Ok(s
                .split('\n')
                .skip(start_line)
                .take(count)
                .map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned())
                .collect()),
            Self::Disk { path, .. } => {
                let file = fs::File::open(path).context("open spilled paste file")?;
                let reader = BufReader::new(file);
                let mut lines = Vec::with_capacity(count);
                for (idx, line) in reader.split(b'\n').enumerate() {
                    if idx < start_line {
                        continue;
                    }
                    if lines.len() >= count {
                        break;
                    }
                    let mut bytes = line?;
                    if bytes.last() == Some(&b'\r') {
                        bytes.pop();
                    }
                    lines.push(String::from_utf8_lossy(&bytes).into_owned());
                }
                Ok(lines)
            }
        }
    }

    pub fn is_disk(&self) -> bool {
        matches!(self, Self::Disk { .. })
    }

    pub fn disk_path(&self) -> Option<&Path> {
        match self {
            Self::Disk { path, .. } => Some(path),
            Self::Memory(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PasteSegment {
    pub id: u64,
    pub uid: String,
    pub source: ContentSource,
    pub line_count: usize,
    pub char_count: usize,
    pub byte_size: usize,
    pub estimated_tokens: usize,
    pub created_at: i64,
    pub language: Option<String>,
    pub fingerprint: String,
    pub collapsed: bool,
}

impl PasteSegment {
    pub fn new(id: u64, raw: String, cfg: &PasteConfig, spill_dir: Option<&Path>) -> Self {
        let byte_size = raw.len();
        let line_count = count_lines(&raw);
        let char_count = raw.chars().count();
        let estimated_tokens = estimate_tokens(byte_size);
        let fingerprint = content_fingerprint(&raw);
        let language = detect_language(&raw);
        let threshold = cfg.disk_spill_threshold_mb.saturating_mul(1024 * 1024) as usize;
        let source = ContentSource::from_text(raw, threshold.max(1024), spill_dir);
        Self {
            id,
            uid: crate::store::id(),
            source,
            line_count,
            char_count,
            byte_size,
            estimated_tokens,
            created_at: now_secs(),
            language,
            fingerprint,
            collapsed: cfg.auto_collapse,
        }
    }

    pub fn update_content(&mut self, raw: String, cfg: &PasteConfig, spill_dir: Option<&Path>) {
        self.byte_size = raw.len();
        self.line_count = count_lines(&raw);
        self.char_count = raw.chars().count();
        self.estimated_tokens = estimate_tokens(self.byte_size);
        self.fingerprint = content_fingerprint(&raw);
        self.language = detect_language(&raw);
        let threshold = cfg.disk_spill_threshold_mb.saturating_mul(1024 * 1024) as usize;
        self.source = ContentSource::from_text(raw, threshold.max(1024), spill_dir);
    }

    pub fn placeholder(&self, cfg: &PasteConfig, compact: bool) -> String {
        if compact {
            return format!("[#{} +{}L]", self.id, format_count(self.line_count));
        }
        if cfg.show_size || cfg.show_tokens {
            let mut parts = vec![format!("Paste #{}", self.id)];
            if cfg.show_line_count {
                parts.push(format!("{} lines", format_count(self.line_count)));
            }
            if cfg.show_size {
                parts.push(format_size(self.byte_size));
            }
            if cfg.show_tokens {
                parts.push(format!("~{} tok", format_count(self.estimated_tokens)));
            }
            return format!("[{}]", parts.join(" · "));
        }
        if cfg.show_line_count {
            format!(
                "[Pasted text #{} +{} lines]",
                self.id,
                format_count(self.line_count)
            )
        } else {
            format!("[Pasted text #{}]", self.id)
        }
    }

    pub fn metadata_json(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "uid": self.uid,
            "line_count": self.line_count,
            "char_count": self.char_count,
            "byte_size": self.byte_size,
            "estimated_tokens": self.estimated_tokens,
            "created_at": self.created_at,
            "language": self.language,
            "fingerprint": self.fingerprint,
            "disk_backed": self.source.is_disk(),
        })
    }

    pub fn write_local_ref(&self, dir: &Path) -> Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let ext = match self.language.as_deref() {
            Some("rust") => "rs",
            Some("python") => "py",
            Some("typescript") => "ts",
            Some("javascript") => "js",
            Some("go") => "go",
            Some("cpp") => "cpp",
            Some("c") => "c",
            Some("zig") => "zig",
            Some("java") => "java",
            Some("json") => "json",
            Some("shell") => "sh",
            _ => "txt",
        };
        let path = dir.join(format!("paste-{}-{}.{ext}", self.id, &self.uid[..8]));
        let content = self.source.read_full()?;
        fs::write(&path, content.as_bytes())?;
        Ok(path)
    }
}

#[derive(Clone, Debug)]
pub enum Segment {
    Text(String),
    Paste(PasteSegment),
    FileRef { path: String, label: Option<String> },
    ImageRef { path: String, label: Option<String> },
}

impl Segment {
    pub fn display_label(&self, cfg: &PasteConfig, compact: bool) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Paste(p) => p.placeholder(cfg, compact),
            Self::FileRef { path, label } => {
                format!("[File: {}]", label.as_deref().unwrap_or(path))
            }
            Self::ImageRef { path, label } => {
                format!("[Image: {}]", label.as_deref().unwrap_or(path))
            }
        }
    }
}

/// Cursor position in a `SegmentedBuffer`.
/// - When pointing at `Segment::Text(s)`, `off` is a valid UTF-8 grapheme boundary in `0..=s.len()`.
/// - When pointing at `Paste`/`FileRef`/`ImageRef`, `off` is always `0` (focused on the atom).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub seg: usize,
    pub off: usize,
}

#[derive(Clone, Debug, Default)]
struct Snapshot {
    segments: Vec<Segment>,
    cursor: Cursor,
    next_id: u64,
}

#[derive(Clone, Debug)]
pub struct SegmentedBuffer {
    pub segments: Vec<Segment>,
    pub cursor: Cursor,
    pub next_id: u64,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

impl Default for SegmentedBuffer {
    fn default() -> Self {
        Self {
            segments: vec![Segment::Text(String::new())],
            cursor: Cursor { seg: 0, off: 0 },
            next_id: 1,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }
}

impl SegmentedBuffer {
    pub fn is_empty(&self) -> bool {
        self.segments.iter().all(|s| match s {
            Segment::Text(t) => t.is_empty(),
            _ => false,
        })
    }

    pub fn clear(&mut self) {
        self.save();
        self.segments = vec![Segment::Text(String::new())];
        self.cursor = Cursor { seg: 0, off: 0 };
    }

    pub fn set_plain_text(&mut self, text: String) {
        let len = text.len();
        self.segments = vec![Segment::Text(text)];
        self.cursor = Cursor { seg: 0, off: len };
    }

    pub fn save(&mut self) {
        self.redo.clear();
        if self.undo.len() >= 48 {
            self.undo.remove(0);
        }
        self.undo.push(Snapshot {
            segments: self.segments.clone(),
            cursor: self.cursor,
            next_id: self.next_id,
        });
    }

    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(Snapshot {
                segments: std::mem::replace(&mut self.segments, prev.segments),
                cursor: std::mem::replace(&mut self.cursor, prev.cursor),
                next_id: std::mem::replace(&mut self.next_id, prev.next_id),
            });
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo.pop() {
            self.undo.push(Snapshot {
                segments: std::mem::replace(&mut self.segments, next.segments),
                cursor: std::mem::replace(&mut self.cursor, next.cursor),
                next_id: std::mem::replace(&mut self.next_id, next.next_id),
            });
            true
        } else {
            false
        }
    }

    fn normalize(&mut self) {
        if self.segments.is_empty() {
            self.segments.push(Segment::Text(String::new()));
            self.cursor = Cursor { seg: 0, off: 0 };
            return;
        }
        let mut i = 0;
        while i + 1 < self.segments.len() {
            let both_text = matches!(
                (&self.segments[i], &self.segments[i + 1]),
                (Segment::Text(_), Segment::Text(_))
            );
            if both_text {
                let right = match self.segments.remove(i + 1) {
                    Segment::Text(s) => s,
                    _ => unreachable!(),
                };
                let left_len = match &mut self.segments[i] {
                    Segment::Text(s) => {
                        let l = s.len();
                        s.push_str(&right);
                        l
                    }
                    _ => unreachable!(),
                };
                if self.cursor.seg == i + 1 {
                    self.cursor.seg = i;
                    self.cursor.off += left_len;
                } else if self.cursor.seg > i + 1 {
                    self.cursor.seg -= 1;
                }
            } else {
                i += 1;
            }
        }
        // Drop empty Text segments only when adjacent to non-text so cursor still has slots
        if self.cursor.seg >= self.segments.len() {
            self.cursor.seg = self.segments.len() - 1;
            self.cursor.off = match &self.segments[self.cursor.seg] {
                Segment::Text(s) => s.len(),
                _ => 0,
            };
        }
    }

    pub fn focused_paste(&self) -> Option<&PasteSegment> {
        match self.segments.get(self.cursor.seg) {
            Some(Segment::Paste(p)) => Some(p),
            _ => None,
        }
    }

    pub fn focused_paste_mut(&mut self) -> Option<&mut PasteSegment> {
        match self.segments.get_mut(self.cursor.seg) {
            Some(Segment::Paste(p)) => Some(p),
            _ => None,
        }
    }

    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.save();
        let insert_seg = self.cursor.seg;
        match self.segments.get_mut(insert_seg) {
            Some(Segment::Text(s)) => {
                let off = self.cursor.off.min(s.len());
                s.insert_str(off, text);
                self.cursor.off = off + text.len();
            }
            _ => {
                // Focused on an atom: insert text right after it without destroying it.
                let next = insert_seg + 1;
                match self.segments.get_mut(next) {
                    Some(Segment::Text(s)) => {
                        s.insert_str(0, text);
                        self.cursor = Cursor {
                            seg: next,
                            off: text.len(),
                        };
                    }
                    _ => {
                        self.segments.insert(next, Segment::Text(text.to_owned()));
                        self.cursor = Cursor {
                            seg: next,
                            off: text.len(),
                        };
                    }
                }
            }
        }
    }

    pub fn should_collapse(raw: &str, cfg: &PasteConfig) -> bool {
        if !cfg.enabled || !cfg.auto_collapse {
            return false;
        }
        count_lines(raw) >= cfg.min_lines || raw.chars().count() >= cfg.min_characters
    }

    /// Insert pasted text; returns `Some(paste_id)` when collapsed into a `PasteSegment`.
    pub fn insert_paste(
        &mut self,
        raw: String,
        cfg: &PasteConfig,
        spill_dir: Option<&Path>,
    ) -> Option<u64> {
        if raw.is_empty() {
            return None;
        }
        if !Self::should_collapse(&raw, cfg) {
            self.insert_text(&raw);
            return None;
        }
        self.save();
        let id = self.next_id;
        self.next_id += 1;
        let segment = PasteSegment::new(id, raw, cfg, spill_dir);
        self.insert_atom(Segment::Paste(segment));
        Some(id)
    }

    pub fn insert_atom(&mut self, atom: Segment) {
        let idx = self.cursor.seg;
        match self.segments.get_mut(idx) {
            Some(Segment::Text(s)) => {
                let off = self.cursor.off.min(s.len());
                let tail = s.split_off(off);
                let mut pos = idx + 1;
                if s.is_empty() {
                    self.segments[idx] = atom;
                    pos = idx;
                } else {
                    self.segments.insert(pos, atom);
                }
                self.segments.insert(pos + 1, Segment::Text(tail));
                self.cursor = Cursor {
                    seg: pos + 1,
                    off: 0,
                };
            }
            _ => {
                let pos = idx + 1;
                self.segments.insert(pos, atom);
                if !matches!(self.segments.get(pos + 1), Some(Segment::Text(_))) {
                    self.segments.insert(pos + 1, Segment::Text(String::new()));
                }
                self.cursor = Cursor {
                    seg: pos + 1,
                    off: 0,
                };
            }
        }
    }

    pub fn move_left(&mut self) {
        match self.segments.get(self.cursor.seg) {
            Some(Segment::Text(s)) if self.cursor.off > 0 => {
                self.cursor.off = s[..self.cursor.off]
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(i, _)| i);
            }
            _ if self.cursor.seg > 0 => {
                self.cursor.seg -= 1;
                self.cursor.off = match &self.segments[self.cursor.seg] {
                    Segment::Text(s) => s.len(),
                    _ => 0,
                };
            }
            _ => {}
        }
    }

    pub fn move_right(&mut self) {
        match self.segments.get(self.cursor.seg) {
            Some(Segment::Text(s)) if self.cursor.off < s.len() => {
                self.cursor.off = s
                    .grapheme_indices(true)
                    .find(|(i, _)| *i > self.cursor.off)
                    .map_or(s.len(), |(i, _)| i);
            }
            _ if self.cursor.seg + 1 < self.segments.len() => {
                self.cursor.seg += 1;
                self.cursor.off = 0;
            }
            _ => {}
        }
    }

    pub fn delete_back(&mut self) {
        match self.segments.get(self.cursor.seg) {
            Some(Segment::Text(s)) if self.cursor.off > 0 => {
                let target = s[..self.cursor.off]
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(i, _)| i);
                self.save();
                if let Some(Segment::Text(s)) = self.segments.get_mut(self.cursor.seg) {
                    s.replace_range(target..self.cursor.off, "");
                }
                self.cursor.off = target;
            }
            Some(Segment::Text(_)) if self.cursor.seg > 0 => {
                self.save();
                let prev = self.cursor.seg - 1;
                match &self.segments[prev] {
                    Segment::Text(s) if !s.is_empty() => {
                        let new_len = s.grapheme_indices(true).next_back().map_or(0, |(i, _)| i);
                        if let Some(Segment::Text(s)) = self.segments.get_mut(prev) {
                            s.truncate(new_len);
                        }
                        self.cursor = Cursor {
                            seg: prev,
                            off: new_len,
                        };
                    }
                    _ => {
                        self.segments.remove(prev);
                        self.cursor.seg = prev;
                        self.cursor.off = 0;
                    }
                }
                self.normalize();
            }
            Some(_) if !matches!(self.segments.get(self.cursor.seg), Some(Segment::Text(_))) => {
                self.save();
                let idx = self.cursor.seg;
                self.segments.remove(idx);
                if idx > 0 {
                    self.cursor.seg = idx - 1;
                    self.cursor.off = match &self.segments[self.cursor.seg] {
                        Segment::Text(s) => s.len(),
                        _ => 0,
                    };
                } else {
                    self.cursor = Cursor { seg: 0, off: 0 };
                }
                self.normalize();
            }
            _ => {}
        }
    }

    pub fn delete_forward(&mut self) {
        match self.segments.get(self.cursor.seg) {
            Some(Segment::Text(s)) if self.cursor.off < s.len() => {
                let end = s
                    .grapheme_indices(true)
                    .find(|(i, _)| *i > self.cursor.off)
                    .map_or(s.len(), |(i, _)| i);
                self.save();
                if let Some(Segment::Text(s)) = self.segments.get_mut(self.cursor.seg) {
                    s.replace_range(self.cursor.off..end, "");
                }
            }
            Some(Segment::Text(_)) if self.cursor.seg + 1 < self.segments.len() => {
                self.save();
                let next = self.cursor.seg + 1;
                self.segments.remove(next);
                self.normalize();
            }
            Some(_) if !matches!(self.segments.get(self.cursor.seg), Some(Segment::Text(_))) => {
                self.save();
                let idx = self.cursor.seg;
                self.segments.remove(idx);
                self.cursor.off = 0;
                self.normalize();
            }
            _ => {}
        }
    }

    pub fn home(&mut self) {
        if let Some(Segment::Text(s)) = self.segments.get(self.cursor.seg)
            && let Some(pos) = s[..self.cursor.off].rfind('\n')
        {
            self.cursor.off = pos + 1;
            return;
        }
        self.cursor = Cursor { seg: 0, off: 0 };
    }

    pub fn end(&mut self) {
        if let Some(Segment::Text(s)) = self.segments.get(self.cursor.seg)
            && let Some(pos) = s[self.cursor.off..].find('\n')
        {
            self.cursor.off += pos;
            return;
        }
        let last = self.segments.len().saturating_sub(1);
        let off = match &self.segments[last] {
            Segment::Text(s) => s.len(),
            _ => 0,
        };
        self.cursor = Cursor { seg: last, off };
    }

    pub fn word_left(&mut self) {
        if let Some(Segment::Text(s)) = self.segments.get(self.cursor.seg)
            && self.cursor.off > 0
        {
            self.cursor.off = s[..self.cursor.off]
                .unicode_word_indices()
                .next_back()
                .map_or(0, |(i, _)| i);
        } else {
            self.move_left();
        }
    }

    pub fn word_right(&mut self) {
        if let Some(Segment::Text(s)) = self.segments.get(self.cursor.seg)
            && self.cursor.off < s.len()
        {
            self.cursor.off = s
                .unicode_word_indices()
                .find(|(i, _)| *i > self.cursor.off)
                .map_or(s.len(), |(i, _)| i);
        } else {
            self.move_right();
        }
    }

    pub fn pastes(&self) -> Vec<&PasteSegment> {
        self.segments
            .iter()
            .filter_map(|s| match s {
                Segment::Paste(p) => Some(p),
                _ => None,
            })
            .collect()
    }

    pub fn attachments(&self) -> Vec<(String, bool)> {
        self.segments
            .iter()
            .filter_map(|s| match s {
                Segment::FileRef { path, .. } => Some((path.clone(), false)),
                Segment::ImageRef { path, .. } => Some((path.clone(), true)),
                _ => None,
            })
            .collect()
    }

    pub fn has_attachments(&self) -> bool {
        self.segments
            .iter()
            .any(|s| matches!(s, Segment::FileRef { .. } | Segment::ImageRef { .. }))
    }

    /// Returns the active `@query` token directly before the cursor, if any.
    /// Triggers when `@` is at the start of text or immediately preceded by whitespace.
    pub fn at_query_before_cursor(&self) -> Option<String> {
        let Some(Segment::Text(s)) = self.segments.get(self.cursor.seg) else {
            return None;
        };
        let before = &s[..self.cursor.off.min(s.len())];
        let at_idx = before.rfind('@')?;
        let after_at = &before[at_idx + 1..];
        if after_at.chars().any(char::is_whitespace) {
            return None;
        }
        if at_idx > 0
            && let Some(prev) = before[..at_idx].chars().next_back()
            && !prev.is_whitespace()
        {
            return None;
        }
        Some(after_at.to_owned())
    }

    /// Replaces the active `@query` directly before the cursor with text or an atom.
    pub fn replace_at_token_with_text(&mut self, replacement: &str) -> bool {
        let Some(Segment::Text(s)) = self.segments.get(self.cursor.seg) else {
            return false;
        };
        let off = self.cursor.off.min(s.len());
        let before = &s[..off];
        let Some(at_idx) = before.rfind('@') else {
            return false;
        };
        self.save();
        if let Some(Segment::Text(s)) = self.segments.get_mut(self.cursor.seg) {
            s.replace_range(at_idx..off, replacement);
            self.cursor.off = at_idx + replacement.len();
            return true;
        }
        false
    }

    /// Replaces the active `@query` directly before the cursor with a `FileRef`/`ImageRef` atom + trailing space.
    pub fn replace_at_token_with_atom(&mut self, atom: Segment) -> bool {
        let Some(Segment::Text(s)) = self.segments.get(self.cursor.seg) else {
            return false;
        };
        let off = self.cursor.off.min(s.len());
        let before = &s[..off];
        let Some(at_idx) = before.rfind('@') else {
            return false;
        };
        self.save();
        let Some(Segment::Text(s)) = self.segments.get_mut(self.cursor.seg) else {
            return false;
        };
        s.replace_range(at_idx..off, "");
        self.cursor.off = at_idx;
        self.insert_atom(atom);
        self.insert_text(" ");
        true
    }

    pub fn find_paste_mut(&mut self, id: u64) -> Option<&mut PasteSegment> {
        self.segments.iter_mut().find_map(|s| match s {
            Segment::Paste(p) if p.id == id => Some(p),
            _ => None,
        })
    }

    pub fn set_all_collapsed(&mut self, collapsed: bool) {
        for seg in &mut self.segments {
            if let Segment::Paste(p) = seg {
                p.collapsed = collapsed;
            }
        }
    }

    pub fn estimated_tokens(&self) -> usize {
        self.segments
            .iter()
            .map(|s| match s {
                Segment::Text(t) => estimate_tokens(t.len()),
                Segment::Paste(p) => p.estimated_tokens,
                Segment::FileRef { path, .. } | Segment::ImageRef { path, .. } => {
                    estimate_tokens(path.len()) + 8
                }
            })
            .sum()
    }

    /// Reconstruct exact original content for model submission.
    pub fn expand_for_model(&self) -> Result<String> {
        let mut out = String::new();
        for seg in &self.segments {
            match seg {
                Segment::Text(t) => out.push_str(t),
                Segment::Paste(p) => out.push_str(&p.source.read_full()?),
                Segment::FileRef { path, .. } => {
                    out.push_str(&format!("[Attached file reference: {path}]"));
                }
                Segment::ImageRef { path, .. } => {
                    out.push_str(&format!("[Attached image reference: {path}]"));
                }
            }
        }
        Ok(out)
    }

    /// Render the collapsed placeholder form used for message history and previews.
    pub fn display_summary(&self, cfg: &PasteConfig, compact: bool) -> String {
        let mut out = String::new();
        for seg in &self.segments {
            out.push_str(&seg.display_label(cfg, compact));
        }
        out
    }

    pub fn paste_records(&self) -> Result<Vec<PersistedPaste>> {
        let mut records = Vec::new();
        for seg in &self.segments {
            if let Segment::Paste(p) = seg {
                records.push(PersistedPaste {
                    uid: p.uid.clone(),
                    seq: p.id,
                    fingerprint: p.fingerprint.clone(),
                    content: p.source.read_full()?,
                    line_count: p.line_count,
                    char_count: p.char_count,
                    byte_size: p.byte_size,
                    estimated_tokens: p.estimated_tokens,
                    language: p.language.clone(),
                    created_at: p.created_at,
                });
            }
        }
        Ok(records)
    }

    /// Serialize the structured buffer for draft persistence.
    pub fn serialize_draft(&self) -> String {
        if self.pastes().is_empty() && self.segments.iter().all(|s| matches!(s, Segment::Text(_))) {
            return self.expand_for_model().unwrap_or_default();
        }
        let items: Vec<SerializedSegment> = self
            .segments
            .iter()
            .map(|s| match s {
                Segment::Text(t) => SerializedSegment::Text { text: t.clone() },
                Segment::Paste(p) => SerializedSegment::Paste {
                    id: p.id,
                    uid: p.uid.clone(),
                    content: p
                        .source
                        .disk_path()
                        .is_none()
                        .then(|| p.source.read_full().unwrap_or_default()),
                    disk_path: p
                        .source
                        .disk_path()
                        .map(|path| path.to_string_lossy().into_owned()),
                    line_count: p.line_count,
                    char_count: p.char_count,
                    byte_size: p.byte_size,
                    estimated_tokens: p.estimated_tokens,
                    created_at: p.created_at,
                    language: p.language.clone(),
                    fingerprint: p.fingerprint.clone(),
                    collapsed: p.collapsed,
                },
                Segment::FileRef { path, label } => SerializedSegment::FileRef {
                    path: path.clone(),
                    label: label.clone(),
                },
                Segment::ImageRef { path, label } => SerializedSegment::ImageRef {
                    path: path.clone(),
                    label: label.clone(),
                },
            })
            .collect();
        serde_json::to_string(&DraftEnvelope {
            zyra_draft: 1,
            next_id: self.next_id,
            segments: items,
        })
        .unwrap_or_default()
    }

    pub fn from_draft(raw: &str) -> Self {
        if let Ok(env) = serde_json::from_str::<DraftEnvelope>(raw)
            && env.zyra_draft == 1
        {
            let mut segments = Vec::new();
            for item in env.segments {
                match item {
                    SerializedSegment::Text { text } => segments.push(Segment::Text(text)),
                    SerializedSegment::Paste {
                        id,
                        uid,
                        content,
                        disk_path,
                        line_count,
                        char_count,
                        byte_size,
                        estimated_tokens,
                        created_at,
                        language,
                        fingerprint,
                        collapsed,
                    } => {
                        let source = if let Some(path) = disk_path {
                            ContentSource::Disk {
                                path: PathBuf::from(path),
                                byte_size,
                            }
                        } else {
                            ContentSource::Memory(Arc::from(content.unwrap_or_default()))
                        };
                        segments.push(Segment::Paste(PasteSegment {
                            id,
                            uid,
                            source,
                            line_count,
                            char_count,
                            byte_size,
                            estimated_tokens,
                            created_at,
                            language,
                            fingerprint,
                            collapsed,
                        }));
                    }
                    SerializedSegment::FileRef { path, label } => {
                        segments.push(Segment::FileRef { path, label });
                    }
                    SerializedSegment::ImageRef { path, label } => {
                        segments.push(Segment::ImageRef { path, label });
                    }
                }
            }
            let mut buf = Self {
                segments,
                cursor: Cursor { seg: 0, off: 0 },
                next_id: env.next_id.max(1),
                undo: Vec::new(),
                redo: Vec::new(),
            };
            buf.normalize();
            buf.end();
            return buf;
        }
        let mut buf = Self::default();
        buf.set_plain_text(raw.to_owned());
        buf
    }

    /// Replace a paste segment with a local `FileRef` segment pointing to `path`.
    pub fn convert_paste_to_file_ref(&mut self, id: u64, path: String) -> bool {
        self.save();
        for seg in &mut self.segments {
            if let Segment::Paste(p) = seg
                && p.id == id
            {
                let label = Some(format!("{} ({} lines)", path, p.line_count));
                *seg = Segment::FileRef { path, label };
                return true;
            }
        }
        false
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedPaste {
    pub uid: String,
    pub seq: u64,
    pub fingerprint: String,
    pub content: String,
    pub line_count: usize,
    pub char_count: usize,
    pub byte_size: usize,
    pub estimated_tokens: usize,
    pub language: Option<String>,
    pub created_at: i64,
}

#[derive(Serialize, Deserialize)]
struct DraftEnvelope {
    zyra_draft: u8,
    next_id: u64,
    segments: Vec<SerializedSegment>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SerializedSegment {
    Text {
        text: String,
    },
    Paste {
        id: u64,
        uid: String,
        content: Option<String>,
        disk_path: Option<String>,
        line_count: usize,
        char_count: usize,
        byte_size: usize,
        estimated_tokens: usize,
        created_at: i64,
        language: Option<String>,
        fingerprint: String,
        collapsed: bool,
    },
    FileRef {
        path: String,
        label: Option<String>,
    },
    ImageRef {
        path: String,
        label: Option<String>,
    },
}

/// Coalesces fragmented bracketed-paste events (common over SSH, tmux, Termux, mobile).
pub struct PasteAccumulator {
    buffer: String,
    last_chunk: Option<Instant>,
    window: Duration,
}

impl Default for PasteAccumulator {
    fn default() -> Self {
        Self {
            buffer: String::new(),
            last_chunk: None,
            window: Duration::from_millis(45),
        }
    }
}

impl PasteAccumulator {
    pub fn push(&mut self, chunk: &str) {
        self.buffer.push_str(chunk);
        self.last_chunk = Some(Instant::now());
    }

    pub fn pending(&self) -> bool {
        self.last_chunk.is_some()
    }

    pub fn ready_to_flush(&self) -> bool {
        self.last_chunk
            .is_some_and(|at| at.elapsed() >= self.window)
    }

    pub fn flush(&mut self) -> Option<String> {
        self.last_chunk?;
        self.last_chunk = None;
        let out = std::mem::take(&mut self.buffer);
        (!out.is_empty()).then_some(out)
    }
}

pub fn slice_lines(text: &str, start_one_based: usize, end_one_based: usize) -> Result<String> {
    ensure!(start_one_based >= 1, "start line must be >= 1");
    ensure!(
        end_one_based >= start_one_based,
        "end line must be >= start line"
    );
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let start = start_one_based - 1;
    ensure!(start < lines.len(), "start line exceeds paste length");
    let end = end_one_based.min(lines.len());
    Ok(lines[start..end].concat())
}

/// Emit an OSC 52 sequence to copy text to the system clipboard over local/SSH/tmux terminals.
pub fn osc52_copy_sequence(text: &str) -> String {
    let encoded = base64_encode(text.as_bytes());
    format!("\x1b]52;c;{encoded}\x07")
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_line_paste_stays_plain_multiline_and_large_collapse() {
        let cfg = PasteConfig::default();
        let mut buf = SegmentedBuffer::default();
        assert_eq!(buf.insert_paste("hello world".into(), &cfg, None), None);
        assert!(buf.pastes().is_empty());
        assert_eq!(buf.expand_for_model().unwrap(), "hello world");

        let five_lines = "a\nb\nc\nd\ne";
        assert_eq!(buf.insert_paste(five_lines.into(), &cfg, None), Some(1));
        assert_eq!(buf.pastes().len(), 1);
        assert_eq!(buf.pastes()[0].line_count, 5);

        let long_single = "x".repeat(500);
        assert_eq!(buf.insert_paste(long_single.clone(), &cfg, None), Some(2));
        assert_eq!(buf.pastes().len(), 2);
        assert_eq!(
            buf.expand_for_model().unwrap(),
            format!("hello world{five_lines}{long_single}")
        );
    }

    #[test]
    fn multiple_pastes_inside_text_reconstruct_exact_content() {
        let cfg = PasteConfig::default();
        let mut buf = SegmentedBuffer::default();
        let p1 = "fn a() {\n    1\n}\nfn b() {\n    2\n}";
        let p2 = "def x():\n    pass\ndef y():\n    pass\n    return 1";
        buf.insert_text("Fix this:\n");
        let id1 = buf.insert_paste(p1.into(), &cfg, None).unwrap();
        buf.insert_text("\n\nCompare with:\n");
        let id2 = buf.insert_paste(p2.into(), &cfg, None).unwrap();
        assert_eq!((id1, id2), (1, 2));
        assert_eq!(buf.pastes()[0].language.as_deref(), Some("rust"));
        assert_eq!(buf.pastes()[1].language.as_deref(), Some("python"));
        let summary = buf.display_summary(&cfg, false);
        assert!(summary.contains("[Pasted text #1 +6 lines]"));
        assert!(summary.contains("[Pasted text #2 +5 lines]"));
        assert_eq!(
            buf.expand_for_model().unwrap(),
            format!("Fix this:\n{p1}\n\nCompare with:\n{p2}")
        );
    }

    #[test]
    fn handles_ten_thousand_line_paste_with_virtualized_preview() {
        let cfg = PasteConfig::default();
        let mut buf = SegmentedBuffer::default();
        let huge = (1..=10_000)
            .map(|i| format!("line {i:05}"))
            .collect::<Vec<_>>()
            .join("\n");
        let id = buf.insert_paste(huge.clone(), &cfg, None).unwrap();
        assert_eq!(id, 1);
        let paste = buf.pastes()[0];
        assert_eq!(paste.line_count, 10_000);
        let page = paste.source.read_line_range(9995, 5).unwrap();
        assert_eq!(page.len(), 5);
        assert_eq!(page[0], "line 09996");
        assert_eq!(page[4], "line 10000");
        assert_eq!(buf.expand_for_model().unwrap(), huge);
    }

    #[test]
    fn disk_spill_roundtrips_and_reads_line_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = PasteConfig {
            disk_spill_threshold_mb: 0,
            ..PasteConfig::default()
        };
        let mut text = String::new();
        for i in 1..=120 {
            text.push_str(&format!("row {i:03} padding padding\n"));
        }
        let mut buf = SegmentedBuffer::default();
        buf.insert_paste(text.clone(), &cfg, Some(dir.path()));
        let paste = buf.pastes()[0];
        assert!(paste.source.is_disk());
        assert_eq!(
            paste.source.read_line_range(10, 2).unwrap(),
            vec!["row 011 padding padding", "row 012 padding padding"]
        );
        assert_eq!(buf.expand_for_model().unwrap(), text);
    }

    #[test]
    fn preserves_thai_unicode_crlf_and_atomic_delete_undo_redo() {
        let cfg = PasteConfig::default();
        let mut buf = SegmentedBuffer::default();
        let raw = "ไทย\r\nก้\r\n👩‍💻\r\n石\r\nท้าย";
        buf.insert_text("เริ่ม ");
        buf.insert_paste(raw.into(), &cfg, None);
        // Move left onto the paste atom and delete it atomically
        buf.move_left();
        assert!(buf.focused_paste().is_some());
        buf.delete_back();
        assert!(buf.pastes().is_empty());
        assert_eq!(buf.expand_for_model().unwrap(), "เริ่ม ");
        // Undo restores the paste segment
        assert!(buf.undo());
        assert_eq!(buf.pastes().len(), 1);
        assert_eq!(buf.expand_for_model().unwrap(), format!("เริ่ม {raw}"));
        // Redo removes it again
        assert!(buf.redo());
        assert!(buf.pastes().is_empty());
    }

    #[test]
    fn coalesces_fragmented_paste_chunks_and_strips_escapes_for_display() {
        let mut acc = PasteAccumulator::default();
        acc.push("line 1\n");
        acc.push("line 2\n");
        assert!(acc.pending());
        let merged = acc.flush().unwrap();
        assert_eq!(merged, "line 1\nline 2\n");
        assert!(!acc.pending());
        assert_eq!(
            strip_terminal_escapes("ok\x1b[31mred\x1b[0m\x1b]52;c;abc\x07!"),
            "okred!"
        );
    }

    #[test]
    fn draft_serialization_roundtrips_paste_segments() {
        let cfg = PasteConfig::default();
        let mut buf = SegmentedBuffer::default();
        buf.insert_text("Header\n");
        buf.insert_paste("1\n2\n3\n4\n5".into(), &cfg, None);
        let encoded = buf.serialize_draft();
        let restored = SegmentedBuffer::from_draft(&encoded);
        assert_eq!(restored.pastes().len(), 1);
        assert_eq!(
            restored.expand_for_model().unwrap(),
            "Header\n1\n2\n3\n4\n5"
        );
        assert_eq!(
            restored.display_summary(&cfg, false),
            "Header\n[Pasted text #1 +5 lines]"
        );
    }

    #[test]
    fn formats_compact_and_detailed_placeholders_and_slices_ranges() {
        let cfg = PasteConfig {
            show_size: true,
            show_tokens: true,
            ..PasteConfig::default()
        };
        let p = PasteSegment::new(3, (0..1482).map(|_| "a\n").collect(), &cfg, None);
        assert_eq!(p.placeholder(&cfg, true), "[#3 +1,482L]");
        let detailed = p.placeholder(&cfg, false);
        assert!(detailed.contains("Paste #3"));
        assert!(detailed.contains("1,482 lines"));
        assert!(detailed.contains("KB"));
        assert!(detailed.contains("tok"));
        assert_eq!(slice_lines("a\nb\nc\nd\n", 2, 3).unwrap(), "b\nc\n");
    }
}
