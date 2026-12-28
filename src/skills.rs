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
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let (path, name) = if kind.is_dir() {
                (
                    path.join("SKILL.md"),
                    path.file_name().and_then(|name| name.to_str()),
                )
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "md") {
                (
                    path.clone(),
                    path.file_stem().and_then(|name| name.to_str()),
                )
            } else {
                continue;
            };
            if let Some(name) = name
                && let Ok(skill) = load_skill(&path, name)
                && seen.insert(skill.name.to_ascii_lowercase())
            {
                skills.push(skill);
            }
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

fn load_skill(path: &Path, fallback_name: &str) -> Result<Skill> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        !meta.file_type().is_symlink() && meta.is_file() && meta.len() <= MAX_SKILL_BYTES,
        "invalid skill file"
    );
    let raw = fs::read_to_string(path)?;
    let (mut name, mut description, body) = (fallback_name.to_owned(), String::new(), raw.as_str());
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

pub fn find(workspace_root: &Path, config_dir: &Path, name: &str) -> Result<Skill> {
    discover(workspace_root, config_dir)
        .into_iter()
        .find(|skill| skill.name.eq_ignore_ascii_case(name))
        .with_context(|| format!("skill not found: {name}. Use /skills to list installed skills"))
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

    #[test]
    fn workspace_skill_directories_override_user_skills() {
        let ws = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let project_skill = ws.path().join(".zyra/skills/review/SKILL.md");
        let user_skill = cfg.path().join("skills/review.md");
        for (path, body) in [
            (&project_skill, "Workspace review."),
            (&user_skill, "User review."),
        ] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        let found = discover(ws.path(), cfg.path());
        assert_eq!(found.len(), 1);
        let review = find(ws.path(), cfg.path(), "REVIEW").unwrap();
        assert_eq!(review.path, project_skill);
        assert_eq!(review.body, "Workspace review.");
    }
}
