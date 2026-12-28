use serde_json::json;
use std::{
    fs,
    hint::black_box,
    process::{Command, Stdio},
    time::Instant,
};
use zyra::{
    editing, process,
    store::Store,
    wire::{Cancel, Message, Usage},
    workspace::Workspace,
};

#[test]
#[ignore = "explicit release-mode benchmark"]
fn local_operations() {
    let binary = env!("CARGO_BIN_EXE_zyra");
    let time = Instant::now();
    assert!(
        Command::new(binary)
            .arg("--version")
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    println!(
        "First --version process in this run {:.2} ms",
        time.elapsed().as_secs_f64() * 1000.0
    );
    let time = Instant::now();
    for _ in 0..20 {
        assert!(
            Command::new(binary)
                .arg("--version")
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
    }
    println!(
        "Warm --version mean {:.2} ms",
        time.elapsed().as_secs_f64() * 50.0
    );

    let dir = tempfile::tempdir().unwrap();
    let source = "pub fn value() -> usize { 42 }\n".repeat(128);
    for index in 0..1000 {
        fs::write(dir.path().join(format!("source-{index}.rs")), &source).unwrap();
    }
    let workspace = Workspace::open(dir.path(), vec![]).unwrap();
    let cancel = Cancel::default();
    let time = Instant::now();
    let mapped = workspace.explore("source", None, 40, &cancel).unwrap();
    println!(
        "Workspace traversal of {} files {:.2} ms",
        mapped["scanned"],
        time.elapsed().as_secs_f64() * 1000.0
    );
    let time = Instant::now();
    let found = workspace
        .search(&json!({"query":"absent marker","glob":"*.rs"}), &cancel)
        .unwrap();
    assert_eq!(found["scanned"], 1000);
    let mib = (source.len() * 1000) as f64 / (1024.0 * 1024.0);
    println!(
        "Native full-workspace search {:.2} MiB/s",
        mib / time.elapsed().as_secs_f64()
    );

    let data = source.as_bytes();
    let revision = editing::revision(data);
    let read = editing::anchored("file.rs", data, &json!({"limit":1})).unwrap();
    let anchor = read["lines"][0]
        .as_str()
        .unwrap()
        .split_once(" | ")
        .unwrap()
        .0;
    let ops =
        [json!({"op":"replace_line","anchor":anchor,"text":"pub fn value() -> usize { 43 }"})];
    let start = Instant::now();
    for _ in 0..3000 {
        black_box(editing::apply(data, &revision, &ops).unwrap());
    }
    println!(
        "In-memory Hashline edit mean {:.2} µs",
        start.elapsed().as_secs_f64() * 1e6 / 3000.0
    );

    let data_dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(data_dir.path()).unwrap();
    let session = store.create(workspace.root(), "bench", "bench").unwrap();
    for index in 0..300 {
        store
            .record(
                &session,
                &format!("{index}"),
                &Message::new("user", &source),
                Usage::default(),
            )
            .unwrap();
    }
    let start = Instant::now();
    assert_eq!(store.history(&session).unwrap().len(), 300);
    println!(
        "SQLite restoration of 300 messages {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );

    let raw = format!(
        "{}error[E0308]: mismatched types\n",
        "Compiling fixture\n".repeat(20_000)
    );
    let start = Instant::now();
    let compressed = process::summarize(&raw, true, 12_000);
    let compressed_bytes = compressed.to_string().len();
    println!(
        "Compression {:.2} ms, {} raw bytes, {compressed_bytes} result bytes",
        start.elapsed().as_secs_f64() * 1000.0,
        raw.len()
    );

    let start = Instant::now();
    let capture = process::run(
        &json!({"program":"git","args":["--version"]}),
        workspace.root(),
        &cancel,
    )
    .unwrap();
    assert_eq!(capture.exit, Some(0));
    println!(
        "Structured process capture {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
}
