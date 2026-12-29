use anyhow::{Context, Result, bail};
use clap::Parser;
use std::{
    io::{IsTerminal, Write},
    path::PathBuf,
    sync::mpsc,
};
use zyra::{
    agent::{self, Event, Launch, Request},
    config::Paths,
    store::Store,
    wire::Cancel,
    workspace::Workspace,
};

#[derive(clap::Subcommand)]
enum Subcommand {
    /// Resume a previous session by ID
    Resume {
        #[arg(long = "session-id", value_name = "ID", default_value = "last")]
        session_id: String,
    },
}

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Subcommand>,
    #[arg(long, value_name = "DIR", default_value = ".")]
    workspace: PathBuf,
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    #[arg(long, value_name = "PROFILE")]
    model: Option<String>,
    #[arg(short='c',long="continue",conflicts_with_all=["resume","new"])]
    latest: bool,
    #[arg(long,num_args=0..=1,default_missing_value="last",value_name="ID",conflicts_with="new")]
    resume: Option<String>,
    #[arg(long)]
    history: bool,
    #[arg(long)]
    new: bool,
    #[arg(long, value_name = "TITLE")]
    session: Option<String>,
    #[arg(
        short = 'p',
        long,
        value_name = "TEXT",
        conflicts_with = "continue_turn"
    )]
    prompt: Option<String>,
    #[arg(long, requires = "resume")]
    continue_turn: bool,
    #[arg(long, help = "Approve requested actions in headless mode")]
    approve: bool,
    #[arg(
        long,
        help = "Start in YOLO mode (auto-approve edits and commands without prompts)"
    )]
    yolo: bool,
    #[arg(
        long,
        help = "Run as a newline-delimited JSON-RPC 2.0 ACP server on stdio"
    )]
    acp: bool,
    #[arg(long, help = "Show configuration and local data locations")]
    doctor: bool,
}

fn main() -> std::process::ExitCode {
    match real_main() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("zyra: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let paths = Paths::discover()?;
    let config = cli.config.unwrap_or(paths.config);
    if cli.doctor {
        println!(
            "Zyra {} ({}/{})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        println!("Configuration  {}", config.display());
        println!("Data           {}", paths.data.display());
        println!("Cache          {}", paths.cache.display());
        println!(
            "Interactive    {}",
            std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
        );
        if config.exists() {
            zyra::config::Config::load(&config)?;
        }
        return Ok(());
    }
    if cli.history {
        let workspace = Workspace::open(&cli.workspace, vec![])?;
        let store = Store::open(&paths.data)?;
        for session in store.sessions(Some(workspace.root()), "")? {
            println!(
                "{}  {}  {}",
                session.id,
                plain(&session.model),
                plain(&session.title)
            );
        }
        return Ok(());
    }
    if cli.acp {
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        let root = cli.workspace.clone();
        let data = paths.data.clone();
        let cfg = config.clone();
        let approve = cli.approve;
        let model = cli.model.clone();
        return zyra::acp::serve(stdin.lock(), stdout.lock(), |prompt| {
            let (request_tx, request_rx) = mpsc::channel();
            let (events_tx, events_rx) = mpsc::channel();
            let (approval_tx, approval_rx) = mpsc::channel();
            let launch = Launch {
                root: root.clone(),
                directory: data.clone(),
                config: cfg.clone(),
                session: None,
                title: None,
                model: model.clone(),
                yolo: cli.yolo,
                interactive: false,
            };
            let worker = std::thread::Builder::new()
                .name("zyra-acp-worker".into())
                .spawn(move || agent::run(launch, request_rx, events_tx, approval_rx))
                .context("start ACP worker")?;
            let mut output = String::new();
            let mut err_msg = None;
            while let Ok(event) = events_rx.recv() {
                match event {
                    Event::Ready { .. } => {
                        request_tx.send(Request::Prompt(prompt.to_owned(), Cancel::default()))?;
                    }
                    Event::Message(message)
                        if message.role == "assistant" && !message.content.is_empty() =>
                    {
                        if !output.is_empty() {
                            output.push('\n');
                        }
                        output.push_str(&plain(&message.content));
                    }
                    Event::Approval(_) => {
                        let _ = approval_tx.send(approve);
                    }
                    Event::Error(reason) => err_msg = Some(reason),
                    Event::Done | Event::Exit => break,
                    _ => {}
                }
            }
            drop(request_tx);
            drop(approval_tx);
            let _ = worker.join();
            if let Some(reason) = err_msg {
                bail!("{reason}");
            }
            Ok(output)
        });
    }
    let interactive = cli.prompt.is_none() && !cli.continue_turn;
    if interactive && (!std::io::stdin().is_terminal() || !std::io::stdout().is_terminal()) {
        bail!("interactive mode needs a terminal. Use --prompt for headless operation");
    }
    let (request_tx, request_rx) = mpsc::channel();
    let (events_tx, events_rx) = mpsc::channel();
    let (approval_tx, approval_rx) = mpsc::channel();
    let resume_target = match cli.command {
        Some(Subcommand::Resume { session_id }) => Some(session_id),
        None => cli.resume.or_else(|| cli.latest.then(|| "last".into())),
    };
    let launch = Launch {
        root: cli.workspace,
        directory: paths.data,
        config,
        session: resume_target,
        title: cli.session,
        model: cli.model,
        yolo: cli.yolo,
        interactive,
    };
    let worker = std::thread::Builder::new()
        .name("zyra-worker".into())
        .spawn(move || agent::run(launch, request_rx, events_tx, approval_rx))
        .context("start background worker")?;
    if interactive {
        let result = zyra::tui::run(request_tx, events_rx, approval_tx);
        let joined = worker
            .join()
            .map_err(|_| anyhow::anyhow!("background worker stopped unexpectedly"));
        let summary = result?;
        joined?;
        if !summary.session_id.is_empty() {
            println!("zyra");
            println!(
                "tokens in: {} · out: {}",
                zyra::paste::format_count(summary.input_tokens.max(0) as usize),
                zyra::paste::format_count(summary.output_tokens.max(0) as usize),
            );
            println!("zyra resume --session-id {}", summary.session_id);
        }
        return Ok(());
    }
    let mut error = None;
    while let Ok(event) = events_rx.recv() {
        match event {
            Event::Ready { session, .. } => {
                eprintln!("Session {}", session.id);
                if let Some(prompt) = &cli.prompt {
                    request_tx.send(Request::Prompt(prompt.clone(), Cancel::default()))?;
                } else {
                    request_tx.send(Request::Continue(Cancel::default()))?;
                }
            }
            Event::Message(message)
                if message.role == "assistant" && !message.content.is_empty() =>
            {
                println!("{}", plain(&message.content));
                std::io::stdout().flush()?;
            }
            Event::Message(message) if message.role == "tool" => {
                eprintln!("{}", plain(&message.content))
            }
            Event::Approval(preview) => {
                eprintln!(
                    "Approval {} · {}",
                    if cli.approve { "granted" } else { "denied" },
                    plain(&preview)
                );
                approval_tx.send(cli.approve)?;
            }
            Event::Status(status) => eprintln!("{}", plain(&status)),
            Event::Error(reason) => error = Some(reason),
            Event::Done | Event::Exit => break,
            _ => {}
        }
    }
    drop(request_tx);
    drop(approval_tx);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("background worker stopped unexpectedly"))?;
    if let Some(error) = error {
        bail!("{}", plain(&error));
    }
    Ok(())
}

fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}
