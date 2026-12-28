use crate::config::Mode;
use anyhow::{Result, ensure};
use serde::Serialize;
use std::time::{Duration, Instant};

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

fn mode_rank(mode: Mode) -> u8 {
    match mode {
        Mode::Plan => 0,
        Mode::Ask => 1,
        Mode::AcceptEdits => 2,
        Mode::Auto => 3,
        Mode::Yolo => 4,
    }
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

    pub fn status(&self) -> serde_json::Value {
        serde_json::json!({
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
}
