use crate::{
    agent::{
        AttachmentRef, COMMANDS, ConfigForm, Event, FileEntry, MAX_ANSWER_BYTES, ModelInfo,
        Request, RunningJob,
    },
    config::PasteConfig,
    paste::{
        PasteAccumulator, PersistedPaste, Segment, SegmentedBuffer, format_count, format_size,
        osc52_copy_sequence, slice_lines, strip_terminal_escapes,
    },
    store::Session,
    tools::activity_target,
    wire::{Call, Cancel, Message},
    workspace::preview,
};
use anyhow::Result;
use crossterm::{
    cursor::{MoveTo, Show},
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
    },
    execute,
    terminal::{self, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
};
use std::{
    collections::VecDeque,
    io,
    sync::mpsc::{Receiver, Sender},
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy)]
struct Theme {
    purple: Color,
    muted: Color,
    cyan: Color,
    green: Color,
    amber: Color,
    orange: Color,
    red: Color,
    border_dim: Color,
    paste_bg: Color,
    paste_fg: Color,
    paste_focus_bg: Color,
    paste_focus_fg: Color,
    ascii: bool,
}
impl Theme {
    fn load() -> Self {
        let term = std::env::var("TERM").unwrap_or_default();
        let term_program = std::env::var("TERM_PROGRAM").unwrap_or_default();
        let ascii = std::env::var_os("ZYRA_ASCII").is_some() || term == "dumb";
        let no_color = std::env::var_os("NO_COLOR").is_some() || term == "dumb";
        let truecolor = !no_color
            && (std::env::var("COLORTERM")
                .is_ok_and(|v| v.contains("truecolor") || v.contains("24bit"))
                || std::env::var_os("WT_SESSION").is_some()
                || matches!(
                    term_program.as_str(),
                    "vscode" | "WezTerm" | "iTerm.app" | "Windows_Terminal" | "Ghostty" | "kitty"
                ));
        if no_color {
            Self {
                purple: Color::Reset,
                muted: Color::Reset,
                cyan: Color::Reset,
                green: Color::Reset,
                amber: Color::Reset,
                orange: Color::Reset,
                red: Color::Reset,
                border_dim: Color::Reset,
                paste_bg: Color::Reset,
                paste_fg: Color::Reset,
                paste_focus_bg: Color::Reset,
                paste_focus_fg: Color::Reset,
                ascii,
            }
        } else if truecolor {
            Self {
                purple: Color::Rgb(96, 165, 250),
                muted: Color::Rgb(142, 148, 160),
                cyan: Color::Rgb(125, 211, 252),
                green: Color::Rgb(134, 239, 172),
                amber: Color::Rgb(252, 211, 117),
                orange: Color::Rgb(251, 146, 60),
                red: Color::Rgb(248, 113, 113),
                border_dim: Color::Rgb(108, 112, 122),
                paste_bg: Color::Rgb(30, 52, 86),
                paste_fg: Color::Rgb(191, 219, 254),
                paste_focus_bg: Color::Rgb(46, 86, 148),
                paste_focus_fg: Color::White,
                ascii,
            }
        } else if term.contains("256color") {
            Self {
                purple: Color::Indexed(75),
                muted: Color::Indexed(246),
                cyan: Color::Indexed(117),
                green: Color::Indexed(114),
                amber: Color::Indexed(222),
                orange: Color::Indexed(208),
                red: Color::Indexed(203),
                border_dim: Color::Indexed(244),
                paste_bg: Color::Indexed(24),
                paste_fg: Color::Indexed(153),
                paste_focus_bg: Color::Indexed(32),
                paste_focus_fg: Color::White,
                ascii,
            }
        } else {
            Self {
                purple: Color::LightBlue,
                muted: Color::Gray,
                cyan: Color::Cyan,
                green: Color::Green,
                amber: Color::Yellow,
                orange: Color::Yellow,
                red: Color::LightRed,
                border_dim: Color::Gray,
                paste_bg: Color::Blue,
                paste_fg: Color::White,
                paste_focus_bg: Color::White,
                paste_focus_fg: Color::Black,
                ascii,
            }
        }
    }
    fn border(self) -> BorderType {
        if self.ascii {
            BorderType::Plain
        } else {
            BorderType::Rounded
        }
    }
    fn mode_color(self, mode: usize) -> Color {
        match mode {
            0 => self.orange,     // Plan
            1 => self.border_dim, // Ask
            2 => self.green,      // AcceptEdits
            3 => self.purple,     // Auto (blue)
            _ => self.red,        // YOLO
        }
    }
}

struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            Show
        );
        let _ = terminal::disable_raw_mode();
    }
}
struct PastePreview {
    id: u64,
    scroll: usize,
    editing: bool,
    edit_text: String,
    copied_notice: bool,
}

struct LargePasteModal {
    raw: String,
    estimated_tokens: usize,
    line_count: usize,
    range_mode: bool,
    range_input: String,
}

const THINKING_LEVELS: &[&str] = &["default", "off", "low", "medium", "high"];
const PERMISSION_MODES: &[(&str, &str)] = &[
    ("plan", "Read-only exploration; blocks edits and commands"),
    ("ask", "Ask approval before edits and commands"),
    ("accept-edits", "Accept ordinary edits; ask for commands"),
    ("auto", "Accept edits and allowlisted commands"),
    ("yolo", "Auto-approve edits and commands (no prompts)"),
];

struct FilePickerState {
    query: String,
    entries: Vec<FileEntry>,
    selected: usize,
}

enum PickerModal {
    Models {
        models: Vec<ModelInfo>,
        thinking_idx: usize,
        selected: usize,
    },
    Thinking {
        selected: usize,
    },
    Mode {
        selected: usize,
    },
    Config {
        form: ConfigForm,
        field: usize,
    },
    Setup(SetupState),
}

const PROVIDER_TYPES: &[&str] = &["openai-compatible", "openai-responses", "anthropic"];
const SETUP_FIELDS: usize = 6; // 0=Provider, 1=URL, 2=API Key, 3=Fetch, 4=Model, 5=Save

struct SetupState {
    form: ConfigForm,
    field: usize,
    models: Vec<String>,
    model_selected: usize,
    model_scroll: usize,
    fetching: Option<Cancel>,
    saving: bool,
    notice: Option<(bool, String)>,
}

impl SetupState {
    fn new(mut form: ConfigForm) -> Self {
        if form.base_url.trim().is_empty() {
            form.base_url = "https://api.openai.com/v1".into();
        }
        Self {
            form,
            field: 1,
            models: Vec::new(),
            model_selected: 0,
            model_scroll: 0,
            fetching: None,
            saving: false,
            notice: None,
        }
    }

    fn filtered_models(&self) -> Vec<&str> {
        if self.models.is_empty() {
            return Vec::new();
        }
        let query = self.form.model_id.trim();
        if query.is_empty() || self.models.iter().any(|m| m.eq_ignore_ascii_case(query)) {
            return self.models.iter().map(String::as_str).collect();
        }
        let needle = query.to_ascii_lowercase();
        self.models
            .iter()
            .filter(|m| m.to_ascii_lowercase().contains(&needle))
            .map(String::as_str)
            .collect()
    }

    fn cycle_provider(&mut self, dir: isize) {
        let idx = PROVIDER_TYPES
            .iter()
            .position(|t| *t == self.form.provider_type)
            .unwrap_or(0) as isize;
        let len = PROVIDER_TYPES.len() as isize;
        let next = PROVIDER_TYPES[(idx + dir).rem_euclid(len) as usize];
        if next != self.form.provider_type {
            self.form.provider_type = next.to_owned();
            let url = self.form.base_url.trim().trim_end_matches('/');
            if url.is_empty()
                || url == "https://api.openai.com/v1"
                || url == "https://api.anthropic.com/v1"
            {
                self.form.base_url = if next == "anthropic" {
                    "https://api.anthropic.com/v1".into()
                } else {
                    "https://api.openai.com/v1".into()
                };
            }
            self.models.clear();
            self.model_selected = 0;
            self.model_scroll = 0;
            self.notice = None;
        }
    }

    fn insert_paste(&mut self, text: &str) {
        let clean: String = text
            .chars()
            .filter(|c| !c.is_control() && !matches!(c, '\r' | '\n'))
            .collect();
        if clean.is_empty() {
            return;
        }
        match self.field {
            1 => self.form.base_url.push_str(&clean),
            2 => self.form.api_key.push_str(&clean),
            4 => {
                self.form.model_id.push_str(&clean);
                self.model_selected = 0;
                self.model_scroll = 0;
            }
            _ => {}
        }
    }

    fn trigger_fetch(&mut self, requests: &Sender<Request>) {
        if let Some(prev) = self.fetching.take() {
            prev.set();
        }
        let url = self.form.base_url.trim();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            self.notice = Some((
                true,
                "Enter a Base URL starting with http:// or https://".into(),
            ));
            self.field = 1;
            return;
        }
        let cancel = Cancel::default();
        self.fetching = Some(cancel.clone());
        self.notice = Some((false, "Fetching models from /models…".into()));
        let _ = requests.send(Request::FetchSetupModels {
            form: self.form.clone(),
            cancel,
        });
    }

    fn trigger_save(&mut self, requests: &Sender<Request>) {
        if self.saving {
            return;
        }
        let url = self.form.base_url.trim();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            self.notice = Some((true, "Base URL must start with http:// or https://".into()));
            self.field = 1;
            return;
        }
        if self.form.model_id.trim().is_empty() {
            self.notice = Some((true, "Select a fetched model or enter a model ID".into()));
            self.field = 4;
            return;
        }
        if let Some(prev) = self.fetching.take() {
            prev.set();
        }
        self.saving = true;
        self.notice = Some((false, "Saving configuration…".into()));
        let _ = requests.send(Request::SaveSetup(self.form.clone()));
    }
}

fn is_local_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://localhost")
        || lower.starts_with("http://[::1]")
        || lower.starts_with("https://127.0.0.1")
        || lower.starts_with("https://localhost")
}

pub struct ExitSummary {
    pub session_id: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

struct QuestionBox {
    prompt: String,
    reply: Sender<Option<String>>,
    input: SegmentedBuffer,
    scroll: usize,
    max_scroll: std::cell::Cell<usize>,
    overflow: bool,
}

impl QuestionBox {
    fn insert(&mut self, text: &str) {
        let used = self
            .input
            .expand_for_model()
            .map_or(0, |answer| answer.len());
        let safe = sanitize(text);
        self.overflow = safe.len() > MAX_ANSWER_BYTES.saturating_sub(used);
        if !self.overflow {
            self.input.insert_text(&safe);
        }
    }
}

struct State {
    buf: SegmentedBuffer,
    session_id: String,
    tokens_in: i64,
    tokens_out: i64,
    context_used: usize,
    max_scroll: std::cell::Cell<usize>,
    paste_cfg: PasteConfig,
    context_window: usize,
    reserve_tokens: usize,
    spill_dir: Option<std::path::PathBuf>,
    accumulator: PasteAccumulator,
    paste_preview: Option<PastePreview>,
    large_paste: Option<LargePasteModal>,
    picker: Option<PickerModal>,
    thinking: String,
    persisted_pastes: Vec<PersistedPaste>,
    pending_osc52: Option<String>,
    messages: VecDeque<Message>,
    stream: String,
    project: String,
    branch: String,
    model: String,
    mode: usize,
    status: String,
    update_notice: String,
    startup: Option<Instant>,
    progress: Option<String>,
    thinking_preview: Option<String>,
    compaction: Option<CompactionActivity>,
    busy: Option<Cancel>,
    busy_started: Option<Instant>,
    anim_tick: usize,
    approval: Option<String>,
    approval_scroll: usize,
    question: Option<QuestionBox>,
    sessions: Option<Vec<Session>>,
    selection: usize,
    queue: VecDeque<String>,
    history_index: Option<usize>,
    prompt_history: Vec<SegmentedBuffer>,
    palette: bool,
    file_picker: Option<FilePickerState>,
    details: bool,
    task_pane: bool,
    pane_scroll: usize,
    pane_max_scroll: std::cell::Cell<usize>,
    pane_rect: std::cell::Cell<Option<Rect>>,
    tab_toggle_rect: std::cell::Cell<Option<Rect>>,
    todo_box: bool,
    goal: String,
    tasks: Vec<serde_json::Value>,
    running_jobs: Vec<(RunningJob, Instant)>,
    bindings: std::collections::BTreeMap<String, String>,
    scroll: usize,
    dirty: bool,
    draft_at: Option<Instant>,
    last_interrupt: Option<Instant>,
    approval_command: bool,
    fatal: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            buf: SegmentedBuffer::default(),
            session_id: String::new(),
            tokens_in: 0,
            tokens_out: 0,
            context_used: 0,
            max_scroll: std::cell::Cell::new(0),
            paste_cfg: PasteConfig::default(),
            context_window: 32_768,
            reserve_tokens: 4_096,
            spill_dir: Some(std::env::temp_dir().join("zyra-pastes")),
            accumulator: PasteAccumulator::default(),
            paste_preview: None,
            large_paste: None,
            picker: None,
            thinking: "default".into(),
            persisted_pastes: Vec::new(),
            pending_osc52: None,
            messages: VecDeque::new(),
            stream: String::new(),
            project: String::new(),
            branch: String::new(),
            model: String::new(),
            mode: 1,
            status: String::new(),
            update_notice: String::new(),
            startup: None,
            progress: None,
            thinking_preview: None,
            compaction: None,
            busy: None,
            busy_started: None,
            anim_tick: 0,
            approval: None,
            approval_scroll: 0,
            question: None,
            sessions: None,
            selection: 0,
            queue: VecDeque::new(),
            history_index: None,
            prompt_history: Vec::new(),
            palette: false,
            file_picker: None,
            details: false,
            task_pane: false,
            pane_scroll: 0,
            pane_max_scroll: std::cell::Cell::new(0),
            pane_rect: std::cell::Cell::new(None),
            tab_toggle_rect: std::cell::Cell::new(None),
            todo_box: true,
            goal: String::new(),
            tasks: Vec::new(),
            running_jobs: Vec::new(),
            bindings: std::collections::BTreeMap::new(),
            scroll: 0,
            dirty: false,
            draft_at: None,
            last_interrupt: None,
            approval_command: false,
            fatal: None,
        }
    }
}

impl State {
    fn available_context(&self) -> usize {
        self.context_window
            .saturating_sub(self.reserve_tokens)
            .max(1)
    }

    fn ingest_paste(&mut self, raw: String) {
        let raw = raw.replace('\0', "");
        if raw.is_empty() {
            return;
        }
        let est = crate::paste::estimate_tokens(raw.len());
        let avail = self.available_context();
        if self.paste_cfg.enabled && est > avail {
            self.large_paste = Some(LargePasteModal {
                line_count: crate::paste::count_lines(&raw),
                estimated_tokens: est,
                raw,
                range_mode: false,
                range_input: String::new(),
            });
            self.status = "Large paste exceeds available context — choose an action".into();
            return;
        }
        if let Some(id) = self
            .buf
            .insert_paste(raw, &self.paste_cfg, self.spill_dir.as_deref())
            && let Some(p) = self.buf.pastes().into_iter().find(|p| p.id == id)
        {
            self.status = format!(
                "Collapsed paste #{} ({} lines, ~{} tok)",
                p.id,
                format_count(p.line_count),
                format_count(p.estimated_tokens)
            );
        }
        self.palette = false;
        self.dirty = true;
        self.draft_at = Some(Instant::now());
    }

    fn flush_paste_accumulator(&mut self) {
        if let Some(raw) = self.accumulator.flush() {
            self.ingest_paste(raw);
        }
    }

    fn current_plain_text(&self) -> String {
        self.buf.expand_for_model().unwrap_or_default()
    }

    fn message(&mut self, message: Message) {
        if message.role == "user" {
            let mut snap = SegmentedBuffer::default();
            snap.set_plain_text(message.content.clone());
            self.prompt_history.push(snap);
            self.history_index = None;
        }
        self.messages.push_back(message);
        while self.messages.len() > 300 {
            self.messages.pop_front();
        }
    }
    fn event(&mut self, event: Event, requests: &Sender<Request>) -> bool {
        self.dirty = true;
        match event {
            Event::Ready {
                session,
                history,
                mode,
                project,
                branch,
            } => {
                self.messages.clear();
                self.prompt_history.clear();
                self.history_index = None;
                self.project = project;
                self.branch = branch;
                self.session_id = session.id;
                self.tokens_in = session.input_tokens;
                self.tokens_out = session.output_tokens;
                self.model = session.model;
                self.mode = mode as usize;
                self.buf = SegmentedBuffer::from_draft(&session.draft);
                self.sessions = None;
                self.scroll = 0;
                self.status = "Ready".into();
                self.progress = None;
                self.compaction = None;
                for message in history {
                    self.message(message);
                }
            }
            Event::Message(message) => {
                if message.role == "assistant" {
                    self.stream.clear();
                }
                if message.role == "local" {
                    self.approval_command = false;
                }
                self.message(message);
            }
            Event::Delta(text) => {
                if !text.trim().is_empty() {
                    self.status = "Responding".into();
                    self.progress = None;
                    self.thinking_preview = None;
                }
                self.stream.push_str(&text);
            }
            Event::Reset => {
                self.stream.clear();
                self.progress = None;
                self.thinking_preview = None;
            }
            Event::ModelPending => {
                self.status = "Thinking".into();
                self.thinking_preview = None;
            }
            Event::Reasoning(text) => {
                let clean = sanitize(&text)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if !clean.is_empty() {
                    self.status = "Thinking".into();
                    self.thinking_preview = Some(clean);
                }
            }
            Event::Progress(text) => {
                let text = activity_update(&text);
                if !text.is_empty() {
                    self.progress = Some(text.to_owned());
                }
            }
            Event::Status(text) => self.status = text,
            Event::UpdateNotice(text) => self.update_notice = text,
            Event::Error(error) => {
                if self.status == "Opening session" {
                    self.fatal = Some(error.clone());
                }
                self.status = "Needs attention".into();
                self.progress = None;
                self.thinking_preview = None;
                self.approval_command = false;
                self.compaction = None;
                self.message(Message::new("error", error));
            }
            Event::Done => {
                self.busy = None;
                self.busy_started = None;
                self.approval = None;
                self.question = None;
                self.stream.clear();
                self.progress = None;
                self.thinking_preview = None;
                if self.status != "Needs attention" {
                    self.status = "Ready".into();
                }
                if let Some(prompt) = self.queue.pop_front() {
                    self.submit(prompt, requests);
                }
            }
            Event::Approval(text) => {
                self.approval_scroll = 0;
                self.approval = Some(text);
            }
            Event::Question { prompt, reply } => {
                self.progress = None;
                self.thinking_preview = None;
                self.question = Some(QuestionBox {
                    prompt,
                    reply,
                    input: SegmentedBuffer::default(),
                    scroll: 0,
                    max_scroll: std::cell::Cell::new(0),
                    overflow: false,
                });
                self.status = "Waiting for your answer".into();
            }
            Event::Sessions(sessions) => {
                self.sessions = Some(sessions);
                self.selection = 0;
                self.palette = false;
                self.file_picker = None;
            }
            Event::FileList { query, entries } => {
                if let Some(fp) = &mut self.file_picker
                    && fp.query == query
                {
                    fp.entries = entries;
                    fp.selected = fp.selected.min(fp.entries.len().saturating_sub(1));
                }
            }
            Event::Attach {
                path,
                is_image,
                label,
            } => {
                let atom = if is_image {
                    Segment::ImageRef {
                        path,
                        label: Some(label),
                    }
                } else {
                    Segment::FileRef {
                        path,
                        label: Some(label),
                    }
                };
                self.buf.insert_atom(atom);
                self.buf.insert_text(" ");
                self.file_picker = None;
                self.status = if is_image {
                    "Image attached · press Enter to send".into()
                } else {
                    "File attached · press Enter to send".into()
                };
            }
            Event::JobStartedTurn(cancel) => {
                self.busy = Some(cancel);
                self.busy_started = Some(Instant::now());
                self.status = "Task finished · reporting".into();
            }
            Event::RunningJobs(jobs) => {
                let now = Instant::now();
                self.running_jobs = jobs.into_iter().map(|j| (j, now)).collect();
            }
            Event::Models { models, thinking } => {
                let selected = models.iter().position(|m| m.active).unwrap_or(0);
                let thinking_idx = THINKING_LEVELS
                    .iter()
                    .position(|l| *l == thinking)
                    .unwrap_or(0);
                self.thinking = thinking;
                self.picker = Some(PickerModal::Models {
                    models,
                    thinking_idx,
                    selected,
                });
                self.palette = false;
            }
            Event::ConfigModal(form) => {
                self.picker = Some(PickerModal::Config { form, field: 1 });
                self.palette = false;
            }
            Event::SetupModal(form) => {
                self.picker = Some(PickerModal::Setup(SetupState::new(form)));
                self.palette = false;
            }
            Event::SetupModels(res) => {
                if let Some(PickerModal::Setup(setup)) = &mut self.picker {
                    setup.fetching = None;
                    match res {
                        Ok(ids) => {
                            setup.model_selected = 0;
                            setup.model_scroll = 0;
                            if ids.is_empty() {
                                setup.models.clear();
                                setup.notice = Some((
                                    true,
                                    "No models returned by /models — type a model ID manually"
                                        .into(),
                                ));
                            } else {
                                let count = ids.len();
                                let existing = setup.form.model_id.trim();
                                if let Some(pos) = ids.iter().position(|m| m == existing) {
                                    setup.model_selected = pos;
                                }
                                setup.models = ids;
                                setup.field = 4;
                                setup.notice = Some((
                                    false,
                                    format!("Fetched {count} models · ↑↓ and Enter to pick"),
                                ));
                            }
                        }
                        Err(err) => {
                            setup.notice = Some((true, err));
                        }
                    }
                }
            }
            Event::SetupResult(res) => match res {
                Ok(model_id) => {
                    self.picker = None;
                    self.status = format!("Setup complete · {model_id}");
                }
                Err(err) => {
                    if let Some(PickerModal::Setup(setup)) = &mut self.picker {
                        setup.saving = false;
                        setup.notice = Some((true, err));
                    } else {
                        self.status = "Needs attention".into();
                        self.message(Message::new("error", err));
                    }
                }
            },
            Event::Thinking(level) => self.thinking = level,
            Event::Usage { input, output } => {
                self.tokens_in = self.tokens_in.saturating_add(input);
                self.tokens_out = self.tokens_out.saturating_add(output);
            }
            Event::Context {
                used,
                window,
                reserve,
            } => {
                self.context_used = used;
                self.context_window = window;
                self.reserve_tokens = reserve;
            }
            Event::Compacting => {
                self.compaction = Some(CompactionActivity {
                    started: Instant::now(),
                    finished: None,
                });
            }
            Event::Compacted { before, after } => {
                if let Some(activity) = &mut self.compaction {
                    let label = if after < before {
                        format!(
                            "Compacted context · {} → {}",
                            format_k(before),
                            format_k(after)
                        )
                    } else {
                        "Context already compact".into()
                    };
                    activity.finished = Some((Instant::now(), label));
                }
            }
            Event::Tasks(tasks) => self.tasks = tasks,
            Event::Goal(goal) => self.goal = goal,
            Event::Bindings(bindings) => self.bindings = bindings,
            Event::PasteSettings {
                config,
                context_window,
                reserve_tokens,
            } => {
                self.paste_cfg = config;
                self.context_window = context_window;
                self.reserve_tokens = reserve_tokens;
            }
            Event::Pastes(pastes) => self.persisted_pastes = pastes,
            Event::Exit => return false,
        }
        true
    }
    fn submit(&mut self, text: String, requests: &Sender<Request>) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if text.starts_with('/') {
            match text.as_str() {
                "/stop" | "/retry cancel" => {
                    if let Some(cancel) = &self.busy {
                        cancel.set();
                    }
                    self.queue.clear();
                }
                "/retry now"
                    if self.busy.is_some() && self.status.starts_with("Connection interrupted") =>
                {
                    if let Some(cancel) = &self.busy {
                        cancel.retry_now();
                    }
                    self.status = "Retrying now".into();
                }
                "/thinking" | "/reasoning" => {
                    let selected = THINKING_LEVELS
                        .iter()
                        .position(|l| *l == self.thinking)
                        .unwrap_or(0);
                    self.picker = Some(PickerModal::Thinking { selected });
                }
                "/mode" => {
                    self.picker = Some(PickerModal::Mode {
                        selected: self.mode.min(PERMISSION_MODES.len() - 1),
                    });
                }
                "/expand" => self.details = true,
                "/collapse" => self.details = false,
                "/paste expand" => {
                    self.buf.set_all_collapsed(false);
                    self.status = "Expanded composer pastes".into();
                }
                "/paste collapse" => {
                    self.buf.set_all_collapsed(true);
                    self.status = "Collapsed composer pastes".into();
                }
                _ if text.starts_with("/paste edit ") => {
                    if let Ok(id) = text["/paste edit ".len()..].trim().parse::<u64>()
                        && let Some(paste) = self.buf.find_paste_mut(id)
                        && let Ok(content) = paste.source.read_full()
                    {
                        self.paste_preview = Some(PastePreview {
                            id,
                            scroll: 0,
                            editing: true,
                            edit_text: content,
                            copied_notice: false,
                        });
                    } else {
                        self.status = "Paste not found in composer".into();
                    }
                }
                "/paste preview" => {
                    self.status = "usage: /paste preview <id>".into();
                }
                _ if text.starts_with("/paste preview ") => {
                    let arg = text["/paste preview ".len()..].trim();
                    if let Ok(id) = arg.parse::<u64>()
                        && self.buf.pastes().iter().any(|p| p.id == id)
                    {
                        self.paste_preview = Some(PastePreview {
                            id,
                            scroll: 0,
                            editing: false,
                            edit_text: String::new(),
                            copied_notice: false,
                        });
                    } else {
                        let _ = requests.send(Request::Slash(text));
                    }
                }
                "/tasks pane" | "/tab" | "/session pane" => {
                    self.task_pane = !self.task_pane;
                    self.pane_scroll = 0;
                }
                "/todo box" | "/goal box" => self.todo_box = !self.todo_box,
                "/queue" => {
                    let listing = if self.queue.is_empty() {
                        "Queue is empty".to_owned()
                    } else {
                        self.queue
                            .iter()
                            .enumerate()
                            .map(|(i, q)| format!("{}. {}", i + 1, preview(q, 120)))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    self.message(Message::new("local", listing));
                }
                "/queue clear" => {
                    self.queue.clear();
                    self.status = "Cleared follow-up queue".into();
                }
                _ if text.starts_with("/queue drop ") => {
                    if let Ok(index) = text["/queue drop ".len()..].trim().parse::<usize>()
                        && let Some(pos) = index.checked_sub(1)
                        && pos < self.queue.len()
                    {
                        self.queue.remove(pos);
                        self.status = format!("{} queued", self.queue.len());
                    }
                }
                "/continue" if self.busy.is_none() && !self.approval_command => {
                    let cancel = Cancel::default();
                    self.busy = Some(cancel.clone());
                    self.busy_started = Some(Instant::now());
                    let _ = requests.send(Request::Continue(cancel));
                }
                _ if self.busy.is_some() || self.approval_command => {
                    self.status = "Finish or cancel the current operation first".into()
                }
                _ if text.starts_with("/goal ")
                    && !matches!(text.as_str(), "/goal clear" | "/goal box")
                    && self.busy.is_none()
                    && !self.approval_command =>
                {
                    let objective = text["/goal ".len()..].trim().to_owned();
                    if objective.is_empty() {
                        let _ = requests.send(Request::Slash("/goal".into()));
                    } else {
                        let cancel = Cancel::default();
                        self.busy = Some(cancel.clone());
                        self.busy_started = Some(Instant::now());
                        self.scroll = 0;
                        self.status = "Working toward goal".into();
                        let _ = requests.send(Request::Goal(objective, cancel));
                    }
                }
                _ if text == "/skill run" || text.starts_with("/skill run ") => {
                    let cancel = Cancel::default();
                    self.busy = Some(cancel.clone());
                    self.busy_started = Some(Instant::now());
                    self.scroll = 0;
                    self.status = "Loading skill".into();
                    let input = text["/skill run".len()..].trim().to_owned();
                    let _ = requests.send(Request::RunSkill(input, cancel));
                }
                _ => {
                    self.approval_command = ["/undo", "/redo", "/rewind"]
                        .contains(&text.split_whitespace().next().unwrap_or_default());
                    let _ = requests.send(Request::Slash(text));
                }
            }
        } else if self.busy.is_some() {
            if self.queue.len() < 8 {
                self.queue.push_back(text);
                self.status = format!("{} queued · Ctrl+C cancels", self.queue.len());
            } else {
                self.buf.set_plain_text(text);
                self.status = "Follow-up queue is full".into();
            }
        } else if !self.approval_command {
            let cancel = Cancel::default();
            self.busy = Some(cancel.clone());
            self.busy_started = Some(Instant::now());
            self.scroll = 0;
            self.status = "Working".into();
            let _ = requests.send(Request::Prompt(text, cancel));
        }
    }
}

impl State {
    fn sync_file_picker(&mut self, requests: &Sender<Request>) {
        if self.palette {
            self.file_picker = None;
            return;
        }
        match self.buf.at_query_before_cursor() {
            Some(query) => {
                let needs_fetch = self.file_picker.as_ref().is_none_or(|fp| fp.query != query);
                if needs_fetch {
                    self.file_picker = Some(FilePickerState {
                        query: query.clone(),
                        entries: Vec::new(),
                        selected: 0,
                    });
                    let _ = requests.send(Request::ListDir(query));
                }
            }
            None => self.file_picker = None,
        }
    }

    fn apply_file_picker_entry(&mut self, requests: &Sender<Request>) -> bool {
        let Some(fp) = &self.file_picker else {
            return false;
        };
        let Some(entry) = fp.entries.get(fp.selected).cloned() else {
            return false;
        };
        if entry.is_dir {
            let next_query = format!("{}/", entry.path.trim_end_matches('/'));
            self.buf
                .replace_at_token_with_text(&format!("@{next_query}"));
            self.file_picker = Some(FilePickerState {
                query: next_query.clone(),
                entries: Vec::new(),
                selected: 0,
            });
            let _ = requests.send(Request::ListDir(next_query));
        } else {
            let label = std::path::Path::new(&entry.path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| entry.path.clone());
            let atom = if entry.is_image {
                Segment::ImageRef {
                    path: entry.path,
                    label: Some(label),
                }
            } else {
                Segment::FileRef {
                    path: entry.path,
                    label: Some(label),
                }
            };
            self.buf.replace_at_token_with_atom(atom);
            self.file_picker = None;
        }
        true
    }

    fn submit_buffer(&mut self, buf: SegmentedBuffer, requests: &Sender<Request>) {
        if buf.pastes().is_empty() && !buf.has_attachments() {
            let text = buf.expand_for_model().unwrap_or_default();
            self.submit(text, requests);
            return;
        }
        let content = match buf.expand_for_model() {
            Ok(text) => text,
            Err(err) => {
                self.status = format!("Paste read failed: {err}");
                return;
            }
        };
        let display = buf.display_summary(&self.paste_cfg, false);
        let pastes = buf.paste_records().unwrap_or_default();
        let attachments = buf
            .attachments()
            .into_iter()
            .map(|(path, is_image)| AttachmentRef { path, is_image })
            .collect();
        if self.busy.is_some() {
            if self.queue.len() < 8 {
                self.queue.push_back(content);
                self.status = format!("{} queued · Ctrl+C cancels", self.queue.len());
            } else {
                self.buf = buf;
                self.status = "Follow-up queue is full".into();
            }
            return;
        }
        if !self.approval_command {
            self.prompt_history.push(buf);
            self.history_index = None;
            let cancel = Cancel::default();
            self.busy = Some(cancel.clone());
            self.busy_started = Some(Instant::now());
            self.scroll = 0;
            self.status = "Working".into();
            let _ = requests.send(Request::PromptWithPaste {
                content,
                display,
                pastes,
                attachments,
                cancel,
            });
        }
    }

    fn handle_batch(
        &mut self,
        batch: Vec<event::Event>,
        modal_open: bool,
        requests: &Sender<Request>,
        approvals: &Sender<bool>,
    ) -> bool {
        if modal_open {
            for ev in batch {
                match ev {
                    event::Event::Key(key) => {
                        if !self.key(key, requests, approvals) {
                            return false;
                        }
                    }
                    event::Event::Resize(..) => self.dirty = true,
                    event::Event::Paste(text) => {
                        if let Some(question) = &mut self.question {
                            question.insert(&text);
                            self.dirty = true;
                        } else if let Some(PickerModal::Setup(setup)) = &mut self.picker {
                            setup.insert_paste(&text);
                            self.dirty = true;
                        } else if let Some(PickerModal::Config { form, field }) = &mut self.picker {
                            let clean: String = text
                                .chars()
                                .filter(|c| !c.is_control() && !matches!(c, '\r' | '\n'))
                                .collect();
                            match *field {
                                1 => form.base_url.push_str(&clean),
                                2 => form.api_key_env.push_str(&clean),
                                3 => form.api_key.push_str(&clean),
                                4 => form.model_id.push_str(&clean),
                                5 => form
                                    .context_window
                                    .extend(clean.chars().filter(|c| c.is_ascii_digit())),
                                6 => form
                                    .max_output_tokens
                                    .extend(clean.chars().filter(|c| c.is_ascii_digit())),
                                _ => {}
                            }
                            self.dirty = true;
                        }
                    }
                    _ => {}
                }
            }
            return true;
        }
        let pasteable_count = batch
            .iter()
            .filter(|ev| matches!(ev, event::Event::Key(k) if pasteable_key(k).is_some()))
            .count();
        let has_paste_event = batch.iter().any(|ev| matches!(ev, event::Event::Paste(_)));
        let burst_mode = self.paste_cfg.enabled
            && (has_paste_event || pasteable_count >= 2 || self.accumulator.pending());
        for ev in batch {
            match ev {
                event::Event::Paste(text) => {
                    self.accumulator.push(&text);
                    self.palette = false;
                    self.dirty = true;
                }
                event::Event::Key(key) if key.kind == KeyEventKind::Release => {}
                event::Event::Key(key) => {
                    if burst_mode && let Some(ch) = pasteable_key(&key) {
                        let mut tmp = [0u8; 4];
                        self.accumulator.push(ch.encode_utf8(&mut tmp));
                        self.palette = false;
                        self.dirty = true;
                    } else if !self.key(key, requests, approvals) {
                        return false;
                    }
                }
                event::Event::Resize(..) => {
                    self.flush_paste_accumulator();
                    self.dirty = true;
                }
                event::Event::Mouse(mouse) => {
                    let over_pane = self.pane_rect.get().is_some_and(|r| {
                        mouse.column >= r.x
                            && mouse.column < r.x + r.width
                            && mouse.row >= r.y
                            && mouse.row < r.y + r.height
                    });
                    match mouse.kind {
                        MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                            if let Some(btn) = self.tab_toggle_rect.get()
                                && mouse.column >= btn.x
                                && mouse.column < btn.x + btn.width
                                && mouse.row >= btn.y
                                && mouse.row < btn.y + btn.height
                            {
                                self.task_pane = !self.task_pane;
                                self.pane_scroll = 0;
                                self.dirty = true;
                            }
                        }
                        MouseEventKind::ScrollUp if over_pane => {
                            let max_p = self.pane_max_scroll.get();
                            self.pane_scroll = (self.pane_scroll + 2).min(max_p);
                            self.dirty = true;
                        }
                        MouseEventKind::ScrollDown if over_pane => {
                            self.pane_scroll = self.pane_scroll.saturating_sub(2);
                            self.dirty = true;
                        }
                        MouseEventKind::ScrollUp => {
                            let max_s = self.max_scroll.get();
                            self.scroll = (self.scroll + 3).min(max_s.max(self.scroll));
                            self.dirty = true;
                        }
                        MouseEventKind::ScrollDown => {
                            self.scroll = self.scroll.saturating_sub(3);
                            self.dirty = true;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn key(&mut self, key: KeyEvent, requests: &Sender<Request>, approvals: &Sender<bool>) -> bool {
        if key.kind == KeyEventKind::Release {
            return true;
        }
        self.flush_paste_accumulator();
        self.dirty = true;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if let Some(question) = &mut self.question {
            match key.code {
                KeyCode::Esc => {
                    let _ = question.reply.send(None);
                    self.question = None;
                }
                KeyCode::Char('c') if ctrl => {
                    if let Some(cancel) = &self.busy {
                        cancel.set();
                    }
                    self.question = None;
                }
                KeyCode::Enter if shift => question.insert("\n"),
                KeyCode::Char('j') if ctrl => question.insert("\n"),
                KeyCode::Enter => {
                    if !question.overflow
                        && let Ok(answer) = question.input.expand_for_model()
                        && !answer.trim().is_empty()
                    {
                        let _ = question.reply.send(Some(answer));
                        self.question = None;
                    }
                }
                KeyCode::PageUp => question.scroll = question.scroll.saturating_sub(3),
                KeyCode::PageDown => {
                    question.scroll = (question.scroll + 3).min(question.max_scroll.get())
                }
                KeyCode::Left => question.input.move_left(),
                KeyCode::Right => question.input.move_right(),
                KeyCode::Home => question.input.home(),
                KeyCode::End => question.input.end(),
                KeyCode::Backspace => {
                    question.input.delete_back();
                    question.overflow = false;
                }
                KeyCode::Delete => {
                    question.input.delete_forward();
                    question.overflow = false;
                }
                KeyCode::Char(ch) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                    question.insert(&ch.to_string());
                }
                _ => {}
            }
            return true;
        }
        if let Some(picker) = &mut self.picker {
            match picker {
                PickerModal::Models {
                    models,
                    thinking_idx,
                    selected,
                } => match key.code {
                    KeyCode::Esc => self.picker = None,
                    KeyCode::Up => *selected = selected.saturating_sub(1),
                    KeyCode::Down => {
                        *selected = (*selected + 1).min(models.len().saturating_sub(1));
                    }
                    KeyCode::Left => {
                        *thinking_idx = if *thinking_idx == 0 {
                            THINKING_LEVELS.len() - 1
                        } else {
                            *thinking_idx - 1
                        };
                    }
                    KeyCode::Right | KeyCode::Tab => {
                        *thinking_idx = (*thinking_idx + 1) % THINKING_LEVELS.len();
                    }
                    KeyCode::Char('f' | 'F') => {
                        self.status = "Fetching models…".into();
                        let _ = requests.send(Request::Slash("/models fetch".into()));
                    }
                    KeyCode::Enter => {
                        let chosen_model = models.get(*selected).map(|m| m.alias.clone());
                        let chosen_thinking = THINKING_LEVELS[*thinking_idx].to_owned();
                        self.picker = None;
                        if let Some(alias) = chosen_model {
                            self.model = alias.clone();
                            let _ = requests.send(Request::Slash(format!("/model {alias}")));
                        }
                        self.thinking = chosen_thinking.clone();
                        let _ =
                            requests.send(Request::Slash(format!("/thinking {chosen_thinking}")));
                    }
                    _ => {}
                },
                PickerModal::Thinking { selected } => match key.code {
                    KeyCode::Esc => self.picker = None,
                    KeyCode::Up => *selected = selected.saturating_sub(1),
                    KeyCode::Down => {
                        *selected = (*selected + 1).min(THINKING_LEVELS.len() - 1);
                    }
                    KeyCode::Enter => {
                        let chosen = THINKING_LEVELS[*selected].to_owned();
                        self.picker = None;
                        self.thinking = chosen.clone();
                        let _ = requests.send(Request::Slash(format!("/thinking {chosen}")));
                    }
                    _ => {}
                },
                PickerModal::Mode { selected } => match key.code {
                    KeyCode::Esc => self.picker = None,
                    KeyCode::Up => *selected = selected.saturating_sub(1),
                    KeyCode::Down => {
                        *selected = (*selected + 1).min(PERMISSION_MODES.len() - 1);
                    }
                    KeyCode::Enter => {
                        let mode_idx = *selected;
                        let mode_name = PERMISSION_MODES[mode_idx].0;
                        self.picker = None;
                        self.mode = mode_idx;
                        let _ = requests.send(Request::Slash(format!("/mode {mode_name}")));
                    }
                    _ => {}
                },
                PickerModal::Config { form, field } => {
                    const TYPES: &[&str] = &["openai-compatible", "openai-responses", "anthropic"];
                    match key.code {
                        KeyCode::Esc => self.picker = None,
                        KeyCode::Up => *field = field.saturating_sub(1),
                        KeyCode::Down | KeyCode::Tab => *field = (*field + 1) % 7,
                        KeyCode::Left if *field == 0 => {
                            let idx = TYPES
                                .iter()
                                .position(|t| *t == form.provider_type)
                                .unwrap_or(0);
                            form.provider_type =
                                TYPES[(idx + TYPES.len() - 1) % TYPES.len()].to_owned();
                        }
                        KeyCode::Right if *field == 0 => {
                            let idx = TYPES
                                .iter()
                                .position(|t| *t == form.provider_type)
                                .unwrap_or(0);
                            form.provider_type = TYPES[(idx + 1) % TYPES.len()].to_owned();
                        }
                        KeyCode::Enter | KeyCode::Char('s')
                            if key.code == KeyCode::Enter || ctrl =>
                        {
                            let saved = form.clone();
                            self.picker = None;
                            let _ = requests.send(Request::SaveConfig(saved));
                        }
                        KeyCode::Backspace => {
                            let target = match *field {
                                1 => &mut form.base_url,
                                2 => &mut form.api_key_env,
                                3 => &mut form.api_key,
                                4 => &mut form.model_id,
                                5 => &mut form.context_window,
                                6 => &mut form.max_output_tokens,
                                _ => return true,
                            };
                            target.pop();
                        }
                        KeyCode::Char(c) if !ctrl => {
                            if (*field == 5 || *field == 6) && !c.is_ascii_digit() {
                                return true;
                            }
                            let target = match *field {
                                1 => &mut form.base_url,
                                2 => &mut form.api_key_env,
                                3 => &mut form.api_key,
                                4 => &mut form.model_id,
                                5 => &mut form.context_window,
                                6 => &mut form.max_output_tokens,
                                _ => return true,
                            };
                            target.push(c);
                        }
                        _ => {}
                    }
                }
                PickerModal::Setup(setup) => match key.code {
                    KeyCode::Char('d') if ctrl => {
                        if let Some(cancel) = setup.fetching.take() {
                            cancel.set();
                        }
                        return false;
                    }
                    KeyCode::Char('c') if ctrl => {
                        if let Some(cancel) = setup.fetching.take() {
                            cancel.set();
                            setup.notice = Some((false, "Fetch cancelled".into()));
                        } else {
                            return false;
                        }
                    }
                    KeyCode::Esc => {
                        if let Some(cancel) = setup.fetching.take() {
                            cancel.set();
                            setup.notice = Some((false, "Fetch cancelled".into()));
                        } else {
                            self.picker = None;
                        }
                    }
                    KeyCode::Char('f') if ctrl => setup.trigger_fetch(requests),
                    KeyCode::Char('s') if ctrl => setup.trigger_save(requests),
                    KeyCode::Tab => setup.field = (setup.field + 1) % SETUP_FIELDS,
                    KeyCode::BackTab => {
                        setup.field = (setup.field + SETUP_FIELDS - 1) % SETUP_FIELDS
                    }
                    KeyCode::Up => {
                        if setup.field == 4 {
                            let len = setup.filtered_models().len();
                            if len > 0 && setup.model_selected > 0 {
                                setup.model_selected -= 1;
                            } else {
                                setup.field = 3;
                            }
                        } else {
                            setup.field = setup.field.saturating_sub(1);
                        }
                    }
                    KeyCode::Down => {
                        if setup.field == 4 {
                            let len = setup.filtered_models().len();
                            if len > 0 && setup.model_selected + 1 < len {
                                setup.model_selected += 1;
                            } else {
                                setup.field = 5;
                            }
                        } else {
                            setup.field = (setup.field + 1).min(SETUP_FIELDS - 1);
                        }
                    }
                    KeyCode::Left if setup.field == 0 => setup.cycle_provider(-1),
                    KeyCode::Right if setup.field == 0 => setup.cycle_provider(1),
                    KeyCode::Char(' ') if setup.field == 0 => setup.cycle_provider(1),
                    KeyCode::Enter | KeyCode::Char(' ') if setup.field == 3 => {
                        setup.trigger_fetch(requests);
                    }
                    KeyCode::Enter | KeyCode::Char(' ') if setup.field == 5 => {
                        setup.trigger_save(requests);
                    }
                    KeyCode::Enter => match setup.field {
                        0..=2 => setup.field += 1,
                        4 => {
                            let picked = setup
                                .filtered_models()
                                .get(setup.model_selected)
                                .map(|s| (*s).to_owned());
                            if let Some(id) = picked {
                                setup.form.model_id = id;
                                setup.notice =
                                    Some((false, "Model selected · press Enter to save".into()));
                            }
                            setup.field = 5;
                        }
                        _ => {}
                    },
                    KeyCode::Backspace => {
                        let target = match setup.field {
                            1 => &mut setup.form.base_url,
                            2 => &mut setup.form.api_key,
                            4 => {
                                setup.model_selected = 0;
                                setup.model_scroll = 0;
                                &mut setup.form.model_id
                            }
                            _ => return true,
                        };
                        target.pop();
                    }
                    KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                        let target = match setup.field {
                            1 => &mut setup.form.base_url,
                            2 => &mut setup.form.api_key,
                            4 => {
                                setup.model_selected = 0;
                                setup.model_scroll = 0;
                                &mut setup.form.model_id
                            }
                            _ => return true,
                        };
                        target.push(c);
                    }
                    _ => {}
                },
            }
            return true;
        }
        if let Some(modal) = &mut self.large_paste {
            if modal.range_mode {
                match key.code {
                    KeyCode::Esc => modal.range_mode = false,
                    KeyCode::Backspace => {
                        modal.range_input.pop();
                    }
                    KeyCode::Char(c) if c.is_ascii_digit() || c == '-' => {
                        modal.range_input.push(c);
                    }
                    KeyCode::Enter => {
                        let parsed = modal
                            .range_input
                            .split_once('-')
                            .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
                        if let Some((start, end)) = parsed
                            && let Ok(sliced) = slice_lines(&modal.raw, start, end)
                        {
                            self.large_paste = None;
                            let _ = self.buf.insert_paste(
                                sliced,
                                &self.paste_cfg,
                                self.spill_dir.as_deref(),
                            );
                            self.status = format!("Inserted lines {start}-{end}");
                        } else {
                            self.status = "Enter range as start-end (e.g. 1-200)".into();
                        }
                    }
                    _ => {}
                }
                return true;
            }
            match key.code {
                KeyCode::Char('1') | KeyCode::Enter => {
                    let raw = self.large_paste.take().unwrap().raw;
                    let _ = self
                        .buf
                        .insert_paste(raw, &self.paste_cfg, self.spill_dir.as_deref());
                    self.status = "Inserted full paste content".into();
                }
                KeyCode::Char('2') => {
                    let raw = self.large_paste.take().unwrap().raw;
                    let seg = crate::paste::PasteSegment::new(
                        self.buf.next_id,
                        raw,
                        &self.paste_cfg,
                        self.spill_dir.as_deref(),
                    );
                    let dir = self
                        .spill_dir
                        .clone()
                        .unwrap_or_else(|| std::env::temp_dir().join("zyra-pastes"));
                    if let Ok(path) = seg.write_local_ref(&dir) {
                        self.buf.save();
                        self.buf.insert_atom(Segment::FileRef {
                            path: path.to_string_lossy().into_owned(),
                            label: Some(format!("paste #{} ({} lines)", seg.id, seg.line_count)),
                        });
                        self.buf.next_id += 1;
                        self.status = format!("Attached {}", path.display());
                    } else {
                        self.status = "Failed to write local paste file".into();
                    }
                }
                KeyCode::Char('3') => {
                    modal.range_mode = true;
                    modal.range_input.clear();
                }
                KeyCode::Char('4') | KeyCode::Esc => {
                    self.large_paste = None;
                    self.status = "Cancelled large paste".into();
                }
                _ => {}
            }
            return true;
        }
        if let Some(pv) = &mut self.paste_preview {
            if pv.editing {
                match key.code {
                    KeyCode::Esc => {
                        pv.editing = false;
                        pv.edit_text.clear();
                    }
                    KeyCode::Enter if shift => pv.edit_text.push('\n'),
                    KeyCode::Enter if ctrl => {
                        let id = pv.id;
                        let updated = std::mem::take(&mut pv.edit_text);
                        self.paste_preview = None;
                        if let Some(p) = self.buf.find_paste_mut(id) {
                            p.update_content(updated, &self.paste_cfg, self.spill_dir.as_deref());
                            self.status = format!("Updated paste #{id}");
                        }
                    }
                    KeyCode::Char('s') if ctrl => {
                        let id = pv.id;
                        let updated = std::mem::take(&mut pv.edit_text);
                        self.paste_preview = None;
                        if let Some(p) = self.buf.find_paste_mut(id) {
                            p.update_content(updated, &self.paste_cfg, self.spill_dir.as_deref());
                            self.status = format!("Updated paste #{id}");
                        }
                    }
                    KeyCode::Backspace => {
                        pv.edit_text.pop();
                    }
                    KeyCode::Char('j') if ctrl => pv.edit_text.push('\n'),
                    KeyCode::Char(c) if !ctrl => pv.edit_text.push(c),
                    _ => {}
                }
                return true;
            }
            match key.code {
                KeyCode::Esc => self.paste_preview = None,
                KeyCode::Up => pv.scroll = pv.scroll.saturating_sub(1),
                KeyCode::Down => pv.scroll = pv.scroll.saturating_add(1),
                KeyCode::PageUp => pv.scroll = pv.scroll.saturating_sub(12),
                KeyCode::PageDown => pv.scroll = pv.scroll.saturating_add(12),
                KeyCode::Home => pv.scroll = 0,
                KeyCode::End => {
                    if let Some(p) = self.buf.pastes().into_iter().find(|p| p.id == pv.id) {
                        pv.scroll = p.line_count.saturating_sub(1);
                    }
                }
                KeyCode::Char('e') => {
                    let id = pv.id;
                    if let Some(p) = self.buf.pastes().into_iter().find(|p| p.id == id)
                        && let Ok(text) = p.source.read_full()
                    {
                        pv.editing = true;
                        pv.edit_text = text;
                    }
                }
                KeyCode::Char('c') => {
                    let id = pv.id;
                    if let Some(p) = self.buf.pastes().into_iter().find(|p| p.id == id)
                        && let Ok(text) = p.source.read_full()
                    {
                        self.pending_osc52 = Some(osc52_copy_sequence(&text));
                        pv.copied_notice = true;
                        self.status = format!("Copied paste #{id} via OSC 52");
                    }
                }
                _ => {}
            }
            return true;
        }
        if ctrl && key.code == KeyCode::Char('c') {
            if !self.buf.is_empty() {
                self.buf.clear();
                self.palette = false;
                self.last_interrupt = None;
                self.status = "Cleared input (Ctrl+Z to undo)".into();
                self.draft_at = Some(Instant::now());
                return true;
            }
            if self
                .last_interrupt
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
            {
                return false;
            }
            self.last_interrupt = Some(Instant::now());
            self.queue.clear();
            let interrupted = self.busy.is_some();
            if let Some(cancel) = &self.busy {
                cancel.set();
            }
            if self.approval.take().is_some() {
                let _ = approvals.send(false);
            }
            self.status = if interrupted {
                "Interrupted · Ctrl+C again to exit".into()
            } else {
                "Ctrl+C again to exit".into()
            };
            return true;
        }
        if self.approval.is_some() {
            match key.code {
                KeyCode::Char('y' | 'Y') => {
                    self.approval = None;
                    let _ = approvals.send(true);
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                    self.approval = None;
                    let _ = approvals.send(false);
                }
                KeyCode::Up => self.approval_scroll = self.approval_scroll.saturating_sub(1),
                KeyCode::Down => self.approval_scroll = self.approval_scroll.saturating_add(1),
                KeyCode::PageUp => self.approval_scroll = self.approval_scroll.saturating_sub(10),
                KeyCode::PageDown => self.approval_scroll = self.approval_scroll.saturating_add(10),
                _ => {}
            }
            return true;
        }
        if let Some(sessions) = &self.sessions {
            match key.code {
                KeyCode::Esc => self.sessions = None,
                KeyCode::Up => self.selection = self.selection.saturating_sub(1),
                KeyCode::Down => {
                    self.selection = (self.selection + 1).min(sessions.len().saturating_sub(1))
                }
                KeyCode::Enter => {
                    if self.buf.is_empty()
                        && self.status.starts_with("Connection interrupted")
                        && let Some(cancel) = &self.busy
                    {
                        cancel.retry_now();
                        self.status = "Retrying now".into();
                        return true;
                    }
                    if let Some(session) = sessions.get(self.selection) {
                        let _ = requests.send(Request::Select(session.id.clone()));
                        self.sessions = None;
                    }
                }
                KeyCode::Char('/') => {
                    self.sessions = None;
                    self.buf.set_plain_text("/history search ".into());
                }
                KeyCode::Char('p') => {
                    if let Some(session) = sessions.get(self.selection) {
                        let cmd = if session.pinned { "/unpin" } else { "/pin" };
                        let _ = requests.send(Request::Slash(format!("{cmd} {}", session.id)));
                        let _ = requests.send(Request::Slash("/sessions --all".into()));
                    }
                }
                KeyCode::Char('a') => {
                    if let Some(session) = sessions.get(self.selection) {
                        let cmd = if session.archived {
                            "/unarchive"
                        } else {
                            "/archive"
                        };
                        let _ = requests.send(Request::Slash(format!("{cmd} {}", session.id)));
                        let _ = requests.send(Request::Slash("/sessions --all".into()));
                    }
                }
                KeyCode::Char('d') => {
                    if let Some(session) = sessions.get(self.selection) {
                        let _ = requests
                            .send(Request::Slash(format!("/delete-session {}", session.id)));
                        let _ = requests.send(Request::Slash("/sessions --all".into()));
                    }
                }
                KeyCode::Char('f') => {
                    if let Some(session) = sessions.get(self.selection) {
                        let _ = requests.send(Request::Select(session.id.clone()));
                        let _ = requests.send(Request::Slash("/fork".into()));
                        self.sessions = None;
                    }
                }
                _ => {}
            }
            return true;
        }
        if ctrl {
            let custom = match key.code {
                KeyCode::Char(c) => {
                    let needle = format!("ctrl+{c}");
                    self.bindings
                        .iter()
                        .find(|(_, v)| v.eq_ignore_ascii_case(&needle))
                        .map(|(k, _)| k.as_str())
                }
                _ => None,
            };
            if let Some(action) = custom {
                match action {
                    "palette" => {
                        self.buf.set_plain_text("/".into());
                        self.palette = true;
                        self.selection = 0;
                        return true;
                    }
                    "details" => {
                        self.details = !self.details;
                        return true;
                    }
                    "tasks" => {
                        self.task_pane = !self.task_pane;
                        return true;
                    }
                    "search" => {
                        self.buf.set_plain_text("/history search ".into());
                        self.palette = false;
                        return true;
                    }
                    "quit" => return false,
                    _ => {}
                }
            }
            match key.code {
                KeyCode::Char('d') if self.buf.is_empty() => return false,
                KeyCode::Char('t') => self.task_pane = !self.task_pane,
                KeyCode::Char('j') => self.buf.insert_text("\n"),
                KeyCode::Char('u') => self.buf.clear(),
                KeyCode::Char('p') => {
                    self.buf.set_plain_text("/".into());
                    self.palette = true;
                    self.selection = 0;
                }
                KeyCode::Char('o') => {
                    if let Some(paste) = self.buf.focused_paste_mut() {
                        paste.collapsed = !paste.collapsed;
                    } else {
                        self.details = !self.details;
                    }
                }
                KeyCode::Char('r') => {
                    self.buf.set_plain_text("/history search ".into());
                    self.palette = false;
                }
                KeyCode::Up => self.scroll = (self.scroll + 1).min(self.max_scroll.get().max(1)),
                KeyCode::Down => self.scroll = self.scroll.saturating_sub(1),
                KeyCode::Home => self.scroll = self.max_scroll.get(),
                KeyCode::End => self.scroll = 0,
                KeyCode::Char('z') => {
                    self.buf.undo();
                }
                KeyCode::Char('y') => {
                    self.buf.redo();
                }
                KeyCode::Left => self.buf.word_left(),
                KeyCode::Right => self.buf.word_right(),
                _ => {}
            }
        } else {
            match key.code {
                KeyCode::Enter if shift => self.buf.insert_text("\n"),
                KeyCode::Enter => {
                    if let Some(focused) = self.buf.focused_paste() {
                        self.paste_preview = Some(PastePreview {
                            id: focused.id,
                            scroll: 0,
                            editing: false,
                            edit_text: String::new(),
                            copied_notice: false,
                        });
                        return true;
                    }
                    if self.file_picker.is_some() && self.apply_file_picker_entry(requests) {
                        return true;
                    }
                    let plain = self.current_plain_text();
                    if self.palette
                        && !COMMANDS.iter().any(|(name, _)| *name == plain)
                        && let Some((name, _)) = palette(&plain).get(self.selection)
                    {
                        self.buf.set_plain_text((*name).into());
                    }
                    let plain = self.current_plain_text();
                    if matches!(plain.as_str(), "/quit" | "/exit") {
                        return false;
                    }
                    let submitted = std::mem::take(&mut self.buf);
                    self.palette = false;
                    self.file_picker = None;
                    self.submit_buffer(submitted, requests);
                }
                KeyCode::Esc => {
                    if self.file_picker.is_some() {
                        self.file_picker = None;
                    } else if self.palette {
                        self.palette = false;
                    } else if let Some(cancel) = &self.busy {
                        cancel.set();
                        self.queue.clear();
                        self.status = "Interrupted".into();
                    }
                }
                KeyCode::Left => {
                    self.buf.move_left();
                    self.sync_file_picker(requests);
                }
                KeyCode::Right => {
                    self.buf.move_right();
                    self.sync_file_picker(requests);
                }
                KeyCode::Home => {
                    self.buf.home();
                    self.sync_file_picker(requests);
                }
                KeyCode::End => {
                    self.buf.end();
                    self.sync_file_picker(requests);
                }
                KeyCode::Backspace => {
                    self.buf.delete_back();
                    self.sync_file_picker(requests);
                }
                KeyCode::Delete => {
                    self.buf.delete_forward();
                    self.sync_file_picker(requests);
                }
                KeyCode::PageUp => {
                    self.scroll = (self.scroll + 10).min(self.max_scroll.get().max(10_000));
                }
                KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
                KeyCode::Up if shift => {
                    self.scroll = (self.scroll + 1).min(self.max_scroll.get().max(10_000));
                }
                KeyCode::Down if shift => self.scroll = self.scroll.saturating_sub(1),
                KeyCode::Up if self.file_picker.is_some() => {
                    if let Some(fp) = &mut self.file_picker {
                        fp.selected = fp.selected.saturating_sub(1);
                    }
                }
                KeyCode::Down if self.file_picker.is_some() => {
                    if let Some(fp) = &mut self.file_picker {
                        fp.selected = (fp.selected + 1).min(fp.entries.len().saturating_sub(1));
                    }
                }
                KeyCode::Up if self.palette => self.selection = self.selection.saturating_sub(1),
                KeyCode::Down if self.palette => {
                    let plain = self.current_plain_text();
                    self.selection =
                        (self.selection + 1).min(palette(&plain).len().saturating_sub(1))
                }
                KeyCode::Up | KeyCode::Down => {
                    let index = if key.code == KeyCode::Up {
                        self.history_index
                            .unwrap_or(self.prompt_history.len())
                            .saturating_sub(1)
                    } else {
                        self.history_index
                            .map_or(self.prompt_history.len(), |i| i + 1)
                    };
                    self.history_index = (index < self.prompt_history.len()).then_some(index);
                    self.buf = self.prompt_history.get(index).cloned().unwrap_or_default();
                }
                KeyCode::BackTab if self.busy.is_none() && !self.approval_command => {
                    self.mode = (self.mode + 1) % PERMISSION_MODES.len();
                    let name = PERMISSION_MODES[self.mode].0;
                    let _ = requests.send(Request::Slash(format!("/mode {name}")));
                }
                KeyCode::Tab if self.file_picker.is_some() => {
                    self.apply_file_picker_entry(requests);
                }
                KeyCode::Tab if self.palette => {
                    let plain = self.current_plain_text();
                    if let Some((name, _)) = palette(&plain).get(self.selection) {
                        self.buf.set_plain_text((*name).into());
                        self.palette = false;
                    }
                }
                KeyCode::Char(ch) => {
                    self.buf.insert_text(&ch.to_string());
                    let plain = self.current_plain_text();
                    self.palette = self.buf.pastes().is_empty()
                        && plain.starts_with('/')
                        && !plain.contains(char::is_whitespace);
                    self.selection = 0;
                    self.sync_file_picker(requests);
                }
                _ => {}
            }
        }
        let plain = self.current_plain_text();
        if self.palette
            && (!self.buf.pastes().is_empty()
                || !plain.starts_with('/')
                || plain.contains(char::is_whitespace))
        {
            self.palette = false;
        }
        self.draft_at = Some(Instant::now());
        true
    }
}

pub fn run(
    requests: Sender<Request>,
    events: Receiver<Event>,
    approvals: Sender<bool>,
) -> Result<ExitSummary> {
    terminal::enable_raw_mode()?;
    let restore = Restore;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        terminal::Clear(ClearType::All),
        MoveTo(0, 0),
        EnterAlternateScreen,
        terminal::Clear(ClearType::All),
        MoveTo(0, 0),
        EnableBracketedPaste,
        EnableMouseCapture
    )?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;
    let mut state = State {
        project: "Workspace".into(),
        status: "Opening session".into(),
        mode: 1,
        dirty: true,
        startup: Some(Instant::now()),
        ..State::default()
    };
    let theme = Theme::load();
    let mut last_draw = Instant::now() - Duration::from_secs(1);
    let outcome = (|| -> Result<()> {
        'ui: loop {
            for _ in 0..128 {
                match events.try_recv() {
                    Ok(event) => {
                        if !state.event(event, &requests) {
                            break 'ui;
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        state.fatal = Some("background worker disconnected".into());
                        break 'ui;
                    }
                }
            }
            if state.accumulator.ready_to_flush() {
                state.flush_paste_accumulator();
                state.dirty = true;
            }
            if let Some(seq) = state.pending_osc52.take() {
                use std::io::Write;
                let _ = io::stdout().write_all(seq.as_bytes());
                let _ = io::stdout().flush();
            }
            if let Some(started) = state.startup {
                if started.elapsed() >= STARTUP_DURATION {
                    state.startup = None;
                    state.dirty = true;
                } else if last_draw.elapsed() >= Duration::from_millis(35) {
                    state.dirty = true;
                }
            }
            if state
                .compaction
                .as_ref()
                .is_some_and(|activity| activity.label().is_none())
            {
                state.compaction = None;
                state.dirty = true;
            }
            let setup_fetching = matches!(
                state.picker,
                Some(PickerModal::Setup(ref setup)) if setup.fetching.is_some()
            );
            if (state.busy.is_some()
                || state.compaction.is_some()
                || setup_fetching
                || !state.running_jobs.is_empty())
                && last_draw.elapsed() >= Duration::from_millis(90)
            {
                state.anim_tick = state.anim_tick.wrapping_add(1);
                state.dirty = true;
            }
            if state.dirty && last_draw.elapsed() >= Duration::from_millis(16) {
                terminal.draw(|frame| draw(frame, &state, theme))?;
                last_draw = Instant::now();
                state.dirty = false;
            }
            if state.busy.is_none()
                && state.sessions.is_none()
                && state.approval.is_none()
                && state
                    .draft_at
                    .is_some_and(|t| t.elapsed() >= Duration::from_millis(350))
            {
                let _ = requests.send(Request::Draft(state.buf.serialize_draft()));
                state.draft_at = None;
            }
            let wait = if state.accumulator.pending()
                || state.busy.is_some()
                || state.dirty
                || state.startup.is_some()
                || setup_fetching
                || !state.running_jobs.is_empty()
            {
                16
            } else {
                80
            };
            if event::poll(Duration::from_millis(wait))? {
                let first = event::read()?;
                if matches!(
                    first,
                    event::Event::Key(_) | event::Event::Paste(_) | event::Event::Mouse(_)
                ) && state.startup.take().is_some()
                {
                    state.dirty = true;
                }
                let mut batch = vec![first];
                while batch.len() < 4096 && event::poll(Duration::ZERO)? {
                    batch.push(event::read()?);
                }
                let modal_open = state.approval.is_some()
                    || state.question.is_some()
                    || state.sessions.is_some()
                    || state.paste_preview.is_some()
                    || state.large_paste.is_some()
                    || state.picker.is_some();
                // On Windows ConPTY / non-bracketed terminals, a multiline paste can
                // start with a lone Enter before the next pasted character hits the queue.
                if !modal_open
                    && !state.accumulator.pending()
                    && batch.len() == 1
                    && matches!(batch[0], event::Event::Key(k) if k.kind != KeyEventKind::Release && k.code == KeyCode::Enter && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT))
                    && state.buf.focused_paste().is_none()
                    && event::poll(Duration::from_millis(15))?
                {
                    batch.push(event::read()?);
                    while batch.len() < 4096 && event::poll(Duration::ZERO)? {
                        batch.push(event::read()?);
                    }
                }
                if !state.handle_batch(batch, modal_open, &requests, &approvals) {
                    break;
                }
            }
        }
        Ok(())
    })();
    if let Some(cancel) = &state.busy {
        cancel.set();
    }
    if state.approval.is_some() {
        let _ = approvals.send(false);
    }
    state.flush_paste_accumulator();
    let _ = requests.send(Request::Draft(state.buf.serialize_draft()));
    drop(terminal);
    drop(restore);
    outcome?;
    if let Some(error) = state.fatal.take() {
        anyhow::bail!("{error}");
    }
    Ok(ExitSummary {
        session_id: state.session_id,
        input_tokens: state.tokens_in,
        output_tokens: state.tokens_out,
    })
}

fn format_k(tokens: usize) -> String {
    if tokens >= 1_000_000 {
        let millions = format!("{:.1}", tokens as f64 / 1_000_000.0);
        format!("{}M", millions.trim_end_matches(".0"))
    } else if tokens >= 1000 {
        format!("{:.1}k", tokens as f64 / 1000.0)
    } else {
        tokens.to_string()
    }
}

fn pasteable_key(key: &KeyEvent) -> Option<char> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    match key.code {
        KeyCode::Char(c) => Some(c),
        KeyCode::Enter => Some('\n'),
        KeyCode::Tab => Some('\t'),
        _ => None,
    }
}

fn sanitize(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\t' => Some(' '),
            '\n' => Some('\n'),
            c if !c.is_control() => Some(c),
            _ => None,
        })
        .collect()
}
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = vec![String::new()];
    let mut col = 0;
    for grapheme in text.graphemes(true) {
        if grapheme == "\n" {
            lines.push(String::new());
            col = 0;
            continue;
        }
        let size = grapheme.width();
        if col + size > width && col > 0 {
            lines.push(String::new());
            col = 0;
        }
        if size <= width {
            lines.last_mut().unwrap().push_str(grapheme);
            col += size;
        }
    }
    lines
}

fn fit_text(text: &str, width: usize, ascii: bool) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let suffix = if ascii { &"..."[..width.min(3)] } else { "…" };
    let mut remaining = width.saturating_sub(suffix.width());
    let mut out = String::new();
    for grapheme in text.graphemes(true) {
        let Some(next) = remaining.checked_sub(grapheme.width()) else {
            break;
        };
        out.push_str(grapheme);
        remaining = next;
    }
    out.push_str(suffix);
    out
}

fn hashlines(text: &str, width: usize, compact: bool, theme: Theme) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut shown = [0; 2];
    let mut omitted = 0;
    for row in text.lines() {
        if let Some(header) = row.strip_prefix("File: ") {
            if omitted > 0 {
                lines.push(Line::styled(
                    format!("  {omitted} more changed lines"),
                    Style::default().fg(theme.muted),
                ));
            }
            shown = [0; 2];
            omitted = 0;
            let (path, action) = header
                .rsplit_once(" (")
                .and_then(|(path, action)| Some((path, action.strip_suffix(')')?)))
                .unwrap_or((header, ""));
            let action = format!("  {}", sanitize(action));
            let path = sanitize(path);
            let mut parts = wrap(&path, width);
            let last = parts.pop().unwrap_or_default();
            let path_style = Style::default().add_modifier(Modifier::BOLD);
            lines.extend(parts.into_iter().map(|part| Line::styled(part, path_style)));
            if last.width() + action.width() <= width {
                lines.push(Line::from(vec![
                    Span::styled(last, path_style),
                    Span::styled(action, Style::default().fg(theme.muted)),
                ]));
            } else {
                lines.push(Line::styled(last, path_style));
                lines.push(Line::styled(
                    fit_text(action.trim_start(), width, theme.ascii),
                    Style::default().fg(theme.muted),
                ));
            }
        } else if let Some((anchor, source)) = row
            .get(2..)
            .filter(|_| row.starts_with("+ ") || row.starts_with("- "))
            .and_then(|row| row.split_once(" | "))
        {
            let added = row.starts_with('+');
            let count = &mut shown[usize::from(added)];
            if compact && *count >= 2 {
                omitted += 1;
                continue;
            }
            *count += 1;
            let marker = if added { "+ " } else { "- " };
            let sign = Style::default()
                .fg(if added { theme.green } else { theme.red })
                .add_modifier(Modifier::BOLD);
            let anchor = format!("{} | ", sanitize(anchor));
            let indent = marker.width() + anchor.width();
            let available = width.saturating_sub(indent);
            let source = sanitize(source);
            if available < 4 {
                lines.extend(
                    wrap(&format!("{marker}{anchor}{source}"), width)
                        .into_iter()
                        .map(|part| Line::styled(part, sign)),
                );
                continue;
            }
            let mut code = if compact {
                vec![fit_text(&source, available, theme.ascii)].into_iter()
            } else {
                wrap(&source, available).into_iter()
            };
            lines.push(Line::from(vec![
                Span::styled(marker, sign),
                Span::styled(anchor, Style::default().fg(theme.muted)),
                Span::raw(code.next().unwrap_or_default()),
            ]));
            lines.extend(code.map(|part| Line::raw(format!("{}{part}", " ".repeat(indent)))));
        } else {
            lines.extend(
                wrap(&sanitize(row), width)
                    .into_iter()
                    .map(|part| Line::styled(part, Style::default().fg(theme.muted))),
            );
        }
    }
    if omitted > 0 {
        lines.push(Line::styled(
            format!("  {omitted} more changed lines"),
            Style::default().fg(theme.muted),
        ));
    }
    lines
}

struct CompactionActivity {
    started: Instant,
    finished: Option<(Instant, String)>,
}

impl CompactionActivity {
    fn label(&self) -> Option<&str> {
        match &self.finished {
            Some((finished, _)) if finished.elapsed() >= Duration::from_millis(1250) => None,
            Some((_, label)) if self.started.elapsed() >= Duration::from_millis(350) => Some(label),
            _ => Some("Compacting context"),
        }
    }
}

fn activity_update(text: &str) -> &str {
    let text = text.trim();
    let prefix = "Thinking";
    if text
        .get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    {
        let rest = &text[prefix.len()..];
        let separator =
            |ch: char| ch.is_whitespace() || matches!(ch, ':' | '-' | '–' | '—' | '·' | '.' | '…');
        if rest.chars().next().is_none_or(separator) {
            return rest.trim_start_matches(separator);
        }
    }
    text
}

fn format_elapsed(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn activity_line(state: &State, width: usize, theme: Theme) -> Line<'static> {
    let compaction = state
        .compaction
        .as_ref()
        .and_then(CompactionActivity::label);
    let frames = if theme.ascii {
        ["/", "-", "\\", "|"]
    } else {
        ["◜", "◝", "◞", "◟"]
    };
    let arc = frames[(state.anim_tick / 2) % frames.len()];
    let muted = Style::default().fg(theme.muted);
    let mut spans = vec![Span::styled(
        format!(" {arc} "),
        Style::default().fg(theme.cyan),
    )];
    let available = width.saturating_sub(3);

    // When idle but background command(s) are running, display live elapsed minutes.
    if state.busy.is_none()
        && compaction.is_none()
        && let Some((job, received_at)) = state.running_jobs.first()
    {
        let live_ms = job
            .elapsed_ms
            .saturating_add(received_at.elapsed().as_millis() as u64);
        let time = format_elapsed(live_ms);
        let timeout = format_elapsed(job.timeout_ms);
        let extra = if state.running_jobs.len() > 1 {
            format!(" · +{} more (/jobs)", state.running_jobs.len() - 1)
        } else {
            String::new()
        };
        let suffix = format!(" · {time} / {timeout}{extra}");
        let max_label = available.saturating_sub(suffix.width()).max(8);
        let label = sanitize(&format!("{} · {}", job.id, job.label)).replace('\n', " ");
        spans.push(Span::styled(
            fit_text(&label, max_label, theme.ascii),
            Style::default().fg(theme.amber),
        ));
        spans.push(Span::styled(suffix, muted));
        return Line::from(spans);
    }

    let elapsed_ms = state
        .busy_started
        .map_or(0, |started| started.elapsed().as_millis() as u64);
    let time = format_elapsed(elapsed_ms);
    let mut details = Vec::new();
    if compaction.is_none() {
        details.push(format!(" · {time}"));
        if let Some((job, received_at)) = state.running_jobs.first() {
            let live_ms = job
                .elapsed_ms
                .saturating_add(received_at.elapsed().as_millis() as u64);
            details.push(format!(" · bg {} {}", job.id, format_elapsed(live_ms)));
        }
        details.push(" · Esc interrupts".into());
    }
    let min_time_w = details.first().map_or(0, |d| d.width());
    if compaction.is_none()
        && state.progress.is_none()
        && let Some(thought) = state.thinking_preview.as_deref()
    {
        let head = if theme.ascii {
            "Thinking - "
        } else {
            "Thinking · "
        };
        let label_budget = available.saturating_sub(min_time_w).max(head.width() + 4);
        let max_thought = label_budget.saturating_sub(head.width()).max(4);
        let shown = fit_text(
            &sanitize(thought).replace('\n', " "),
            max_thought,
            theme.ascii,
        );
        let used = head.width() + shown.width();
        spans.push(Span::styled(head, Style::default().fg(theme.cyan)));
        spans.push(Span::styled(shown, muted.add_modifier(Modifier::ITALIC)));
        let mut remaining = available.saturating_sub(used);
        for detail in details {
            if detail.width() > remaining {
                break;
            }
            remaining -= detail.width();
            spans.push(Span::styled(detail, muted));
        }
        return Line::from(spans);
    }

    let status = match compaction
        .or(state.progress.as_deref())
        .unwrap_or(&state.status)
    {
        "" | "Ready" | "Working" => "Thinking",
        other => other,
    };
    let label = sanitize(status).replace('\n', " ");
    spans.push(Span::raw(fit_text(&label, available, theme.ascii)));
    if compaction.is_none() {
        let mut remaining = available.saturating_sub(label.width());
        for detail in details {
            if detail.width() > remaining {
                break;
            }
            remaining -= detail.width();
            spans.push(Span::styled(detail, muted));
        }
    }
    Line::from(spans)
}

fn footer_line(state: &State, width: usize, theme: Theme) -> Line<'static> {
    let mode = ["Plan", "Ask", "Edit", "Auto", "YOLO"][state.mode.min(4)];
    let muted = Style::default().fg(theme.muted);
    let mut spans = vec![Span::styled(
        format!(" {mode}"),
        Style::default()
            .fg(if state.mode == 1 {
                theme.muted
            } else {
                theme.mode_color(state.mode)
            })
            .add_modifier(Modifier::BOLD),
    )];
    let mut used = mode.width() + 1;
    let mut add = |text: String, style: Style| {
        let separator = if theme.ascii { " | " } else { " · " };
        let segment_width = separator.width() + text.width();
        if !text.is_empty() && segment_width <= width.saturating_sub(used) {
            spans.push(Span::styled(separator, muted));
            spans.push(Span::styled(text, style));
            used += segment_width;
        }
    };
    let context = state
        .context_used
        .saturating_add(state.buf.estimated_tokens());
    let pct = context
        .saturating_mul(100)
        .checked_div(state.context_window)
        .unwrap_or(0);
    let context_style = if pct >= 90 {
        Style::default().fg(theme.red)
    } else if pct >= 75 {
        Style::default().fg(theme.amber)
    } else {
        muted
    };
    let model = fit_text(
        &sanitize(&state.model).replace('\n', " "),
        (width / 4).clamp(8, 32),
        theme.ascii,
    );
    let context_text = if state.context_window == 0 {
        String::new()
    } else if width >= 80 || pct >= 75 {
        format!(
            "{}/{} ({pct}%)",
            format_k(context),
            format_k(state.context_window)
        )
    } else {
        format!("{}/{}", format_k(context), format_k(state.context_window))
    };
    let paste = if state.buf.pastes().is_empty() {
        String::new()
    } else {
        let total = state.buf.estimated_tokens();
        let available = state.available_context();
        if total > available {
            format!(
                "Paste {} > {}",
                format_count(total),
                format_count(available)
            )
        } else {
            format!("Paste ~{} tok", format_count(total))
        }
    };
    let paste_style = if state.buf.estimated_tokens() > state.available_context() {
        Style::default().fg(theme.amber)
    } else {
        muted
    };
    let scroll = if state.scroll > 0 {
        format!("{}{}", if theme.ascii { "Up " } else { "↑" }, state.scroll)
    } else {
        String::new()
    };
    let thinking = if !state.thinking.is_empty() && state.thinking != "default" {
        format!("think:{}", sanitize(&state.thinking))
    } else {
        String::new()
    };
    let status = if state.busy.is_none() && state.status != "Ready" {
        fit_text(
            &sanitize(&state.status).replace('\n', " "),
            width / 3,
            theme.ascii,
        )
    } else {
        String::new()
    };
    for (text, style) in [
        (
            fit_text(
                &sanitize(&state.update_notice).replace('\n', " "),
                width.saturating_sub(9).min(42),
                theme.ascii,
            ),
            Style::default().fg(theme.cyan),
        ),
        (model, muted),
        (context_text, context_style),
        (scroll, muted),
        (paste, paste_style),
        (status, muted),
        (thinking, muted),
    ] {
        add(text, style);
    }
    if state.busy.is_none() {
        let details = if state.details {
            "Ctrl+O collapse"
        } else {
            "Ctrl+O details"
        };
        let full = format!("Ctrl+P commands   {details}   Ctrl+T session");
        let choices = [full.as_str(), details, "Ctrl+O"];
        if let Some(hint) = choices
            .into_iter()
            .find(|hint| hint.width() + 3 <= width.saturating_sub(used))
        {
            spans.push(Span::raw(" ".repeat(width - used - hint.width() - 1)));
            spans.push(Span::styled(hint.to_owned(), muted));
        }
    }
    Line::from(spans)
}

fn palette(text: &str) -> Vec<(&'static str, &'static str)> {
    let query = text.trim_start_matches('/');
    let mut items = COMMANDS
        .iter()
        .copied()
        .filter(|(name, _)| {
            let mut query = query.chars();
            let mut wanted = query.next();
            for character in name.chars() {
                if wanted == Some(character) {
                    wanted = query.next();
                }
            }
            wanted.is_none()
        })
        .collect::<Vec<_>>();
    items.sort_by_key(|(name, _)| (!name[1..].starts_with(query), *name));
    items
}

fn draw_header(frame: &mut ratatui::Frame, area: Rect, state: &State, theme: Theme) {
    let width = usize::from(area.width);
    let brand = if theme.ascii || width < 10 {
        " Zyra"
    } else {
        " ◈ Zyra"
    };
    let branch = sanitize(&state.branch).replace('\n', " ");
    let branch_budget = width.saturating_sub(brand.width() + 10).min(30);
    let branch = if !branch.is_empty() && branch_budget >= 7 {
        let icon = if theme.ascii { "git " } else { "⎇ " };
        fit_text(&format!("{icon}{branch}"), branch_budget, theme.ascii)
    } else {
        String::new()
    };
    let folder_budget = width.saturating_sub(brand.width() + branch.width() + 5);
    let mut folder = sanitize(&state.project).replace('\n', " ");
    if folder.width() > folder_budget {
        let ellipsis = if theme.ascii { "..." } else { "…" };
        if let Some(mut remaining) = folder_budget.checked_sub(ellipsis.width()) {
            let mut start = folder.len();
            for (index, grapheme) in folder.grapheme_indices(true).rev() {
                let Some(next) = remaining.checked_sub(grapheme.width()) else {
                    break;
                };
                remaining = next;
                start = index;
            }
            folder = format!("{ellipsis}{}", &folder[start..]);
        } else {
            folder.clear();
        }
    }

    let mut spans = vec![Span::styled(
        brand,
        Style::default()
            .fg(theme.purple)
            .add_modifier(Modifier::BOLD),
    )];
    if !folder.is_empty() {
        spans.push(Span::styled(
            format!("  {folder}"),
            Style::default().fg(theme.muted),
        ));
    }
    if !branch.is_empty() {
        let used: usize = spans.iter().map(Span::width).sum();
        let gap = if width >= 64 {
            width.saturating_sub(used + branch.width() + 1)
        } else {
            2
        };
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(branch, Style::default().fg(theme.cyan)));
    }
    let borders = match area.height {
        3.. => Borders::TOP | Borders::BOTTOM,
        2 => Borders::TOP,
        _ => Borders::NONE,
    };
    let mut block = Block::default()
        .borders(borders)
        .border_style(Style::default().fg(theme.border_dim));
    if theme.ascii {
        block = block.border_set(ratatui::symbols::border::Set {
            horizontal_top: "-",
            horizontal_bottom: "-",
            ..ratatui::symbols::border::PLAIN
        });
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).block(block), area);
}

fn draw(frame: &mut ratatui::Frame, state: &State, theme: Theme) {
    let area = frame.area();
    if area.width < 6 || area.height < 5 {
        return;
    }
    let composer_width = usize::from(area.width.saturating_sub(4)).max(1);
    let compact_paste = area.width < 44;
    let (composer_lines, cursor_pos) = render_composer(
        &state.buf,
        &state.paste_cfg,
        composer_width,
        compact_paste,
        theme,
    );
    let show_activity =
        state.busy.is_some() || state.compaction.is_some() || !state.running_jobs.is_empty();
    let activity_height = u16::from(show_activity);
    let divider_height = u16::from(!show_activity);
    let header_height = match area.height {
        14.. => 3,
        8..=13 => 2,
        _ => 1,
    };
    let show_todo_box = state.todo_box
        && !state.task_pane
        && (!state.goal.is_empty() || !state.tasks.is_empty())
        && area.height >= 12;
    let todo_height = if show_todo_box {
        let content_rows = if area.width < 52 {
            1
        } else {
            1 + state.tasks.len().min(4)
        };
        (content_rows as u16 + 1).min(
            area.height
                .saturating_sub(header_height + 6 + activity_height),
        )
    } else {
        0
    };
    let height = (composer_lines.len().clamp(1, 5) as u16 + divider_height).min(
        area.height
            .saturating_sub(header_height + 2 + activity_height + todo_height),
    );
    let [header, body, todo_area, activity, input, status] = Layout::vertical([
        Constraint::Length(header_height),
        Constraint::Min(1),
        Constraint::Length(todo_height),
        Constraint::Length(activity_height),
        Constraint::Length(height),
        Constraint::Length(1),
    ])
    .areas(area);
    let (body, task_area) = if state.task_pane && body.width >= 56 {
        let pane_w = (body.width / 3).clamp(24, 44);
        let [main, pane] =
            Layout::horizontal([Constraint::Min(30), Constraint::Length(pane_w)]).areas(body);
        state.pane_rect.set(Some(pane));
        (main, Some(pane))
    } else {
        state.pane_rect.set(None);
        (body, None)
    };
    draw_header(frame, header, state, theme);

    let width = usize::from(body.width.saturating_sub(2));
    let mut visible = Vec::<Line<'static>>::new();
    let stream = state.stream.trim_start_matches(['\r', '\n']);
    if !stream.is_empty() {
        let badge = if theme.ascii { "* " } else { "◈ " };
        let mut streamed = highlight_lines(
            &sanitize(preview(stream, 48_000)),
            width.saturating_sub(2),
            theme,
        );
        for (i, line) in streamed.iter_mut().enumerate() {
            let prefix = if i == 0 {
                Span::styled(
                    format!(" {badge}"),
                    Style::default()
                        .fg(theme.purple)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::raw("   ")
            };
            line.spans.insert(0, prefix);
        }
        visible.extend(streamed.into_iter().rev());
        visible.push(Line::default());
    }
    let mut pending_calls = std::collections::HashMap::<&str, &Call>::new();
    let messages: Vec<_> = state
        .messages
        .iter()
        .map(|message| {
            let call = if message.role == "tool" {
                message
                    .call_id
                    .as_deref()
                    .and_then(|id| pending_calls.remove(id))
            } else {
                if matches!(message.role.as_str(), "assistant" | "user") {
                    pending_calls.clear();
                    pending_calls.extend(message.calls.iter().map(|call| (call.id.as_str(), call)));
                }
                None
            };
            (message, call)
        })
        .collect();
    let mut session_diffs: Vec<(String, Vec<String>, String)> = Vec::new();
    for (message, call) in messages.into_iter().rev() {
        if message.role == "user" {
            let text = message
                .display
                .clone()
                .unwrap_or_else(|| message.content.clone());
            let gutter = if theme.ascii { "> " } else { "› " };
            let mut lines = wrap(&sanitize(preview(&text, 48_000)), width.saturating_sub(3));
            if lines.is_empty() {
                lines.push(String::new());
            }
            let rendered: Vec<Line<'static>> = lines
                .into_iter()
                .enumerate()
                .map(|(i, content)| {
                    let prefix = if i == 0 {
                        Span::styled(
                            format!(" {gutter}"),
                            Style::default().fg(theme.cyan).add_modifier(Modifier::BOLD),
                        )
                    } else {
                        Span::raw("   ")
                    };
                    Line::from(vec![
                        prefix,
                        Span::styled(content, Style::default().fg(Color::White)),
                    ])
                })
                .collect();
            visible.extend(rendered.into_iter().rev());
            visible.push(Line::default());
            continue;
        }
        if message.role == "tool" {
            let decoded = serde_json::from_str::<serde_json::Value>(&message.content).ok();
            let failed = decoded.as_ref().is_some_and(|v| {
                v.get("error").is_some()
                    || v["exit_code"].as_i64().is_some_and(|c| c != 0)
                    || matches!(v["status"].as_str(), Some("cancelled" | "timeout"))
            });
            let tool_name = call.map_or("tool", |call| call.name.as_str());
            let dot = if theme.ascii {
                if failed { "!" } else { "*" }
            } else {
                "●"
            };
            let dot_color = if failed { theme.amber } else { theme.green };
            if let Some(result) = &decoded
                && result["diff_format"] == "hashline"
                && let Some(hashline) = result["diff"].as_str()
            {
                let files = result["files"].as_array().map_or(0, Vec::len);
                let paths: Vec<String> = result["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|f| f["path"].as_str().map(str::to_owned))
                    .collect();
                let cp = result["checkpoint"].as_str().unwrap_or_default().to_owned();
                if session_diffs.len() < 16 {
                    session_diffs.push((cp, paths, hashline.to_owned()));
                }
                let mut lines = hashlines(hashline, width.saturating_sub(3), !state.details, theme);
                if files > 1 || lines.is_empty() {
                    lines.insert(
                        0,
                        Line::styled(
                            format!("{files} files changed"),
                            Style::default().add_modifier(Modifier::BOLD),
                        ),
                    );
                }
                if state.details
                    && let Some(checkpoint) = result["checkpoint"].as_str()
                {
                    lines.extend(
                        wrap(
                            &format!("/diff {}", sanitize(checkpoint)),
                            width.saturating_sub(3),
                        )
                        .into_iter()
                        .map(|text| Line::styled(text, Style::default().fg(theme.muted))),
                    );
                }
                for (index, line) in lines.iter_mut().enumerate() {
                    let prefix = if index == 0 {
                        Span::styled(
                            if theme.ascii { " * " } else { " ✓ " },
                            Style::default().fg(theme.green),
                        )
                    } else {
                        Span::raw("   ")
                    };
                    line.spans.insert(0, prefix);
                }
                visible.extend(lines.into_iter().rev());
                visible.push(Line::default());
                continue;
            }
            let summary = if state.details {
                let body = decoded
                    .as_ref()
                    .and_then(|v| serde_json::to_string_pretty(v).ok())
                    .unwrap_or_else(|| message.content.clone());
                if let Some(id) = decoded.as_ref().and_then(|v| v["raw_output_id"].as_str()) {
                    format!("/output {id}\n{body}")
                } else {
                    body
                }
            } else {
                tool_label(decoded.as_ref())
            };
            let connector = if theme.ascii { "  \\ " } else { "  └ " };
            let detail_lines: Vec<Line<'static>> = wrap(
                &sanitize(preview(&summary, 16_000)),
                width.saturating_sub(4),
            )
            .into_iter()
            .enumerate()
            .map(|(i, part)| {
                Line::from(vec![
                    Span::styled(
                        if i == 0 { connector } else { "    " },
                        Style::default().fg(theme.border_dim),
                    ),
                    Span::styled(
                        part,
                        Style::default().fg(if failed { theme.amber } else { theme.muted }),
                    ),
                ])
            })
            .collect();
            visible.extend(detail_lines.into_iter().rev());
            let title = match tool_name {
                "web_search" => "Web search",
                "ask_user" => "Question",
                name => name,
            };
            let mut heading = vec![
                Span::styled(format!(" {dot} "), Style::default().fg(dot_color)),
                Span::styled(
                    title.to_owned(),
                    Style::default()
                        .fg(if failed { theme.amber } else { Color::Reset })
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            let width = width.saturating_sub(title.width() + 6);
            if width > 0
                && let Some(action) = call.and_then(activity_target)
            {
                let action = sanitize(&action).replace('\n', " ");
                heading.push(Span::styled(" · ", Style::default().fg(theme.muted)));
                heading.push(Span::raw(fit_text(&action, width, theme.ascii)));
            }
            visible.push(Line::from(heading));
            visible.push(Line::default());
            continue;
        }
        if message.role == "assistant" && message.content.is_empty() && !message.calls.is_empty() {
            if state.details {
                let tools = message
                    .calls
                    .iter()
                    .map(|call| format!("{} {}", call.name, preview(&call.arguments, 2400)))
                    .collect::<Vec<_>>()
                    .join("\n");
                visible.extend(
                    wrap(&sanitize(&tools), width.saturating_sub(2))
                        .into_iter()
                        .map(|l| Line::styled(format!("  {l}"), Style::default().fg(theme.muted)))
                        .rev(),
                );
                visible.push(Line::default());
            }
            continue;
        }
        let (badge, color, text) = match message.role.as_str() {
            "assistant" => {
                let text = if message.calls.is_empty() || !state.details {
                    message.content.clone()
                } else {
                    let tools = message
                        .calls
                        .iter()
                        .map(|call| format!("{} {}", call.name, preview(&call.arguments, 2400)))
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("{}\n{}", message.content, tools)
                };
                (if theme.ascii { "* " } else { "◈ " }, theme.purple, text)
            }
            "error" => (
                if theme.ascii { "! " } else { "▲ " },
                theme.red,
                message.content.clone(),
            ),
            _ => (
                if theme.ascii { "- " } else { "· " },
                theme.muted,
                message.content.clone(),
            ),
        };
        let display = if message.role == "assistant" {
            text.trim_start_matches(['\r', '\n'])
        } else {
            &text
        };
        let mut rendered = if message.role == "local" && display.starts_with("File: ") {
            hashlines(display, width.saturating_sub(2), false, theme)
        } else {
            highlight_lines(
                &sanitize(preview(display, 48_000)),
                width.saturating_sub(2),
                theme,
            )
        };
        for (i, line) in rendered.iter_mut().enumerate() {
            let prefix = if i == 0 {
                Span::styled(
                    format!(" {badge}"),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                )
            } else {
                Span::raw("   ")
            };
            line.spans.insert(0, prefix);
        }
        visible.extend(rendered.into_iter().rev());
        visible.push(Line::default());
    }
    if visible.is_empty() {
        visible.push(Line::styled(
            "Ask about this workspace or type / for commands.",
            Style::default().fg(theme.muted),
        ));
    }
    let total_lines = visible.len();
    let view_h = usize::from(body.height).max(1);
    let max_scroll = total_lines.saturating_sub(view_h);
    state.max_scroll.set(max_scroll);
    let scroll = state.scroll.min(max_scroll);
    let has_scrollbar = total_lines > view_h && body.width >= 8;
    let text_area = if has_scrollbar {
        Rect {
            width: body.width.saturating_sub(1),
            ..body
        }
    } else {
        body
    };
    let mut visible = visible
        .into_iter()
        .skip(scroll)
        .take(view_h)
        .collect::<Vec<_>>();
    visible.reverse();
    frame.render_widget(Paragraph::new(visible), text_area);
    if has_scrollbar {
        let bar_x = body.x + body.width - 1;
        let thumb_h = ((view_h * view_h) / total_lines).clamp(1, view_h);
        let travel = view_h.saturating_sub(thumb_h);
        let thumb_top = (scroll * travel)
            .checked_div(max_scroll)
            .map_or(travel, |offset| travel.saturating_sub(offset));
        let track_glyph = if theme.ascii { "|" } else { "│" };
        let thumb_glyph = if theme.ascii { "#" } else { "┃" };
        for row_idx in 0..view_h {
            let is_thumb = row_idx >= thumb_top && row_idx < thumb_top + thumb_h;
            frame.render_widget(
                Paragraph::new(Span::styled(
                    if is_thumb { thumb_glyph } else { track_glyph },
                    Style::default().fg(if is_thumb {
                        theme.purple
                    } else {
                        theme.border_dim
                    }),
                )),
                Rect {
                    x: bar_x,
                    y: body.y + row_idx as u16,
                    width: 1,
                    height: 1,
                },
            );
        }
    }
    if let Some(pane) = task_area {
        let inner_w = usize::from(pane.width.saturating_sub(2)).max(10);
        let mut lines: Vec<Line<'static>> = Vec::new();

        // 1. Folder & Branch
        lines.push(Line::styled(
            "Folder",
            Style::default().fg(theme.cyan).add_modifier(Modifier::BOLD),
        ));
        let folder = fit_text(
            &sanitize(&state.project).replace('\n', " "),
            inner_w,
            theme.ascii,
        );
        lines.push(Line::styled(folder, Style::default().fg(Color::White)));
        if !state.branch.is_empty() {
            let icon = if theme.ascii { "git " } else { "⎇ " };
            lines.push(Line::styled(
                fit_text(
                    &format!("{icon}{}", sanitize(&state.branch)),
                    inner_w,
                    theme.ascii,
                ),
                Style::default().fg(theme.muted),
            ));
        }

        // 2. Model & Mode
        lines.push(Line::default());
        lines.push(Line::styled(
            "Model",
            Style::default().fg(theme.cyan).add_modifier(Modifier::BOLD),
        ));
        let mode_name = ["Plan", "Ask", "Edit", "Auto", "YOLO"][state.mode.min(4)];
        let model_label = if state.model.is_empty() {
            "(default)"
        } else {
            &state.model
        };
        let think_suffix = if state.thinking != "default" && !state.thinking.is_empty() {
            format!(" · {}", state.thinking)
        } else {
            String::new()
        };
        lines.push(Line::styled(
            fit_text(
                &format!("{model_label}{think_suffix}"),
                inner_w,
                theme.ascii,
            ),
            Style::default().fg(Color::White),
        ));
        lines.push(Line::styled(
            format!("Mode: {mode_name}"),
            Style::default().fg(theme.mode_color(state.mode)),
        ));

        // 3. Tokens & Context
        let tok_in = state.tokens_in.max(0) as usize;
        let tok_out = state.tokens_out.max(0) as usize;
        let tok_total = tok_in.saturating_add(tok_out);
        lines.push(Line::default());
        lines.push(Line::styled(
            "Tokens",
            Style::default().fg(theme.cyan).add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::styled(
            format!("In {} · Out {}", format_k(tok_in), format_k(tok_out)),
            Style::default().fg(Color::Reset),
        ));
        lines.push(Line::styled(
            format!("Total {}", format_k(tok_total)),
            Style::default().fg(theme.muted),
        ));
        if state.context_window > 0 {
            let pct = (state.context_used.saturating_mul(100))
                .checked_div(state.context_window)
                .unwrap_or(0)
                .min(100);
            let ctx_color = if pct >= 90 {
                theme.red
            } else if pct >= 75 {
                theme.amber
            } else {
                theme.purple
            };
            lines.push(Line::styled(
                format!(
                    "{} {pct}%",
                    progress_bar(pct, 100, inner_w.saturating_sub(6).min(12), theme.ascii)
                ),
                Style::default().fg(ctx_color),
            ));
        }

        // 4. Running background jobs
        if !state.running_jobs.is_empty() {
            lines.push(Line::default());
            lines.push(Line::styled(
                format!("Running ({})", state.running_jobs.len()),
                Style::default()
                    .fg(theme.amber)
                    .add_modifier(Modifier::BOLD),
            ));
            for (job, received_at) in state.running_jobs.iter().take(4) {
                let live_ms = job
                    .elapsed_ms
                    .saturating_add(received_at.elapsed().as_millis() as u64);
                lines.push(Line::styled(
                    fit_text(
                        &format!("{} · {}", job.id, format_elapsed(live_ms)),
                        inner_w,
                        theme.ascii,
                    ),
                    Style::default().fg(theme.amber),
                ));
            }
        }

        // 5. Goal & Todo (when set)
        if !state.goal.is_empty() || !state.tasks.is_empty() {
            let done = state
                .tasks
                .iter()
                .filter(|task| task_status(task) == "done")
                .count();
            let total = state.tasks.len();
            lines.push(Line::default());
            if !state.goal.is_empty() {
                lines.push(Line::styled(
                    "Goal",
                    Style::default()
                        .fg(theme.amber)
                        .add_modifier(Modifier::BOLD),
                ));
                lines.push(Line::styled(
                    fit_text(&sanitize(&state.goal), inner_w, theme.ascii),
                    Style::default().fg(Color::Reset),
                ));
            }
            if total > 0 {
                lines.push(Line::styled(
                    format!("Todo {done}/{total}"),
                    Style::default().fg(theme.cyan).add_modifier(Modifier::BOLD),
                ));
                for task in state.tasks.iter().take(6) {
                    let st = task_status(task);
                    let (mark, color) = task_badge(st, theme);
                    let title = sanitize(task["title"].as_str().unwrap_or_default());
                    let style = match st {
                        "done" => Style::default()
                            .fg(theme.muted)
                            .add_modifier(Modifier::CROSSED_OUT),
                        "in_progress" => Style::default()
                            .fg(Color::Reset)
                            .add_modifier(Modifier::BOLD),
                        _ => Style::default().fg(color),
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("{mark} "), Style::default().fg(color)),
                        Span::styled(
                            fit_text(&title, inner_w.saturating_sub(2), theme.ascii),
                            style,
                        ),
                    ]));
                }
            }
        }

        // 6. Edited files & Diff preview
        let mut unique_files = Vec::new();
        for (_, paths, _) in &session_diffs {
            for p in paths {
                if !unique_files.contains(p) {
                    unique_files.push(p.clone());
                }
            }
        }
        lines.push(Line::default());
        lines.push(Line::styled(
            format!("Diff ({} files)", unique_files.len()),
            Style::default()
                .fg(theme.green)
                .add_modifier(Modifier::BOLD),
        ));
        if session_diffs.is_empty() {
            lines.push(Line::styled(
                "(no edits yet)",
                Style::default().fg(theme.muted),
            ));
        } else {
            for (cp, _, hashline) in session_diffs.iter().take(6) {
                let mut diff_lines = hashlines(hashline, inner_w, false, theme);
                if diff_lines.len() > 8 {
                    diff_lines.truncate(8);
                    diff_lines.push(Line::styled(
                        "… /diff for full",
                        Style::default().fg(theme.muted),
                    ));
                }
                lines.extend(diff_lines);
                if !cp.is_empty() {
                    lines.push(Line::styled(
                        fit_text(&format!("cp: {cp}"), inner_w, theme.ascii),
                        Style::default().fg(theme.muted),
                    ));
                }
                lines.push(Line::default());
            }
        }

        let view_h = usize::from(pane.height.saturating_sub(2)).max(1);
        let max_scroll = lines.len().saturating_sub(view_h);
        state.pane_max_scroll.set(max_scroll);
        let scroll = state.pane_scroll.min(max_scroll);
        let shown: Vec<Line<'static>> = lines.into_iter().skip(scroll).take(view_h).collect();
        let pane_title = if theme.ascii {
            " Session ([> Tab] / Ctrl+T) "
        } else {
            " Session (› Tab · Ctrl+T) "
        };
        frame.render_widget(
            Paragraph::new(shown).block(
                Block::default()
                    .title(pane_title)
                    .borders(Borders::ALL)
                    .border_type(theme.border())
                    .border_style(Style::default().fg(theme.purple)),
            ),
            pane,
        );
    }

    if todo_height >= 2 {
        draw_todo_box(frame, todo_area, state, theme);
    }

    if show_activity {
        frame.render_widget(
            Paragraph::new(activity_line(state, usize::from(activity.width), theme)),
            activity,
        );
    }
    let (row, col) = cursor_pos;
    let rows = usize::from(input.height.saturating_sub(divider_height));
    let first = row.saturating_sub(rows.saturating_sub(1));
    let gutter_glyph = if theme.ascii { "> " } else { "› " };
    let border_color = theme.mode_color(state.mode);
    let gutter_color = if state.mode == 1 {
        theme.purple
    } else {
        border_color
    };
    let block = if show_activity {
        Block::default()
    } else {
        Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(theme.border_dim))
    };
    let display_lines: Vec<Line<'static>> = if state.buf.is_empty() {
        let hint = "Ask Zyra or type / for commands";
        vec![Line::from(vec![
            Span::styled(
                format!(" {gutter_glyph}"),
                Style::default()
                    .fg(gutter_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(hint, Style::default().fg(theme.muted)),
        ])]
    } else {
        composer_lines
            .into_iter()
            .skip(first)
            .take(rows)
            .enumerate()
            .map(|(i, mut line)| {
                let prefix = if first + i == 0 {
                    Span::styled(
                        format!(" {gutter_glyph}"),
                        Style::default()
                            .fg(gutter_color)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::raw("   ")
                };
                line.spans.insert(0, prefix);
                line
            })
            .collect()
    };
    frame.render_widget(Paragraph::new(display_lines).block(block), input);
    if rows > 0
        && state.approval.is_none()
        && state.question.is_none()
        && state.sessions.is_none()
        && state.paste_preview.is_none()
        && state.large_paste.is_none()
        && state.picker.is_none()
    {
        frame.set_cursor_position((
            input.x + 3 + (col as u16).min(input.width.saturating_sub(4)),
            input.y + divider_height + (row - first) as u16,
        ));
    }
    frame.render_widget(
        Paragraph::new(footer_line(state, usize::from(status.width), theme)),
        status,
    );
    // Register a clickable side-tab toggle button on the far right of the status bar.
    let toggle_label = if state.task_pane {
        if theme.ascii { "[> Tab]" } else { "[› Tab]" }
    } else if theme.ascii {
        "[< Tab]"
    } else {
        "[‹ Tab]"
    };
    let toggle_w = toggle_label.width() as u16;
    if status.width >= 44 && state.busy.is_none() {
        let tx = status.x + status.width.saturating_sub(toggle_w);
        state.tab_toggle_rect.set(Some(Rect {
            x: tx,
            y: status.y,
            width: toggle_w,
            height: 1,
        }));
        frame.render_widget(
            Paragraph::new(Span::styled(
                toggle_label,
                Style::default()
                    .fg(if state.task_pane {
                        theme.cyan
                    } else {
                        theme.purple
                    })
                    .add_modifier(Modifier::BOLD),
            )),
            Rect {
                x: tx,
                y: status.y,
                width: toggle_w,
                height: 1,
            },
        );
    } else if let Some(pane) = task_area {
        state.tab_toggle_rect.set(Some(Rect {
            x: pane.x,
            y: pane.y,
            width: pane.width,
            height: 1,
        }));
    } else {
        state.tab_toggle_rect.set(None);
    }
    if state.palette {
        let plain = state.current_plain_text();
        let items = palette(&plain);
        let count = usize::from(area.height.saturating_sub(6))
            .clamp(1, 6)
            .min(items.len());
        if count > 0 {
            let height = count as u16 + 2;
            let popup = Rect {
                x: area.x + 1,
                y: input.y.saturating_sub(height),
                width: area.width.saturating_sub(2).min(64),
                height,
            };
            let start = state.selection.saturating_sub(count.saturating_sub(1));
            let lines = items
                .into_iter()
                .enumerate()
                .skip(start)
                .take(count)
                .map(|(i, (name, description))| {
                    Line::styled(
                        format!(
                            "{} {:<13} {}",
                            if i == state.selection { ">" } else { " " },
                            name,
                            description
                        ),
                        Style::default().fg(if i == state.selection {
                            theme.purple
                        } else {
                            theme.muted
                        }),
                    )
                })
                .collect();
            modal(frame, popup, " Commands ", lines, theme);
        }
    } else if let Some(fp) = &state.file_picker {
        let count = usize::from(area.height.saturating_sub(6))
            .clamp(1, 8)
            .min(fp.entries.len().max(1));
        let height = count as u16 + 2;
        let popup = Rect {
            x: area.x + 1,
            y: input.y.saturating_sub(height),
            width: area.width.saturating_sub(2).min(68),
            height,
        };
        let title = if fp.query.is_empty() {
            " Attach file · @ ".to_owned()
        } else {
            format!(" Attach file · @{} ", fp.query)
        };
        let lines = if fp.entries.is_empty() {
            vec![Line::styled(
                "  (no matching files)",
                Style::default().fg(theme.muted),
            )]
        } else {
            let start = fp.selected.saturating_sub(count.saturating_sub(1));
            fp.entries
                .iter()
                .enumerate()
                .skip(start)
                .take(count)
                .map(|(i, entry)| {
                    let active = i == fp.selected;
                    let arrow = if active {
                        if theme.ascii { ">" } else { "›" }
                    } else {
                        " "
                    };
                    let name = if entry.is_dir {
                        format!("{}/", entry.path)
                    } else {
                        entry.path.clone()
                    };
                    let tag = if entry.is_dir {
                        "dir".to_owned()
                    } else if entry.is_image {
                        "img".to_owned()
                    } else {
                        format_size(entry.size as usize)
                    };
                    Line::from(vec![
                        Span::styled(
                            format!("{arrow} {name}"),
                            Style::default().fg(if active {
                                theme.purple
                            } else if entry.is_dir {
                                theme.cyan
                            } else {
                                Color::Reset
                            }),
                        ),
                        Span::styled(format!("  {tag}"), Style::default().fg(theme.muted)),
                    ])
                })
                .collect()
        };
        modal(frame, popup, &title, lines, theme);
    }
    if let Some(sessions) = &state.sessions {
        let popup = center(area, 76, 20);
        let mut lines = vec![Line::styled(
            "Enter resume · p pin · a archive · f fork · d delete · / search · Esc close",
            Style::default().fg(theme.muted),
        )];
        let count = usize::from(popup.height.saturating_sub(4)) / 2;
        let start = state.selection.saturating_sub(count.saturating_sub(1));
        for (index, session) in sessions.iter().enumerate().skip(start).take(count) {
            let marker = if session.pinned { "★ " } else { "" };
            let archived = if session.archived { " [archived]" } else { "" };
            lines.push(Line::styled(
                format!(
                    "{} {}{}{}",
                    if index == state.selection { ">" } else { " " },
                    marker,
                    sanitize(&session.title),
                    archived
                ),
                Style::default().fg(if index == state.selection {
                    theme.purple
                } else {
                    Color::Reset
                }),
            ));
            let snippet = if session.preview.is_empty() {
                String::new()
            } else {
                format!(" · {}", sanitize(&session.preview))
            };
            lines.push(Line::styled(
                format!(
                    "  {} · {}{}",
                    sanitize(&session.model),
                    preview(&session.id, 8),
                    preview(&snippet, 40)
                ),
                Style::default().fg(theme.muted),
            ));
        }
        if sessions.is_empty() {
            lines.push(Line::from("No matching sessions"));
        }
        modal(frame, popup, " Resume session ", lines, theme);
    }
    if let Some(approval) = &state.approval {
        let popup = center(area, 84, 22);
        let mut lines = vec![Line::styled(
            "Y approve · N deny · ↑↓ scroll",
            Style::default().fg(theme.amber),
        )];
        let width = usize::from(popup.width.saturating_sub(2));
        let wrapped = if approval.starts_with("File: ") {
            hashlines(approval, width, false, theme)
        } else {
            wrap(&sanitize(approval), width)
                .into_iter()
                .map(Line::from)
                .collect()
        };
        let rows = usize::from(popup.height.saturating_sub(3));
        let start = state
            .approval_scroll
            .min(wrapped.len().saturating_sub(rows));
        lines.extend(wrapped.into_iter().skip(start).take(rows));
        modal(frame, popup, " Approval required ", lines, theme);
    }
    if let Some(pv) = &state.paste_preview {
        let popup = center(area, 88, 24);
        let rows = usize::from(popup.height.saturating_sub(4)).max(1);
        let mut lines = Vec::new();
        if pv.editing {
            lines.push(Line::styled(
                "Editing paste · Ctrl+S save · Shift+Enter newline · Esc cancel",
                Style::default().fg(theme.amber),
            ));
            let wrapped = wrap(
                &strip_terminal_escapes(&pv.edit_text),
                usize::from(popup.width.saturating_sub(2)).max(1),
            );
            let start = wrapped.len().saturating_sub(rows);
            lines.extend(wrapped.into_iter().skip(start).take(rows).map(Line::from));
            modal(
                frame,
                popup,
                &format!(" Edit Paste #{} ", pv.id),
                lines,
                theme,
            );
        } else if let Some(paste) = state.buf.pastes().into_iter().find(|p| p.id == pv.id) {
            let lang = paste.language.as_deref().unwrap_or("text");
            let copied = if pv.copied_notice { " · copied!" } else { "" };
            lines.push(Line::styled(
                format!(
                    "{} lines · {} · ~{} tok · {lang}{copied}   ↑↓ scroll · e edit · c copy · Esc close",
                    format_count(paste.line_count),
                    format_size(paste.byte_size),
                    format_count(paste.estimated_tokens)
                ),
                Style::default().fg(theme.muted),
            ));
            let start = pv.scroll.min(paste.line_count.saturating_sub(1));
            let visible_lines = paste
                .source
                .read_line_range(start, rows)
                .unwrap_or_default();
            let gutter = paste.line_count.to_string().len().max(2);
            let max_code_width = usize::from(popup.width.saturating_sub(gutter as u16 + 4)).max(1);
            for (offset, raw_line) in visible_lines.into_iter().enumerate() {
                let line_no = format!("{:>width$} │ ", start + offset + 1, width = gutter);
                let safe =
                    preview(&strip_terminal_escapes(&raw_line), max_code_width * 2).to_owned();
                let mut spans = vec![Span::styled(line_no, Style::default().fg(theme.muted))];
                if state.paste_cfg.syntax_highlighting && paste.language.is_some() {
                    spans.extend(highlight_code_spans(&safe, theme));
                } else {
                    spans.push(Span::raw(safe));
                }
                lines.push(Line::from(spans));
            }
            modal(
                frame,
                popup,
                &format!(" Paste #{} Preview ", pv.id),
                lines,
                theme,
            );
        }
    }
    if let Some(lp) = &state.large_paste {
        let popup = center(area, 72, 12);
        let mut lines = vec![
            Line::styled(
                format!(
                    "Paste has {} lines (~{} tokens), exceeding available context ({}).",
                    format_count(lp.line_count),
                    format_count(lp.estimated_tokens),
                    format_count(state.available_context())
                ),
                Style::default().fg(theme.amber),
            ),
            Line::default(),
            Line::from("  [1] Send full content (never truncates)"),
            Line::from("  [2] Attach as a local text reference"),
            Line::from("  [3] Select line ranges"),
            Line::from("  [4] Cancel (Esc)"),
        ];
        if lp.range_mode {
            lines.push(Line::default());
            lines.push(Line::styled(
                format!("  Line range (start-end): {}_", lp.range_input),
                Style::default().fg(theme.purple),
            ));
        }
        modal(frame, popup, " Large paste ", lines, theme);
    }
    if let Some(picker) = &state.picker {
        match picker {
            PickerModal::Models {
                models,
                thinking_idx,
                selected,
            } => {
                let popup = center(area, 76, 18);
                let mut lines = vec![Line::styled(
                    "↑↓ model · ←→/Tab thinking · f fetch · Enter apply · Esc close",
                    Style::default().fg(theme.muted),
                )];
                let thinking_spans =
                    std::iter::once(Span::styled("Thinking: ", Style::default().fg(theme.muted)))
                        .chain(THINKING_LEVELS.iter().enumerate().flat_map(|(i, level)| {
                            let active = i == *thinking_idx;
                            vec![
                                Span::styled(
                                    format!(" {level} "),
                                    Style::default()
                                        .fg(if active {
                                            theme.paste_focus_fg
                                        } else {
                                            theme.muted
                                        })
                                        .bg(if active {
                                            theme.paste_focus_bg
                                        } else {
                                            Color::Reset
                                        })
                                        .add_modifier(if active {
                                            Modifier::BOLD
                                        } else {
                                            Modifier::empty()
                                        }),
                                ),
                                Span::raw(" "),
                            ]
                        }))
                        .collect::<Vec<_>>();
                lines.push(Line::from(thinking_spans));
                lines.push(Line::default());
                let max_rows = usize::from(popup.height.saturating_sub(5)).max(1);
                let start = selected.saturating_sub(max_rows.saturating_sub(1));
                for (i, model) in models.iter().enumerate().skip(start).take(max_rows) {
                    let is_sel = i == *selected;
                    let marker = if model.active {
                        if theme.ascii { "*" } else { "●" }
                    } else {
                        " "
                    };
                    let ctx_k = model.context_window / 1024;
                    let arrow = if is_sel { ">" } else { " " };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{arrow} {marker} {} ", sanitize(&model.alias)),
                            Style::default()
                                .fg(if is_sel { theme.purple } else { Color::Reset })
                                .add_modifier(if is_sel || model.active {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            format!("{} · {ctx_k}k", sanitize(&model.id)),
                            Style::default().fg(theme.muted),
                        ),
                    ]));
                }
                if models.is_empty() {
                    lines.push(Line::styled(
                        "No models configured",
                        Style::default().fg(theme.muted),
                    ));
                }
                modal(frame, popup, " Select model & thinking ", lines, theme);
            }
            PickerModal::Thinking { selected } => {
                let popup = center(area, 56, 12);
                let mut lines = vec![
                    Line::styled(
                        "↑↓ select · Enter apply · Esc close",
                        Style::default().fg(theme.muted),
                    ),
                    Line::default(),
                ];
                let descs = [
                    "Use model profile setting",
                    "Disable reasoning / thinking",
                    "Fast, light reasoning",
                    "Balanced reasoning depth",
                    "Deepest reasoning effort",
                ];
                for (i, level) in THINKING_LEVELS.iter().enumerate() {
                    let is_sel = i == *selected;
                    let is_active = *level == state.thinking;
                    let marker = if is_active {
                        if theme.ascii { "*" } else { "●" }
                    } else {
                        " "
                    };
                    let arrow = if is_sel { ">" } else { " " };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{arrow} {marker} {:<8}", level),
                            Style::default()
                                .fg(if is_sel { theme.purple } else { Color::Reset })
                                .add_modifier(if is_sel || is_active {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(descs[i], Style::default().fg(theme.muted)),
                    ]));
                }
                modal(frame, popup, " Thinking level ", lines, theme);
            }
            PickerModal::Mode { selected } => {
                let popup = center(area, 64, 11);
                let mut lines = vec![
                    Line::styled(
                        "↑↓ select · Enter apply · Esc close",
                        Style::default().fg(theme.muted),
                    ),
                    Line::default(),
                ];
                for (i, (name, desc)) in PERMISSION_MODES.iter().enumerate() {
                    let is_sel = i == *selected;
                    let is_active = i == state.mode;
                    let marker = if is_active {
                        if theme.ascii { "*" } else { "●" }
                    } else {
                        " "
                    };
                    let arrow = if is_sel { ">" } else { " " };
                    let row_color = theme.mode_color(i);
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{arrow} {marker} {:<13}", name),
                            Style::default()
                                .fg(if i == 1 && !is_sel {
                                    Color::Reset
                                } else {
                                    row_color
                                })
                                .add_modifier(if is_sel || is_active {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(*desc, Style::default().fg(theme.muted)),
                    ]));
                }
                modal(frame, popup, " Permission mode ", lines, theme);
            }
            PickerModal::Config { form, field } => {
                let popup = center(area, 76, 17);
                let masked_key = if !form.api_key.is_empty() {
                    "•".repeat(form.api_key.chars().count().min(32))
                } else if form.has_key {
                    "(configured — leave blank to keep)".into()
                } else {
                    "(not set)".into()
                };
                let rows = [
                    ("Type", form.provider_type.clone()),
                    ("Base URL", form.base_url.clone()),
                    ("API Key Env", form.api_key_env.clone()),
                    ("API Key", masked_key),
                    ("Model ID", form.model_id.clone()),
                    ("Context Win", form.context_window.clone()),
                    ("Max Output", form.max_output_tokens.clone()),
                ];
                let mut lines = vec![
                    Line::styled(
                        "↑↓/Tab field · ←→ type · Enter/Ctrl+S save · Esc cancel",
                        Style::default().fg(theme.muted),
                    ),
                    Line::default(),
                ];
                for (i, (label, val)) in rows.iter().enumerate() {
                    let active = i == *field;
                    let arrow = if active { ">" } else { " " };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{arrow} {:<12} ", label),
                            Style::default()
                                .fg(if active { theme.purple } else { theme.muted })
                                .add_modifier(if active {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            format!("{val}{}", if active && i != 0 { "_" } else { "" }),
                            Style::default().fg(if active { Color::White } else { Color::Reset }),
                        ),
                    ]));
                }
                lines.push(Line::default());
                lines.push(Line::styled(
                    "  API keys save privately to credentials.env (never in config.toml).",
                    Style::default().fg(theme.muted),
                ));
                modal(
                    frame,
                    popup,
                    &format!(" Config · {} ", form.model_alias),
                    lines,
                    theme,
                );
            }
            PickerModal::Setup(setup) => {
                draw_setup(frame, area, setup, state.anim_tick, theme);
            }
        }
    }
    if let Some(started) = state.startup {
        draw_startup(frame, area, started.elapsed(), theme);
    }
    if let Some(question) = &state.question {
        draw_question(frame, area, question, &state.paste_cfg, theme);
    }
}

const STARTUP_DURATION: Duration = Duration::from_millis(750);

fn task_status(task: &serde_json::Value) -> &str {
    crate::tools::normalize_todo_status(task)
}

fn task_badge(status: &str, theme: Theme) -> (&'static str, Color) {
    match status {
        "done" => (if theme.ascii { "x" } else { "✓" }, theme.green),
        "in_progress" => (if theme.ascii { ">" } else { "●" }, theme.cyan),
        "skipped" => (if theme.ascii { "-" } else { "−" }, theme.muted),
        _ => (if theme.ascii { "o" } else { "○" }, theme.muted),
    }
}

fn progress_bar(done: usize, total: usize, width: usize, ascii: bool) -> String {
    if total == 0 || width == 0 {
        return String::new();
    }
    let filled = (done * width + total / 2) / total;
    let filled_ch = if ascii { "#" } else { "━" };
    let empty_ch = if ascii { "-" } else { "─" };
    format!(
        "{}{}",
        filled_ch.repeat(filled.min(width)),
        empty_ch.repeat(width.saturating_sub(filled))
    )
}

fn draw_todo_box(frame: &mut ratatui::Frame, area: Rect, state: &State, theme: Theme) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let total = state.tasks.len();
    let done = state
        .tasks
        .iter()
        .filter(|t| task_status(t) == "done")
        .count();
    let skipped = state
        .tasks
        .iter()
        .filter(|t| task_status(t) == "skipped")
        .count();
    let all_resolved = total > 0 && done + skipped == total;
    let rule_color = if all_resolved {
        theme.green
    } else {
        theme.border_dim
    };
    let rule = if theme.ascii { "-" } else { "─" };
    let total_w = usize::from(area.width);
    let inner_w = total_w.saturating_sub(2);
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(usize::from(area.height));

    // Minimal hairline divider — no heavy 4-sided box.
    lines.push(Line::styled(
        rule.repeat(total_w),
        Style::default().fg(rule_color),
    ));

    if area.height < 2 {
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }

    if area.width < 52 {
        let counter = if total > 0 {
            format!(" {done}/{total}")
        } else {
            String::new()
        };
        let (mark, color, text) = if let Some(active) = state
            .tasks
            .iter()
            .find(|t| task_status(t) == "in_progress")
            .or_else(|| state.tasks.iter().find(|t| task_status(t) == "pending"))
        {
            let st = task_status(active);
            let (m, c) = task_badge(st, theme);
            (m, c, sanitize(active["title"].as_str().unwrap_or_default()))
        } else if !state.goal.is_empty() {
            (
                if theme.ascii { "*" } else { "●" },
                if all_resolved {
                    theme.green
                } else {
                    theme.amber
                },
                sanitize(&state.goal),
            )
        } else {
            (
                if theme.ascii { "x" } else { "✓" },
                theme.green,
                "Done".to_owned(),
            )
        };
        let prefix = format!(" {mark} ");
        let max_text = total_w
            .saturating_sub(prefix.width() + counter.width() + 1)
            .max(4);
        let shown = fit_text(&text, max_text, theme.ascii);
        let gap = total_w.saturating_sub(prefix.width() + shown.width() + counter.width() + 1);
        lines.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(color)),
            Span::styled(shown, Style::default().fg(Color::Reset)),
            Span::raw(" ".repeat(gap)),
            Span::styled(counter, Style::default().fg(theme.muted)),
        ]));
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }

    // Header row: status dot + goal (or "Plan") on left, slim bar + done/total on right.
    let max_items = usize::from(area.height.saturating_sub(2));
    let hidden = total.saturating_sub(max_items);
    let mut right_parts = Vec::new();
    if total > 0 {
        right_parts.push(progress_bar(done, total, 6, theme.ascii));
        right_parts.push(format!(" {done}/{total}"));
        if skipped > 0 {
            right_parts.push(format!(" · {skipped} skip"));
        }
        if hidden > 0 {
            right_parts.push(format!(" · +{hidden}"));
        }
    }
    let right_text = right_parts.concat();
    let (hdr_mark, hdr_color) = if all_resolved {
        (if theme.ascii { "x" } else { "✓" }, theme.green)
    } else if state.tasks.iter().any(|t| task_status(t) == "in_progress") {
        (if theme.ascii { ">" } else { "●" }, theme.cyan)
    } else {
        (if theme.ascii { "*" } else { "●" }, theme.amber)
    };
    let heading = if !state.goal.is_empty() {
        sanitize(&state.goal)
    } else {
        "Plan".to_owned()
    };
    let hdr_prefix = format!(" {hdr_mark} ");
    let left_budget = total_w
        .saturating_sub(hdr_prefix.width() + right_text.width() + 2)
        .max(8);
    let heading_shown = fit_text(&heading, left_budget, theme.ascii);
    let left_used = hdr_prefix.width() + heading_shown.width();
    let gap = total_w.saturating_sub(left_used + right_text.width() + 1);
    let mut header_spans = vec![
        Span::styled(hdr_prefix, Style::default().fg(hdr_color)),
        Span::styled(
            heading_shown,
            Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if !right_text.is_empty() {
        header_spans.push(Span::raw(" ".repeat(gap)));
        header_spans.push(Span::styled(
            right_text,
            Style::default().fg(if all_resolved {
                theme.green
            } else {
                theme.muted
            }),
        ));
    }
    lines.push(Line::from(header_spans));

    // Task rows: clean single glyph + text, centered on the active item when overflowing.
    let start = if total > max_items && max_items > 0 {
        state
            .tasks
            .iter()
            .position(|t| task_status(t) == "in_progress")
            .or_else(|| state.tasks.iter().position(|t| task_status(t) == "pending"))
            .unwrap_or(0)
            .saturating_sub(1)
            .min(total.saturating_sub(max_items))
    } else {
        0
    };
    for task in state.tasks.iter().skip(start).take(max_items) {
        let st = task_status(task);
        let (mark, color) = task_badge(st, theme);
        let title = sanitize(task["title"].as_str().unwrap_or_default());
        let text_style = match st {
            "done" => Style::default()
                .fg(theme.muted)
                .add_modifier(if theme.ascii {
                    Modifier::empty()
                } else {
                    Modifier::CROSSED_OUT
                }),
            "in_progress" => Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::BOLD),
            "skipped" => Style::default().fg(theme.muted),
            _ => Style::default().fg(Color::Reset),
        };
        let shown = fit_text(&title, inner_w.saturating_sub(3), theme.ascii);
        lines.push(Line::from(vec![
            Span::styled(format!("   {mark} "), Style::default().fg(color)),
            Span::styled(shown, text_style),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn draw_setup(
    frame: &mut ratatui::Frame,
    area: Rect,
    setup: &SetupState,
    anim_tick: usize,
    theme: Theme,
) {
    let filtered = setup.filtered_models();
    let max_list_rows = usize::from(area.height.saturating_sub(18)).clamp(3, 8);
    let list_rows = if setup.models.is_empty() {
        0
    } else if filtered.is_empty() {
        1
    } else {
        filtered.len().min(max_list_rows)
    };
    let popup_h = (15 + list_rows as u16 + u16::from(setup.notice.is_some()))
        .min(area.height.saturating_sub(1));
    let popup = center(area, 76, popup_h);
    let inner_w = usize::from(popup.width.saturating_sub(4));
    let val_w = inner_w.saturating_sub(14).max(12);

    let clip_tail = |text: &str, max_w: usize| -> String {
        if text.chars().count() <= max_w {
            return text.to_owned();
        }
        let keep = max_w.saturating_sub(1);
        let tail: String = text
            .chars()
            .rev()
            .take(keep)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if theme.ascii {
            format!(".{tail}")
        } else {
            format!("…{tail}")
        }
    };

    let mut lines: Vec<Line<'static>> = vec![
        Line::styled(
            "Configure your provider, API key, and model (Esc to skip).",
            Style::default().fg(theme.muted),
        ),
        Line::default(),
    ];

    // 0: Provider
    let p_active = setup.field == 0;
    let p_arrow = if p_active {
        if theme.ascii { ">" } else { "›" }
    } else {
        " "
    };
    lines.push(Line::from(vec![
        Span::styled(
            format!("{p_arrow} {:<10} ", "Provider"),
            Style::default()
                .fg(if p_active { theme.purple } else { theme.muted })
                .add_modifier(if p_active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled(
            if p_active {
                format!("< {} >", setup.form.provider_type)
            } else {
                setup.form.provider_type.clone()
            },
            Style::default().fg(if p_active { Color::White } else { Color::Reset }),
        ),
    ]));

    // 1: Base URL
    let u_active = setup.field == 1;
    let u_arrow = if u_active {
        if theme.ascii { ">" } else { "›" }
    } else {
        " "
    };
    let url_display = clip_tail(&setup.form.base_url, val_w.saturating_sub(1));
    lines.push(Line::from(vec![
        Span::styled(
            format!("{u_arrow} {:<10} ", "Base URL"),
            Style::default()
                .fg(if u_active { theme.purple } else { theme.muted })
                .add_modifier(if u_active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled(
            format!("{url_display}{}", if u_active { "_" } else { "" }),
            Style::default().fg(if u_active { Color::White } else { Color::Reset }),
        ),
    ]));

    // 2: API Key
    let k_active = setup.field == 2;
    let k_arrow = if k_active {
        if theme.ascii { ">" } else { "›" }
    } else {
        " "
    };
    let mask_char = if theme.ascii { '*' } else { '•' };
    let key_display = if !setup.form.api_key.is_empty() {
        mask_char.to_string().repeat(
            setup
                .form
                .api_key
                .chars()
                .count()
                .min(val_w.saturating_sub(1)),
        )
    } else if setup.form.has_key {
        "(saved — leave blank to keep)".into()
    } else if is_local_url(&setup.form.base_url) {
        "(optional for local endpoint)".into()
    } else {
        "(paste or type key)".into()
    };
    let key_muted = setup.form.api_key.is_empty();
    lines.push(Line::from(vec![
        Span::styled(
            format!("{k_arrow} {:<10} ", "API Key"),
            Style::default()
                .fg(if k_active { theme.purple } else { theme.muted })
                .add_modifier(if k_active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled(
            format!("{key_display}{}", if k_active { "_" } else { "" }),
            Style::default().fg(if k_active && !key_muted {
                Color::White
            } else if key_muted {
                theme.muted
            } else {
                Color::Reset
            }),
        ),
    ]));

    // 3: Fetch Models button
    let f_active = setup.field == 3;
    let f_arrow = if f_active {
        if theme.ascii { ">" } else { "›" }
    } else {
        " "
    };
    let fetch_label = if setup.fetching.is_some() {
        let frames: &[&str] = if theme.ascii {
            &["|", "/", "-", "\\"]
        } else {
            &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
        };
        let spin = frames[(anim_tick / 2) % frames.len()];
        format!("[ {spin} Fetching /models… ]")
    } else {
        "[ Fetch models ]".to_owned()
    };
    lines.push(Line::from(vec![
        Span::styled(format!("{f_arrow} {:<10} ", ""), Style::default()),
        Span::styled(
            fetch_label,
            Style::default()
                .fg(if f_active {
                    theme.purple
                } else if setup.fetching.is_some() {
                    theme.amber
                } else {
                    Color::Reset
                })
                .add_modifier(if f_active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled("  Ctrl+F", Style::default().fg(theme.muted)),
    ]));

    // 4: Model input + fetched list
    let m_active = setup.field == 4;
    let m_arrow = if m_active {
        if theme.ascii { ">" } else { "›" }
    } else {
        " "
    };
    let model_display = clip_tail(&setup.form.model_id, val_w.saturating_sub(1));
    let model_hint = if !setup.models.is_empty() {
        format!("  ({}/{})", filtered.len(), setup.models.len())
    } else {
        String::new()
    };
    lines.push(Line::from(vec![
        Span::styled(
            format!("{m_arrow} {:<10} ", "Model"),
            Style::default()
                .fg(if m_active { theme.purple } else { theme.muted })
                .add_modifier(if m_active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled(
            format!("{model_display}{}", if m_active { "_" } else { "" }),
            Style::default().fg(if m_active { Color::White } else { Color::Reset }),
        ),
        Span::styled(model_hint, Style::default().fg(theme.muted)),
    ]));

    if !setup.models.is_empty() {
        if filtered.is_empty() {
            lines.push(Line::styled(
                "              (no fetched models match filter)",
                Style::default().fg(theme.muted),
            ));
        } else {
            let sel = setup.model_selected.min(filtered.len() - 1);
            let mut scroll = setup.model_scroll;
            if sel < scroll {
                scroll = sel;
            } else if sel >= scroll + max_list_rows {
                scroll = sel + 1 - max_list_rows;
            }
            let end = (scroll + max_list_rows).min(filtered.len());
            for (idx, model_id) in filtered[scroll..end].iter().enumerate() {
                let real_idx = scroll + idx;
                let selected = real_idx == sel;
                let mark = if selected {
                    if theme.ascii { ">" } else { "›" }
                } else {
                    " "
                };
                let label = clip_tail(model_id, inner_w.saturating_sub(16).max(10));
                lines.push(Line::from(vec![
                    Span::styled("              ", Style::default()),
                    Span::styled(
                        format!("{mark} {label}"),
                        if selected && m_active {
                            Style::default()
                                .fg(theme.purple)
                                .add_modifier(Modifier::BOLD)
                        } else if selected {
                            Style::default().fg(Color::White)
                        } else {
                            Style::default().fg(theme.muted)
                        },
                    ),
                ]));
            }
        }
    }

    if let Some((is_err, msg)) = &setup.notice {
        let color = if *is_err {
            theme.red
        } else if setup.fetching.is_some() || setup.saving {
            theme.amber
        } else {
            theme.green
        };
        lines.push(Line::styled(
            format!("  {}", clip_tail(msg, inner_w.saturating_sub(2))),
            Style::default().fg(color),
        ));
    }

    lines.push(Line::default());

    // 5: Save & Start button
    let s_active = setup.field == 5;
    let s_arrow = if s_active {
        if theme.ascii { ">" } else { "›" }
    } else {
        " "
    };
    let save_label = if setup.saving {
        "[ Saving… ]"
    } else {
        "[ Save & Start ]"
    };
    lines.push(Line::from(vec![
        Span::styled(format!("{s_arrow} {:<10} ", ""), Style::default()),
        Span::styled(
            save_label,
            Style::default()
                .fg(if s_active { theme.green } else { Color::Reset })
                .add_modifier(if s_active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled("  Ctrl+S", Style::default().fg(theme.muted)),
    ]));

    lines.push(Line::default());
    lines.push(Line::styled(
        "↑↓/Tab move · ←→ provider · Ctrl+F fetch · Ctrl+S save · Esc skip",
        Style::default().fg(theme.muted),
    ));
    lines.push(Line::styled(
        "API key saves privately to credentials.env (never config.toml).",
        Style::default().fg(theme.muted),
    ));

    modal(frame, popup, " First-time setup · Zyra ", lines, theme);
}

fn draw_startup(frame: &mut ratatui::Frame, area: Rect, elapsed: Duration, theme: Theme) {
    if area.width < 20 || area.height < 11 || elapsed >= STARTUP_DURATION {
        return;
    }
    const STROKE: &[(u16, u16)] = &[
        (0, 0),
        (1, 0),
        (2, 0),
        (3, 0),
        (4, 0),
        (5, 0),
        (6, 0),
        (5, 1),
        (4, 2),
        (3, 3),
        (2, 4),
        (1, 5),
        (0, 6),
        (1, 6),
        (2, 6),
        (3, 6),
        (4, 6),
        (5, 6),
        (6, 6),
    ];
    let count = (1 + elapsed.as_millis() as usize / 27).min(STROKE.len());
    let splash = center(area, 18, 9);
    frame.render_widget(Clear, splash);
    let pixel = if theme.ascii { "##" } else { "██" };
    for (step, &(x, y)) in STROKE.iter().take(count).enumerate() {
        let color = if step + 3 >= count && count < STROKE.len() {
            theme.cyan
        } else {
            theme.purple
        };
        frame.render_widget(
            Paragraph::new(Span::styled(pixel, Style::default().fg(color))),
            Rect::new(splash.x + 2 + x * 2, splash.y + 1 + y, 2, 1),
        );
    }
}

fn draw_question(
    frame: &mut ratatui::Frame,
    area: Rect,
    question: &QuestionBox,
    paste: &PasteConfig,
    theme: Theme,
) {
    let popup = center(area, 68, 16);
    let block = Block::default()
        .title(" Agent question ")
        .borders(Borders::ALL)
        .border_type(theme.border())
        .border_style(Style::default().fg(theme.purple));
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    let [prompt, input, footer] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length((inner.height / 2).clamp(1, 5)),
        Constraint::Length(u16::from(inner.height >= 4)),
    ])
    .areas(inner);
    let prompt_lines = wrap(&sanitize(&question.prompt), usize::from(prompt.width));
    let max_scroll = prompt_lines
        .len()
        .saturating_sub(usize::from(prompt.height));
    question.max_scroll.set(max_scroll);
    let lines: Vec<_> = prompt_lines
        .into_iter()
        .skip(question.scroll.min(max_scroll))
        .take(usize::from(prompt.height))
        .map(Line::raw)
        .collect();
    frame.render_widget(Paragraph::new(lines), prompt);
    let input_area = if input.height >= 3 && input.width >= 8 {
        let border = Block::default()
            .title(" Your answer ")
            .borders(Borders::ALL)
            .border_type(theme.border())
            .border_style(Style::default().fg(theme.border_dim));
        let content = border.inner(input);
        frame.render_widget(border, input);
        content
    } else {
        input
    };
    if input_area.width > 0 && input_area.height > 0 {
        let (mut lines, (row, col)) = render_composer(
            &question.input,
            paste,
            usize::from(input_area.width),
            true,
            theme,
        );
        if question.input.is_empty() {
            lines = vec![Line::styled(
                fit_text(
                    "Type your answer",
                    usize::from(input_area.width),
                    theme.ascii,
                ),
                Style::default().fg(theme.muted),
            )];
        }
        let first = row.saturating_sub(usize::from(input_area.height).saturating_sub(1));
        let visible: Vec<_> = lines
            .into_iter()
            .skip(first)
            .take(usize::from(input_area.height))
            .collect();
        frame.render_widget(Paragraph::new(visible), input_area);
        frame.set_cursor_position((
            input_area.x + (col as u16).min(input_area.width - 1),
            input_area.y + (row - first) as u16,
        ));
    }
    let hint = if question.overflow {
        "Answer limit: 8,000 bytes"
    } else if max_scroll > 0 && footer.width >= 45 {
        "Enter send · Esc skip · PgUp/PgDn question"
    } else {
        "Enter send · Esc skip"
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            fit_text(hint, usize::from(footer.width), theme.ascii),
            Style::default().fg(theme.muted),
        )),
        footer,
    );
}

fn highlight_code_spans(line: &str, theme: Theme) -> Vec<Span<'static>> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('#') {
        return vec![Span::styled(
            line.to_owned(),
            Style::default().fg(theme.muted),
        )];
    }
    let mut spans = Vec::new();
    for token in line.split_inclusive(|c: char| !c.is_alphanumeric() && c != '_') {
        let word = token.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_');
        let is_kw = matches!(
            word,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "return"
                | "match"
                | "if"
                | "else"
                | "for"
                | "while"
                | "use"
                | "def"
                | "class"
                | "import"
                | "from"
                | "const"
                | "func"
                | "async"
                | "await"
        );
        if is_kw {
            spans.push(Span::styled(
                word.to_owned(),
                Style::default().fg(theme.purple),
            ));
            let rest = &token[word.len()..];
            if !rest.is_empty() {
                spans.push(Span::styled(
                    rest.to_owned(),
                    Style::default().fg(theme.cyan),
                ));
            }
        } else {
            spans.push(Span::styled(
                token.to_owned(),
                Style::default().fg(theme.cyan),
            ));
        }
    }
    spans
}

fn render_composer(
    buf: &SegmentedBuffer,
    cfg: &PasteConfig,
    width: usize,
    compact: bool,
    theme: Theme,
) -> (Vec<Line<'static>>, (usize, usize)) {
    let width = width.max(1);
    let mut lines: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    let mut col = 0usize;
    let mut cursor_row = 0usize;
    let mut cursor_col = 0usize;
    let push_text = |text: &str,
                     lines: &mut Vec<Vec<Span<'static>>>,
                     col: &mut usize,
                     cursor_here: Option<usize>,
                     cursor_row: &mut usize,
                     cursor_col: &mut usize| {
        let mut byte_idx = 0usize;
        for grapheme in text.graphemes(true) {
            if cursor_here == Some(byte_idx) {
                *cursor_row = lines.len() - 1;
                *cursor_col = *col;
            }
            if grapheme == "\n" {
                lines.push(Vec::new());
                *col = 0;
            } else {
                let w = grapheme.width();
                if *col + w > width && *col > 0 {
                    lines.push(Vec::new());
                    *col = 0;
                }
                if w <= width {
                    lines
                        .last_mut()
                        .unwrap()
                        .push(Span::raw(grapheme.to_owned()));
                    *col += w;
                }
            }
            byte_idx += grapheme.len();
        }
        if cursor_here == Some(byte_idx) {
            *cursor_row = lines.len() - 1;
            *cursor_col = *col;
        }
    };
    for (seg_idx, seg) in buf.segments.iter().enumerate() {
        let is_focused = buf.cursor.seg == seg_idx;
        match seg {
            Segment::Text(text) => {
                let safe = strip_terminal_escapes(text);
                let cursor_here = is_focused.then_some(buf.cursor.off.min(safe.len()));
                push_text(
                    &safe,
                    &mut lines,
                    &mut col,
                    cursor_here,
                    &mut cursor_row,
                    &mut cursor_col,
                );
            }
            Segment::Paste(p) => {
                if !p.collapsed {
                    let preview_body = p
                        .source
                        .read_line_range(0, 6)
                        .unwrap_or_default()
                        .join("\n");
                    let safe = strip_terminal_escapes(&preview_body);
                    let label = format!("{} ", p.placeholder(cfg, compact));
                    let style = Style::default()
                        .fg(theme.purple)
                        .bg(if is_focused {
                            theme.paste_focus_bg
                        } else {
                            theme.paste_bg
                        })
                        .add_modifier(Modifier::BOLD);
                    if is_focused {
                        cursor_row = lines.len() - 1;
                        cursor_col = col;
                    }
                    lines.last_mut().unwrap().push(Span::styled(label, style));
                    lines.push(Vec::new());
                    col = 0;
                    push_text(
                        &safe,
                        &mut lines,
                        &mut col,
                        None,
                        &mut cursor_row,
                        &mut cursor_col,
                    );
                    if p.line_count > 6 {
                        lines.push(vec![Span::styled(
                            format!("… (+{} more lines)", format_count(p.line_count - 6)),
                            Style::default().fg(theme.muted),
                        )]);
                    }
                    lines.push(Vec::new());
                    col = 0;
                    continue;
                }
                let raw_pill = p.placeholder(cfg, compact);
                let pill = format!(" {raw_pill} ");
                let needs_gap = col > 0
                    && lines
                        .last()
                        .and_then(|l| l.last())
                        .is_some_and(|s| !s.content.ends_with(' '));
                let gap = usize::from(needs_gap);
                let w = pill.width();
                if col + gap + w > width && col > 0 {
                    lines.push(Vec::new());
                    col = 0;
                } else if needs_gap {
                    lines.last_mut().unwrap().push(Span::raw(" "));
                    col += 1;
                }
                if is_focused {
                    cursor_row = lines.len() - 1;
                    cursor_col = col;
                }
                let style = Style::default()
                    .fg(if is_focused {
                        theme.paste_focus_fg
                    } else {
                        theme.paste_fg
                    })
                    .bg(if is_focused {
                        theme.paste_focus_bg
                    } else {
                        theme.paste_bg
                    })
                    .add_modifier(if is_focused {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    });
                lines.last_mut().unwrap().push(Span::styled(pill, style));
                col += w;
            }
            Segment::FileRef { .. } | Segment::ImageRef { .. } => {
                let pill = seg.display_label(cfg, compact);
                let w = pill.width();
                if col + w > width && col > 0 {
                    lines.push(Vec::new());
                    col = 0;
                }
                if is_focused {
                    cursor_row = lines.len() - 1;
                    cursor_col = col;
                }
                let style = Style::default().fg(theme.cyan).bg(if is_focused {
                    theme.paste_focus_bg
                } else {
                    theme.paste_bg
                });
                lines.last_mut().unwrap().push(Span::styled(pill, style));
                col += w;
            }
        }
    }
    (
        lines.into_iter().map(Line::from).collect(),
        (cursor_row, cursor_col),
    )
}

fn highlight_lines(text: &str, width: usize, theme: Theme) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut in_code = false;
    for raw in wrap(text, width) {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            out.push(Line::styled(raw, Style::default().fg(theme.muted)));
            continue;
        }
        if !in_code {
            out.push(Line::from(render_inline_markdown(&raw, theme)));
            continue;
        }
        if trimmed.starts_with("//") || trimmed.starts_with('#') {
            out.push(Line::styled(raw, Style::default().fg(theme.muted)));
            continue;
        }
        let mut spans = Vec::new();
        for token in raw.split_inclusive(|c: char| !c.is_alphanumeric() && c != '_') {
            let word = token.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_');
            let is_kw = matches!(
                word,
                "fn" | "let"
                    | "mut"
                    | "pub"
                    | "struct"
                    | "enum"
                    | "impl"
                    | "trait"
                    | "return"
                    | "match"
                    | "if"
                    | "else"
                    | "for"
                    | "while"
                    | "use"
                    | "def"
                    | "class"
                    | "import"
                    | "from"
                    | "const"
                    | "func"
                    | "async"
                    | "await"
            );
            if is_kw {
                spans.push(Span::styled(
                    word.to_owned(),
                    Style::default().fg(theme.purple),
                ));
                let rest = &token[word.len()..];
                if !rest.is_empty() {
                    spans.push(Span::styled(
                        rest.to_owned(),
                        Style::default().fg(theme.cyan),
                    ));
                }
            } else {
                spans.push(Span::styled(
                    token.to_owned(),
                    Style::default().fg(theme.cyan),
                ));
            }
        }
        out.push(Line::from(spans));
    }
    out
}

fn render_inline_markdown(text: &str, theme: Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let next_code = rest.find('`');
        let next_bold = rest.find("**");
        if let Some(c) = next_code
            && next_bold.is_none_or(|b| c < b)
        {
            if c > 0 {
                spans.push(Span::raw(rest[..c].to_owned()));
            }
            let after = &rest[c + 1..];
            if let Some(end) = after.find('`') {
                spans.push(Span::styled(
                    after[..end].to_owned(),
                    Style::default().fg(theme.cyan),
                ));
                rest = &after[end + 1..];
            } else {
                spans.push(Span::raw(rest[c..].to_owned()));
                break;
            }
        } else if let Some(b) = next_bold {
            if b > 0 {
                spans.push(Span::raw(rest[..b].to_owned()));
            }
            let after = &rest[b + 2..];
            if let Some(end) = after.find("**") {
                spans.push(Span::styled(
                    after[..end].to_owned(),
                    Style::default().add_modifier(Modifier::BOLD),
                ));
                rest = &after[end + 2..];
            } else {
                spans.push(Span::raw(rest[b..].to_owned()));
                break;
            }
        } else {
            spans.push(Span::raw(rest.to_owned()));
            break;
        }
    }
    if spans.is_empty() {
        spans.push(Span::raw(String::new()));
    }
    spans
}

fn tool_label(value: Option<&serde_json::Value>) -> String {
    let Some(v) = value else {
        return "Result available · Ctrl+O".into();
    };
    if let Some(reason) = v["error"].as_str() {
        return reason.into();
    }
    if let Some(id) = v["checkpoint"].as_str() {
        return format!("Checkpoint {} · /diff {}", preview(id, 8), id);
    }
    if let Some(results) = v["results"].as_array()
        && v["query"].is_string()
    {
        let mut summary = format!("{} search results", results.len());
        for title in results
            .iter()
            .take(3)
            .filter_map(|result| result["title"].as_str())
        {
            summary.push('\n');
            summary.push_str(preview(title, 100));
        }
        return summary;
    }
    if let Some(question) = v["question"].as_str() {
        let answer = v["answer"].as_str().unwrap_or("Skipped");
        return format!("{}\nYou: {}", preview(question, 200), preview(answer, 200));
    }
    if let Some(server) = v["server"].as_str() {
        if let Some(tool) = v["tool"].as_str() {
            return format!("{server}/{tool} · result available · Ctrl+O");
        }
        if let Some(tools) = v["result"]["tools"].as_array() {
            return format!("{server} · {} tools · Ctrl+O", tools.len());
        }
    }
    if let Some(ms) = v["elapsed_ms"].as_u64() {
        let result = match v["status"].as_str() {
            Some("timeout") => "Timed out".into(),
            Some("cancelled") => "Cancelled".into(),
            _ => v["exit_code"]
                .as_i64()
                .map_or_else(|| "Process ended".into(), |code| format!("Exit {code}")),
        };
        return format!("{result} · {ms} ms");
    }
    if let Some(paths) = v["paths"].as_array() {
        let found = format!(
            "{} {} shown",
            paths.len(),
            if paths.len() == 1 { "path" } else { "paths" }
        );
        return match v["scanned"].as_u64() {
            Some(scanned) => {
                let unit = if scanned == 1 { "file" } else { "files" };
                format!("Scanned {scanned} {unit} · {found}")
            }
            None => found,
        };
    }
    if let Some(matches) = v["matches"].as_array() {
        return format!("{} matches", matches.len());
    }
    if let Some(lines) = v["lines"].as_array() {
        return format!(
            "{} · {} lines",
            v["path"].as_str().unwrap_or_default(),
            lines.len()
        );
    }
    if let Some(task_id) = v["task_id"].as_str()
        && v["status"] == "running"
    {
        let timeout = v["timeout_ms"].as_u64().map_or_else(String::new, |ms| {
            format!(" · timeout {}", format_elapsed(ms))
        });
        return format!("Background task {task_id} · running{timeout}");
    }
    "Result available · Ctrl+O".into()
}
fn center(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(2));
    let height = height.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}
fn modal(
    frame: &mut ratatui::Frame,
    area: Rect,
    title: &str,
    lines: Vec<Line<'static>>,
    theme: Theme,
) {
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_type(theme.border())
                .border_style(Style::default().fg(theme.purple)),
        ),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn startup_draws_a_growing_z() {
        let theme = Theme {
            ascii: true,
            ..Theme::load()
        };
        let mut terminal = Terminal::new(TestBackend::new(42, 18)).unwrap();
        for (elapsed, expected) in [(0, 2), (160, 12), (600, 38), (800, 0)] {
            terminal
                .draw(|frame| {
                    draw_startup(frame, frame.area(), Duration::from_millis(elapsed), theme)
                })
                .unwrap();
            let pixels = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .filter(|cell| cell.symbol() == "#")
                .count();
            assert_eq!(pixels, expected);
        }
    }

    #[test]
    fn editor_moves_over_emoji_and_thai_clusters() {
        let mut buf = SegmentedBuffer::default();
        buf.insert_text("ก้👩‍💻界");
        buf.move_left();
        assert_eq!(buf.cursor.off, "ก้👩‍💻".len());
        buf.move_left();
        assert_eq!(buf.cursor.off, "ก้".len());
        buf.delete_back();
        assert_eq!(buf.expand_for_model().unwrap(), "👩‍💻界");
        buf.undo();
        assert_eq!(buf.expand_for_model().unwrap(), "ก้👩‍💻界");
    }
    #[test]
    fn draws_after_resize_to_forty_columns() {
        let mut terminal = Terminal::new(TestBackend::new(90, 30)).unwrap();
        let mut state = State::default();
        let theme = Theme::load();
        state.message(Message::new("assistant", "ไทย 中文 👩‍💻\n".repeat(120)));
        state
            .buf
            .insert_text("a long mobile prompt that wraps without overflowing");
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        terminal.backend_mut().resize(40, 10);
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let frame = terminal.backend().buffer();
        assert_eq!(frame.area.width, 40);
        let text: String = frame.content.iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("a long mobile"));
    }

    #[test]
    fn renders_edit_paths_and_colored_hashlines_in_the_transcript() {
        let mut terminal = Terminal::new(TestBackend::new(58, 18)).unwrap();
        let mut state = State::default();
        let theme = Theme::load();
        state.message(Message::tool(
            "edit-call",
            &serde_json::json!({
                "checkpoint": "checkpoint-1",
                "files": [{"path": "src/lib.rs"}],
                "diff_format": "hashline",
                "diff": "File: src/lib.rs (Edited)\n- 12:9f21 | old line\n+ 12:4c83 | new line\n",
            }),
        ));
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let buffer = terminal.backend().buffer();
        let text: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("src/lib.rs  Edited"));
        assert!(!text.contains("File:"));
        assert!(!text.contains("checkpoint-1"));
        assert!(text.contains("- 12:9f21 | old line"));
        assert!(text.contains("+ 12:4c83 | new line"));
        assert!(
            buffer
                .content
                .iter()
                .any(|cell| cell.symbol() == "+" && cell.fg == theme.green)
        );
        assert!(
            buffer
                .content
                .iter()
                .any(|cell| cell.symbol() == "-" && cell.fg == theme.red)
        );
        state.details = true;
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let expanded: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(expanded.contains("/diff checkpoint-1"));
    }

    #[test]
    fn footer_fits_mobile_widths_and_keeps_shortcuts_separate() {
        let state = State {
            model: "deepseek-flash".into(),
            mode: 4,
            context_window: 1_000_000,
            context_used: 1_800,
            status: "Ready".into(),
            ..State::default()
        };
        let theme = Theme {
            ascii: false,
            ..Theme::load()
        };
        for width in [24, 40, 58, 80, 120] {
            let footer = footer_line(&state, width, theme);
            assert!(footer.width() <= width);
            let text = footer.to_string();
            assert!(text.starts_with(" YOLO"));
            assert!(!text.contains("Ready"));
            if width >= 58 {
                assert!(text.contains("deepseek-flash · 1.8k/1M"));
                assert!(text.contains("   Ctrl+O") || text.contains("   Ctrl+P"));
            }
        }
    }

    #[test]
    fn question_modal_renders_and_sends_an_answer_or_skip() {
        let (requests, _inbox) = std::sync::mpsc::channel();
        let (approvals, _approval) = std::sync::mpsc::channel();
        let mut terminal = Terminal::new(TestBackend::new(46, 17)).unwrap();
        let mut state = State::default();
        state.buf.insert_text("Keep this draft");
        let theme = Theme::load();
        let (reply, response) = std::sync::mpsc::channel();
        state.event(
            Event::Question {
                prompt: "Which platform?".into(),
                reply,
            },
            &requests,
        );
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(rendered.contains("Which platform?"));
        assert!(rendered.contains("Your answer"));
        state.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &requests,
            &approvals,
        );
        assert!(response.try_recv().is_err());
        state.handle_batch(
            vec![event::Event::Paste("Windows x64".into())],
            true,
            &requests,
            &approvals,
        );
        state.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &requests,
            &approvals,
        );
        assert_eq!(response.try_recv().unwrap().as_deref(), Some("Windows x64"));
        assert!(state.question.is_none());
        assert_eq!(state.buf.expand_for_model().unwrap(), "Keep this draft");

        let (reply, response) = std::sync::mpsc::channel();
        state.event(
            Event::Question {
                prompt: "Another detail?".into(),
                reply,
            },
            &requests,
        );
        state.key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &requests,
            &approvals,
        );
        assert_eq!(response.try_recv().unwrap(), None);
    }

    #[test]
    fn activity_uses_a_flat_line_and_replaces_progress_without_a_chat_message() {
        let mut terminal = Terminal::new(TestBackend::new(42, 16)).unwrap();
        let (requests, _) = std::sync::mpsc::channel();
        let mut state = State {
            busy: Some(Cancel::default()),
            busy_started: Some(Instant::now()),
            anim_tick: 6,
            ..State::default()
        };
        let theme = Theme::load();
        state.buf.insert_text("Keep this draft");
        assert!(state.event(Event::ModelPending, &requests));
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let indicator: String = terminal
            .backend()
            .buffer()
            .content
            .chunks(42)
            .nth(13)
            .unwrap()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(indicator.contains("Thinking"));
        assert!(!indicator.contains("Waiting for model"));
        assert!(!indicator.contains('─'));
        let old_arc = activity_line(&state, 42, theme).spans[0].clone();
        state.anim_tick += 2;
        assert_ne!(old_arc, activity_line(&state, 42, theme).spans[0]);
        assert!(state.event(
            Event::Progress("Thinking: Checking project files".into()),
            &requests
        ));
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let first = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(first.contains("Checking project files"));
        assert!(!first.contains("Thinking"));
        assert!(state.event(
            Event::Progress("thinking — Found the failing test".into()),
            &requests
        ));
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let second = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(second.contains("Found the failing test"));
        assert!(!second.contains("Thinking"));
        assert!(!second.contains("Checking project files"));
        assert!(state.messages.is_empty());
        assert!(state.event(Event::Delta("Reply".into()), &requests));
        assert_eq!(state.status, "Responding");
        assert!(state.event(Event::Done, &requests));
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered2: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!rendered2.contains("Thinking"));
        assert!(!rendered2.contains("Found the failing test"));
        assert!(rendered2.contains("Keep this draft"));
    }

    #[test]
    fn header_adds_a_top_edge_and_keeps_the_reply_badge_with_its_text() {
        let theme = Theme {
            ascii: false,
            ..Theme::load()
        };
        let mut state = State {
            project: "/projects/long-folder/zyra-workspace".into(),
            branch: "main".into(),
            ..State::default()
        };
        state.message(Message::new("assistant", "\n\nServer ready."));
        for (width, height) in [(96, 22), (42, 12)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
            let lines: Vec<String> = terminal
                .backend()
                .buffer()
                .content
                .chunks(usize::from(width))
                .map(|row| row.iter().map(|cell| cell.symbol()).collect())
                .collect();
            assert!(lines[0].chars().all(|ch| ch == '─'));
            assert!(lines[1].contains("Zyra"));
            assert!(lines[1].contains("zyra-workspace"));
            assert!(lines[1].contains("main"));
            assert!(lines.iter().any(|line| line.contains("◈ Server ready.")));
            if width >= 64 {
                assert!(lines[1].ends_with("main "));
            }
        }
    }

    #[test]
    fn quick_compaction_shows_in_the_composer_without_entering_chat() {
        let (requests, _) = std::sync::mpsc::channel();
        let mut state = State::default();
        let theme = Theme::load();
        state.event(Event::Compacting, &requests);
        state.event(
            Event::Compacted {
                before: 12_000,
                after: 4_000,
            },
            &requests,
        );
        let mut terminal = Terminal::new(TestBackend::new(46, 16)).unwrap();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let status: String = terminal
            .backend()
            .buffer()
            .content
            .chunks(46)
            .nth(13)
            .unwrap()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(status.contains("Compacting context"));
        state.compaction.as_mut().unwrap().started -= Duration::from_millis(400);
        assert_eq!(
            state.compaction.as_ref().unwrap().label(),
            Some("Compacted context · 12.0k → 4.0k")
        );
        assert!(state.messages.is_empty());
    }

    #[test]
    fn renders_collapsed_paste_pill_on_narrow_mobile_and_preview_modal() {
        let mut terminal = Terminal::new(TestBackend::new(36, 12)).unwrap();
        let mut state = State::default();
        let theme = Theme::load();
        state.buf.insert_text("Explain: ");
        let id = state
            .buf
            .insert_paste(
                "fn main() {\n    let x = 1;\n    let y = 2;\n    let z = 3;\n}\n".into(),
                &state.paste_cfg,
                None,
            )
            .unwrap();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains(&format!("#{id}")));
        state.paste_preview = Some(PastePreview {
            id,
            scroll: 0,
            editing: false,
            edit_text: String::new(),
            copied_notice: false,
        });
        terminal.backend_mut().resize(80, 20);
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let preview_text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(preview_text.contains("Preview"));
        assert!(preview_text.contains("fn main"));
    }

    #[test]
    fn large_paste_modal_opens_instead_of_truncating() {
        let mut state = State {
            context_window: 100,
            reserve_tokens: 50,
            ..State::default()
        };
        let huge = "abcde\n".repeat(100);
        state.ingest_paste(huge.clone());
        assert!(state.large_paste.is_some());
        assert_eq!(state.large_paste.as_ref().unwrap().raw, huge);
    }

    #[test]
    fn interrupted_paste_flushes_safely_on_resize_or_key() {
        let mut state = State::default();
        state.accumulator.push("1\n2\n");
        state.accumulator.push("3\n4\n5\n");
        state.flush_paste_accumulator();
        assert_eq!(state.buf.pastes().len(), 1);
        assert_eq!(state.buf.expand_for_model().unwrap(), "1\n2\n3\n4\n5\n");
    }

    #[test]
    fn non_bracketed_multiline_key_burst_collapses_without_submitting() {
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (app_tx, _app_rx) = std::sync::mpsc::channel();
        let mut state = State::default();
        let sample = "line 1\nline 2\nline 3\nline 4\nline 5\nline 6";
        let batch: Vec<event::Event> = sample
            .chars()
            .map(|c| {
                let code = if c == '\n' {
                    KeyCode::Enter
                } else {
                    KeyCode::Char(c)
                };
                event::Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
            })
            .collect();
        assert!(state.handle_batch(batch, false, &req_tx, &app_tx));
        // Must NOT have submitted any request!
        assert!(req_rx.try_recv().is_err());
        assert!(state.accumulator.pending());
        state.flush_paste_accumulator();
        assert_eq!(state.buf.pastes().len(), 1);
        assert_eq!(state.buf.pastes()[0].line_count, 6);
        assert_eq!(state.buf.expand_for_model().unwrap(), sample);
    }

    #[test]
    fn normal_enter_with_windows_release_event_submits_normally() {
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (app_tx, _app_rx) = std::sync::mpsc::channel();
        let mut state = State::default();
        state.buf.insert_text("hello");
        let press =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Press);
        let release =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Release);
        assert!(state.handle_batch(
            vec![event::Event::Key(press), event::Event::Key(release)],
            false,
            &req_tx,
            &app_tx
        ));
        assert!(matches!(req_rx.try_recv().unwrap(), Request::Prompt(p, _) if p == "hello"));
        assert!(state.buf.pastes().is_empty());
    }

    #[test]
    fn highlights_code_blocks_and_links_tool_outputs() {
        let theme = Theme::load();
        let lines = highlight_lines("```rust\nfn main() {}\n```", 40, theme);
        assert_eq!(lines.len(), 3);
        let label = tool_label(Some(&serde_json::json!({
            "exit_code": 0,
            "elapsed_ms": 12,
            "raw_output_id": "abc123"
        })));
        assert_eq!(label, "Exit 0 · 12 ms");
        let cp = tool_label(Some(&serde_json::json!({"checkpoint": "deadbeef1234"})));
        assert!(cp.contains("/diff deadbeef1234"));
    }

    #[test]
    fn compact_tool_cards_show_the_right_action_when_ids_repeat() {
        let mut state = State::default();
        for (name, args, result) in [
            (
                "explore",
                serde_json::json!({"query":"server","glob":"src/**"}),
                serde_json::json!({"paths":["src/server.js"],"scanned":27}),
            ),
            (
                "execute",
                serde_json::json!({"program":"cargo","args":["test","--locked"]}),
                serde_json::json!({"exit_code":0,"elapsed_ms":15,"raw_output_id":"example-output"}),
            ),
        ] {
            state.message(Message::new("user", "Check the project"));
            let mut assistant = Message::new("assistant", "");
            assistant.calls.push(Call {
                id: "same-id".into(),
                name: name.into(),
                arguments: args.to_string(),
            });
            state.message(assistant);
            state.message(Message::tool("same-id", &result));
        }
        let mut terminal = Terminal::new(TestBackend::new(54, 24)).unwrap();
        let theme = Theme::load();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(rendered.contains("explore · server in src/**"));
        assert!(rendered.contains("Scanned 27 files · 1 path shown"));
        assert!(rendered.contains("execute · cargo test --locked"));
        assert!(rendered.contains("Exit 0 · 15 ms"));
        assert!(!rendered.contains("example-output"));
        state.details = true;
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let expanded: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(expanded.contains("/output example-output"));
    }

    #[test]
    fn model_and_thinking_picker_renders_and_cycles() {
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (app_tx, _app_rx) = std::sync::mpsc::channel();
        let mut state = State::default();
        state.event(
            Event::Models {
                models: vec![
                    ModelInfo {
                        alias: "demo-flash".into(),
                        provider: "mock".into(),
                        id: "demo/flash-model".into(),
                        context_window: 65536,
                        reasoning: None,
                        active: true,
                    },
                    ModelInfo {
                        alias: "fast".into(),
                        provider: "mock".into(),
                        id: "fast-id".into(),
                        context_window: 32768,
                        reasoning: Some("low".into()),
                        active: false,
                    },
                ],
                thinking: "default".into(),
            },
            &req_tx,
        );
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let theme = Theme::load();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Select model & thinking"));
        assert!(rendered.contains("demo-flash"));
        // Cycle thinking right twice (default -> off -> low) and move down to second model
        state.key(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        state.key(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        state.key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        state.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        assert!(state.picker.is_none());
        assert_eq!(state.model, "fast");
        assert_eq!(state.thinking, "low");
        assert!(matches!(req_rx.try_recv().unwrap(), Request::Slash(s) if s == "/model fast"));
        assert!(matches!(req_rx.try_recv().unwrap(), Request::Slash(s) if s == "/thinking low"));
    }

    #[test]
    fn ctrl_c_clears_chatbox_and_esc_interrupts_busy_turn() {
        let (req_tx, _req_rx) = std::sync::mpsc::channel();
        let (app_tx, _app_rx) = std::sync::mpsc::channel();
        let mut state = State::default();
        state.buf.insert_text("draft message");
        let keep_running = state.key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &req_tx,
            &app_tx,
        );
        assert!(keep_running);
        assert!(state.buf.is_empty());
        assert!(state.buf.undo());
        assert_eq!(state.buf.expand_for_model().unwrap(), "draft message");

        // Esc cancels active work and clears queue
        let cancel = Cancel::default();
        state.busy = Some(cancel.clone());
        state.queue.push_back("follow-up".into());
        assert!(state.key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &req_tx,
            &app_tx
        ));
        assert!(cancel.active());
        assert!(state.queue.is_empty());
        assert_eq!(state.status, "Interrupted");

        // Double Ctrl+C on empty prompt exits
        state.buf.clear();
        state.last_interrupt = None;
        assert!(state.key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &req_tx,
            &app_tx
        ));
        assert!(!state.key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &req_tx,
            &app_tx
        ));
    }

    #[test]
    fn context_meter_and_scrollbar_render_and_scroll() {
        let mut terminal = Terminal::new(TestBackend::new(80, 14)).unwrap();
        let mut state = State {
            context_used: 12_000,
            context_window: 64_000,
            model: "demo".into(),
            ..State::default()
        };
        for i in 0..25 {
            state.message(Message::new("assistant", format!("Line {i}")));
        }
        let theme = Theme::load();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("12.0k/64.0k"));
        assert!(rendered.contains("┃") || rendered.contains("#"));
        assert!(state.max_scroll.get() > 0);
        let (req_tx, _req_rx) = std::sync::mpsc::channel();
        let (app_tx, _app_rx) = std::sync::mpsc::channel();
        state.handle_batch(
            vec![event::Event::Mouse(crossterm::event::MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 10,
                row: 5,
                modifiers: KeyModifiers::NONE,
            })],
            false,
            &req_tx,
            &app_tx,
        );
        assert_eq!(state.scroll, 3);
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let scrolled: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(scrolled.contains("↑3") || scrolled.contains("Up 3"));
    }

    #[test]
    fn first_setup_modal_pastes_fetches_selects_and_saves() {
        let mut terminal = Terminal::new(TestBackend::new(80, 28)).unwrap();
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (app_tx, _app_rx) = std::sync::mpsc::channel();
        let mut state = State::default();
        let form = ConfigForm {
            provider_name: "default".into(),
            provider_type: "openai-compatible".into(),
            base_url: "https://api.openai.com/v1".into(),
            api_key_env: "OPENAI_API_KEY".into(),
            api_key: String::new(),
            has_key: false,
            model_alias: "default".into(),
            model_id: String::new(),
            context_window: "32768".into(),
            max_output_tokens: "4096".into(),
        };
        assert!(state.event(Event::SetupModal(form), &req_tx));
        // Clear default URL and paste local mock URL
        if let Some(PickerModal::Setup(setup)) = &mut state.picker {
            setup.form.base_url.clear();
        }
        state.handle_batch(
            vec![event::Event::Paste("http://127.0.0.1:9999/v1\n".into())],
            true,
            &req_tx,
            &app_tx,
        );
        // Move to API Key field and paste dummy key
        state.key(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        state.handle_batch(
            vec![event::Event::Paste("fixture-dummy-key".into())],
            true,
            &req_tx,
            &app_tx,
        );
        // Render and verify key is masked (not leaked on screen)
        let theme = Theme::load();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("First-time setup"));
        assert!(rendered.contains("http://127.0.0.1:9999/v1"));
        assert!(!rendered.contains("fixture-dummy-key"));
        // Trigger fetch with Ctrl+F
        state.key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &req_tx,
            &app_tx,
        );
        assert!(matches!(
            req_rx.try_recv().unwrap(),
            Request::FetchSetupModels { .. }
        ));
        // Simulate fetched models arriving
        state.event(
            Event::SetupModels(Ok(vec![
                "alpha-coder".into(),
                "beta-fast".into(),
                "gamma-reasoner".into(),
            ])),
            &req_tx,
        );
        // Focus should jump to Model field; select second model and confirm
        state.key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        state.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        // Now focused on Save & Start; verify list renders on narrow terminal too
        let mut narrow = Terminal::new(TestBackend::new(44, 20)).unwrap();
        narrow.draw(|frame| draw(frame, &state, theme)).unwrap();
        // Save with Enter
        state.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        let saved = match req_rx.try_recv().unwrap() {
            Request::SaveSetup(form) => form,
            _ => panic!("expected Request::SaveSetup"),
        };
        assert_eq!(saved.base_url, "http://127.0.0.1:9999/v1");
        assert_eq!(saved.api_key, "fixture-dummy-key");
        assert_eq!(saved.model_id, "beta-fast");
        // Worker confirms save -> modal closes
        state.event(Event::SetupResult(Ok("beta-fast".into())), &req_tx);
        assert!(state.picker.is_none());
        assert!(state.status.contains("beta-fast"));
    }

    #[test]
    fn at_file_picker_drills_into_dir_and_attaches_files() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (app_tx, _app_rx) = std::sync::mpsc::channel();
        let mut state = State::default();

        // Type "check @"
        for ch in "check @".chars() {
            state.key(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &req_tx,
                &app_tx,
            );
        }
        assert!(matches!(req_rx.try_recv().unwrap(), Request::ListDir(q) if q.is_empty()));
        state.event(
            Event::FileList {
                query: String::new(),
                entries: vec![
                    FileEntry {
                        path: "src".into(),
                        is_dir: true,
                        is_image: false,
                        size: 0,
                    },
                    FileEntry {
                        path: "shot.png".into(),
                        is_dir: false,
                        is_image: true,
                        size: 1234,
                    },
                ],
            },
            &req_tx,
        );
        let theme = Theme::load();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Attach file"));
        assert!(rendered.contains("src/"));
        assert!(rendered.contains("shot.png"));

        // Enter on directory drills into src/
        state.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        assert!(matches!(req_rx.try_recv().unwrap(), Request::ListDir(q) if q == "src/"));
        state.event(
            Event::FileList {
                query: "src/".into(),
                entries: vec![FileEntry {
                    path: "src/lib.rs".into(),
                    is_dir: false,
                    is_image: false,
                    size: 512,
                }],
            },
            &req_tx,
        );
        // Enter on file attaches FileRef pill and closes picker
        state.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        assert!(state.file_picker.is_none());
        assert_eq!(state.buf.attachments(), vec![("src/lib.rs".into(), false)]);

        // Submitting sends PromptWithPaste carrying the attachment
        state.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &req_tx,
            &app_tx,
        );
        match req_rx.try_recv().unwrap() {
            Request::PromptWithPaste { attachments, .. } => {
                assert_eq!(attachments.len(), 1);
                assert_eq!(attachments[0].path, "src/lib.rs");
                assert!(!attachments[0].is_image);
            }
            _ => panic!("expected Request::PromptWithPaste with attachment"),
        }
    }

    #[test]
    fn goal_and_todo_box_renders_progress_and_statuses() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let (req_tx, _req_rx) = std::sync::mpsc::channel();
        let mut state = State::default();
        assert!(state.event(Event::Goal("Ship Todo Box".into()), &req_tx));
        assert!(state.event(
            Event::Tasks(vec![
                serde_json::json!({"title": "Add store column", "status": "done", "done": true}),
                serde_json::json!({"title": "Wire todo tool", "status": "in_progress", "done": false}),
                serde_json::json!({"title": "Run tests", "status": "pending", "done": false}),
            ]),
            &req_tx,
        ));
        let theme = Theme::load();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Ship Todo Box"));
        assert!(rendered.contains("1/3"));
        assert!(rendered.contains("Add store column"));
        assert!(rendered.contains("Wire todo tool"));
        assert!(rendered.contains("Run tests"));
        // Minimal borderless redesign removes noisy title/brackets/percent chrome.
        assert!(!rendered.contains("Agent Goal & Todo"));
        assert!(!rendered.contains("(33%)"));
        assert!(!rendered.contains("/todo box"));
        assert!(!rendered.contains("[✓]"));

        // Narrow terminal stays compact without panicking
        let mut narrow = Terminal::new(TestBackend::new(40, 16)).unwrap();
        narrow.draw(|frame| draw(frame, &state, theme)).unwrap();
        let narrow_out: String = narrow
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(narrow_out.contains("Wire todo tool"));
        assert!(narrow_out.contains("1/3"));

        // Side pane also renders Goal and Todo progress
        state.task_pane = true;
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let pane_out: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(pane_out.contains("Todo 1/3"));
        assert!(pane_out.contains("Ship Todo Box"));
    }

    #[test]
    fn activity_shows_live_reasoning_preview_and_clears_on_delta() {
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        let (requests, _) = std::sync::mpsc::channel();
        let mut state = State {
            busy: Some(Cancel::default()),
            busy_started: Some(Instant::now()),
            anim_tick: 2,
            ..State::default()
        };
        let theme = Theme::load();
        assert!(state.event(Event::ModelPending, &requests));
        assert!(state.event(
            Event::Reasoning("Checking llama.toml settings".into()),
            &requests
        ));
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Thinking"));
        assert!(rendered.contains("Checking llama.toml settings"));
        assert!(state.messages.is_empty());

        // Replaces with newer thought
        assert!(state.event(Event::Reasoning("Updating todo status".into()), &requests));
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Updating todo status"));
        assert!(!rendered.contains("Checking llama.toml settings"));

        // Real answer delta clears live reasoning preview
        assert!(state.event(Event::Delta("Here is the fix.".into()), &requests));
        assert!(state.thinking_preview.is_none());
        assert_eq!(state.status, "Responding");
    }

    #[test]
    fn goal_command_dispatches_autonomous_goal_request() {
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let mut state = State::default();
        assert!(state.todo_box);
        state.submit("/goal box".into(), &req_tx);
        assert!(!state.todo_box);
        state.submit("/goal clear".into(), &req_tx);
        assert!(matches!(req_rx.try_recv().unwrap(), Request::Slash(s) if s == "/goal clear"));
        state.submit("/goal Ship auth flow".into(), &req_tx);
        assert!(state.busy.is_some());
        assert!(matches!(
            req_rx.try_recv().unwrap(),
            Request::Goal(g, _) if g == "Ship auth flow"
        ));
    }

    #[test]
    fn running_background_job_shows_live_elapsed_minutes() {
        assert_eq!(format_elapsed(14_000), "14s");
        assert_eq!(format_elapsed(754_000), "12m 34s");
        assert_eq!(format_elapsed(3_900_000), "1h 05m");

        let mut terminal = Terminal::new(TestBackend::new(90, 20)).unwrap();
        let (req_tx, _req_rx) = std::sync::mpsc::channel();
        let mut state = State::default();
        assert!(state.event(
            Event::RunningJobs(vec![RunningJob {
                id: "job-1".into(),
                label: "cargo build --profile release".into(),
                elapsed_ms: 754_000,
                timeout_ms: 3_600_000,
            }]),
            &req_tx,
        ));
        let theme = Theme::load();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("job-1"));
        assert!(rendered.contains("12m 34s"));
        assert!(rendered.contains("1h 00m"));

        let val = serde_json::json!({
            "task_id": "job-1",
            "status": "running",
            "timeout_ms": 3_600_000
        });
        let summary = tool_label(Some(&val));
        assert_eq!(summary, "Background task job-1 · running · timeout 1h 00m");
    }

    #[test]
    fn side_tab_toggles_by_click_and_shows_folder_model_tokens_diff() {
        let mut terminal = Terminal::new(TestBackend::new(100, 32)).unwrap();
        let (req_tx, _req_rx) = std::sync::mpsc::channel();
        let (app_tx, _app_rx) = std::sync::mpsc::channel();
        let mut state = State {
            project: "~/demo-repo".into(),
            branch: "main".into(),
            model: "gpt-4.1".into(),
            tokens_in: 12_400,
            tokens_out: 3_100,
            context_used: 15_500,
            context_window: 100_000,
            ..State::default()
        };
        let mut call_msg = Message::new("assistant", "");
        call_msg.calls.push(Call {
            id: "c1".into(),
            name: "edit".into(),
            arguments: "{}".into(),
        });
        state.message(call_msg);
        state.message(Message::tool(
            "c1",
            &serde_json::json!({
                "checkpoint": "cp-abc",
                "files": [{"path": "src/main.rs"}],
                "diff_format": "hashline",
                "diff": "File: src/main.rs (Edited)\n- 1:abcd | let x = 1;\n+ 1:ef01 | let x = 2;"
            }),
        ));

        let theme = Theme::load();
        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let toggle = state.tab_toggle_rect.get().expect("toggle button rect");
        assert!(!state.task_pane);

        // Clicking the header toggle opens the side tab
        state.handle_batch(
            vec![event::Event::Mouse(crossterm::event::MouseEvent {
                kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column: toggle.x,
                row: toggle.y,
                modifiers: KeyModifiers::NONE,
            })],
            false,
            &req_tx,
            &app_tx,
        );
        assert!(state.task_pane);

        terminal.draw(|frame| draw(frame, &state, theme)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Folder"));
        assert!(rendered.contains("~/demo-repo"));
        assert!(rendered.contains("Model"));
        assert!(rendered.contains("gpt-4.1"));
        assert!(rendered.contains("Tokens"));
        assert!(rendered.contains("12.4k"));
        assert!(rendered.contains("Diff (1 files)"));
        assert!(rendered.contains("src/main.rs"));

        // Clicking toggle again closes it
        state.handle_batch(
            vec![event::Event::Mouse(crossterm::event::MouseEvent {
                kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column: toggle.x,
                row: toggle.y,
                modifiers: KeyModifiers::NONE,
            })],
            false,
            &req_tx,
            &app_tx,
        );
        assert!(!state.task_pane);
    }
}
