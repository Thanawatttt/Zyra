use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

/// Handle one newline-delimited JSON-RPC 2.0 ACP request and return an optional response object.
pub fn handle_message(line: &str, on_prompt: impl FnMut(&str) -> Result<String>) -> Option<Value> {
    let request: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {"code": -32700, "message": "parse error"}
            }));
        }
    };
    let id = request.get("id")?.clone();
    let method = request["method"].as_str().unwrap_or_default();
    let outcome = match method {
        "initialize" => Ok(json!({
            "protocolVersion": 1,
            "agentInfo": {"name": "zyra", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"prompts": true, "streaming": false}
        })),
        "session/new" => Ok(json!({"sessionId": crate::store::id()})),
        "session/cancel" => Ok(json!({"cancelled": true})),
        "session/prompt" => {
            let prompt = request["params"]["prompt"]
                .as_str()
                .or_else(|| request["params"]["text"].as_str())
                .context("expected params.prompt string");
            prompt
                .and_then(on_prompt)
                .map(|reply| json!({"output": reply}))
        }
        _ => Err(anyhow::anyhow!("method not found: {method}")),
    };
    Some(match outcome {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(err) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32602, "message": err.to_string()}
        }),
    })
}

pub fn serve(
    reader: impl BufRead,
    mut writer: impl Write,
    mut on_prompt: impl FnMut(&str) -> Result<String>,
) -> Result<()> {
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(response) = handle_message(&line, &mut on_prompt) {
            writeln!(writer, "{response}")?;
            writer.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_acp_initialize_and_prompt() {
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"session/prompt\",\"params\":{\"prompt\":\"hi\"}}\n"
        );
        let mut output = Vec::new();
        serve(input.as_bytes(), &mut output, |prompt| {
            Ok(format!("echo:{prompt}"))
        })
        .unwrap();
        let text = String::from_utf8(output).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["result"]["agentInfo"]["name"], "zyra");
        assert_eq!(lines[1]["result"]["output"], "echo:hi");
    }
}
