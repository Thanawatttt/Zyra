use crate::{
    config::{Model, Provider, ProviderKind, Retry},
    wire::{Call, Cancel, Message, Usage},
};
use reqwest::{Client, Response, StatusCode, Url, header};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    io::{BufRead, BufReader, Read},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub enum Failure {
    Temporary(String, Option<Duration>),
    Permanent(String),
    Overflow,
    Cancelled,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Temporary(reason, _) | Self::Permanent(reason) => f.write_str(reason),
            Self::Overflow => f.write_str("provider context window exceeded"),
            Self::Cancelled => f.write_str("cancelled"),
        }
    }
}
impl std::error::Error for Failure {}

type Result<T> = std::result::Result<T, Failure>;

pub enum Notice<'a> {
    Requesting,
    Reasoning(&'a str),
    Delta(&'a str),
    Reset,
    Retry { attempt: u32, delay: Duration },
}

pub struct Backend {
    endpoint: Url,
    provider: Provider,
    client: Client,
    runtime: tokio::runtime::Runtime,
}

fn wait<T>(
    runtime: &tokio::runtime::Runtime,
    cancel: &Cancel,
    pending: impl Future<Output = T>,
) -> Result<T> {
    runtime.block_on(async {
        let mut pending = std::pin::pin!(pending);
        loop {
            if cancel.active() {
                return Err(Failure::Cancelled);
            }
            if let Ok(result) =
                tokio::time::timeout(Duration::from_millis(40), pending.as_mut()).await
            {
                return Ok(result);
            }
        }
    })
}

struct Body<'a> {
    response: Response,
    runtime: &'a tokio::runtime::Runtime,
    cancel: &'a Cancel,
    chunk: Box<dyn BufRead>,
}

impl Read for Body<'_> {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        loop {
            let read = self.chunk.read(output)?;
            if read != 0 {
                return Ok(read);
            }
            let chunk = wait(self.runtime, self.cancel, self.response.chunk())
                .map_err(std::io::Error::other)?
                .map_err(|_| std::io::Error::other("provider body interrupted"))?;
            match chunk {
                Some(chunk) => self.chunk = Box::new(std::io::Cursor::new(chunk)),
                None => return Ok(0),
            }
        }
    }
}

pub fn web_search(
    config: &crate::config::WebSearch,
    query: &str,
    limit: usize,
    cancel: &Cancel,
) -> anyhow::Result<Value> {
    use crate::config::WebSearchProvider;
    use anyhow::{Context, ensure};
    let read_key = |required: bool| -> anyhow::Result<Option<String>> {
        let Some(name) = config.api_key_env.as_deref().filter(|s| !s.is_empty()) else {
            if required {
                anyhow::bail!("set api_key_env in [web_search] for this provider");
            }
            return Ok(None);
        };
        ensure!(
            crate::config::valid_env_name(name),
            "invalid web search API key variable name"
        );
        let value = std::env::var(name)
            .ok()
            .filter(|key| !key.trim().is_empty());
        if required && value.is_none() {
            return Err(anyhow::anyhow!("set {name} to use web search"));
        }
        Ok(value)
    };
    let parse_base = |default_url: &str| -> anyhow::Result<Url> {
        let raw = config
            .base_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_url);
        let url = Url::parse(raw.trim()).context("invalid web search base_url")?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "web search base_url must be HTTP(S) without credentials, query or fragment"
        );
        Ok(url)
    };
    match config.kind {
        WebSearchProvider::Brave => {
            let key = read_key(true)?.unwrap_or_default();
            let url = parse_base("https://api.search.brave.com/res/v1/web/search")?;
            search_request(url, &key, query, limit, cancel)
        }
        WebSearchProvider::Searxng => {
            let raw = config
                .base_url
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .context("set base_url in [web_search] for searxng")?;
            let mut url = parse_base(raw)?;
            let mut path = url.path().trim_end_matches('/').to_owned();
            if !path.ends_with("/search") {
                path.push_str("/search");
                url.set_path(&path);
            }
            let key = read_key(false)?;
            search_searxng(url, key.as_deref(), query, limit, cancel)
        }
        WebSearchProvider::Duckduckgo => {
            let url = parse_base("https://html.duckduckgo.com/html/")?;
            search_duckduckgo(url, query, limit, cancel)
        }
    }
}

fn fetch_search_body(
    runtime: &tokio::runtime::Runtime,
    request: reqwest::RequestBuilder,
    cancel: &Cancel,
) -> anyhow::Result<Vec<u8>> {
    use anyhow::{Context, ensure};
    let response = wait(runtime, cancel, async { request.send().await })?
        .map_err(|error| error.without_url())
        .context("web search request failed")?;
    ensure!(
        response.status().is_success(),
        "web search returned HTTP {}",
        response.status().as_u16()
    );
    let body = Body {
        response,
        runtime,
        cancel,
        chunk: Box::new(std::io::empty()),
    };
    let mut raw = Vec::new();
    const MAX_SEARCH_BYTES: u64 = 512 * 1024;
    body.take(MAX_SEARCH_BYTES + 1).read_to_end(&mut raw)?;
    ensure!(
        raw.len() as u64 <= MAX_SEARCH_BYTES,
        "web search response too large"
    );
    Ok(raw)
}

fn search_request(
    mut url: Url,
    key: &str,
    query: &str,
    limit: usize,
    cancel: &Cancel,
) -> anyhow::Result<Value> {
    use anyhow::Context;
    cancel.check()?;
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("count", &limit.to_string())
        .append_pair("text_decorations", "false");
    let mut token = header::HeaderValue::from_str(key).context("invalid web search API key")?;
    token.set_sensitive(true);
    let request = client
        .get(url)
        .header(header::ACCEPT, "application/json")
        .header("X-Subscription-Token", token);
    let raw = fetch_search_body(&runtime, request, cancel)?;
    let document = serde_json::from_slice(&raw).context("invalid web search response")?;
    Ok(json!({"query": query, "results": web_results(&document, limit)}))
}

fn search_searxng(
    mut url: Url,
    key: Option<&str>,
    query: &str,
    limit: usize,
    cancel: &Cancel,
) -> anyhow::Result<Value> {
    use anyhow::Context;
    cancel.check()?;
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("format", "json");
    let mut request = client.get(url).header(header::ACCEPT, "application/json");
    if let Some(key) = key.filter(|k| !k.is_empty()) {
        let mut token = header::HeaderValue::from_str(&format!("Bearer {key}"))
            .context("invalid web search API key")?;
        token.set_sensitive(true);
        request = request.header(header::AUTHORIZATION, token);
    }
    let raw = fetch_search_body(&runtime, request, cancel)?;
    let document: Value = serde_json::from_slice(&raw).context("invalid SearXNG JSON response")?;
    let results = document["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let link = item["url"].as_str()?;
            let title = item["title"].as_str()?;
            let snippet = item["content"]
                .as_str()
                .or_else(|| item["snippet"].as_str())
                .unwrap_or_default();
            safe_search_result(title, link, snippet)
        })
        .take(limit)
        .collect::<Vec<_>>();
    Ok(json!({"query": query, "provider": "searxng", "results": results}))
}

fn search_duckduckgo(
    mut url: Url,
    query: &str,
    limit: usize,
    cancel: &Cancel,
) -> anyhow::Result<Value> {
    cancel.check()?;
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    url.query_pairs_mut().append_pair("q", query);
    let request = client.get(url).header(header::ACCEPT, "text/html").header(
        header::USER_AGENT,
        format!("zyra/{}", env!("CARGO_PKG_VERSION")),
    );
    let raw = fetch_search_body(&runtime, request, cancel)?;
    let html = String::from_utf8_lossy(&raw);
    let lower = html.to_ascii_lowercase();
    if lower.contains("anomaly-modal")
        || lower.contains("g-recaptcha")
        || lower.contains("h-captcha")
        || lower.contains("bots use duckduckgo")
        || lower.contains("verify you are human")
    {
        anyhow::bail!(
            "DuckDuckGo returned a bot challenge; configure SearXNG or Brave in [web_search]"
        );
    }
    Ok(json!({
        "query": query,
        "provider": "duckduckgo",
        "results": parse_duckduckgo_html(&html, limit),
    }))
}

fn parse_duckduckgo_html(html: &str, limit: usize) -> Vec<Value> {
    let link_re = regex::Regex::new(
        r#"(?is)<a[^>]*class="[^"]*result__a[^"]*"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#,
    )
    .expect("valid link regex");
    let snippet_re = regex::Regex::new(
        r#"(?is)<(?:a|div)[^>]*class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</(?:a|div)>"#,
    )
    .expect("valid snippet regex");
    let tag_re = regex::Regex::new(r"(?is)<[^>]+>").expect("valid tag regex");
    let matches: Vec<_> = link_re.captures_iter(html).collect();
    let mut results = Vec::new();
    for (idx, cap) in matches.iter().enumerate() {
        let full = cap.get(0).unwrap();
        let next_start = matches
            .get(idx + 1)
            .and_then(|c| c.get(0))
            .map_or(html.len(), |m| m.start());
        let region = &html[full.end()..next_start];
        let raw_href = decode_html_entities(&cap[1]);
        let target_url = unwrap_ddg_redirect(&raw_href);
        let raw_title = tag_re.replace_all(&cap[2], "");
        let title = decode_html_entities(&raw_title);
        let snippet = snippet_re
            .captures(region)
            .map(|sc| {
                let plain = tag_re.replace_all(&sc[1], "");
                decode_html_entities(&plain)
            })
            .unwrap_or_default();
        if let Some(entry) = safe_search_result(&title, &target_url, &snippet) {
            results.push(entry);
            if results.len() >= limit {
                break;
            }
        }
    }
    results
}

fn unwrap_ddg_redirect(href: &str) -> String {
    let full = if let Some(rest) = href.strip_prefix("//") {
        format!("https://{rest}")
    } else if href.starts_with('/') {
        format!("https://duckduckgo.com{href}")
    } else {
        href.to_owned()
    };
    if let Ok(parsed) = Url::parse(&full)
        && parsed.path() == "/l/"
        && let Some((_, target)) = parsed.query_pairs().find(|(k, _)| k == "uddg")
    {
        return target.into_owned();
    }
    full
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|i| *i <= 10) {
            let entity = &after[..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                s if s.starts_with("#x") || s.starts_with("#X") => u32::from_str_radix(&s[2..], 16)
                    .ok()
                    .and_then(char::from_u32),
                s if s.starts_with('#') => s[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn safe_search_result(title: &str, link: &str, snippet: &str) -> Option<Value> {
    use crate::workspace::preview;
    let url = Url::parse(link).ok()?;
    let title = title.trim();
    if title.is_empty()
        || link.len() > 2048
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(json!({
        "title": preview(title, 250),
        "url": url.as_str(),
        "snippet": preview(snippet.trim(), 800),
    }))
}

fn web_results(document: &Value, limit: usize) -> Vec<Value> {
    document["web"]["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|result| {
            let link = result["url"].as_str()?;
            let title = result["title"].as_str()?;
            let snippet = result["description"].as_str().unwrap_or_default();
            safe_search_result(title, link, snippet)
        })
        .take(limit)
        .collect()
}

impl Backend {
    pub fn new(provider: &Provider, retry: &Retry) -> anyhow::Result<Self> {
        let mut endpoint =
            Url::parse(&provider.base_url).map_err(|_| anyhow::anyhow!("invalid provider URL"))?;
        anyhow::ensure!(
            matches!(endpoint.scheme(), "https" | "http")
                && endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.query().is_none()
                && endpoint.fragment().is_none(),
            "provider URL must be HTTP(S) without credentials, query or fragment"
        );
        let suffix = match provider.kind {
            ProviderKind::OpenaiCompatible => "/chat/completions",
            ProviderKind::OpenaiResponses => "/responses",
            ProviderKind::Anthropic => "/messages",
        };
        if !endpoint.path().trim_end_matches('/').ends_with(suffix) {
            let path = format!("{}{suffix}", endpoint.path().trim_end_matches('/'));
            endpoint.set_path(&path);
        }
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_millis(retry.connect_timeout_ms.max(1)))
            .read_timeout(Duration::from_millis(retry.stream_idle_timeout_ms.max(1)))
            .timeout(Duration::from_millis(
                retry.budget_ms.max(retry.stream_idle_timeout_ms).max(1),
            ))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(proxy) = &provider.proxy {
            builder = builder.proxy(
                reqwest::Proxy::all(proxy)
                    .map_err(|_| anyhow::anyhow!("invalid provider proxy"))?,
            );
        }
        Ok(Self {
            provider: provider.clone(),
            endpoint,
            client: builder.build()?,
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?,
        })
    }

    pub fn models_url(&self) -> anyhow::Result<Url> {
        let mut url = Url::parse(&self.provider.base_url)
            .map_err(|_| anyhow::anyhow!("invalid provider URL"))?;
        anyhow::ensure!(
            matches!(url.scheme(), "https" | "http")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "provider URL must be HTTP(S) without credentials, query or fragment"
        );
        let mut path = url.path().trim_end_matches('/').to_owned();
        for suffix in ["/chat/completions", "/responses", "/messages", "/models"] {
            if let Some(stripped) = path.strip_suffix(suffix) {
                path = stripped.to_owned();
                break;
            }
        }
        path.push_str("/models");
        url.set_path(&path);
        Ok(url)
    }

    pub fn fetch_models(&self, cancel: &Cancel) -> Result<Vec<String>> {
        let key = self
            .provider
            .key()
            .map_err(|e| Failure::Permanent(e.to_string()))?;
        self.fetch_models_with_key(key.as_deref(), cancel)
    }

    pub fn fetch_models_with_key(
        &self,
        key_override: Option<&str>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        let url = self
            .models_url()
            .map_err(|e| Failure::Permanent(e.to_string()))?;
        let mut request = self.client.get(url);
        if let Some(key) = key_override.filter(|k| !k.is_empty()) {
            request = match self.provider.kind {
                ProviderKind::Anthropic => request.header("x-api-key", key),
                _ => request.bearer_auth(key),
            };
        }
        if matches!(self.provider.kind, ProviderKind::Anthropic) {
            request = request.header("anthropic-version", "2023-06-01");
        }
        for (name, value) in &self.provider.headers {
            request = request.header(name, value);
        }
        let response =
            wait(&self.runtime, cancel, async { request.send().await })?.map_err(|_| {
                Failure::Temporary("failed to reach provider /models endpoint".into(), None)
            })?;
        let status = response.status();
        let headers = response.headers().clone();
        let body = Body {
            response,
            runtime: &self.runtime,
            cancel,
            chunk: Box::new(std::io::empty()),
        };
        if !status.is_success() {
            return Err(http_error(status, &headers, body));
        }
        let mut raw = Vec::new();
        body.take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut raw)
            .map_err(|_| Failure::Temporary("provider /models body interrupted".into(), None))?;
        if raw.len() > 2 * 1024 * 1024 {
            return Err(Failure::Permanent(
                "provider /models response too large".into(),
            ));
        }
        let doc: Value = serde_json::from_slice(&raw)
            .map_err(|_| Failure::Permanent("invalid JSON from /models endpoint".into()))?;
        Ok(parse_models_response(&doc))
    }

    pub fn request(
        &self,
        model: &Model,
        history: &[Message],
        tools: &[Value],
        retry: &Retry,
        cancel: &Cancel,
        emit: &mut dyn FnMut(Notice<'_>),
    ) -> Result<(Message, Usage)> {
        let start = Instant::now();
        let attempts = if retry.enabled {
            retry.max_attempts.clamp(1, 100)
        } else {
            1
        };
        let mut stream = model.stream;
        let mut attempt = 1;
        loop {
            if cancel.active() {
                return Err(Failure::Cancelled);
            }
            emit(Notice::Requesting);
            match self.once(model, history, tools, stream, cancel, emit) {
                Err(Failure::Temporary(reason, after)) if attempt < attempts => {
                    let base = retry
                        .initial_delay_ms
                        .saturating_mul(2u64.saturating_pow(attempt - 1));
                    let jitter = if retry.jitter {
                        u64::from(
                            SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .unwrap_or_default()
                                .subsec_nanos(),
                        ) % (base.min(retry.max_delay_ms) / 3 + 1)
                    } else {
                        0
                    };
                    let mut delay =
                        Duration::from_millis(base.saturating_add(jitter).min(retry.max_delay_ms));
                    if let Some(after) = after.filter(|_| retry.respect_retry_after) {
                        delay = delay.max(after);
                    }
                    if start.elapsed().saturating_add(delay)
                        >= Duration::from_millis(retry.budget_ms)
                    {
                        return Err(Failure::Temporary(reason, after));
                    }
                    if stream && reason == "invalid provider stream" {
                        stream = false;
                    }
                    attempt += 1;
                    emit(Notice::Reset);
                    emit(Notice::Retry { attempt, delay });
                    let wait = Instant::now();
                    while wait.elapsed() < delay {
                        if cancel.active() {
                            return Err(Failure::Cancelled);
                        }
                        if cancel.take_retry() {
                            break;
                        }
                        thread::sleep(
                            delay
                                .saturating_sub(wait.elapsed())
                                .min(Duration::from_millis(25)),
                        );
                    }
                }
                result => return result,
            }
        }
    }

    fn once(
        &self,
        model: &Model,
        history: &[Message],
        tools: &[Value],
        stream: bool,
        cancel: &Cancel,
        emit: &mut dyn FnMut(Notice<'_>),
    ) -> Result<(Message, Usage)> {
        let key = self
            .provider
            .key()
            .map_err(|error| Failure::Permanent(error.to_string()))?;
        let mut request = self.client.post(self.endpoint.clone()).json(&request_body(
            self.provider.kind,
            model,
            history,
            tools,
            stream,
        ));
        if let Some(key) = key {
            request = match self.provider.kind {
                ProviderKind::Anthropic => request.header("x-api-key", key),
                _ => request.bearer_auth(key),
            };
        }
        if matches!(self.provider.kind, ProviderKind::Anthropic) {
            request = request.header("anthropic-version", "2023-06-01");
        }
        for (name, value) in &self.provider.headers {
            request = request.header(name, value);
        }
        let response =
            wait(&self.runtime, cancel, async { request.send().await })?.map_err(|err| {
                if err.is_builder() {
                    Failure::Permanent("invalid provider request settings".into())
                } else {
                    Failure::Temporary("provider transport interrupted".into(), None)
                }
            })?;
        let status = response.status();
        let headers = response.headers().clone();
        let body = Body {
            response,
            runtime: &self.runtime,
            cancel,
            chunk: Box::new(std::io::empty()),
        };
        let result = if !status.is_success() {
            Err(http_error(status, &headers, body))
        } else if headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(is_event_stream)
        {
            parse_stream(body, self.provider.kind, cancel, emit)
        } else {
            let mut raw = Vec::new();
            body.take(MAX_RESPONSE as u64 + 1)
                .read_to_end(&mut raw)
                .map_err(|_| broken_stream())?;
            if raw.len() > MAX_RESPONSE {
                return Err(Failure::Permanent(
                    "provider response exceeded local limit".into(),
                ));
            }
            let document: Value = serde_json::from_slice(&raw).map_err(|_| broken_stream())?;
            parse_complete(self.provider.kind, &document)
        };
        if cancel.active() {
            Err(Failure::Cancelled)
        } else {
            result
        }
    }
}

fn request_body(
    kind: ProviderKind,
    model: &Model,
    history: &[Message],
    tools: &[Value],
    stream: bool,
) -> Value {
    let mut body = json!({"model": model.id, "stream": stream});
    match kind {
        ProviderKind::OpenaiCompatible => {
            body["messages"] = json!(history.iter().map(Message::chat_json).collect::<Vec<_>>());
            body["max_tokens"] = json!(model.max_output_tokens);
            body["tools"] = json!(tools);
            if let Some(value) = model.parallel_tool_calls {
                body["parallel_tool_calls"] = json!(value);
            }
            if let Some(value) = &model.reasoning {
                body["reasoning_effort"] = json!(value);
            }
        }
        ProviderKind::OpenaiResponses => {
            let mut input = Vec::new();
            for message in history {
                if let Some(id) = &message.call_id {
                    input.push(json!({"type":"function_call_output","call_id":id,"output":message.content}));
                } else {
                    if message.has_image_attachments() {
                        let mut parts = Vec::new();
                        if !message.content.is_empty() {
                            parts.push(json!({"type":"input_text","text":message.content}));
                        }
                        for att in &message.attachments {
                            if att.kind == "image"
                                && let Some(data) = &att.data
                            {
                                parts.push(json!({
                                    "type":"input_image",
                                    "image_url": format!("data:{};base64,{data}", att.mime)
                                }));
                            }
                        }
                        input.push(json!({"role":message.role,"content":parts}));
                    } else if !message.content.is_empty() {
                        input.push(json!({"role":message.role,"content":message.content}));
                    }
                    input.extend(message.calls.iter().map(|call| json!({
                        "type":"function_call","call_id":call.id,"name":call.name,"arguments":call.arguments
                    })));
                }
            }
            body["input"] = json!(input);
            body["store"] = json!(false);
            body["max_output_tokens"] = json!(model.max_output_tokens);
            body["tools"] = json!(tools.iter().map(|tool| json!({
                "type":"function","name":tool["function"]["name"],
                "description":tool["function"]["description"],"parameters":tool["function"]["parameters"],
                "strict":false
            })).collect::<Vec<_>>());
            if let Some(value) = model.parallel_tool_calls {
                body["parallel_tool_calls"] = json!(value);
            }
            if let Some(value) = &model.reasoning {
                body["reasoning"] = json!({"effort":value});
            }
        }
        ProviderKind::Anthropic => {
            let mut messages: Vec<Value> = Vec::new();
            body["system"] = json!(
                history
                    .iter()
                    .filter(|m| m.role == "system")
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n")
            );
            for message in history.iter().filter(|m| m.role != "system") {
                let mut content = Vec::new();
                let role = if let Some(id) = &message.call_id {
                    content.push(
                        json!({"type":"tool_result","tool_use_id":id,"content":message.content}),
                    );
                    "user"
                } else {
                    if !message.content.is_empty() {
                        content.push(json!({"type":"text","text":message.content}));
                    }
                    for att in &message.attachments {
                        if att.kind == "image"
                            && let Some(data) = &att.data
                        {
                            content.push(json!({
                                "type":"image",
                                "source":{"type":"base64","media_type":att.mime,"data":data}
                            }));
                        }
                    }
                    content.extend(message.calls.iter().map(|call| {
                        json!({
                            "type":"tool_use","id":call.id,"name":call.name,
                            "input":call.args().unwrap_or_else(|_| json!({}))
                        })
                    }));
                    message.role.as_str()
                };
                if content.is_empty() {
                    continue;
                }
                if let Some(last) = messages.last_mut().filter(|v| v["role"] == role) {
                    if let Some(blocks) = last["content"].as_array_mut() {
                        blocks.extend(content);
                    }
                } else {
                    messages.push(json!({"role":role,"content":content}));
                }
            }
            body["messages"] = json!(messages);
            body["max_tokens"] = json!(model.max_output_tokens);
            body["tools"] = json!(tools.iter().map(|tool| json!({
                "name":tool["function"]["name"],"description":tool["function"]["description"],
                "input_schema":tool["function"]["parameters"]
            })).collect::<Vec<_>>());
        }
    }
    body
}

fn is_event_stream(content_type: &str) -> bool {
    content_type
        .split(';')
        .next()
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
}

fn parse_models_response(doc: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let arr = doc["data"]
        .as_array()
        .or_else(|| doc["models"].as_array())
        .or_else(|| doc.as_array());
    if let Some(items) = arr {
        for item in items {
            if let Some(id) = item
                .as_str()
                .or_else(|| item["id"].as_str())
                .or_else(|| item["name"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ids.push(id.to_owned());
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

fn http_error(status: StatusCode, headers: &header::HeaderMap, body: impl Read) -> Failure {
    let after = headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .map(Duration::from_secs);
    let mut text = String::new();
    let _ = body.take(64 * 1024).read_to_string(&mut text);
    let lower = text.to_ascii_lowercase();
    if lower.contains("insufficient_quota") || lower.contains("billing_hard_limit") {
        return Failure::Permanent("provider billing or quota is exhausted".into());
    }
    if lower.contains("context_length_exceeded")
        || lower.contains("context window")
        || lower.contains("prompt is too long")
    {
        return Failure::Overflow;
    }
    let description = format!("provider returned HTTP {}", status.as_u16());
    if matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504 | 529) {
        Failure::Temporary(description, after)
    } else if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        Failure::Permanent(format!(
            "{description}. Check provider credentials and model access"
        ))
    } else {
        Failure::Permanent(format!(
            "{description}. Check the endpoint, model and configured capabilities"
        ))
    }
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn usage(doc: &Value) -> Usage {
    Usage {
        input: doc["input_tokens"]
            .as_u64()
            .or_else(|| doc["prompt_tokens"].as_u64())
            .unwrap_or(0),
        output: doc["output_tokens"]
            .as_u64()
            .or_else(|| doc["completion_tokens"].as_u64())
            .unwrap_or(0),
    }
}

fn broken_stream() -> Failure {
    Failure::Temporary("invalid provider stream".into(), None)
}

fn complete(mut message: Message, usage: Usage) -> Result<(Message, Usage)> {
    let mut ids = HashSet::new();
    let mut calls = Vec::<Call>::new();
    for call in message.calls {
        if call.id.is_empty() || call.name.is_empty() || call.args().is_err() {
            return Err(broken_stream());
        }
        if ids.insert(call.id.clone()) {
            calls.push(call);
        } else if !calls.contains(&call) {
            return Err(broken_stream());
        }
    }
    message.calls = calls;
    Ok((message, usage))
}

fn parse_complete(kind: ProviderKind, doc: &Value) -> Result<(Message, Usage)> {
    let mut message = Message::new("assistant", "");
    match kind {
        ProviderKind::OpenaiCompatible => {
            let choice = &doc["choices"][0];
            let data = &choice["message"];
            if !data.is_object() {
                return Err(broken_stream());
            }
            message.content = string(&data["content"]).into();
            if let Some(calls) = data["tool_calls"].as_array() {
                if !matches!(
                    choice["finish_reason"].as_str(),
                    Some("tool_calls" | "stop")
                ) {
                    return Err(broken_stream());
                }
                message.calls.extend(calls.iter().map(|c| Call {
                    id: string(&c["id"]).into(),
                    name: string(&c["function"]["name"]).into(),
                    arguments: string(&c["function"]["arguments"]).into(),
                }));
            }
        }
        ProviderKind::OpenaiResponses => {
            if doc["status"] != "completed" {
                return Err(broken_stream());
            }
            for item in doc["output"].as_array().into_iter().flatten() {
                match item["type"].as_str() {
                    Some("message") => {
                        for block in item["content"].as_array().into_iter().flatten() {
                            message.content.push_str(string(&block["text"]));
                        }
                    }
                    Some("function_call") => message.calls.push(Call {
                        id: string(&item["call_id"]).into(),
                        name: string(&item["name"]).into(),
                        arguments: string(&item["arguments"]).into(),
                    }),
                    _ => {}
                }
            }
        }
        ProviderKind::Anthropic => {
            let blocks = doc["content"].as_array().ok_or_else(broken_stream)?;
            for item in blocks {
                match item["type"].as_str() {
                    Some("text") => message.content.push_str(string(&item["text"])),
                    Some("tool_use") if doc["stop_reason"] == "tool_use" => {
                        message.calls.push(Call {
                            id: string(&item["id"]).into(),
                            name: string(&item["name"]).into(),
                            arguments: item["input"].to_string(),
                        })
                    }
                    Some("tool_use") => return Err(broken_stream()),
                    _ => {}
                }
            }
        }
    }
    complete(message, usage(&doc["usage"]))
}

fn next_event(reader: &mut impl BufRead, event: &mut Vec<u8>, line: &mut Vec<u8>) -> Result<bool> {
    event.clear();
    loop {
        line.clear();
        let n = (&mut *reader)
            .take((MAX_FRAME + 1) as u64)
            .read_until(b'\n', line)
            .map_err(|_| broken_stream())?;
        if n == 0 {
            return Ok(false);
        }
        if n > MAX_FRAME || !line.ends_with(b"\n") {
            return Err(broken_stream());
        }
        let value = line.strip_suffix(b"\n").unwrap_or(line);
        let value = value.strip_suffix(b"\r").unwrap_or(value);
        if value.is_empty() && !event.is_empty() {
            return Ok(true);
        }
        if let Some(data) = value.strip_prefix(b"data:") {
            if !event.is_empty() {
                event.push(b'\n');
            }
            event.extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
            if event.len() > MAX_FRAME {
                return Err(broken_stream());
            }
        }
    }
}

fn parse_stream(
    reader: impl Read,
    kind: ProviderKind,
    cancel: &Cancel,
    emit: &mut dyn FnMut(Notice<'_>),
) -> Result<(Message, Usage)> {
    let mut reader = BufReader::new(reader.take(MAX_RESPONSE as u64 + 1));
    let (mut event, mut line) = (Vec::new(), Vec::new());
    let mut message = Message::new("assistant", "");
    let mut calls = BTreeMap::<u64, Call>::new();
    let mut usage_total = Usage::default();
    let mut finished = false;
    let mut tools_finished = false;
    while next_event(&mut reader, &mut event, &mut line)? {
        if cancel.active() {
            return Err(Failure::Cancelled);
        }
        if event == b"[DONE]" {
            if !finished || (!calls.is_empty() && !tools_finished) {
                return Err(broken_stream());
            }
            message.calls = calls.into_values().collect();
            return complete(message, usage_total);
        }
        let doc: Value = serde_json::from_slice(&event).map_err(|_| broken_stream())?;
        if doc.get("error").is_some()
            || matches!(
                doc["type"].as_str(),
                Some("error" | "response.failed" | "response.incomplete")
            )
        {
            return Err(broken_stream());
        }
        let (text, reasoning) = match kind {
            ProviderKind::OpenaiCompatible => {
                if doc["usage"].is_object() {
                    usage_total = usage(&doc["usage"]);
                }
                let choice = &doc["choices"][0];
                if let Some(reason) = choice["finish_reason"].as_str() {
                    finished = true;
                    tools_finished = matches!(reason, "tool_calls" | "stop");
                }
                let delta = &choice["delta"];
                for item in delta["tool_calls"].as_array().into_iter().flatten() {
                    let index = item["index"].as_u64().ok_or_else(broken_stream)?;
                    let call = calls.entry(index).or_insert_with(|| Call {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    });
                    if let Some(id) = item["id"].as_str().filter(|s| !s.is_empty()) {
                        if !call.id.is_empty() && call.id != id {
                            return Err(broken_stream());
                        }
                        call.id = id.into();
                    }
                    call.name.push_str(string(&item["function"]["name"]));
                    call.arguments
                        .push_str(string(&item["function"]["arguments"]));
                }
                let thought = {
                    let rc = string(&delta["reasoning_content"]);
                    if !rc.is_empty() {
                        rc
                    } else {
                        string(&delta["reasoning"])
                    }
                };
                (string(&delta["content"]), thought)
            }
            ProviderKind::OpenaiResponses => match doc["type"].as_str() {
                Some("response.completed") => return parse_complete(kind, &doc["response"]),
                Some("response.output_text.delta") => (string(&doc["delta"]), ""),
                Some("response.reasoning_summary_text.delta" | "response.reasoning_text.delta") => {
                    ("", string(&doc["delta"]))
                }
                _ => ("", ""),
            },
            ProviderKind::Anthropic => match doc["type"].as_str() {
                Some("message_start") => {
                    usage_total = usage(&doc["message"]["usage"]);
                    ("", "")
                }
                Some("content_block_start") if doc["content_block"]["type"] == "tool_use" => {
                    let index = doc["index"].as_u64().ok_or_else(broken_stream)?;
                    let block = &doc["content_block"];
                    if calls
                        .insert(
                            index,
                            Call {
                                id: string(&block["id"]).into(),
                                name: string(&block["name"]).into(),
                                arguments: String::new(),
                            },
                        )
                        .is_some()
                    {
                        return Err(broken_stream());
                    }
                    ("", "")
                }
                Some("content_block_delta") if doc["delta"]["type"] == "input_json_delta" => {
                    let index = doc["index"].as_u64().ok_or_else(broken_stream)?;
                    calls
                        .get_mut(&index)
                        .ok_or_else(broken_stream)?
                        .arguments
                        .push_str(string(&doc["delta"]["partial_json"]));
                    ("", "")
                }
                Some("content_block_delta") if doc["delta"]["type"] == "thinking_delta" => {
                    ("", string(&doc["delta"]["thinking"]))
                }
                Some("content_block_delta") => (string(&doc["delta"]["text"]), ""),
                Some("message_delta") => {
                    let delta_usage = usage(&doc["usage"]);
                    if delta_usage.input > 0 {
                        usage_total.input = delta_usage.input;
                    }
                    if delta_usage.output > 0 {
                        usage_total.output = delta_usage.output;
                    }
                    finished = true;
                    tools_finished = doc["delta"]["stop_reason"] == "tool_use";
                    ("", "")
                }
                Some("message_stop") => {
                    if !finished || (!calls.is_empty() && !tools_finished) {
                        return Err(broken_stream());
                    }
                    message.calls = calls
                        .into_values()
                        .map(|mut call| {
                            if call.arguments.is_empty() {
                                call.arguments = "{}".into();
                            }
                            call
                        })
                        .collect();
                    return complete(message, usage_total);
                }
                _ => ("", ""),
            },
        };
        if !reasoning.is_empty() {
            emit(Notice::Reasoning(reasoning));
        }
        if !text.is_empty() {
            message.content.push_str(text);
            emit(Notice::Delta(text));
        }
    }
    Err(broken_stream())
}

#[cfg(test)]
mod tests {
    #[test]
    fn web_search_encodes_the_query_and_returns_safe_source_links() {
        use super::*;
        use std::{io::Write, net::TcpListener};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!(
            "http://{}/res/v1/web/search",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server =
            thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut lines = BufReader::new(&stream).lines();
                let request = lines.next().unwrap().unwrap();
                assert!(request.starts_with("GET /res/v1/web/search?q=rust+%26+windows&count=1"));
                assert!(
                    lines
                        .map_while(std::result::Result::ok)
                        .take_while(|line| !line.is_empty())
                        .any(|line| line
                            .eq_ignore_ascii_case("x-subscription-token: local-fixture-key"))
                );
                let body = json!({"web":{"results":[
                {"title":"Invalid","url":"file:///tmp/test"},
                {"title":"Rust","url":"https://rust-lang.org/","description":"Rust documentation"},
                {"title":"Extra","url":"https://example.com/"}
            ]}}).to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
        let result = search_request(
            url,
            "local-fixture-key",
            "rust & windows",
            1,
            &Cancel::default(),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(
            result,
            json!({"query":"rust & windows","results":[
                {"title":"Rust","url":"https://rust-lang.org/","snippet":"Rust documentation"}
            ]})
        );
    }
    use super::*;

    #[test]
    fn chat_handles_split_arguments_crlf_and_usage() {
        let data = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"pa\"}}]}}]}\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"th\\\":\\\"a\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":11}}\n\n",
            "data: [DONE]\n\n"
        );
        let (message, usage) = parse_stream(
            data.as_bytes(),
            ProviderKind::OpenaiCompatible,
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(message.calls[0].args().unwrap()["path"], "a");
        assert_eq!(usage.input, 11);
    }

    #[test]
    fn rejects_truncated_malformed_and_unfinished_streams() {
        for data in [
            "data: [DONE]",
            "data: [DONE]\n\n",
            "data: {bad}\n\n",
            "data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\n",
        ] {
            assert!(
                parse_stream(
                    data.as_bytes(),
                    ProviderKind::OpenaiCompatible,
                    &Cancel::default(),
                    &mut |_| {}
                )
                .is_err()
            );
        }
    }

    #[test]
    fn rejects_conflicting_duplicate_call_ids() {
        let mut message = Message::new("assistant", "");
        message.calls = vec![
            Call {
                id: "x".into(),
                name: "read".into(),
                arguments: "{}".into(),
            },
            Call {
                id: "x".into(),
                name: "edit".into(),
                arguments: "{}".into(),
            },
        ];
        assert!(complete(message, Usage::default()).is_err());
    }

    #[test]
    fn event_stream_media_type_is_case_insensitive() {
        assert!(is_event_stream("text/event-stream"));
        assert!(is_event_stream("TEXT/EVENT-STREAM; charset=utf-8"));
        assert!(is_event_stream("text/event-stream ; charset=utf-8"));
        assert!(!is_event_stream("application/json"));
        assert!(!is_event_stream("text/event-streaming"));
    }

    #[test]
    fn chat_stream_captures_trailing_usage_chunk() {
        let data = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":17,\"completion_tokens\":4}}\n\n",
            "data: [DONE]\n\n"
        );
        let (message, usage) = parse_stream(
            data.as_bytes(),
            ProviderKind::OpenaiCompatible,
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(message.content, "hi");
        assert_eq!((usage.input, usage.output), (17, 4));
    }

    #[test]
    fn responses_stream_handles_deltas_completion_and_failure() {
        let ok = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hel\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"text\":\"Hello\"}]},{\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a\\\"}\"}],\"usage\":{\"input_tokens\":9,\"output_tokens\":3}}}\n\n"
        );
        let mut streamed = String::new();
        let (message, usage) = parse_stream(
            ok.as_bytes(),
            ProviderKind::OpenaiResponses,
            &Cancel::default(),
            &mut |notice| {
                if let Notice::Delta(d) = notice {
                    streamed.push_str(d);
                }
            },
        )
        .unwrap();
        assert_eq!(streamed, "Hel");
        assert_eq!(message.content, "Hello");
        assert_eq!(message.calls[0].id, "c1");
        assert_eq!((usage.input, usage.output), (9, 3));

        let incomplete = "data: {\"type\":\"response.incomplete\"}\n\n";
        assert!(
            parse_stream(
                incomplete.as_bytes(),
                ProviderKind::OpenaiResponses,
                &Cancel::default(),
                &mut |_| {}
            )
            .is_err()
        );
    }

    #[test]
    fn anthropic_stream_handles_split_tool_input_and_rejects_bad_stop_reason() {
        let ok = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12}}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"read\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"a\\\"}\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":7}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let (message, usage) = parse_stream(
            ok.as_bytes(),
            ProviderKind::Anthropic,
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(message.calls[0].args().unwrap()["path"], "a");
        assert_eq!((usage.input, usage.output), (12, 7));

        let truncated = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12}}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"read\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"},\"usage\":{\"output_tokens\":7}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        assert!(
            parse_stream(
                truncated.as_bytes(),
                ProviderKind::Anthropic,
                &Cancel::default(),
                &mut |_| {}
            )
            .is_err()
        );
    }

    #[test]
    fn streams_reasoning_separately_from_answer_content() {
        // OpenAI-compatible reasoning_content
        let chat = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Check config \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"file\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Done\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let mut thought = String::new();
        let (msg, _) = parse_stream(
            chat.as_bytes(),
            ProviderKind::OpenaiCompatible,
            &Cancel::default(),
            &mut |n| {
                if let Notice::Reasoning(r) = n {
                    thought.push_str(r);
                }
            },
        )
        .unwrap();
        assert_eq!(thought, "Check config file");
        assert_eq!(msg.content, "Done");

        // OpenAI Responses reasoning summary
        let resp = concat!(
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"Inspecting tests\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"text\":\"OK\"}]}]}}\n\n"
        );
        let mut thought = String::new();
        let (msg, _) = parse_stream(
            resp.as_bytes(),
            ProviderKind::OpenaiResponses,
            &Cancel::default(),
            &mut |n| {
                if let Notice::Reasoning(r) = n {
                    thought.push_str(r);
                }
            },
        )
        .unwrap();
        assert_eq!(thought, "Inspecting tests");
        assert_eq!(msg.content, "OK");

        // Anthropic thinking_delta
        let anth = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Tracing error path\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Fixed\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let mut thought = String::new();
        let (msg, _) = parse_stream(
            anth.as_bytes(),
            ProviderKind::Anthropic,
            &Cancel::default(),
            &mut |n| {
                if let Notice::Reasoning(r) = n {
                    thought.push_str(r);
                }
            },
        )
        .unwrap();
        assert_eq!(thought, "Tracing error path");
        assert_eq!(msg.content, "Fixed");
    }

    #[test]
    fn parses_openai_and_array_models_responses() {
        let doc = json!({
            "data": [
                {"id": "z-model"},
                {"id": "a-model"},
                {"id": "a-model"}
            ]
        });
        assert_eq!(parse_models_response(&doc), vec!["a-model", "z-model"]);
        let flat = json!(["m2", "m1"]);
        assert_eq!(parse_models_response(&flat), vec!["m1", "m2"]);
    }

    #[test]
    fn encodes_image_attachments_for_all_provider_kinds() {
        let mut msg = Message::new("user", "describe this");
        msg.attachments.push(crate::wire::Attachment {
            path: "shot.png".into(),
            kind: "image".into(),
            mime: "image/png".into(),
            data: Some("AQID".into()),
        });
        let model = Model::default();

        let compat = request_body(
            ProviderKind::OpenaiCompatible,
            &model,
            &[msg.clone()],
            &[],
            false,
        );
        assert_eq!(
            compat["messages"][0]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AQID"
        );

        let resp = request_body(
            ProviderKind::OpenaiResponses,
            &model,
            &[msg.clone()],
            &[],
            false,
        );
        assert_eq!(resp["input"][0]["content"][0]["type"], "input_text");
        assert_eq!(
            resp["input"][0]["content"][1]["image_url"],
            "data:image/png;base64,AQID"
        );

        let anth = request_body(ProviderKind::Anthropic, &model, &[msg], &[], false);
        assert_eq!(anth["messages"][0]["content"][1]["type"], "image");
        assert_eq!(
            anth["messages"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        assert_eq!(anth["messages"][0]["content"][1]["source"]["data"], "AQID");
    }

    #[test]
    fn searxng_search_fetches_json_and_filters_unsafe_urls() {
        use super::*;
        use std::{io::Write, net::TcpListener};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/search", listener.local_addr().unwrap())).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_nonblocking(false).unwrap();
            let mut lines = BufReader::new(&stream).lines();
            let req = lines.next().unwrap().unwrap();
            assert!(req.starts_with("GET /search?q=rust+async&format=json"));
            assert!(
                lines
                    .map_while(std::result::Result::ok)
                    .take_while(|line| !line.is_empty())
                    .any(|line| line.eq_ignore_ascii_case("authorization: bearer fixture-sx-token"))
            );
            let body = json!({"results": [
                {"title": "Bad", "url": "file:///etc/passwd", "content": "nope"},
                {"title": "Tokio", "url": "https://tokio.rs/", "content": "Async runtime"},
                {"title": "Extra", "url": "https://example.com/", "content": "Ignored"}
            ]})
            .to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let result = search_searxng(
            url,
            Some("fixture-sx-token"),
            "rust async",
            1,
            &Cancel::default(),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(result["provider"], "searxng");
        let items = result["results"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["url"], "https://tokio.rs/");
        assert_eq!(items[0]["snippet"], "Async runtime");
    }

    #[test]
    fn duckduckgo_search_parses_html_and_reports_challenge() {
        use super::*;
        use std::{io::Write, net::TcpListener};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/html/", listener.local_addr().unwrap())).unwrap();
        let html = concat!(
            r#"<div class="result"><a class="result__a" href="file:///tmp/bad">Bad</a></div>"#,
            r#"<div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Frust-lang.org%2F&amp;rut=1"><b>Rust</b> &amp; Safety</a>"#,
            r#"<a class="result__snippet">Fast &#x27;reliable&#x27; software.</a></div>"#,
        );
        let url_challenge = url.clone();
        let server = thread::spawn(move || {
            for (content_type, body) in [
                ("text/html", html),
                (
                    "text/html",
                    "<html><body>anomaly-modal verify you are human</body></html>",
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                for line in reader.by_ref().lines() {
                    if line.unwrap_or_default().is_empty() {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                stream.flush().unwrap();
            }
        });
        let ok = search_duckduckgo(url, "rust", 5, &Cancel::default()).unwrap();
        assert_eq!(ok["provider"], "duckduckgo");
        let items = ok["results"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["title"], "Rust & Safety");
        assert_eq!(items[0]["url"], "https://rust-lang.org/");
        assert_eq!(items[0]["snippet"], "Fast 'reliable' software.");

        let err = search_duckduckgo(url_challenge, "rust", 5, &Cancel::default()).unwrap_err();
        server.join().unwrap();
        assert!(err.to_string().to_ascii_lowercase().contains("challenge"));
    }
}
