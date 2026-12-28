use crate::{config::McpServer, process::executable, wire::Cancel};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    time::{Duration, Instant},
};

const MAX_MESSAGE: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub struct Manager {
    clients: HashMap<String, Client>,
}

impl Manager {
    pub fn request(
        &mut self,
        alias: &str,
        config: &McpServer,
        cancel: &Cancel,
        action: impl FnOnce(&mut Client) -> Result<Value>,
    ) -> Result<Value> {
        cancel.check()?;
        let result = match self.clients.entry(alias.to_owned()) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if entry.get_mut().child.try_wait()?.is_some() {
                    entry.insert(Client::connect(config, cancel)?);
                }
                action(entry.get_mut())
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                action(entry.insert(Client::connect(config, cancel)?))
            }
        };
        if result.is_err() {
            self.clients.remove(alias);
        }
        result
    }
}

pub struct Client {
    child: Child,
    input: SyncSender<String>,
    output: Receiver<Value>,
    next_id: u64,
    deadline: Duration,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_lines(pipe: impl std::io::Read, send: mpsc::SyncSender<Value>) -> Result<()> {
    let mut reader = BufReader::new(pipe);
    loop {
        let mut line = String::new();
        let n = std::io::Read::take(&mut reader, MAX_MESSAGE as u64).read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        ensure!(line.ends_with('\n'), "MCP message exceeded limit");
        if let Ok(value) = serde_json::from_str::<Value>(line.trim())
            && send.send(value).is_err()
        {
            return Ok(());
        }
    }
}

impl Client {
    pub fn connect(config: &McpServer, cancel: &Cancel) -> Result<Self> {
        let mut command = Command::new(executable(&config.program)?);
        command
            .args(&config.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env_clear();
        for key in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "SYSTEMROOT",
            "APPDATA",
            "LOCALAPPDATA",
            "TMPDIR",
            "TEMP",
            "TMP",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        for key in &config.env_vars {
            ensure!(
                crate::config::valid_env_name(key),
                "invalid MCP environment variable name"
            );
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        cancel.check()?;
        let mut child = command.spawn().context("start MCP server")?;
        let mut stdin = child.stdin.take().context("MCP stdin unavailable")?;
        let stdout = child.stdout.take().context("MCP stdout unavailable")?;
        let (input, pending) = mpsc::sync_channel::<String>(2);
        std::thread::spawn(move || {
            while let Ok(encoded) = pending.recv() {
                if writeln!(stdin, "{encoded}")
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let (send, output) = mpsc::sync_channel(32);
        std::thread::spawn(move || {
            let _ = read_lines(stdout, send);
        });
        let mut client = Self {
            child,
            input,
            output,
            next_id: 0,
            deadline: Duration::from_millis(config.timeout_ms.clamp(100, 120_000)),
        };
        let _ = client.call(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "zyra", "version": env!("CARGO_PKG_VERSION")}
            }),
            cancel,
        )?;
        client.notify("notifications/initialized", json!({}))?;
        Ok(client)
    }

    fn send(&mut self, value: &Value) -> Result<()> {
        let encoded = value.to_string();
        ensure!(encoded.len() <= MAX_MESSAGE, "MCP request exceeds limit");
        self.input
            .try_send(encoded)
            .context("MCP input unavailable")
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    pub fn call(&mut self, method: &str, params: Value, cancel: &Cancel) -> Result<Value> {
        cancel.check()?;
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let start = Instant::now();
        while start.elapsed() < self.deadline && !cancel.active() {
            match self.output.recv_timeout(Duration::from_millis(40)) {
                Ok(msg) if msg["id"] == id => {
                    ensure!(msg.get("error").is_none(), "MCP server rejected {method}");
                    return Ok(msg["result"].clone());
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("MCP server disconnected"),
            }
        }
        cancel.check()?;
        bail!("MCP server timed out")
    }

    pub fn list_tools(&mut self, cursor: Option<&str>, cancel: &Cancel) -> Result<Value> {
        let params = cursor.map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
        let result = self.call("tools/list", params, cancel)?;
        ensure!(result["tools"].is_array(), "invalid MCP tool list");
        Ok(result)
    }

    pub fn call_tool(&mut self, name: &str, arguments: Value, cancel: &Cancel) -> Result<Value> {
        self.call(
            "tools/call",
            json!({"name": name, "arguments": arguments}),
            cancel,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_newline_framed_json_rpc_messages() {
        let data = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[]}}\n";
        let (send, recv) = mpsc::sync_channel(4);
        read_lines(data.as_slice(), send).unwrap();
        let msg = recv.recv().unwrap();
        assert_eq!(msg["id"], 1);
        assert_eq!(msg["result"]["tools"], json!([]));
    }
}
