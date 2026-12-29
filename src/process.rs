use crate::{
    config::ProcessPolicy,
    wire::Cancel,
    workspace::{field, number, preview},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    env,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const CAPTURE_BYTES: usize = 2 * 1024 * 1024;

pub struct Capture {
    pub stdout: String,
    pub stderr: String,
    pub exit: Option<i32>,
    pub elapsed_ms: u128,
    pub cause: &'static str,
    pub bytes: usize,
    pub truncated: bool,
}

pub fn executable(program: &str) -> Result<PathBuf> {
    ensure!(
        !program.is_empty()
            && program
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b)),
        "program must be a simple executable name"
    );
    #[cfg(windows)]
    let name = if program.to_ascii_lowercase().ends_with(".exe") {
        program.to_owned()
    } else {
        format!("{program}.exe")
    };
    #[cfg(not(windows))]
    let name = program.to_owned();
    let path = env::var_os("PATH").context("PATH unavailable")?;
    env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(&name))
        .find(|p| p.is_file())
        .with_context(|| {
            #[cfg(windows)]
            if let Some(hint) = native_tool_redirect(program) {
                return format!("executable {program} is not on PATH (on Windows, {hint})");
            }
            format!("executable {program} is not on PATH")
        })
}

fn drain(mut pipe: impl Read) -> (Vec<u8>, usize, bool) {
    let mut buffer = [0; 16 * 1024];
    let mut head = Vec::new();
    let mut tail = VecDeque::<u8>::new();
    let mut bytes = 0usize;
    let mut failed = false;
    loop {
        let n = match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                failed = true;
                break;
            }
        };
        bytes = bytes.saturating_add(n);
        let prefix = n.min((CAPTURE_BYTES / 2).saturating_sub(head.len()));
        head.extend_from_slice(&buffer[..prefix]);
        let excess = (tail.len() + n - prefix).saturating_sub(CAPTURE_BYTES / 2);
        tail.drain(..excess);
        tail.extend(&buffer[prefix..n]);
    }
    if bytes > CAPTURE_BYTES {
        head.extend_from_slice(b"\n[Zyra capture limit: middle output omitted]\n");
    }
    head.extend(tail);
    (head, bytes, failed)
}

pub fn run_pipeline(
    stages: &[Value],
    cwd: &Path,
    timeout_ms: Option<u64>,
    cancel: &Cancel,
) -> Result<Capture> {
    cancel.check()?;
    ensure!(
        !stages.is_empty() && stages.len() <= 8,
        "pipeline expects 1–8 stages"
    );
    let mut children: Vec<std::process::Child> = Vec::with_capacity(stages.len());
    let mut err_receivers = Vec::with_capacity(stages.len());
    #[cfg(windows)]
    let job = Job::new()?;
    let start = Instant::now();
    let mut prev_stdout: Option<std::process::ChildStdout> = None;
    let total_timeout = Duration::from_millis(timeout_ms.unwrap_or(120_000).clamp(1, 3_600_000));
    for spec in stages {
        let program = field(spec, "program")?;
        let exe = executable(program)?;
        let args = match spec.get("args") {
            Some(value) => value
                .as_array()
                .context("args must be an array")?
                .iter()
                .map(|arg| {
                    arg.as_str()
                        .filter(|s| s.len() <= 16_384)
                        .context("invalid process argument")
                })
                .collect::<Result<Vec<_>>>()?,
            None => vec![],
        };
        ensure!(args.len() <= 256, "too many process arguments");
        let mut command = Command::new(exe);
        command
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(match prev_stdout.take() {
                Some(pipe) => Stdio::from(pipe),
                None => Stdio::null(),
            });
        for name in [
            "PATH",
            "SYSTEMROOT",
            "WINDIR",
            "TEMP",
            "TMP",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            "CARGO_HOME",
            "RUSTUP_HOME",
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "PATHEXT",
        ] {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = match command.spawn().context("spawn pipeline stage") {
            Ok(child) => child,
            Err(err) => {
                for mut prev in children {
                    #[cfg(unix)]
                    kill_group(prev.id());
                    let _ = prev.kill();
                    let _ = prev.wait();
                }
                #[cfg(windows)]
                job.kill();
                return Err(err);
            }
        };
        #[cfg(windows)]
        if let Err(err) = job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            for mut prev in children {
                let _ = prev.kill();
                let _ = prev.wait();
            }
            job.kill();
            return Err(err);
        }
        let stderr = child.stderr.take().context("stderr pipe unavailable")?;
        let (err_send, err_receive) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let _ = err_send.send(drain(stderr));
        });
        err_receivers.push(err_receive);
        prev_stdout = child.stdout.take();
        children.push(child);
    }
    let last_stdout = prev_stdout.context("stdout pipe unavailable")?;
    let (out_send, out_receive) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = out_send.send(drain(last_stdout));
    });
    let mut statuses = vec![None; children.len()];
    let cause = loop {
        let mut all_done = true;
        for (idx, child) in children.iter_mut().enumerate() {
            if statuses[idx].is_none() {
                if let Some(status) = child.try_wait()? {
                    statuses[idx] = Some(status);
                } else {
                    all_done = false;
                }
            }
        }
        if all_done {
            break "exited";
        }
        if cancel.active() || start.elapsed() >= total_timeout {
            #[cfg(unix)]
            for child in &children {
                kill_group(child.id());
            }
            #[cfg(windows)]
            job.kill();
            for (idx, child) in children.iter_mut().enumerate() {
                if statuses[idx].is_none() {
                    let _ = child.kill();
                    statuses[idx] = child.wait().ok();
                }
            }
            break if cancel.active() {
                "cancelled"
            } else {
                "timeout"
            };
        }
        thread::sleep(Duration::from_millis(15));
    };
    #[cfg(unix)]
    for child in &children {
        kill_group(child.id());
    }
    #[cfg(windows)]
    job.kill();
    let (stdout, out_bytes, out_failed) = out_receive
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or((Vec::new(), 0, true));
    let mut combined_stderr = Vec::new();
    let mut total_bytes = out_bytes;
    let mut truncated = out_failed || out_bytes > CAPTURE_BYTES;
    for receiver in err_receivers {
        let (err, bytes, failed) =
            receiver
                .recv_timeout(Duration::from_secs(1))
                .unwrap_or((Vec::new(), 0, true));
        total_bytes = total_bytes.saturating_add(bytes);
        truncated = truncated || failed || bytes > CAPTURE_BYTES;
        if !err.is_empty() {
            if !combined_stderr.is_empty() {
                combined_stderr.push(b'\n');
            }
            combined_stderr.extend_from_slice(&err);
        }
    }
    let exit = statuses
        .last()
        .and_then(|s| s.as_ref().and_then(|s| s.code()));
    Ok(Capture {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&combined_stderr).into_owned(),
        exit,
        elapsed_ms: start.elapsed().as_millis(),
        cause,
        bytes: total_bytes,
        truncated,
    })
}

pub fn run_with_policy(
    spec: &Value,
    cwd: &Path,
    policy: &ProcessPolicy,
    cancel: &Cancel,
) -> Result<Capture> {
    cancel.check()?;
    let program = field(spec, "program")?;
    let exe = executable(program)?;
    let args = match spec.get("args") {
        Some(value) => value
            .as_array()
            .context("args must be an array")?
            .iter()
            .map(|arg| {
                arg.as_str()
                    .filter(|s| s.len() <= 16_384)
                    .context("invalid process argument")
            })
            .collect::<Result<Vec<_>>>()?,
        None => vec![],
    };
    ensure!(args.len() <= 256, "too many process arguments");
    let timeout = Duration::from_millis(number(spec, "timeout_ms", 120_000, 3_600_000) as u64)
        .max(Duration::from_millis(1));
    let input = spec["stdin"].as_str().unwrap_or_default();
    ensure!(input.len() <= 64 * 1024, "stdin exceeds local size limit");
    let mut command = Command::new(exe);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        });
    for name in [
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PATHEXT",
    ] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let max_mem = policy
            .max_memory_mb
            .map(|mb| mb.saturating_mul(1024 * 1024));
        let max_cpu = policy.max_cpu_seconds;
        command.process_group(0);
        if max_mem.is_some() || max_cpu.is_some() {
            unsafe {
                command.pre_exec(move || {
                    if let Some(bytes) = max_mem {
                        let lim = libc::rlimit {
                            rlim_cur: bytes as libc::rlim_t,
                            rlim_max: bytes as libc::rlim_t,
                        };
                        libc::setrlimit(libc::RLIMIT_AS, &lim);
                    }
                    if let Some(secs) = max_cpu {
                        let lim = libc::rlimit {
                            rlim_cur: secs as libc::rlim_t,
                            rlim_max: secs as libc::rlim_t,
                        };
                        libc::setrlimit(libc::RLIMIT_CPU, &lim);
                    }
                    Ok(())
                });
            }
        }
    }
    #[cfg(windows)]
    let job = Job::with_policy(policy)?;
    let start = Instant::now();
    let mut child = command.spawn().context("spawn command")?;
    #[cfg(windows)]
    if let Err(err) = job.assign(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }
    let stdout = child.stdout.take().context("stdout pipe unavailable")?;
    let stderr = child.stderr.take().context("stderr pipe unavailable")?;
    let (out_send, out_receive) = std::sync::mpsc::channel();
    let (err_send, err_receive) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = out_send.send(drain(stdout));
    });
    thread::spawn(move || {
        let _ = err_send.send(drain(stderr));
    });
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.as_bytes().to_vec();
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let (status, cause) = loop {
        if let Some(status) = child.try_wait()? {
            break (status, "exited");
        }
        if cancel.active() || start.elapsed() >= timeout {
            #[cfg(unix)]
            kill_group(child.id());
            #[cfg(windows)]
            job.kill();
            let _ = child.kill();
            break (
                child.wait()?,
                if cancel.active() {
                    "cancelled"
                } else {
                    "timeout"
                },
            );
        }
        thread::sleep(Duration::from_millis(15));
    };
    #[cfg(unix)]
    kill_group(child.id());
    #[cfg(windows)]
    job.kill();
    let (stdout, out_bytes, out_failed) = out_receive
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or((Vec::new(), 0, true));
    let (stderr, err_bytes, err_failed) = err_receive
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or((Vec::new(), 0, true));
    let lost = out_failed || err_failed;
    Ok(Capture {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        exit: status.code(),
        elapsed_ms: start.elapsed().as_millis(),
        cause,
        bytes: out_bytes.saturating_add(err_bytes),
        truncated: lost || out_bytes > CAPTURE_BYTES || err_bytes > CAPTURE_BYTES,
    })
}

#[derive(Clone, Debug)]
pub struct JobDone {
    pub id: String,
    pub label: String,
    pub timeout_ms: u64,
    pub exit_code: Option<i32>,
    pub status: String,
    pub elapsed_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub error: Option<String>,
}

pub struct BackgroundJob {
    pub id: String,
    pub label: String,
    pub timeout_ms: u64,
    cancel: Cancel,
    result: std::sync::Arc<std::sync::Mutex<Option<Result<Capture>>>>,
    started: Instant,
}

#[derive(Default)]
pub struct BackgroundJobs {
    jobs: Vec<BackgroundJob>,
    counter: usize,
}

impl Drop for BackgroundJobs {
    fn drop(&mut self) {
        for job in &self.jobs {
            job.cancel.set();
        }
    }
}

impl BackgroundJobs {
    pub fn start(&mut self, spec: Value, cwd: PathBuf, policy: ProcessPolicy) -> Result<String> {
        let timeout_ms = number(&spec, "timeout_ms", 300_000, 3_600_000) as u64;
        self.start_notified(spec, cwd, policy, timeout_ms, None)
    }

    pub fn start_notified(
        &mut self,
        mut spec: Value,
        cwd: PathBuf,
        policy: ProcessPolicy,
        timeout_ms: u64,
        notify: Option<mpsc::Sender<JobDone>>,
    ) -> Result<String> {
        if self.jobs.len() >= 32 {
            if let Some(pos) = self
                .jobs
                .iter()
                .position(|j| j.result.lock().unwrap_or_else(|e| e.into_inner()).is_some())
            {
                self.jobs.remove(pos);
            } else {
                anyhow::bail!("background job limit reached (32 running)");
            }
        }
        let timeout_ms = timeout_ms.clamp(1_000, 3_600_000);
        spec["timeout_ms"] = json!(timeout_ms);
        let program = field(&spec, "program")?.to_owned();
        let label = {
            let mut text = program.clone();
            if let Some(args) = spec["args"].as_array() {
                for a in args.iter().filter_map(Value::as_str).take(6) {
                    text.push(' ');
                    text.push_str(a);
                }
            }
            preview(&text, 120).to_owned()
        };
        self.counter += 1;
        let id = format!("job-{}", self.counter);
        let cancel = Cancel::default();
        let worker_cancel = cancel.clone();
        let result = std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot = std::sync::Arc::clone(&result);
        let job_id = id.clone();
        let job_label = label.clone();
        thread::spawn(move || {
            let started = Instant::now();
            let outcome = run_with_policy(&spec, &cwd, &policy, &worker_cancel);
            if let Some(tx) = notify {
                let done = match &outcome {
                    Ok(capture) => JobDone {
                        id: job_id,
                        label: job_label,
                        timeout_ms,
                        exit_code: capture.exit,
                        status: capture.cause.to_owned(),
                        elapsed_ms: capture.elapsed_ms as u64,
                        stdout: capture.stdout.clone(),
                        stderr: capture.stderr.clone(),
                        error: None,
                    },
                    Err(err) => JobDone {
                        id: job_id,
                        label: job_label,
                        timeout_ms,
                        exit_code: None,
                        status: "error".into(),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        stdout: String::new(),
                        stderr: String::new(),
                        error: Some(err.to_string()),
                    },
                };
                let _ = tx.send(done);
            }
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
        });
        self.jobs.push(BackgroundJob {
            id: id.clone(),
            label,
            timeout_ms,
            cancel,
            result,
            started: Instant::now(),
        });
        Ok(id)
    }

    pub fn running_snapshots(&self) -> Vec<(String, String, u64, u64)> {
        self.jobs
            .iter()
            .filter(|job| {
                job.result
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_none()
            })
            .map(|job| {
                (
                    job.id.clone(),
                    job.label.clone(),
                    job.started.elapsed().as_millis() as u64,
                    job.timeout_ms,
                )
            })
            .collect()
    }

    pub fn list(&self) -> Vec<Value> {
        self.jobs
            .iter()
            .map(|job| {
                let state = match job
                    .result
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                {
                    None => "running".to_owned(),
                    Some(Ok(c)) => format!("{} ({:?})", c.cause, c.exit),
                    Some(Err(e)) => format!("error: {e}"),
                };
                json!({
                    "id": job.id,
                    "program": job.label,
                    "state": state,
                    "timeout_ms": job.timeout_ms,
                    "elapsed_ms": job.started.elapsed().as_millis() as u64,
                })
            })
            .collect()
    }

    pub fn poll(&self, id: &str) -> Result<Value> {
        let job = self
            .jobs
            .iter()
            .find(|j| j.id == id)
            .context("background job not found")?;
        let guard = job.result.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            None => Ok(json!({
                "id": job.id,
                "program": job.label,
                "state": "running",
                "timeout_ms": job.timeout_ms,
                "elapsed_ms": job.started.elapsed().as_millis() as u64
            })),
            Some(Ok(capture)) => Ok(json!({
                "id": job.id,
                "program": job.label,
                "state": capture.cause,
                "exit_code": capture.exit,
                "timeout_ms": job.timeout_ms,
                "elapsed_ms": capture.elapsed_ms as u64,
                "stdout": preview(&capture.stdout, 8_000),
                "stderr": preview(&capture.stderr, 8_000),
            })),
            Some(Err(err)) => Ok(json!({
                "id": job.id,
                "program": job.label,
                "state": "error",
                "timeout_ms": job.timeout_ms,
                "error": err.to_string(),
            })),
        }
    }

    pub fn kill(&self, id: &str) -> Result<()> {
        let job = self
            .jobs
            .iter()
            .find(|j| j.id == id)
            .context("background job not found")?;
        job.cancel.set();
        Ok(())
    }
}

pub fn run(spec: &Value, cwd: &Path, cancel: &Cancel) -> Result<Capture> {
    run_with_policy(spec, cwd, &ProcessPolicy::default(), cancel)
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        // The child was placed in a process group identified by its PID.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Job {
    fn new() -> Result<Self> {
        Self::with_policy(&ProcessPolicy::default())
    }
    fn with_policy(policy: &ProcessPolicy) -> Result<Self> {
        use windows_sys::Win32::System::JobObjects::*;
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let job = Self(handle);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if let Some(mb) = policy.max_memory_mb {
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.JobMemoryLimit = mb.saturating_mul(1024 * 1024) as usize;
        }
        if let Some(secs) = policy.max_cpu_seconds {
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_TIME;
            // Windows job time limit is expressed in 100-nanosecond intervals.
            info.BasicLimitInformation.PerJobUserTimeLimit =
                (secs.saturating_mul(10_000_000)) as i64;
        }
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(job)
    }
    fn assign(&self, child: &std::process::Child) -> Result<()> {
        use std::os::windows::io::AsRawHandle;
        let ok = unsafe {
            windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                self.0,
                child.as_raw_handle(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
    fn kill(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn strip_ansi(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut output = String::with_capacity(text.len());
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.next() {
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(next) = chars.next() {
                        if next == '\x07' || (next == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if !ch.is_control() || matches!(ch, '\n' | '\t') {
            output.push(ch);
        }
    }
    output
}

fn plain_diagnostic(line: &str) -> Option<Value> {
    let trimmed = line.trim();
    // rustc location pointer: "--> src/lib.rs:12:5"
    if let Some(loc) = trimmed.strip_prefix("--> ") {
        let mut parts = loc.rsplitn(3, ':');
        let col = parts.next()?.parse::<u64>().ok()?;
        let line_no = parts.next()?.parse::<u64>().ok()?;
        let file = parts.next()?.trim();
        if !file.is_empty() {
            return Some(json!({
                "level": "location",
                "file": preview(file, 250),
                "line": line_no,
                "column": col,
                "rendered": preview(trimmed, 500),
            }));
        }
    }
    // GCC/Clang/Go style: "path/file.rs:12:5: error: message"
    let mut parts = trimmed.splitn(4, ':');
    let file = parts.next()?;
    let line_no = parts.next()?.trim().parse::<u64>().ok()?;
    let col = parts.next()?.trim().parse::<u64>().ok()?;
    let rest = parts.next()?.trim();
    let lower = rest.to_ascii_lowercase();
    let level = if lower.starts_with("error") || lower.starts_with("fatal") {
        "error"
    } else if lower.starts_with("warning") {
        "warning"
    } else {
        return None;
    };
    Some(json!({
        "level": level,
        "file": preview(file, 250),
        "line": line_no,
        "column": col,
        "message": preview(rest, 500),
    }))
}

pub fn summarize(text: &str, compress: bool, budget: usize) -> Value {
    let clean = strip_ansi(text);
    let mut unique = HashSet::new();
    let (mut important, mut rest) = (Vec::new(), Vec::new());
    let mut diagnostics = Vec::new();
    let mut omitted = 0;
    for line in clean.lines() {
        let line = line.trim_end();
        if compress {
            let trimmed = line.trim_start();
            let lower = trimmed.to_ascii_lowercase();
            if trimmed.starts_with('{')
                && let Ok(record) = serde_json::from_str::<Value>(trimmed)
            {
                match record["reason"].as_str() {
                    Some("compiler-artifact" | "build-script-executed") => {
                        omitted += 1;
                        continue;
                    }
                    Some("compiler-message") if diagnostics.len() < 24 => {
                        let message = &record["message"];
                        let span = message["spans"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find(|span| span["is_primary"] == true);
                        let rendered = message["rendered"].as_str().unwrap_or_default();
                        diagnostics.push(json!({
                            "level":message["level"],"code":message["code"]["code"],
                            "file":span.and_then(|span|span["file_name"].as_str()).map(|name|preview(name,250)),
                            "line":span.map(|span|&span["line_start"]),
                            "message":preview(message["message"].as_str().unwrap_or_default(),500),
                            "rendered":preview(&strip_ansi(rendered),500),
                        }));
                        continue;
                    }
                    _ => {}
                }
            }
            if trimmed.is_empty()
                || !unique.insert(line)
                || [
                    "compiling ",
                    "downloading ",
                    "fresh ",
                    "updating crates.io index",
                ]
                .iter()
                .any(|p| lower.starts_with(p))
            {
                omitted += 1;
                continue;
            }
            if ["error", "failed", "fatal", "warning", "panic", "help:"]
                .iter()
                .any(|word| lower.contains(word))
            {
                if diagnostics.len() < 24
                    && let Some(diag) = plain_diagnostic(line)
                {
                    diagnostics.push(diag);
                }
                important.push(line);
                continue;
            }
            if diagnostics.len() < 24
                && let Some(diag) = plain_diagnostic(line)
            {
                diagnostics.push(diag);
            }
        }
        rest.push(line);
    }
    let mut shown = String::new();
    let mut important_omitted = 0;
    for (is_important, line) in important
        .into_iter()
        .map(|s| (true, s))
        .chain(rest.into_iter().map(|s| (false, s)))
    {
        if shown.len() + line.len() < budget {
            shown.push_str(line);
            shown.push('\n');
        } else {
            if shown.is_empty() && budget > 0 {
                shown.push_str(preview(line, budget));
            }
            omitted += 1;
            important_omitted += usize::from(is_important);
        }
    }
    json!({"text":shown,"diagnostics":diagnostics,"omitted_lines":omitted,"omitted_diagnostic_lines":important_omitted})
}

pub fn native_tool_redirect(program: &str) -> Option<&'static str> {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = base.to_ascii_lowercase();
    let name = lower.strip_suffix(".exe").unwrap_or(&lower);
    match name {
        "sed" | "gsed" => Some(
            "use the native read tool (with start and limit) to inspect line ranges, or edit/refactor to modify files, instead of executing sed",
        ),
        "grep" | "egrep" | "fgrep" | "rg" | "ripgrep" => Some(
            "use the native search tool (with query, glob, regex=true, case_sensitive, limit, offset) instead of executing grep/rg",
        ),
        "awk" | "gawk" => {
            Some("use the native search, read, or edit tools instead of executing awk")
        }
        "cat" | "head" | "tail" | "nl" | "less" | "more" => Some(
            "use the native read tool (with path, start, limit) instead of executing cat/head/tail",
        ),
        "find" | "fd" | "ls" | "dir" => Some(
            "use the native explore tool (with query, glob, limit) instead of executing find/ls",
        ),
        "pwd" | "wc" => Some("use the native explore, search, or read tools instead"),
        _ => None,
    }
}

pub fn validate_program(program: &str, denied: &[String]) -> Result<()> {
    let lower = program.to_ascii_lowercase();
    let name = lower.strip_suffix(".exe").unwrap_or(&lower);
    let shells = [
        "sh",
        "bash",
        "zsh",
        "fish",
        "dash",
        "ksh",
        "cmd",
        "powershell",
        "pwsh",
        "wsl",
        "sudo",
        "doas",
    ];
    if shells.contains(&name)
        || denied
            .iter()
            .any(|item| item.eq_ignore_ascii_case(program) || item.eq_ignore_ascii_case(name))
    {
        bail!("program is denied by process policy");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compression_retains_failures_and_counts_omissions() {
        let input = "\x1b[31merror[E0308]: mismatched types\x1b[0m\nCompiling dependency\nCompiling dependency\nhelp: add a conversion\n";
        let result = summarize(input, true, 2048);
        let text = result["text"].as_str().unwrap();
        assert!(text.contains("error[E0308]") && text.contains("help:"));
        assert!(!text.contains('\x1b'));
        assert_eq!(result["omitted_lines"], 2);
    }

    #[test]
    fn capture_stays_bounded_and_retains_tail() {
        let mut raw = vec![b'x'; CAPTURE_BYTES + 99];
        raw.extend_from_slice(b"last");
        let (data, size, failed) = drain(raw.as_slice());
        assert_eq!(size, raw.len());
        assert!(data.ends_with(b"last") && data.len() < CAPTURE_BYTES + 99);
        assert!(!failed);
    }

    #[test]
    fn extracts_plain_compiler_diagnostics() {
        let input = "src/main.rs:14:9: error: expected `;`\n--> src/lib.rs:22:3\n";
        let result = summarize(input, true, 2048);
        let diags = result["diagnostics"].as_array().unwrap();
        assert_eq!(diags.len(), 2);
        assert_eq!(diags[0]["level"], "error");
        assert_eq!(diags[0]["file"], "src/main.rs");
        assert_eq!(diags[0]["line"], 14);
        assert_eq!(diags[1]["file"], "src/lib.rs");
        assert_eq!(diags[1]["line"], 22);
    }

    #[test]
    fn pipeline_connects_stages_without_shell() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = Cancel::default();
        let stages = [
            json!({"program":"git","args":["--version"]}),
            json!({"program":"git","args":["hash-object","--stdin"]}),
        ];
        let capture = run_pipeline(&stages, dir.path(), None, &cancel).unwrap();
        assert_eq!(capture.exit, Some(0));
        let digest = capture.stdout.trim();
        assert_eq!(digest.len(), 40);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        // Verify it hashed the actual stdout of stage 1 (not empty stdin).
        assert_ne!(digest, "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    }

    #[test]
    fn background_job_starts_lists_and_completes() {
        let dir = tempfile::tempdir().unwrap();
        let mut jobs = BackgroundJobs::default();
        let id = jobs
            .start(
                json!({"program":"git","args":["--version"]}),
                dir.path().to_path_buf(),
                ProcessPolicy::default(),
            )
            .unwrap();
        assert_eq!(jobs.list().len(), 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut finished = false;
        while Instant::now() < deadline {
            let status = jobs.poll(&id).unwrap();
            if status["state"] != "running" {
                assert_eq!(status["exit_code"], 0);
                finished = true;
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(finished);
    }

    #[test]
    fn background_job_notifies_completion_with_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let mut jobs = BackgroundJobs::default();
        let (tx, rx) = mpsc::channel();
        let id = jobs
            .start_notified(
                json!({"program":"git","args":["--version"]}),
                dir.path().to_path_buf(),
                ProcessPolicy::default(),
                45_000,
                Some(tx),
            )
            .unwrap();
        let done = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(done.id, id);
        assert_eq!(done.timeout_ms, 45_000);
        assert_eq!(done.exit_code, Some(0));
        assert!(done.label.contains("git"));
        assert!(done.stdout.to_ascii_lowercase().contains("git version"));
    }

    #[test]
    fn redirects_native_file_commands() {
        for cmd in [
            "sed", "gsed", "sed.exe", "grep", "egrep", "fgrep", "rg", "awk", "gawk", "cat", "head",
            "tail", "find", "ls", "dir",
        ] {
            assert!(
                native_tool_redirect(cmd).is_some(),
                "expected redirect for {cmd}"
            );
        }
        assert!(native_tool_redirect("sed").unwrap().contains("read tool"));
        assert!(
            native_tool_redirect("grep")
                .unwrap()
                .contains("search tool")
        );
        assert!(native_tool_redirect("ls").unwrap().contains("explore tool"));
        for cmd in ["git", "cargo", "rustc", "python3", "npm", "pytest"] {
            assert!(
                native_tool_redirect(cmd).is_none(),
                "unexpected redirect for {cmd}"
            );
        }
    }
}
