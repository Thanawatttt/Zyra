use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, env, fs, path::PathBuf};

#[derive(Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
}

impl Paths {
    pub fn discover() -> Result<Self> {
        let base = directories::BaseDirs::new().context("home directory unavailable")?;
        let xdg = |key, fallback: PathBuf| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or(fallback)
                .join("zyra")
        };
        let home = base.home_dir();
        Ok(Self {
            config: xdg("XDG_CONFIG_HOME", home.join(".config")).join("config.toml"),
            data: xdg("XDG_DATA_HOME", home.join(".local/share")),
            cache: xdg("XDG_CACHE_HOME", home.join(".cache")),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    Plan,
    #[default]
    Ask,
    AcceptEdits,
    Auto,
    Yolo,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub agent: Agent,
    pub providers: BTreeMap<String, Provider>,
    pub models: BTreeMap<String, Model>,
    pub retry: Retry,
    pub context: ContextConfig,
    pub updates: UpdateConfig,
    pub permissions: Permissions,
    pub process_policy: ProcessPolicy,
    pub hooks: Hooks,
    pub lsp: BTreeMap<String, LanguageServer>,
    pub mcp: BTreeMap<String, McpServer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_search: Option<WebSearch>,
    pub bindings: BTreeMap<String, String>,
    pub tui: TuiConfig,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct TuiConfig {
    pub paste: PasteConfig,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct PasteConfig {
    pub enabled: bool,
    pub auto_collapse: bool,
    pub min_lines: usize,
    pub min_characters: usize,
    pub show_line_count: bool,
    pub show_size: bool,
    pub show_tokens: bool,
    pub syntax_highlighting: bool,
    pub persist_history: bool,
    pub disk_spill_threshold_mb: u64,
}

impl Default for PasteConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_collapse: true,
            min_lines: 5,
            min_characters: 500,
            show_line_count: true,
            show_size: false,
            show_tokens: false,
            syntax_highlighting: true,
            persist_history: true,
            disk_spill_threshold_mb: 2,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcessPolicy {
    pub max_memory_mb: Option<u64>,
    pub max_cpu_seconds: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Hook {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "lsp_timeout")]
    pub timeout_ms: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hooks {
    pub pre_edit: Vec<Hook>,
    pub post_edit: Vec<Hook>,
    pub pre_command: Vec<Hook>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct McpServer {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_vars: Vec<String>,
    #[serde(default = "lsp_timeout")]
    pub timeout_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum WebSearchProvider {
    #[default]
    Brave,
    Searxng,
    Duckduckgo,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WebSearch {
    #[serde(rename = "type", default)]
    pub kind: WebSearchProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LanguageServer {
    pub program: String,
    pub language_id: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "lsp_timeout")]
    pub timeout_ms: u64,
}

fn lsp_timeout() -> u64 {
    15_000
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Agent {
    pub default_model: String,
    pub fallback_models: Vec<String>,
    pub permission_mode: Mode,
    pub max_tool_rounds: usize,
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            default_model: "default".into(),
            fallback_models: Vec::new(),
            permission_mode: Mode::Ask,
            max_tool_rounds: 40,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Provider {
    #[serde(rename = "type", default)]
    pub kind: ProviderKind,
    pub base_url: String,
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub proxy: Option<String>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    #[default]
    OpenaiCompatible,
    OpenaiResponses,
    Anthropic,
}

impl Provider {
    pub fn key(&self) -> Result<Option<String>> {
        self.api_key_env
            .as_ref()
            .map(|name| env::var(name).with_context(|| format!("set {name} for this provider")))
            .transpose()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub provider: String,
    pub id: String,
    pub context_window: usize,
    pub max_output_tokens: usize,
    pub stream: bool,
    pub parallel_tool_calls: Option<bool>,
    pub reasoning: Option<String>,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            provider: "default".into(),
            id: "gpt-4.1-mini".into(),
            context_window: 32_768,
            max_output_tokens: 4096,
            stream: true,
            parallel_tool_calls: None,
            reasoning: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Retry {
    pub enabled: bool,
    pub max_attempts: u32,
    pub initial_delay_ms: u64,
    pub max_delay_ms: u64,
    pub budget_ms: u64,
    pub stream_idle_timeout_ms: u64,
    pub connect_timeout_ms: u64,
    pub respect_retry_after: bool,
    pub jitter: bool,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            enabled: true,
            max_attempts: 10,
            initial_delay_ms: 2_000,
            max_delay_ms: 60_000,
            budget_ms: 240_000,
            stream_idle_timeout_ms: 120_000,
            connect_timeout_ms: 20_000,
            respect_retry_after: true,
            jitter: true,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    pub auto_compact: bool,
    pub compact_threshold: f64,
    pub preserve_recent_turns: usize,
    pub workspace_memory: bool,
    pub optimize_thai_prompt: bool,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            auto_compact: true,
            compact_threshold: 0.85,
            preserve_recent_turns: 8,
            workspace_memory: true,
            optimize_thai_prompt: true,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    pub check_on_start: bool,
    pub auto_install: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            check_on_start: true,
            auto_install: false,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Permissions {
    pub auto_programs: Vec<String>,
    pub denied_programs: Vec<String>,
    pub protected_paths: Vec<String>,
}

impl Config {
    pub fn save(&self, path: &std::path::Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(self).context("serialize configuration")?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut temp, encoded.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    pub fn load_user_env(config_path: &std::path::Path) {
        let Some(parent) = config_path.parent() else {
            return;
        };
        let env_file = parent.join("credentials.env");
        let Ok(content) = fs::read_to_string(env_file) else {
            return;
        };
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = trimmed.split_once('=') {
                let key = key.trim();
                let value = value.trim();
                if valid_env_name(key) && env::var_os(key).is_none() {
                    // Safety: called on startup or single-worker config update before spawning
                    // network requests; Zyra's TUI thread does not read arbitrary env vars.
                    unsafe {
                        env::set_var(key, value);
                    }
                }
            }
        }
    }

    pub fn save_user_env_key(
        config_path: &std::path::Path,
        env_name: &str,
        secret: &str,
    ) -> Result<()> {
        anyhow::ensure!(
            valid_env_name(env_name),
            "invalid environment variable name"
        );
        anyhow::ensure!(
            !secret.contains(['\n', '\r', '\0']),
            "API key must be a single line"
        );
        let parent = config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        fs::create_dir_all(parent)?;
        let env_file = parent.join("credentials.env");
        let mut entries: BTreeMap<String, String> = BTreeMap::new();
        if let Ok(existing) = fs::read_to_string(&env_file) {
            for line in existing.lines() {
                let trimmed = line.trim();
                if let Some((k, v)) = trimmed.split_once('=')
                    && valid_env_name(k.trim())
                {
                    entries.insert(k.trim().to_owned(), v.trim().to_owned());
                }
            }
        }
        entries.insert(env_name.to_owned(), secret.to_owned());
        let mut encoded = String::new();
        for (k, v) in entries {
            encoded.push_str(&format!("{k}={v}\n"));
        }
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut temp, encoded.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = temp
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o600));
        }
        temp.as_file().sync_all()?;
        temp.persist(&env_file).map_err(|e| e.error)?;
        // Safety: updates the worker-configured provider key in-process.
        unsafe {
            env::set_var(env_name, secret);
        }
        Ok(())
    }

    pub fn load(path: &std::path::Path) -> Result<Self> {
        let mut config: Self = match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|err| {
                // TOML diagnostics can include the original line, including credentials.
                anyhow::anyhow!(
                    "invalid configuration near byte {}",
                    err.span().map_or(0, |s| s.start)
                )
            })?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => return Err(err).with_context(|| format!("read {}", path.display())),
        };
        if config.providers.is_empty() && config.models.is_empty() {
            let base_url =
                env::var("OPENAI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com/v1".into());
            let api_key_env = (env::var_os("OPENAI_API_KEY").is_some()
                || base_url.trim_end_matches('/') == "https://api.openai.com/v1")
                .then(|| "OPENAI_API_KEY".into());
            config.providers.insert(
                "default".into(),
                Provider {
                    kind: ProviderKind::OpenaiCompatible,
                    base_url,
                    api_key_env,
                    headers: BTreeMap::new(),
                    proxy: None,
                },
            );
            config.models.insert(
                "default".into(),
                Model {
                    id: env::var("ZYRA_MODEL").unwrap_or_else(|_| Model::default().id),
                    ..Model::default()
                },
            );
        }
        config.profile(&config.agent.default_model)?;
        for name in &config.agent.fallback_models {
            config.profile(name)?;
        }
        if !(0.1..=1.0).contains(&config.context.compact_threshold) {
            bail!("context.compact_threshold must be between 0.1 and 1.0");
        }
        Ok(config)
    }

    pub fn profile(&self, alias: &str) -> Result<(&Provider, &Model)> {
        let model = self.models.get(alias).context("unknown model profile")?;
        let provider = self
            .providers
            .get(&model.provider)
            .context("unknown provider profile")?;
        if model.id.is_empty()
            || model.max_output_tokens == 0
            || model.max_output_tokens >= model.context_window
        {
            bail!("invalid model ID or token limits");
        }
        Ok((provider, model))
    }

    pub fn secrets(&self) -> Vec<String> {
        self.providers
            .values()
            .flat_map(|provider| {
                provider
                    .key()
                    .ok()
                    .flatten()
                    .into_iter()
                    .chain(provider.headers.values().cloned())
            })
            .chain(self.mcp.values().flat_map(|server| {
                server
                    .env_vars
                    .iter()
                    .filter_map(|name| env::var(name).ok())
            }))
            .chain(
                self.web_search
                    .as_ref()
                    .and_then(|search| search.api_key_env.as_deref())
                    .and_then(|name| env::var(name).ok()),
            )
            .filter(|value| !value.is_empty())
            .collect()
    }
}

pub fn needs_first_setup(config_path: &std::path::Path) -> bool {
    !config_path.exists()
        && env::var_os("OPENAI_API_KEY").is_none()
        && env::var_os("OPENAI_BASE_URL").is_none()
}

pub fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn redact(mut text: String, secrets: &[String]) -> String {
    for secret in secrets {
        if text.contains(secret) {
            text = text.replace(secret, "[redacted]");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_config_without_embedding_secret_and_persists_env_file() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let mut cfg = Config::default();
        cfg.providers.insert(
            "demo".into(),
            Provider {
                kind: ProviderKind::OpenaiCompatible,
                base_url: "https://example.invalid/v1".into(),
                api_key_env: Some("ZYRA_TEST_CRED_ENV".into()),
                headers: BTreeMap::new(),
                proxy: None,
            },
        );
        cfg.models.insert(
            "demo".into(),
            Model {
                provider: "demo".into(),
                id: "demo-id".into(),
                ..Model::default()
            },
        );
        cfg.agent.default_model = "demo".into();
        cfg.save(&cfg_path).unwrap();
        Config::save_user_env_key(&cfg_path, "ZYRA_TEST_CRED_ENV", "dummy-local-value").unwrap();
        let raw_toml = fs::read_to_string(&cfg_path).unwrap();
        assert!(!raw_toml.contains("dummy-local-value"));
        let env_raw = fs::read_to_string(dir.path().join("credentials.env")).unwrap();
        assert!(env_raw.contains("ZYRA_TEST_CRED_ENV=dummy-local-value"));
        let reloaded = Config::load(&cfg_path).unwrap();
        assert_eq!(reloaded.models["demo"].id, "demo-id");
    }
}
