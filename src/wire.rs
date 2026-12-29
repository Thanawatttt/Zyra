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
pub struct Attachment {
    pub path: String,
    pub kind: String,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

impl Message {
    pub fn new(role: &str, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            calls: vec![],
            call_id: None,
            display: None,
            attachments: vec![],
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

    pub fn has_image_attachments(&self) -> bool {
        self.attachments
            .iter()
            .any(|a| a.kind == "image" && a.data.is_some())
    }

    pub fn chat_json(&self) -> Value {
        let content = if self.has_image_attachments() {
            let mut parts = Vec::new();
            if !self.content.is_empty() {
                parts.push(json!({"type": "text", "text": self.content}));
            }
            for att in &self.attachments {
                if att.kind == "image"
                    && let Some(data) = &att.data
                {
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": {"url": format!("data:{};base64,{data}", att.mime)}
                    }));
                }
            }
            json!(parts)
        } else {
            json!(self.content)
        };
        let mut value = json!({"role": self.role, "content": content});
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

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
