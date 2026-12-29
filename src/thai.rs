/// Safe, local Thai prompt token optimizer.
///
/// Strips invisible zero-width characters, accidental Thai character elongation,
/// excessive whitespace, and non-essential polite/filler wrappers from Thai prose
/// while leaving code blocks, inline code, URLs, and `<attached_file>` blocks untouched.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Optimization {
    pub text: String,
    pub before_bytes: usize,
    pub after_bytes: usize,
    pub before_tokens: usize,
    pub after_tokens: usize,
}

impl Optimization {
    pub fn saved_tokens(&self) -> usize {
        self.before_tokens.saturating_sub(self.after_tokens)
    }

    pub fn changed(&self) -> bool {
        !self.text.is_empty() && self.after_bytes < self.before_bytes
    }
}

pub fn has_thai(text: &str) -> bool {
    text.chars().any(is_thai_char)
}

fn is_thai_char(c: char) -> bool {
    ('\u{0E00}'..='\u{0E7F}').contains(&c)
}

/// Estimates tokens more accurately for mixed Thai/English text.
pub fn estimate_tokens(text: &str) -> usize {
    let mut thai_chars = 0usize;
    let mut other_bytes = 0usize;
    for ch in text.chars() {
        if is_thai_char(ch) {
            thai_chars += 1;
        } else {
            other_bytes += ch.len_utf8();
        }
    }
    let thai_est = (thai_chars * 3).div_ceil(4);
    let other_est = other_bytes.div_ceil(4);
    (thai_est + other_est).max(usize::from(!text.trim().is_empty()))
}

pub fn optimize(input: &str) -> Optimization {
    let before_bytes = input.len();
    let before_tokens = estimate_tokens(input);
    if !has_thai(input) && !has_zero_width(input) {
        return Optimization {
            text: input.to_owned(),
            before_bytes,
            after_bytes: before_bytes,
            before_tokens,
            after_tokens: before_tokens,
        };
    }

    let mut out = String::with_capacity(input.len());
    for (protected, chunk) in split_protected(input) {
        if protected {
            out.push_str(chunk);
        } else if has_thai(chunk) || has_zero_width(chunk) {
            out.push_str(&optimize_prose(chunk));
        } else {
            out.push_str(chunk);
        }
    }
    let cleaned = collapse_blank_lines(out.trim());
    let final_text = if cleaned.trim().is_empty() {
        input.trim().to_owned()
    } else {
        cleaned
    };
    let after_bytes = final_text.len();
    let after_tokens = estimate_tokens(&final_text);
    Optimization {
        text: final_text,
        before_bytes,
        after_bytes,
        before_tokens,
        after_tokens,
    }
}

fn has_zero_width(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c,
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'
        )
    })
}

/// Splits input into `(is_protected, slice)` segments so code blocks, inline code,
/// `<attached_file>` blocks, and URLs are never modified.
fn split_protected(input: &str) -> Vec<(bool, &str)> {
    let mut parts = Vec::new();
    let mut i = 0;
    let mut plain_start = 0;
    let bytes = input.as_bytes();

    while i < bytes.len() {
        // 1. <attached_file ...>...</attached_file>
        if input[i..].starts_with("<attached_file")
            && let Some(end_rel) = input[i..].find("</attached_file>")
        {
            if plain_start < i {
                parts.push((false, &input[plain_start..i]));
            }
            let end = i + end_rel + "</attached_file>".len();
            parts.push((true, &input[i..end]));
            i = end;
            plain_start = end;
            continue;
        }
        // 2. Fenced code block ```...```
        if input[i..].starts_with("```") {
            let after_open = i + 3;
            if let Some(close_rel) = input[after_open..].find("```") {
                if plain_start < i {
                    parts.push((false, &input[plain_start..i]));
                }
                let end = after_open + close_rel + 3;
                parts.push((true, &input[i..end]));
                i = end;
                plain_start = end;
                continue;
            }
        }
        // 3. Inline code `...`
        if bytes[i] == b'`' {
            let after_open = i + 1;
            if let Some(close_rel) = input[after_open..].find('`')
                && !input[after_open..after_open + close_rel].contains('\n')
            {
                if plain_start < i {
                    parts.push((false, &input[plain_start..i]));
                }
                let end = after_open + close_rel + 1;
                parts.push((true, &input[i..end]));
                i = end;
                plain_start = end;
                continue;
            }
        }
        // 4. URLs http:// or https://
        if input[i..].starts_with("https://") || input[i..].starts_with("http://") {
            let end_rel = input[i..]
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\''))
                .unwrap_or(input.len() - i);
            if plain_start < i {
                parts.push((false, &input[plain_start..i]));
            }
            let end = i + end_rel;
            parts.push((true, &input[i..end]));
            i = end;
            plain_start = end;
            continue;
        }
        let step = input[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }

    if plain_start < input.len() {
        parts.push((false, &input[plain_start..]));
    }
    parts
}

// Ordered longest-first so compound polite wrappers strip cleanly.
const FILLERS: &[&str] = &[
    "ขอบคุณล่วงหน้าครับ",
    "ขอบคุณล่วงหน้าค่ะ",
    "ขอบคุณล่วงหน้าคะ",
    "ขอบคุณล่วงหน้า",
    "ให้หน่อยได้ไหมครับ",
    "ให้หน่อยได้ไหมค่ะ",
    "ให้หน่อยได้ไหมคะ",
    "ให้หน่อยได้มั้ยครับ",
    "ให้หน่อยได้มั้ยค่ะ",
    "ให้หน่อยได้มั้ยคะ",
    "ให้หน่อยนะครับ",
    "ให้หน่อยนะคะ",
    "ให้หน่อยนะ",
    "ให้หน่อยครับ",
    "ให้หน่อยค่ะ",
    "ให้หน่อยคะ",
    "หน่อยได้ไหมครับ",
    "หน่อยได้ไหมค่ะ",
    "หน่อยได้ไหมคะ",
    "หน่อยได้มั้ยครับ",
    "หน่อยได้มั้ยค่ะ",
    "หน่อยได้มั้ยคะ",
    "รบกวนช่วย",
    "ช่วยรบกวน",
    "รบกวนหน่อย",
    "รบกวน",
    "ขอบคุณครับ",
    "ขอบคุณค่ะ",
    "ขอบคุณคะ",
    "ได้ไหมครับ",
    "ได้ไหมค่ะ",
    "ได้ไหมคะ",
    "ได้มั้ยครับ",
    "ได้มั้ยค่ะ",
    "ได้มั้ยคะ",
    "ด้วยนะครับ",
    "ด้วยนะคะ",
    "ด้วยครับ",
    "ด้วยค่ะ",
    "ด้วยคะ",
    "หน่อยครับ",
    "หน่อยค่ะ",
    "หน่อยคะ",
    "หน่อยนะ",
    "ให้หน่อย",
    "หน่อย",
    "นะครับ",
    "นะค่ะ",
    "นะคะ",
    "ครับผม",
    "ครับ",
    "ค่ะ",
    "คะ",
    "คือว่า",
    "แบบว่า",
    "เอ่อ",
];

fn optimize_prose(input: &str) -> String {
    // 1. Strip invisible zero-width characters and BOM
    let no_zw: String = input
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'
            )
        })
        .collect();

    // 2. Collapse accidental 3+ repeated Thai chars & repeated ?/!
    let mut text = collapse_elongation(&no_zw);

    // 3. Remove safe polite/filler phrases (only when text contains Thai)
    if has_thai(&text) {
        for phrase in FILLERS {
            if text.contains(phrase) {
                text = text.replace(phrase, " ");
            }
        }
        // Strip leading "ช่วย" when followed directly by a Thai verb or space
        let trimmed_start = text.trim_start();
        if let Some(after) = trimmed_start.strip_prefix("ช่วย") {
            let leading_ws = &text[..text.len() - trimmed_start.len()];
            let after_trimmed = after.trim_start();
            if !after_trimmed.is_empty() && after_trimmed.chars().next().is_some_and(is_thai_char) {
                text = format!("{leading_ws}{after_trimmed}");
            }
        }
    }

    // 4. Preserve leading/trailing boundary spaces around inline code while collapsing runs
    let has_leading_space = input.starts_with([' ', '\t']);
    let has_trailing_space = input.ends_with([' ', '\t']);
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        lines.push(collapsed);
    }
    let mut joined = lines.join("\n");
    if has_leading_space
        && !joined.starts_with('\n')
        && !joined.starts_with(' ')
        && !joined.is_empty()
    {
        joined.insert(0, ' ');
    }
    if has_trailing_space && !joined.ends_with('\n') && !joined.ends_with(' ') && !joined.is_empty()
    {
        joined.push(' ');
    }
    joined
}

fn collapse_elongation(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev: Option<char> = None;
    let mut run = 0usize;
    for ch in input.chars() {
        if Some(ch) == prev {
            run += 1;
            if (is_thai_char(ch) && run >= 2) || (matches!(ch, '?' | '!') && run >= 2) {
                continue;
            }
        } else {
            prev = Some(ch);
            run = 1;
        }
        out.push(ch);
    }
    out
}

fn collapse_blank_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut blank_run = 0usize;
    for line in input.lines() {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run >= 2 {
                continue;
            }
            out.push('\n');
        } else {
            blank_run = 0;
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line.trim_end());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optimizes_thai_fillers_elongation_and_zero_width_chars() {
        let raw = "\u{200B}รบกวนช่วยแก้บั๊ก\u{200B}ในไฟล์ `src/main.rs` ให้หน่อยได้ไหมครับบบ???";
        let res = optimize(raw);
        assert!(res.changed());
        assert!(res.saved_tokens() > 0);
        assert!(res.text.contains("`src/main.rs`"));
        assert!(res.text.contains("แก้บั๊ก"));
        assert!(!res.text.contains('\u{200B}'));
        assert!(!res.text.contains("รบกวน"));
        assert!(!res.text.contains("ครับ"));
        assert!(!res.text.contains("???"));
    }

    #[test]
    fn preserves_code_blocks_urls_and_attached_files() {
        let raw = concat!(
            "ช่วยดูโค้ดนี้หน่อยครับ\n",
            "```rust\nlet x = \"ครับหน่อย\";\n```\n",
            "<attached_file path=\"a.txt\">\nรบกวนนะครับ\n</attached_file>\n",
            "https://example.com/?a=1&b=2 ขอบคุณครับ"
        );
        let res = optimize(raw);
        assert!(res.text.contains("```rust\nlet x = \"ครับหน่อย\";\n```"));
        assert!(
            res.text
                .contains("<attached_file path=\"a.txt\">\nรบกวนนะครับ\n</attached_file>")
        );
        assert!(res.text.contains("https://example.com/?a=1&b=2"));
        assert!(!res.text.contains("ขอบคุณครับ"));
    }

    #[test]
    fn leaves_english_and_politeness_only_prompts_safe() {
        let en = "Please fix the bug in `src/lib.rs` right now.";
        assert_eq!(optimize(en).text, en);
        assert!(!optimize(en).changed());

        let polite = "ขอบคุณครับ";
        assert_eq!(optimize(polite).text, polite);
    }
}
