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

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub agent: Agent,
    pub providers: BTreeMap<String, Provider>,
    pub models: BTreeMap<String, Model>,
    pub retry: Retry,
    pub context: ContextConfig,
    pub permissions: Permissions,
    pub process_policy: ProcessPolicy,
    pub hooks: Hooks,
    pub lsp: BTreeMap<String, LanguageServer>,
    pub mcp: BTreeMap<String, McpServer>,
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

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct ProcessPolicy {
    pub max_memory_mb: Option<u64>,
    pub max_cpu_seconds: Option<u64>,
}

#[derive(Clone, Deserialize)]
pub struct Hook {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "lsp_timeout")]
    pub timeout_ms: u64,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Hooks {
    pub pre_edit: Vec<Hook>,
    pub post_edit: Vec<Hook>,
    pub pre_command: Vec<Hook>,
}

#[derive(Clone, Deserialize)]
pub struct McpServer {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "lsp_timeout")]
    pub timeout_ms: u64,
}

#[derive(Deserialize)]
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

#[derive(Deserialize)]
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

#[derive(Clone, Deserialize)]
pub struct Provider {
    #[serde(rename = "type", default)]
    pub kind: ProviderKind,
    pub base_url: String,
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub proxy: Option<String>,
}

#[derive(Clone, Copy, Default, Deserialize)]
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

#[derive(Clone, Deserialize)]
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

#[derive(Deserialize)]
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

#[derive(Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    pub auto_compact: bool,
    pub compact_threshold: f64,
    pub preserve_recent_turns: usize,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            auto_compact: true,
            compact_threshold: 0.85,
            preserve_recent_turns: 8,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Permissions {
    pub auto_programs: Vec<String>,
    pub denied_programs: Vec<String>,
    pub protected_paths: Vec<String>,
}

impl Config {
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
            .filter(|value| !value.is_empty())
            .collect()
    }
}

pub fn redact(mut text: String, secrets: &[String]) -> String {
    for secret in secrets {
        if text.contains(secret) {
            text = text.replace(secret, "[redacted]");
        }
    }
    text
}
