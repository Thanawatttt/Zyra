use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl Call {
    pub fn args(&self) -> Result<Value> {
        let value: Value =
            serde_json::from_str(&self.arguments).context("tool arguments are invalid JSON")?;
        if !value.is_object() {
            bail!("tool arguments must be an object");
        }
        Ok(value)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Call>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// Optional collapsed visual representation (never sent to providers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
}

impl Message {
    pub fn new(role: &str, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            calls: vec![],
            call_id: None,
            display: None,
        }
    }

    pub fn with_display(role: &str, content: impl Into<String>, display: Option<String>) -> Self {
        Self {
            display,
            ..Self::new(role, content)
        }
    }

    pub fn tool(id: &str, result: &Value) -> Self {
        Self {
            call_id: Some(id.into()),
            ..Self::new("tool", result.to_string())
        }
    }

    pub fn chat_json(&self) -> Value {
        let mut value = json!({"role": self.role, "content": self.content});
        if !self.calls.is_empty() {
            value["tool_calls"] = json!(
                self.calls
                    .iter()
                    .map(|call| json!({
                        "id": call.id, "type":"function",
                        "function":{"name":call.name,"arguments":call.arguments}
                    }))
                    .collect::<Vec<_>>()
            );
        }
        if let Some(id) = &self.call_id {
            value["tool_call_id"] = json!(id);
        }
        value
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}

#[derive(Default)]
struct Control {
    cancelled: AtomicBool,
    retry_now: AtomicBool,
}

#[derive(Clone, Default)]
pub struct Cancel(Arc<Control>);

impl Cancel {
    pub fn set(&self) {
        self.0.cancelled.store(true, Ordering::Release);
    }

    pub fn active(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    pub fn retry_now(&self) {
        self.0.retry_now.store(true, Ordering::Release);
    }

    pub fn take_retry(&self) -> bool {
        self.0.retry_now.swap(false, Ordering::AcqRel)
    }

    pub fn check(&self) -> Result<()> {
        if self.active() {
            bail!("cancelled");
        }
        Ok(())
    }
}
