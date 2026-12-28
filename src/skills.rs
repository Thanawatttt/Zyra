use crate::workspace::preview;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_SKILL_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub body: String,
}

pub fn discover(workspace_root: &Path, config_dir: &Path) -> Vec<Skill> {
    let mut skills = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dir in [
        workspace_root.join(".zyra").join("skills"),
        config_dir.join("skills"),
    ] {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            if let Ok(skill) = load_skill(&path)
                && seen.insert(skill.name.to_ascii_lowercase())
            {
                skills.push(skill);
            }
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

fn load_skill(path: &Path) -> Result<Skill> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        !meta.file_type().is_symlink() && meta.is_file() && meta.len() <= MAX_SKILL_BYTES,
        "invalid skill file"
    );
    let raw = fs::read_to_string(path)?;
    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .context("invalid skill filename")?
        .to_owned();
    let (mut name, mut description, body) = (fallback_name, String::new(), raw.as_str());
    let body = if let Some(rest) = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"))
        && let Some((front, body)) = rest
            .split_once("\n---\n")
            .or_else(|| rest.split_once("\r\n---\r\n"))
    {
        for line in front.lines() {
            if let Some((key, value)) = line.split_once(':') {
                let value = value.trim().trim_matches('"').trim_matches('\'');
                match key.trim() {
                    "name" if !value.is_empty() => name = value.to_owned(),
                    "description" => description = preview(value, 200).to_owned(),
                    _ => {}
                }
            }
        }
        body.trim()
    } else {
        body.trim()
    };
    Ok(Skill {
        name,
        description,
        path: path.to_path_buf(),
        body: preview(body, 16_000).to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_and_parses_frontmatter_skills() {
        let ws = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let dir = ws.path().join(".zyra/skills");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("review.md"),
            "---\nname: code-review\ndescription: Check invariants\n---\nInspect tests first.\n",
        )
        .unwrap();
        let found = discover(ws.path(), cfg.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "code-review");
        assert_eq!(found[0].description, "Check invariants");
        assert_eq!(found[0].body, "Inspect tests first.");
    }
}
