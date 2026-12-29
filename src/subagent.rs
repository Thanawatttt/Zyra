use crate::config::Mode;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Research,
    Review,
    Verify,
    Coder,
}

impl Role {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "research" | "explore" | "search" => Some(Self::Research),
            "review" | "audit" => Some(Self::Review),
            "verify" | "test" | "check" => Some(Self::Verify),
            "coder" | "edit" | "implement" | "fix" => Some(Self::Coder),
            _ => None,
        }
    }

    pub fn infer(task: &str) -> Self {
        let lower = task.to_ascii_lowercase();
        if [
            "review",
            "audit",
            "bug",
            "security",
            "check diff",
            "inspect pr",
        ]
        .iter()
        .any(|k| lower.contains(k))
        {
            Self::Review
        } else if [
            "run test",
            "cargo test",
            "clippy",
            "verify",
            "build check",
            "lint",
        ]
        .iter()
        .any(|k| lower.contains(k))
        {
            Self::Verify
        } else if [
            "implement",
            "refactor",
            "edit ",
            "rewrite",
            "create file",
            "fix ",
        ]
        .iter()
        .any(|k| lower.contains(k))
        {
            Self::Coder
        } else {
            Self::Research
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Review => "review",
            Self::Verify => "verify",
            Self::Coder => "coder",
        }
    }

    pub fn is_readonly(self) -> bool {
        matches!(self, Self::Research | Self::Review)
    }

    pub fn max_mode(self) -> Mode {
        match self {
            Self::Research | Self::Review => Mode::Plan,
            Self::Verify | Self::Coder => Mode::Yolo,
        }
    }

    pub fn allowed_tools(self) -> &'static [&'static str] {
        match self {
            Self::Research | Self::Review => &["explore", "search", "read", "batch", "checkpoint"],
            Self::Verify => &["explore", "search", "read", "execute", "verify"],
            Self::Coder => &[
                "explore",
                "search",
                "read",
                "edit",
                "refactor",
                "verify",
                "checkpoint",
            ],
        }
    }

    pub fn system_prompt(self) -> &'static str {
        match self {
            Self::Research => {
                "You are a focused read-only research subagent. Use explore, search, read, and batch to locate exact files, symbols, and facts. Return a concise, factual summary with file paths and line numbers. Never modify files."
            }
            Self::Review => {
                "You are a focused read-only code review subagent. Inspect code carefully for correctness bugs, edge cases, security issues, and missing tests. Return prioritized, concrete findings with file paths and line numbers."
            }
            Self::Verify => {
                "You are a focused verification subagent. Run targeted build, lint, or test commands with execute/verify and summarize exact pass/fail results and root causes concisely."
            }
            Self::Coder => {
                "You are a focused coding subagent. Perform only the delegated edits using full file revisions and fresh line anchors, verify your changes when possible, and return a brief summary of changed files and checkpoints."
            }
        }
    }

    pub fn default_budget(self, parent_mode: Mode, max_rounds_override: Option<usize>) -> Budget {
        let ceiling = min_mode(parent_mode, self.max_mode());
        let max_rounds = max_rounds_override
            .unwrap_or(match self {
                Self::Research | Self::Review => 8,
                Self::Verify | Self::Coder => 10,
            })
            .clamp(1, 20);
        Budget {
            max_rounds,
            max_tokens: 24_000,
            max_wall_ms: 90_000,
            mode: ceiling,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Budget {
    pub max_rounds: usize,
    pub max_tokens: u64,
    pub max_wall_ms: u64,
    pub mode: Mode,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_rounds: 8,
            max_tokens: 16_000,
            max_wall_ms: 60_000,
            mode: Mode::Plan,
        }
    }
}

pub fn mode_rank(mode: Mode) -> u8 {
    match mode {
        Mode::Plan => 0,
        Mode::Ask => 1,
        Mode::AcceptEdits => 2,
        Mode::Auto => 3,
        Mode::Yolo => 4,
    }
}

pub fn min_mode(a: Mode, b: Mode) -> Mode {
    if mode_rank(a) <= mode_rank(b) { a } else { b }
}

pub struct Guard {
    budget: Budget,
    started: Instant,
    rounds: usize,
    tokens: u64,
}

impl Guard {
    pub fn new(parent_mode: Mode, mut budget: Budget) -> Result<Self> {
        ensure!(
            mode_rank(budget.mode) <= mode_rank(parent_mode),
            "subagent permission mode cannot exceed parent mode"
        );
        ensure!(
            budget.max_rounds > 0 && budget.max_tokens > 0 && budget.max_wall_ms > 0,
            "subagent budget must be positive"
        );
        budget.max_rounds = budget.max_rounds.min(50);
        Ok(Self {
            budget,
            started: Instant::now(),
            rounds: 0,
            tokens: 0,
        })
    }

    pub fn mode(&self) -> Mode {
        self.budget.mode
    }

    pub fn consume(&mut self, tokens: u64) -> Result<()> {
        ensure!(
            self.started.elapsed() < Duration::from_millis(self.budget.max_wall_ms),
            "subagent wall-time budget exceeded"
        );
        ensure!(
            self.rounds < self.budget.max_rounds,
            "subagent round budget exceeded"
        );
        self.rounds += 1;
        self.tokens = self.tokens.saturating_add(tokens);
        ensure!(
            self.tokens <= self.budget.max_tokens,
            "subagent token budget exceeded"
        );
        Ok(())
    }

    pub fn status(&self) -> Value {
        json!({
            "mode": format!("{:?}", self.budget.mode),
            "rounds_used": self.rounds,
            "rounds_max": self.budget.max_rounds,
            "tokens_used": self.tokens,
            "tokens_max": self.budget.max_tokens,
            "elapsed_ms": self.started.elapsed().as_millis() as u64,
            "wall_max_ms": self.budget.max_wall_ms,
        })
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RunRecord {
    pub id: String,
    pub role: String,
    pub task: String,
    pub status: String,
    pub rounds: usize,
    pub tokens: u64,
    pub elapsed_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_permission_ceiling_and_budgets() {
        assert!(
            Guard::new(
                Mode::Plan,
                Budget {
                    mode: Mode::AcceptEdits,
                    ..Budget::default()
                }
            )
            .is_err()
        );
        let mut guard = Guard::new(
            Mode::Ask,
            Budget {
                max_rounds: 2,
                max_tokens: 100,
                max_wall_ms: 5_000,
                mode: Mode::Plan,
            },
        )
        .unwrap();
        assert!(guard.consume(60).is_ok());
        assert!(guard.consume(50).is_err());
    }

    #[test]
    fn infers_roles_and_caps_readonly_permissions() {
        assert_eq!(Role::infer("Review src/auth.rs for bugs"), Role::Review);
        assert_eq!(Role::infer("Run cargo test and clippy"), Role::Verify);
        assert_eq!(Role::infer("Implement retry backoff"), Role::Coder);
        assert_eq!(Role::infer("Where is config loaded?"), Role::Research);

        let b = Role::Research.default_budget(Mode::Yolo, None);
        assert_eq!(b.mode, Mode::Plan);
        assert!(Role::Research.is_readonly());
        assert!(!Role::Research.allowed_tools().contains(&"edit"));
        assert!(!Role::Coder.allowed_tools().contains(&"subagent"));
        assert_eq!(Role::Coder.default_budget(Mode::Ask, None).mode, Mode::Ask);
    }
}
