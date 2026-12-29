use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::Command,
    thread,
    time::Duration,
};

fn receive(stream: &mut TcpStream) -> Value {
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut size = 0;
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            size = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn reply(stream: &mut TcpStream, status: &str, kind: &str, body: &str) {
    write!(stream,"HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\nRetry-After: 0\r\n\r\n{body}",body.len()).unwrap();
}

fn call(id: &str, name: &str, arguments: Value) -> Value {
    json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments.to_string()}})
}

fn complete(stream: &mut TcpStream, content: &str, calls: &[Value]) {
    let mut message = json!({"role":"assistant","content":content});
    if !calls.is_empty() {
        message["tool_calls"] = json!(calls);
    }
    let response = json!({"choices":[{"message":message,"finish_reason":if calls.is_empty(){"stop"}else{"tool_calls"}}],
        "usage":{"prompt_tokens":21,"completion_tokens":5}});
    reply(stream, "200 OK", "application/json", &response.to_string());
}

fn streamed_call(stream: &mut TcpStream, id: &str, name: &str, args: Value) {
    let encoded = args.to_string();
    let split = encoded
        .char_indices()
        .nth(12)
        .map_or(encoded.len(), |(i, _)| i);
    let (first, second) = encoded.split_at(split);
    let start = json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"id":id,"function":{"name":name,"arguments":first}},
        {"index":1,"id":id,"function":{"name":name,"arguments":encoded}}
    ]}}]});
    let continuation = json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"function":{"arguments":second}}
    ]}}]});
    let finish = json!({"choices":[{"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":21,"completion_tokens":6}});
    reply(
        stream,
        "200 OK",
        "text/event-stream",
        &format!("data: {start}\n\ndata: {continuation}\n\ndata: {finish}\n\ndata: [DONE]\n\n"),
    );
}

fn serve(
    listener: TcpListener,
    mut action: impl FnMut(usize, Value, &mut TcpStream),
    rounds: usize,
) {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut count = 0;
    while count < rounds {
        match listener.accept() {
            Ok((mut connection, _)) => {
                let _ = connection.set_nonblocking(false);
                let request = receive(&mut connection);
                action(count, request, &mut connection);
                count += 1;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "mock request {count} timed out"
                );
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("{error}"),
        }
    }
}

fn command(root: &Path, config: &Path, data: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_zyra"));
    command
        .args(["--workspace"])
        .arg(root)
        .args(["--config"])
        .arg(config)
        .env("XDG_DATA_HOME", data)
        .env("NO_PROXY", "127.0.0.1");
    command
}

#[test]
fn skill_prompt_resumes_after_the_user_answers_an_agent_question() {
    use std::sync::mpsc;
    use zyra::{
        agent::{self, Event, Launch, Request},
        wire::Cancel,
    };

    let workspace = tempfile::tempdir().unwrap();
    let private = tempfile::tempdir().unwrap();
    let skill = workspace.path().join(".zyra/skills/review/SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    fs::write(skill, "Check error paths first.").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let config = private.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "[agent]\ndefault_model='mock'\n[providers.local]\ntype='openai-compatible'\nbase_url='http://{addr}/v1'\n[models.mock]\nprovider='local'\nid='mock'\nstream=false\n"
        ),
    )
    .unwrap();
    let server = thread::spawn(move || {
        serve(
            listener,
            |step, request, connection| {
                let last = request["messages"].as_array().unwrap().last().unwrap();
                let content = last["content"].as_str().unwrap();
                if step == 0 {
                    assert!(content.contains("Review this change"));
                    assert!(content.contains("Check error paths first."));
                    complete(
                        connection,
                        "",
                        &[call(
                            "question-1",
                            "ask_user",
                            json!({
                                "question": "Which platform should I check?"
                            }),
                        )],
                    );
                } else if step == 1 {
                    assert_eq!(last["tool_call_id"], "question-1");
                    let result: Value = serde_json::from_str(content).unwrap();
                    assert_eq!(result["answer"], "Windows x64");
                    complete(connection, "Review complete.", &[]);
                } else {
                    let messages = request["messages"].as_array().unwrap();
                    assert_eq!(
                        messages
                            .iter()
                            .filter(|message| message["role"] == "user")
                            .count(),
                        1
                    );
                    if step == 2 {
                        assert!(content.contains("Workspace memory from previous sessions"));
                        assert!(content.contains("Review complete."));
                        assert!(content.ends_with("Continue my work"));
                    } else {
                        assert_eq!(content, "Start clean");
                    }
                    complete(connection, "Ready.", &[]);
                }
            },
            4,
        );
    });
    let (request, inbox) = mpsc::channel();
    let (event, outbox) = mpsc::channel();
    let (_approve, approvals) = mpsc::channel();
    let launch = Launch {
        root: workspace.path().to_owned(),
        directory: private.path().join("data"),
        config,
        session: None,
        title: None,
        model: None,
        yolo: false,
        interactive: false,
    };
    let worker = thread::spawn(move || agent::run(launch, inbox, event, approvals));
    request
        .send(Request::RunSkill(
            "review Review this change".into(),
            Cancel::default(),
        ))
        .unwrap();
    let mut displayed = false;
    loop {
        match outbox.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Message(message) if message.role == "user" => {
                assert_eq!(
                    message.display.as_deref(),
                    Some("Skill: review · Review this change")
                );
                displayed = true;
            }
            Event::Error(error) => panic!("{error}"),
            Event::Question { prompt, reply } => {
                assert_eq!(prompt, "Which platform should I check?");
                reply.send(Some("Windows x64".into())).unwrap();
            }
            Event::Done => break,
            _ => {}
        }
    }
    assert!(displayed);
    for (new_session, prompt) in [
        ("/new", "Continue my work"),
        ("/new --clean", "Start clean"),
    ] {
        request.send(Request::Slash(new_session.into())).unwrap();
        loop {
            match outbox.recv_timeout(Duration::from_secs(10)).unwrap() {
                Event::Ready { history, .. } => {
                    assert!(history.is_empty());
                    break;
                }
                Event::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
        request
            .send(Request::Prompt(prompt.into(), Cancel::default()))
            .unwrap();
        loop {
            match outbox.recv_timeout(Duration::from_secs(10)).unwrap() {
                Event::Done => break,
                Event::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
    }
    drop(request);
    worker.join().unwrap();
    server.join().unwrap();
}

#[test]
fn cli_recovers_stream_edits_with_hashline_and_resumes_without_replay() {
    let root = tempfile::tempdir().unwrap();
    let private = tempfile::tempdir().unwrap();
    let config = private.path().join("config.toml");
    fs::create_dir_all(root.path().join("crates/bot/src")).unwrap();
    fs::create_dir_all(root.path().join("crates/core/src")).unwrap();
    fs::write(
        root.path().join("Cargo.toml"),
        "[workspace]\nmembers=['crates/bot','crates/core']\nresolver='3'\n",
    )
    .unwrap();
    fs::write(root.path().join("crates/bot/Cargo.toml"),"[package]\nname='bot'\nversion='0.0.0'\nedition='2024'\n[dependencies]\ncore-api={path='../core'}\n").unwrap();
    fs::write(
        root.path().join("crates/core/Cargo.toml"),
        "[package]\nname='core-api'\nversion='0.0.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(
        root.path().join("crates/core/src/lib.rs"),
        "pub trait Health { fn score(&self) -> u32; }\n",
    )
    .unwrap();
    let target = "crates/bot/src/lib.rs";
    fs::write(
        root.path().join(target),
        "pub struct Bot;\nimpl core_api::Health for Bot {\n    fn score(&self) -> u32 { 0 }\n}\n",
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    fs::write(
        &config,
        format!(
            r#"
[agent]
default_model="mock"
permission_mode="accept-edits"
[providers.test]
base_url="http://{addr}/v1"
[models.mock]
provider="test"
id="mock"
[retry]
max_attempts=4
initial_delay_ms=1
max_delay_ms=4
stream_idle_timeout_ms=3000
jitter=false
"#
        ),
    )
    .unwrap();
    let server = thread::spawn(move || {
        serve(
            listener,
            |step, request, connection| {
                let messages = request["messages"].as_array().unwrap();
                let last = messages.last().unwrap();
                match step {
                    0 => reply(
                        connection,
                        "429 Too Many Requests",
                        "application/json",
                        r#"{"error":{"code":"rate_limit"}}"#,
                    ),
                    1 => {
                        assert_eq!(request["stream"], true);
                        let delta = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"partial","function":{"name":"edit","arguments":"{\"path\":"}}]}}]});
                        reply(
                            connection,
                            "200 OK",
                            "text/event-stream",
                            &format!("data: {delta}\n\n"),
                        );
                    }
                    2 => {
                        assert_eq!(request["stream"], false);
                        assert_eq!(last["role"], "user");
                        complete(
                            connection,
                            "",
                            &[
                                call(
                                    "search",
                                    "search",
                                    json!({"query":"fn score","glob":"**/*.rs"}),
                                ),
                                call("read", "read", json!({"path":target,"symbol":"Bot::score"})),
                            ],
                        );
                    }
                    3 => {
                        let search = &messages[messages.len() - 2];
                        let output: Value =
                            serde_json::from_str(search["content"].as_str().unwrap()).unwrap();
                        assert_eq!(output["matches"].as_array().unwrap().len(), 2);
                        let reading: Value =
                            serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                        let anchor = reading["lines"][0]
                            .as_str()
                            .unwrap()
                            .split_once(" | ")
                            .unwrap()
                            .0;
                        assert_eq!(request["stream"], true);
                        streamed_call(
                            connection,
                            "edit",
                            "edit",
                            json!({"path":target,"revision":reading["revision"],
                            "operations":[{"op":"replace_line","anchor":anchor,"text":"    fn score(&self) -> u32 { 42 }"}]}),
                        );
                    }
                    4 => {
                        let result: Value =
                            serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                        assert!(result["checkpoint"].is_string(), "{result}");
                        assert_eq!(result["diff_format"], "hashline");
                        let diff = result["diff"].as_str().unwrap();
                        assert!(diff.contains(&format!("File: {target} (Edited)")));
                        assert!(
                            diff.lines()
                                .any(|line| line.starts_with("- ") && line.ends_with("{ 0 }"))
                        );
                        assert!(
                            diff.lines()
                                .any(|line| line.starts_with("+ ") && line.ends_with("{ 42 }"))
                        );
                        complete(
                            connection,
                            "",
                            &[call(
                                "verify",
                                "verify",
                                json!({
                                    "program":"cargo","args":["check","--workspace","--offline"],"timeout_ms":15000
                                }),
                            )],
                        );
                    }
                    5 => {
                        let result: Value =
                            serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                        assert_eq!(result["exit_code"], 0, "{result}");
                        assert!(result["raw_output_id"].is_string());
                        complete(
                            connection,
                            "[[progress]] Verifying the update\nUpdated score to 42.",
                            &[],
                        );
                    }
                    6 => {
                        assert_eq!(last["role"], "user");
                        assert_eq!(
                            last["content"],
                            "Current user request:\nConfirm the previous change"
                        );
                        assert!(
                            messages.iter().any(|m| m["role"] == "assistant"
                                && m["content"] == "Updated score to 42.")
                        );
                        assert_eq!(
                            messages
                                .iter()
                                .filter(|m| m["role"] == "tool" && m["tool_call_id"] == "edit")
                                .count(),
                            1
                        );
                        complete(connection, "The session kept the edit.", &[]);
                    }
                    7 => {
                        assert_eq!(last["role"], "user");
                        assert_eq!(
                            last["content"],
                            "Current user request:\nCreate follow-up.txt with new work"
                        );
                        complete(
                            connection,
                            "",
                            &[call(
                                "follow-up",
                                "edit",
                                json!({
                                    "path": "follow-up.txt",
                                    "operations": [{"op": "create_file", "text": "new work"}]
                                }),
                            )],
                        );
                    }
                    8 => {
                        assert_eq!(last["tool_call_id"], "follow-up");
                        assert!(
                            messages
                                .iter()
                                .rev()
                                .find(|message| message["role"] == "user")
                                .unwrap()["content"]
                                .as_str()
                                .unwrap()
                                .starts_with("Current user request:\nCreate follow-up.txt")
                        );
                        complete(connection, "Created follow-up.txt.", &[]);
                    }
                    _ => unreachable!(),
                }
            },
            9,
        )
    });
    let first = command(root.path(), &config, private.path())
        .args(["--approve", "-p", "Change Bot score to 42"])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(String::from_utf8_lossy(&first.stdout).contains("Updated score to 42"));
    assert!(
        fs::read_to_string(root.path().join(target))
            .unwrap()
            .contains("{ 42 }")
    );
    let resume = command(root.path(), &config, private.path())
        .args(["--resume", "last", "-p", "Confirm the previous change"])
        .output()
        .unwrap();
    assert!(
        resume.status.success(),
        "{}",
        String::from_utf8_lossy(&resume.stderr)
    );
    assert!(String::from_utf8_lossy(&resume.stdout).contains("The session kept"));
    let follow_up = command(root.path(), &config, private.path())
        .args([
            "--resume",
            "last",
            "-p",
            "Create follow-up.txt with new work",
        ])
        .output()
        .unwrap();
    assert!(
        follow_up.status.success(),
        "{}",
        String::from_utf8_lossy(&follow_up.stderr)
    );
    assert_eq!(
        fs::read_to_string(root.path().join("follow-up.txt")).unwrap(),
        "new work"
    );
    server.join().unwrap();
}

#[test]
fn pending_request_observes_cancellation() {
    use zyra::{
        config::{Model, Provider, ProviderKind, Retry},
        provider::{Backend, Failure},
        wire::Cancel,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (sent, ready) = std::sync::mpsc::channel();
    let (release, hold) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        serve(
            listener,
            |_, _, _| {
                sent.send(()).unwrap();
                let _ = hold.recv_timeout(Duration::from_secs(4));
            },
            1,
        )
    });
    let cancel = Cancel::default();
    let trigger = cancel.clone();
    let cancel_thread = thread::spawn(move || {
        ready.recv_timeout(Duration::from_secs(4)).unwrap();
        trigger.set();
    });
    let retry = Retry {
        max_attempts: 1,
        ..Retry::default()
    };
    let backend = Backend::new(
        &Provider {
            kind: ProviderKind::OpenaiCompatible,
            base_url: format!("http://{addr}/v1"),
            api_key_env: None,
            headers: Default::default(),
            proxy: None,
        },
        &retry,
    )
    .unwrap();
    let result = backend.request(&Model::default(), &[], &[], &retry, &cancel, &mut |_| {});
    let _ = release.send(());
    assert!(matches!(result, Err(Failure::Cancelled)));
    cancel_thread.join().unwrap();
    server.join().unwrap();
}
