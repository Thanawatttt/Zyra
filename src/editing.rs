use crate::workspace::{field, number, preview, text_file};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::ops::Range;

#[derive(Clone, Debug)]
pub struct Change {
    pub path: String,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

#[derive(Clone)]
struct Line {
    range: Range<usize>,
    body_end: usize,
}

fn lines(source: &str) -> Vec<Line> {
    let mut start = 0;
    source
        .split_inclusive('\n')
        .map(|line| {
            let body = line
                .strip_suffix('\n')
                .map(|s| s.strip_suffix('\r').unwrap_or(s))
                .unwrap_or(line);
            let end = start + line.len();
            let result = Line {
                range: start..end,
                body_end: start + body.len(),
            };
            start = end;
            result
        })
        .collect()
}

pub fn revision(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

fn anchor(source: &str, line: &Line, index: usize) -> String {
    line_anchor(&source[line.range.start..line.body_end], index)
}

fn line_anchor(body: &str, index: usize) -> String {
    let hash = blake3::hash(body.as_bytes());
    format!(
        "{}:{:02x}{:02x}",
        index + 1,
        hash.as_bytes()[0],
        hash.as_bytes()[1]
    )
}

pub fn hashline_diff(changes: &[Change]) -> String {
    use similar::{ChangeTag, TextDiff};
    use std::{fmt::Write, time::Duration};

    let mut output = String::new();
    for change in changes {
        if output.len() >= 24_000 {
            output.push_str("[Additional files omitted]\n");
            break;
        }
        let path = change.path.replace('\n', "\\n").replace('\r', "\\r");
        let kind = match (&change.before, &change.after) {
            (None, _) => "Created",
            (_, None) => "Deleted",
            _ => "Edited",
        };
        let _ = writeln!(output, "File: {path} ({kind})");
        let before = change.before.as_deref().unwrap_or_default();
        let after = change.after.as_deref().unwrap_or_default();
        if before.len().saturating_add(after.len()) > 128 * 1024 {
            output.push_str("[File too large for Hashline preview]\n");
            continue;
        }
        let (Ok(before), Ok(after)) = (text_file(before), text_file(after)) else {
            output.push_str("[File is not UTF-8 text]\n");
            continue;
        };
        // Split on LF just as the read tool does, so both report the same anchors.
        let old: Vec<_> = before.split_inclusive('\n').collect();
        let new: Vec<_> = after.split_inclusive('\n').collect();
        let diff = TextDiff::configure()
            .timeout(Duration::from_millis(100))
            .diff_slices(&old, &new);
        for (row, line) in diff
            .iter_all_changes()
            .filter(|l| l.tag() != ChangeTag::Equal)
            .enumerate()
        {
            if row >= 60 || output.len() >= 24_000 {
                output.push_str("[Hashline preview truncated]\n");
                break;
            }
            let (sign, index) = match line.tag() {
                ChangeTag::Delete => ('-', line.old_index()),
                ChangeTag::Insert => ('+', line.new_index()),
                ChangeTag::Equal => continue,
            };
            let Some(index) = index else { continue };
            let raw = line.value();
            let body = raw
                .strip_suffix('\n')
                .map(|s| s.strip_suffix('\r').unwrap_or(s))
                .unwrap_or(raw);
            let shown = preview(body, 500);
            let tail = if shown.len() < body.len() { " …" } else { "" };
            let _ = writeln!(
                output,
                "{sign} {} | {shown}{tail}",
                line_anchor(body, index)
            );
        }
    }
    output
}

pub fn anchored(path: &str, bytes: &[u8], args: &Value) -> Result<Value> {
    let source = text_file(bytes)?;
    let start = number(args, "start", 1, usize::MAX).saturating_sub(1);
    let limit = number(args, "limit", 120, 500);
    let max_bytes = number(args, "max_bytes", 14_000, 64_000);
    let count = source.split_inclusive('\n').count();
    let mut result = Vec::new();
    let mut used = 0;
    let mut offset = 0;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        let begin = offset;
        offset += line.len();
        if index < start {
            continue;
        }
        if result.len() >= limit {
            break;
        }
        let body = line
            .strip_suffix('\n')
            .map(|s| s.strip_suffix('\r').unwrap_or(s))
            .unwrap_or(line);
        if !result.is_empty() && used + body.len() > max_bytes {
            break;
        }
        let record = Line {
            range: begin..offset,
            body_end: begin + body.len(),
        };
        let id = anchor(source, &record, index);
        let shown = preview(body, max_bytes.saturating_sub(used));
        used += shown.len() + id.len() + 3;
        result.push(format!(
            "{id} | {shown}{}",
            if shown.len() < body.len() { " …" } else { "" }
        ));
    }
    let next = start.saturating_add(result.len());
    Ok(
        json!({"path":path,"revision":revision(bytes),"total_lines":count,"next_start":(next < count).then_some(next + 1),"lines":result}),
    )
}

fn checked_line(source: &str, records: &[Line], value: &str) -> Result<Line> {
    let (number, _) = value.split_once(':').context("expected line:hash anchor")?;
    let index = number
        .parse::<usize>()?
        .checked_sub(1)
        .context("line anchors are one-based")?;
    let line = records.get(index).context("anchor out of bounds")?;
    ensure!(value == anchor(source, line, index), "stale_anchor");
    Ok(line.clone())
}

fn line_hash(source: &str, line: &Line) -> String {
    let hash = blake3::hash(&source.as_bytes()[line.range.start..line.body_end]);
    format!("{:02x}{:02x}", hash.as_bytes()[0], hash.as_bytes()[1])
}

/// Safely relocate a drifted `line:hash` anchor within an already revision-validated snapshot.
/// Returns the relocated line only when a unique candidate within `radius` matches both the
/// target short hash and any supplied neighbor short hashes.
pub fn relocate_anchor(
    bytes: &[u8],
    expected_revision: &str,
    stale: &str,
    prev_hash: Option<&str>,
    next_hash: Option<&str>,
    radius: usize,
) -> Result<Option<String>> {
    ensure!(revision(bytes) == expected_revision, "stale_revision");
    let source = text_file(bytes)?;
    let records = lines(source);
    let (number, hash) = stale.split_once(':').context("expected line:hash anchor")?;
    let target = number
        .parse::<usize>()?
        .checked_sub(1)
        .context("line anchors are one-based")?;
    if target < records.len() && line_hash(source, &records[target]) == hash {
        return Ok(Some(anchor(source, &records[target], target)));
    }
    let start = target.saturating_sub(radius);
    let end = target.saturating_add(radius + 1).min(records.len());
    let matches: Vec<usize> = (start..end)
        .filter(|&index| {
            if line_hash(source, &records[index]) != hash {
                return false;
            }
            if let Some(prev) = prev_hash
                && (index == 0 || line_hash(source, &records[index - 1]) != prev)
            {
                return false;
            }
            if let Some(next) = next_hash
                && (index + 1 >= records.len() || line_hash(source, &records[index + 1]) != next)
            {
                return false;
            }
            true
        })
        .collect();
    match matches.as_slice() {
        [only] => Ok(Some(anchor(source, &records[*only], *only))),
        [] => Ok(None),
        _ => bail!("ambiguous_anchor"),
    }
}

fn parse_hunk_header(line: &str) -> Result<(usize, usize, usize, usize)> {
    let inner = line
        .strip_prefix("@@ -")
        .and_then(|s| s.split_once(" @@"))
        .map(|(range, _)| range)
        .context("invalid unified diff hunk header")?;
    let (old_part, new_part) = inner
        .split_once(" +")
        .context("invalid unified diff hunk header")?;
    let parse_span = |part: &str| -> Result<(usize, usize)> {
        match part.split_once(',') {
            Some((start, count)) => Ok((start.parse()?, count.parse()?)),
            None => Ok((part.parse()?, 1)),
        }
    };
    let (old_start, old_count) = parse_span(old_part)?;
    let (new_start, new_count) = parse_span(new_part)?;
    Ok((old_start, old_count, new_start, new_count))
}

/// Apply a unified diff patch strictly against a snapshot whose full revision has been verified.
pub fn apply_unified_patch(bytes: &[u8], expected_revision: &str, patch: &str) -> Result<Vec<u8>> {
    ensure!(revision(bytes) == expected_revision, "stale_revision");
    let source = text_file(bytes)?;
    let records = lines(source);
    let default_ending = if source
        .find('\n')
        .is_some_and(|index| index > 0 && bytes[index - 1] == b'\r')
    {
        "\r\n"
    } else {
        "\n"
    };
    let raw_lines: Vec<&str> = patch
        .lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut patches: Vec<(Range<usize>, String)> = Vec::new();
    let mut cursor = 0usize;
    let mut hunks = 0usize;
    while cursor < raw_lines.len() {
        let header = raw_lines[cursor];
        if header.is_empty()
            || header.starts_with("--- ")
            || header.starts_with("+++ ")
            || header.starts_with("diff ")
            || header.starts_with("index ")
        {
            cursor += 1;
            continue;
        }
        let (old_start, old_count, _new_start, new_count) = parse_hunk_header(header)?;
        cursor += 1;
        hunks += 1;
        ensure!(hunks <= 64, "too many patch hunks");
        let start_idx = if old_count == 0 {
            old_start.min(records.len())
        } else {
            old_start
                .checked_sub(1)
                .context("hunk line numbers are one-based")?
        };
        let end_idx = start_idx
            .checked_add(old_count)
            .context("hunk range overflow")?;
        ensure!(end_idx <= records.len(), "patch hunk exceeds file length");
        let mut old_seen = 0usize;
        let mut new_seen = 0usize;
        let mut replacement = String::new();
        let mut new_no_newline = false;
        while cursor < raw_lines.len() {
            let line = raw_lines[cursor];
            if line.starts_with("@@ ") {
                break;
            }
            if line == r"\ No newline at end of file" {
                new_no_newline = true;
                cursor += 1;
                continue;
            }
            let (tag, body) = line
                .split_at_checked(1)
                .context("empty line inside patch hunk")?;
            match tag {
                " " | "-" => {
                    let record = records
                        .get(start_idx + old_seen)
                        .context("patch hunk out of bounds")?;
                    let actual = &source[record.range.start..record.body_end];
                    ensure!(actual == body, "patch context mismatch");
                    if tag == " " {
                        replacement.push_str(&source[record.range.clone()]);
                        new_seen += 1;
                    }
                    old_seen += 1;
                    new_no_newline = false;
                }
                "+" => {
                    replacement.push_str(body);
                    replacement.push_str(default_ending);
                    new_seen += 1;
                    new_no_newline = false;
                }
                _ => bail!("invalid unified diff line prefix"),
            }
            cursor += 1;
        }
        ensure!(
            old_seen == old_count && new_seen == new_count,
            "patch hunk line count mismatch"
        );
        if new_no_newline && replacement.ends_with(default_ending) {
            replacement.truncate(replacement.len() - default_ending.len());
        }
        let byte_range = if old_count == 0 {
            let at = if start_idx == 0 {
                0
            } else {
                records[start_idx - 1].range.end
            };
            at..at
        } else {
            records[start_idx].range.start..records[end_idx - 1].range.end
        };
        patches.push((byte_range, replacement));
    }
    ensure!(hunks > 0, "patch contains no hunks");
    apply_byte_patches(bytes, patches)
}

fn apply_byte_patches(bytes: &[u8], mut patches: Vec<(Range<usize>, String)>) -> Result<Vec<u8>> {
    patches.sort_by_key(|(range, _)| (range.start, range.end));
    let mut output = Vec::with_capacity(bytes.len());
    let mut cursor = 0;
    let mut previous: Option<Range<usize>> = None;
    for (range, text) in patches {
        ensure!(!text.contains('\0'), "NUL is not valid in an edit");
        if let Some(last) = &previous {
            ensure!(
                range.start >= last.end && range.start != last.start,
                "overlapping edits"
            );
        }
        output.extend_from_slice(&bytes[cursor..range.start]);
        output.extend_from_slice(text.as_bytes());
        cursor = range.end;
        previous = Some(range);
    }
    output.extend_from_slice(&bytes[cursor..]);
    ensure!(
        output.len() as u64 <= crate::workspace::MAX_FILE,
        "edit exceeds local file limit"
    );
    Ok(output)
}

fn normalized(text: &str, ending: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', ending)
}

fn trailing(text: &str, ending: &str, old_terminated: bool) -> String {
    if old_terminated && !text.ends_with('\n') {
        format!("{text}{ending}")
    } else if !old_terminated {
        text.strip_suffix(ending).unwrap_or(text).to_owned()
    } else {
        text.to_owned()
    }
}

pub fn apply(bytes: &[u8], expected: &str, operations: &[Value]) -> Result<Vec<u8>> {
    ensure!(revision(bytes) == expected, "stale_revision");
    ensure!(
        !operations.is_empty() && operations.len() <= 100,
        "expected 1–100 edit operations"
    );
    let source = text_file(bytes)?;
    let records = lines(source);
    let default_ending = if source
        .find('\n')
        .is_some_and(|index| index > 0 && bytes[index - 1] == b'\r')
    {
        "\r\n"
    } else {
        "\n"
    };
    let mut patches: Vec<(Range<usize>, String)> = Vec::new();
    let old_terminated = source.ends_with('\n');
    for op in operations {
        let kind = field(op, "op")?;
        if kind == "replace_exact" {
            let needle = field(op, "old")?;
            ensure!(!needle.is_empty(), "empty exact match");
            let start = source.find(needle).context("exact text did not match")?;
            let next = start + source[start..].chars().next().unwrap().len_utf8();
            ensure!(!source[next..].contains(needle), "exact text is ambiguous");
            patches.push((start..start + needle.len(), field(op, "text")?.to_owned()));
            continue;
        }
        if matches!(kind, "append" | "prepend") {
            let text = normalized(field(op, "text")?, default_ending);
            if kind == "append" {
                let text = if source.is_empty() {
                    text
                } else if old_terminated {
                    trailing(&text, default_ending, true)
                } else {
                    format!("{default_ending}{}", trailing(&text, default_ending, false))
                };
                patches.push((source.len()..source.len(), text));
            } else {
                let text = if source.is_empty() {
                    text
                } else {
                    trailing(&text, default_ending, true)
                };
                patches.push((0..0, text));
            }
            continue;
        }
        let first = checked_line(source, &records, field(op, "anchor")?)?;
        let last = if matches!(kind, "replace_range" | "delete_range" | "move_range") {
            checked_line(source, &records, field(op, "end")?)?
        } else {
            first.clone()
        };
        ensure!(first.range.start <= last.range.start, "range is reversed");
        let local = &source[last.body_end..last.range.end];
        let ending = if local.is_empty() {
            default_ending
        } else {
            local
        };
        let region = first.range.start..last.range.end;
        match kind {
            "replace_line" | "replace_range" => {
                let text = normalized(field(op, "text")?, ending);
                patches.push((region, trailing(&text, ending, !local.is_empty())));
            }
            "delete_line" | "delete_range" => {
                let mut region = region;
                if local.is_empty() && region.start > 0 {
                    region.start -= if source[..region.start].ends_with("\r\n") {
                        2
                    } else {
                        1
                    };
                }
                patches.push((region, String::new()));
            }
            "insert_before" | "insert_after" => {
                let text = normalized(field(op, "text")?, ending);
                if kind == "insert_before" {
                    patches.push((region.start..region.start, trailing(&text, ending, true)));
                } else {
                    let text = if local.is_empty() {
                        format!("{ending}{}", trailing(&text, ending, false))
                    } else {
                        trailing(&text, ending, true)
                    };
                    patches.push((region.end..region.end, text));
                }
            }
            "move_range" => {
                let target = checked_line(source, &records, field(op, "before")?)?;
                ensure!(
                    !region.contains(&target.range.start),
                    "move destination is inside source range"
                );
                let text = trailing(&source[region.clone()], ending, true);
                let mut region = region;
                if local.is_empty() && region.start > 0 {
                    region.start -= if source[..region.start].ends_with("\r\n") {
                        2
                    } else {
                        1
                    };
                }
                patches.push((region, String::new()));
                patches.push((target.range.start..target.range.start, text));
            }
            _ => bail!("unsupported edit operation"),
        }
    }
    apply_byte_patches(bytes, patches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashline_diff_uses_read_anchors_from_both_revisions() {
        let before = b"keep\r\nremove\r\ntail\r\n".to_vec();
        let after = "keep\r\nเพิ่ม\r\nhello\r\ntail\r\n".as_bytes().to_vec();
        let expected_before = anchored("a.txt", &before, &json!({})).unwrap();
        let expected_after = anchored("a.txt", &after, &json!({})).unwrap();
        let diff = hashline_diff(&[Change {
            path: "a.txt".into(),
            before: Some(before),
            after: Some(after),
        }]);
        assert_eq!(
            diff,
            format!(
                "File: a.txt (Edited)\n- {}\n+ {}\n+ {}\n",
                expected_before["lines"][1].as_str().unwrap(),
                expected_after["lines"][1].as_str().unwrap(),
                expected_after["lines"][2].as_str().unwrap(),
            )
        );
    }

    fn edit(source: &str, operations: Vec<Value>) -> Result<Vec<u8>> {
        apply(source.as_bytes(), &revision(source.as_bytes()), &operations)
    }

    fn line(s: &str, n: usize) -> String {
        anchor(s, &lines(s)[n - 1], n - 1)
    }

    #[test]
    fn duplicates_are_scoped_by_revision_and_number() {
        let source = "same\nsame\nsame\n";
        let first = line(source, 1);
        let second = line(source, 2);
        assert_eq!(&first[2..], &second[2..]);
        let ops = vec![json!({"op":"replace_line","anchor":second,"text":"changed"})];
        assert_eq!(edit(source, ops.clone()).unwrap(), b"same\nchanged\nsame\n");
        assert!(
            apply(
                b"new\nsame\nsame\nsame\n",
                &revision(source.as_bytes()),
                &ops
            )
            .is_err()
        );
    }

    #[test]
    fn preserves_crlf_unicode_and_unterminated_final_line() {
        let source = "ไทย\r\n石\r\n👩‍💻";
        let a = json!({"op":"replace_line","anchor":line(source,2),"text":"你好\n世界"});
        let b = json!({"op":"replace_line","anchor":line(source,3),"text":"✅\n"});
        assert_eq!(
            edit(source, vec![a, b]).unwrap(),
            "ไทย\r\n你好\r\n世界\r\n✅".as_bytes()
        );
        assert_eq!(
            edit("", vec![json!({"op":"append","text":"空"})]).unwrap(),
            "空".as_bytes()
        );
    }

    #[test]
    fn rejects_overlaps_and_ambiguous_exact_matches() {
        let source = "aaa\n";
        let replace = json!({"op":"replace_line","anchor":line(source,1),"text":"b"});
        assert!(edit(source, vec![replace.clone(), replace]).is_err());
        assert!(
            edit(
                source,
                vec![json!({"op":"replace_exact","old":"aa","text":"b"})]
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_a_real_short_hash_collision_on_a_different_revision() {
        let mut seen = std::collections::HashMap::new();
        let (a, b) = (0..10_000)
            .find_map(|i| {
                let text = format!("line {i}");
                let id = line(&text, 1);
                seen.insert(id, text.clone()).map(|other| (other, text))
            })
            .unwrap();
        assert_eq!(line(&a, 1), line(&b, 1));
        assert!(
            apply(
                b.as_bytes(),
                &revision(a.as_bytes()),
                &[json!({"op":"delete_line","anchor":line(&a,1)})]
            )
            .is_err()
        );
    }

    #[test]
    fn applies_unified_patch_and_rejects_mismatched_context() {
        let source = "alpha\nbeta\ngamma\ndelta\n";
        let rev = revision(source.as_bytes());
        let patch = concat!(
            "--- a/file\n",
            "+++ b/file\n",
            "@@ -1,4 +1,4 @@\n",
            " alpha\n",
            "-beta\n",
            "+BETA\n",
            " gamma\n",
            " delta\n"
        );
        let updated = apply_unified_patch(source.as_bytes(), &rev, patch).unwrap();
        assert_eq!(updated, b"alpha\nBETA\ngamma\ndelta\n");
        let bad = patch.replace(" alpha", " wrong");
        assert!(apply_unified_patch(source.as_bytes(), &rev, &bad).is_err());
        assert!(apply_unified_patch(source.as_bytes(), "stale", patch).is_err());
    }

    #[test]
    fn applies_unified_patch_with_crlf_and_insertion() {
        let source = "one\r\ntwo\r\n";
        let rev = revision(source.as_bytes());
        let patch = "@@ -1,2 +1,3 @@\n one\n+mid\n two\n";
        assert_eq!(
            apply_unified_patch(source.as_bytes(), &rev, patch).unwrap(),
            b"one\r\nmid\r\ntwo\r\n"
        );
    }

    #[test]
    fn safely_relocates_unique_anchor_and_rejects_ambiguity() {
        let source = "header\nprev\ntarget\nnext\n";
        let rev = revision(source.as_bytes());
        let shifted = format!("2:{}", line_hash(source, &lines(source)[2]));
        let prev = line_hash(source, &lines(source)[1]);
        let next = line_hash(source, &lines(source)[3]);
        assert_eq!(
            relocate_anchor(
                source.as_bytes(),
                &rev,
                &shifted,
                Some(&prev),
                Some(&next),
                5
            )
            .unwrap(),
            Some(line(source, 3))
        );
        let dup = "header\ndup\ndup\ndup\n";
        let dup_rev = revision(dup.as_bytes());
        let dup_anchor = format!("1:{}", line_hash(dup, &lines(dup)[1]));
        assert!(relocate_anchor(dup.as_bytes(), &dup_rev, &dup_anchor, None, None, 5).is_err());
    }
}
