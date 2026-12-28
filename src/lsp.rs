use crate::{
    config::LanguageServer,
    editing::Change,
    process::executable,
    wire::Cancel,
    workspace::{Workspace, text_file},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

const LIMIT: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Default)]
enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

fn byte_offset(text: &str, line: usize, character: usize, encoding: Encoding) -> Result<usize> {
    let mut base = 0;
    for (index, raw) in text.split('\n').enumerate() {
        if index != line {
            base += raw.len() + 1;
            continue;
        }
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let mut units = 0;
        for (index, ch) in line.char_indices() {
            if units == character {
                return Ok(base + index);
            }
            units += match encoding {
                Encoding::Utf8 => ch.len_utf8(),
                Encoding::Utf16 => ch.len_utf16(),
                Encoding::Utf32 => 1,
            };
            ensure!(units <= character, "position splits a character");
        }
        ensure!(units == character, "position exceeds line length");
        return Ok(base + line.len());
    }
    bail!("position exceeds document length")
}

fn uri(path: &Path) -> Result<String> {
    Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|_| anyhow::anyhow!("invalid document path"))
}

fn server_messages(pipe: impl std::io::Read, send: mpsc::SyncSender<Value>) -> Result<()> {
    let mut reader = BufReader::new(pipe);
    loop {
        let mut headers = 0;
        let mut size = None;
        loop {
            let mut line = String::new();
            let count = std::io::Read::take(&mut reader, 8192).read_line(&mut line)?;
            if count == 0 {
                return Ok(());
            }
            ensure!(line.ends_with('\n'), "invalid LSP header");
            headers += count;
            ensure!(headers <= 8192, "LSP headers exceeded limit");
            if line.trim().is_empty() {
                break;
            }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("content-length")
            {
                size = Some(value.trim().parse::<usize>()?);
            }
        }
        let size = size
            .filter(|size| *size <= LIMIT)
            .context("invalid LSP content length")?;
        let mut bytes = vec![0; size];
        std::io::Read::read_exact(&mut reader, &mut bytes)?;
        let message = serde_json::from_slice(&bytes)?;
        if send.send(message).is_err() {
            return Ok(());
        }
    }
}

struct Server {
    child: Child,
    input: ChildStdin,
    output: Receiver<Value>,
    request: u64,
    encoding: Encoding,
    opened: HashMap<String, (u64, String)>,
    deadline: Duration,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(config: &LanguageServer, workspace: &Workspace, cancel: &Cancel) -> Result<Self> {
        let mut command = Command::new(executable(&config.program)?);
        command
            .args(&config.args)
            .current_dir(workspace.root())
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
            "RUSTUP_HOME",
            "CARGO_HOME",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let mut child = command.spawn().context("start language server")?;
        let input = child.stdin.take().context("language server stdin")?;
        let stdout = child.stdout.take().context("language server stdout")?;
        let (send, output) = mpsc::sync_channel(32);
        std::thread::spawn(move || {
            let _ = server_messages(stdout, send);
        });
        let mut server = Self {
            child,
            input,
            output,
            request: 0,
            encoding: Encoding::default(),
            opened: HashMap::new(),
            deadline: Duration::from_millis(config.timeout_ms.clamp(100, 120_000)),
        };
        let root_uri = uri(workspace.root())?;
        let initialize=server.call("initialize",json!({
            "processId":std::process::id(),"rootUri":root_uri,
            "workspaceFolders":[{"uri":root_uri,"name":workspace.root().file_name().unwrap_or_default().to_string_lossy()}],
            "capabilities":{"general":{"positionEncodings":["utf-8","utf-16","utf-32"]},"workspace":{"workspaceFolders":true,"applyEdit":false}}
        }),cancel)?;
        server.encoding = match initialize["capabilities"]["positionEncoding"].as_str() {
            Some("utf-8") => Encoding::Utf8,
            Some("utf-32") => Encoding::Utf32,
            _ => Encoding::Utf16,
        };
        server.notify("initialized", json!({}))?;
        Ok(server)
    }
    fn send(&mut self, value: Value) -> Result<()> {
        let message = value.to_string();
        ensure!(message.len() <= LIMIT, "LSP request exceeded local limit");
        write!(
            self.input,
            "Content-Length: {}\r\n\r\n{}",
            message.len(),
            message
        )?;
        self.input.flush()?;
        Ok(())
    }
    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params}))
    }
    fn call(&mut self, method: &str, params: Value, cancel: &Cancel) -> Result<Value> {
        cancel.check()?;
        self.request += 1;
        let id = self.request;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        let start = Instant::now();
        while start.elapsed() < self.deadline && !cancel.active() {
            match self.output.recv_timeout(Duration::from_millis(40)) {
                Ok(message) if message.get("method").is_some() && message.get("id").is_some() => {
                    let method = message["method"].as_str().unwrap_or_default();
                    let response = if method == "workspace/configuration" {
                        json!({"result":vec![Value::Null;message["params"]["items"].as_array().map_or(0,Vec::len).min(1000)]})
                    } else if matches!(
                        method,
                        "client/registerCapability" | "window/workDoneProgress/create"
                    ) {
                        json!({"result":null})
                    } else {
                        json!({"error":{"code":-32601,"message":"Unsupported client request"}})
                    };
                    let mut response = response;
                    response["jsonrpc"] = json!("2.0");
                    response["id"] = message["id"].clone();
                    self.send(response)?;
                }
                Ok(message) if message["id"] == id => {
                    ensure!(
                        message.get("error").is_none(),
                        "language server rejected {method}"
                    );
                    return Ok(message["result"].clone());
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("language server disconnected"),
            }
        }
        let _ = self.notify("$/cancelRequest", json!({"id":id}));
        cancel.check()?;
        bail!("language server timed out")
    }
    fn document(&mut self, uri: &str, language: &str, source: &str) -> Result<u64> {
        let hash = crate::editing::revision(source.as_bytes());
        if let Some((version, old)) = self.opened.get(uri) {
            if old == &hash {
                return Ok(*version);
            }
            let version = *version + 1;
            self.notify(
                "textDocument/didChange",
                json!({"textDocument":{"uri":uri,"version":version},
                "contentChanges":[{"text":source}]}),
            )?;
            self.opened.insert(uri.into(), (version, hash));
            return Ok(version);
        }
        ensure!(
            self.opened.len() < 256,
            "language server open-document limit reached"
        );
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument":{"uri":uri,"languageId":language,"version":1,"text":source}}),
        )?;
        self.opened.insert(uri.into(), (1, hash));
        Ok(1)
    }
}

#[derive(Default)]
pub struct Manager {
    servers: HashMap<String, Server>,
}

impl Manager {
    #[allow(clippy::too_many_arguments)]
    pub fn query(
        &mut self,
        configs: &BTreeMap<String, LanguageServer>,
        workspace: &Workspace,
        path: &str,
        operation: &str,
        line: usize,
        column: usize,
        cancel: &Cancel,
    ) -> Result<Value> {
        let mapping = match operation {
            "definition" => "textDocument/definition",
            "references" => "textDocument/references",
            "hover" => "textDocument/hover",
            "symbols" => "textDocument/documentSymbol",
            "diagnostics" => "textDocument/diagnostic",
            "implementation" => "textDocument/implementation",
            "format" => "textDocument/formatting",
            _ => bail!("unknown LSP operation"),
        };
        let source = workspace.read(path)?;
        self.query_document(
            configs,
            workspace,
            path,
            &source,
            mapping,
            line,
            column,
            Value::Null,
            cancel,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn query_document(
        &mut self,
        configs: &BTreeMap<String, LanguageServer>,
        workspace: &Workspace,
        path: &str,
        bytes: &[u8],
        method: &str,
        line: usize,
        column: usize,
        new_name: Value,
        cancel: &Cancel,
    ) -> Result<Value> {
        let extension = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .context("file has no extension")?;
        let config = configs
            .get(extension)
            .context("no language server configured for this extension")?;
        let source = text_file(bytes)?;
        let document = uri(&workspace.resolve(path, false)?)?;
        let positioned = !matches!(
            method,
            "textDocument/documentSymbol" | "textDocument/diagnostic" | "textDocument/formatting"
        );
        for retry in 0..2 {
            if !self.servers.contains_key(extension) {
                self.servers
                    .insert(extension.into(), Server::start(config, workspace, cancel)?);
            }
            let server = self
                .servers
                .get_mut(extension)
                .context("missing language server")?;
            server.document(&document, &config.language_id, source)?;
            let mut params = json!({"textDocument":{"uri":document}});
            if positioned {
                let row = line.checked_sub(1).context("line is one-based")?;
                let column = column.checked_sub(1).context("column is one-based")?;
                let offset = byte_offset(source, row, column, Encoding::Utf32)?;
                let start = source[..offset].rfind('\n').map_or(0, |n| n + 1);
                let prefix = &source[start..offset];
                let character = match server.encoding {
                    Encoding::Utf8 => prefix.len(),
                    Encoding::Utf16 => prefix.encode_utf16().count(),
                    Encoding::Utf32 => column,
                };
                params["position"] = json!({"line":row,"character":character});
            }
            if method == "textDocument/references" {
                params["context"] = json!({"includeDeclaration":true});
            }
            if method == "textDocument/formatting" {
                params["options"] = json!({"tabSize":4,"insertSpaces":true});
            }
            if method == "textDocument/rename" {
                params["newName"] = new_name.clone();
            }
            match server.call(method, params, cancel) {
                Ok(value) => return Ok(value),
                Err(error)
                    if retry == 0
                        && !cancel.active()
                        && error.to_string() == "language server disconnected" =>
                {
                    self.servers.remove(extension);
                }
                Err(error) => return Err(error),
            }
        }
        bail!("language server unavailable")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rename(
        &mut self,
        configs: &BTreeMap<String, LanguageServer>,
        workspace: &Workspace,
        path: &str,
        line: usize,
        column: usize,
        new_name: &str,
        cancel: &Cancel,
    ) -> Result<Vec<Change>> {
        let extension = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .context("file has no extension")?;
        let source = workspace.read(path)?;
        let text = text_file(&source)?;
        let cursor = byte_offset(
            text,
            line.checked_sub(1).context("line is one-based")?,
            column.checked_sub(1).context("column is one-based")?,
            Encoding::Utf32,
        )?;
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let start = text[..cursor]
            .rmatch_indices(|c: char| !word(c))
            .next()
            .map_or(0, |(index, c)| index + c.len());
        let end = text[cursor..]
            .find(|c: char| !word(c))
            .map_or(text.len(), |index| cursor + index);
        let old = &text[start..end];
        ensure!(
            !old.is_empty() && !new_name.is_empty() && new_name.chars().all(word),
            "rename requires ordinary identifiers"
        );
        let mut snapshots = HashMap::new();
        let mut total = 0;
        for entry in workspace.walk(None)?.flatten() {
            cancel.check()?;
            if !entry.file_type().is_some_and(|kind| kind.is_file())
                || entry.path().extension().and_then(|ext| ext.to_str()) != Some(extension)
            {
                continue;
            }
            let Some(relative) = workspace.relative(entry.path()) else {
                continue;
            };
            let Ok(bytes) = workspace.read(&relative) else {
                continue;
            };
            total += bytes.len();
            ensure!(
                snapshots.len() < 4096 && total <= 64 * 1024 * 1024,
                "rename source snapshot exceeds limit"
            );
            snapshots.insert(relative, bytes);
        }
        ensure!(
            snapshots.get(path) == Some(&source),
            "source is ignored by workspace or changed before rename"
        );
        let config = configs
            .get(extension)
            .context("no language server configured for this extension")?;
        if !self.servers.contains_key(extension) {
            self.servers
                .insert(extension.into(), Server::start(config, workspace, cancel)?);
        }
        let server = self
            .servers
            .get_mut(extension)
            .context("language server unavailable")?;
        for (relative, bytes) in &snapshots {
            cancel.check()?;
            if let Ok(text) = text_file(bytes)
                && text.contains(old)
            {
                let document = uri(&workspace.resolve(relative, false)?)?;
                server.document(&document, &config.language_id, text)?;
            }
        }
        let result = self.query_document(
            configs,
            workspace,
            path,
            &source,
            "textDocument/rename",
            line,
            column,
            json!(new_name),
            cancel,
        )?;
        let server = self
            .servers
            .get(extension)
            .context("language server unavailable")?;
        let mut documents: Vec<(String, Vec<Value>)> = Vec::new();
        for (uri, edits) in result["changes"].as_object().into_iter().flatten() {
            documents.push((
                uri.clone(),
                edits.as_array().context("invalid edits")?.clone(),
            ));
        }
        for edit in result["documentChanges"].as_array().into_iter().flatten() {
            let uri = edit["textDocument"]["uri"]
                .as_str()
                .context("resource operations are unsupported")?;
            if let Some(version) = edit["textDocument"]["version"].as_u64() {
                let resolved = Url::parse(uri)?
                    .to_file_path()
                    .map_err(|_| anyhow::anyhow!("rename target is not a local file"))?;
                let resolved = super::lsp::uri(&resolved.canonicalize()?)?;
                ensure!(
                    server
                        .opened
                        .get(&resolved)
                        .is_some_and(|(current, _)| *current == version),
                    "language server edit version changed (reported {version})"
                );
            }
            documents.push((
                uri.into(),
                edit["edits"]
                    .as_array()
                    .context("invalid document edits")?
                    .clone(),
            ));
        }
        ensure!(
            !documents.is_empty() && documents.len() <= 32,
            "rename returned no edits or exceeded the changeset limit"
        );
        let uri_root = Url::parse(&uri(workspace.root())?)?
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("invalid local workspace URI"))?;
        let mut changes = Vec::new();
        for (document, edits) in documents {
            let path = Url::parse(&document)?
                .to_file_path()
                .map_err(|_| anyhow::anyhow!("rename target is not a local file"))?;
            let relative = path
                .strip_prefix(&uri_root)
                .context("rename target is outside workspace")?
                .to_str()
                .context("rename target path is not UTF-8")?
                .replace('\\', "/");
            let before = snapshots
                .remove(&relative)
                .context("rename target was not snapshotted before request")?;
            let text = text_file(&before)?;
            let after = apply_edits(text, &edits, server.encoding, old, new_name)?;
            changes.push(Change {
                path: relative,
                before: Some(before),
                after: Some(after),
            });
        }
        Ok(changes)
    }
}

fn apply_edits(
    text: &str,
    edits: &[Value],
    encoding: Encoding,
    old: &str,
    new: &str,
) -> Result<Vec<u8>> {
    let mut offsets = Vec::new();
    for edit in edits {
        let range = &edit["range"];
        let position = |key: &str| -> Result<usize> {
            let line = range[key]["line"].as_u64().context("missing edit line")?;
            let col = range[key]["character"]
                .as_u64()
                .context("missing edit character")?;
            byte_offset(
                text,
                usize::try_from(line)?,
                usize::try_from(col)?,
                encoding,
            )
        };
        let (start, end) = (position("start")?, position("end")?);
        ensure!(
            start < end && &text[start..end] == old && edit["newText"] == new,
            "rename edit no longer matches the selected identifier"
        );
        offsets.push((start, end));
    }
    offsets.sort_unstable();
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end) in offsets {
        ensure!(start >= cursor, "overlapping rename edits");
        output.push_str(&text[cursor..start]);
        output.push_str(new);
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    Ok(output.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_encodings_handle_emoji_and_crlf() {
        let text = "a😀é\r\nβ";
        for (column, encoding) in [
            (5, Encoding::Utf8),
            (3, Encoding::Utf16),
            (2, Encoding::Utf32),
        ] {
            assert_eq!(byte_offset(text, 0, column, encoding).unwrap(), 5);
        }
        assert!(byte_offset(text, 0, 2, Encoding::Utf16).is_err());
        assert_eq!(
            byte_offset(text, 1, 1, Encoding::Utf16).unwrap(),
            text.len()
        );
    }

    #[test]
    fn rename_checks_selected_identifier_and_edits_utf16_positions() {
        let text = "😀 foo foo";
        let edit = |start, end| json!({"range":{"start":{"line":0,"character":start},"end":{"line":0,"character":end}},"newText":"bar"});
        assert_eq!(
            apply_edits(
                text,
                &[edit(3, 6), edit(7, 10)],
                Encoding::Utf16,
                "foo",
                "bar"
            )
            .unwrap(),
            "😀 bar bar".as_bytes()
        );
        assert!(
            apply_edits(
                text,
                &[edit(3, 6), edit(3, 6)],
                Encoding::Utf16,
                "foo",
                "bar"
            )
            .is_err()
        );
    }
}
