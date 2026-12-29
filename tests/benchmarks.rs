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

#[test]
#[ignore = "explicit release-mode benchmark"]
fn extended_operations() {
    use zyra::{
        config::PasteConfig, editing::Change, index::Index, paste::SegmentedBuffer, syntax,
        wire::base64_encode,
    };

    let cancel = Cancel::default();
    let dir = tempfile::tempdir().unwrap();
    let mut rust_file = String::new();
    for i in 0..128 {
        rust_file.push_str(&format!(
            "pub fn compute_{i}(x: usize) -> usize {{ x + {i} }}\n"
        ));
    }
    let rust_bytes = rust_file.as_bytes();

    // 1. Tree-sitter symbol indexing
    let start = Instant::now();
    for _ in 0..200 {
        let symbols = syntax::describe("bench.rs", rust_bytes, "compute_").unwrap();
        black_box(symbols);
    }
    println!(
        "Tree-sitter AST symbol index (128 fns) mean {:.2} µs",
        start.elapsed().as_secs_f64() * 1e6 / 200.0
    );

    // 2. Unified patch application
    let rev = editing::revision(rust_bytes);
    let patch = concat!(
        "--- a/bench.rs\n",
        "+++ b/bench.rs\n",
        "@@ -1,3 +1,3 @@\n",
        " pub fn compute_0(x: usize) -> usize { x + 0 }\n",
        "-pub fn compute_1(x: usize) -> usize { x + 1 }\n",
        "+pub fn compute_1(x: usize) -> usize { x + 100 }\n",
        " pub fn compute_2(x: usize) -> usize { x + 2 }\n",
    );
    let start = Instant::now();
    for _ in 0..1000 {
        black_box(editing::apply_unified_patch(rust_bytes, &rev, patch).unwrap());
    }
    println!(
        "Unified patch apply mean {:.2} µs",
        start.elapsed().as_secs_f64() * 1e6 / 1000.0
    );

    // 3. Smart Paste 10,000-line collapse + virtualized preview + exact expand
    let large_paste = (0..10_000)
        .map(|i| format!("let line_{i} = {i};\n"))
        .collect::<String>();
    let cfg = PasteConfig::default();
    let start = Instant::now();
    let mut buf = SegmentedBuffer::default();
    let id = buf.insert_paste(large_paste.clone(), &cfg, None).unwrap();
    let collapse_ms = start.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    let preview_lines = buf
        .find_paste_mut(id)
        .unwrap()
        .source
        .read_line_range(5000, 40)
        .unwrap();
    let preview_us = start.elapsed().as_secs_f64() * 1e6;
    assert_eq!(preview_lines.len(), 40);
    let start = Instant::now();
    let expanded = buf.expand_for_model().unwrap();
    let expand_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(expanded.len(), large_paste.len());
    println!(
        "Smart Paste 10k lines: collapse {:.2} ms, preview 40L {:.2} µs, expand {:.2} ms",
        collapse_ms, preview_us, expand_ms
    );

    // 4. Incremental repo index cold vs warm reuse (500 files with imports)
    let idx_dir = tempfile::tempdir().unwrap();
    for i in 0..500 {
        let next = (i + 1) % 500;
        fs::write(
            idx_dir.path().join(format!("mod_{i}.rs")),
            format!("use crate::mod_{next};\npub fn f{i}() -> usize {{ {i} }}\n"),
        )
        .unwrap();
    }
    let idx_ws = Workspace::open(idx_dir.path(), vec![]).unwrap();
    let mut index = Index::default();
    let start = Instant::now();
    let (updated, reused) = index.refresh(&idx_ws, &cancel).unwrap();
    let cold_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((updated, reused), (500, 0));
    let start = Instant::now();
    let (updated_w, reused_w) = index.refresh(&idx_ws, &cancel).unwrap();
    let warm_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((updated_w, reused_w), (0, 500));
    println!(
        "Incremental repo index (500 files): cold {:.2} ms, warm reuse {:.2} ms",
        cold_ms, warm_ms
    );

    // 5. SQLite checkpoint journal edit + undo + redo cycle
    let cp_dir = tempfile::tempdir().unwrap();
    let target = cp_dir.path().join("app.rs");
    let before = b"pub fn greeting() -> &'static str { \"v1\" }\n".to_vec();
    let after = b"pub fn greeting() -> &'static str { \"v2\" }\n".to_vec();
    fs::write(&target, &before).unwrap();
    let cp_ws = Workspace::open(cp_dir.path(), vec![]).unwrap();
    let cp_data = tempfile::tempdir().unwrap();
    let mut store = Store::open(cp_data.path()).unwrap();
    let session = store.create(cp_ws.root(), "bench", "checkpoint").unwrap();
    let start = Instant::now();
    let cp_id = store
        .edit(
            &session,
            &cp_ws,
            &[Change {
                path: "app.rs".into(),
                before: Some(before.clone()),
                after: Some(after.clone()),
            }],
        )
        .unwrap();
    let edit_ms = start.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    store.restore(&session, &cp_ws, &cp_id, false).unwrap();
    let undo_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(fs::read(&target).unwrap(), before);
    let start = Instant::now();
    store.restore(&session, &cp_ws, &cp_id, true).unwrap();
    let redo_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(fs::read(&target).unwrap(), after);
    println!(
        "Checkpoint journal cycle: edit {:.2} ms, undo {:.2} ms, redo {:.2} ms",
        edit_ms, undo_ms, redo_ms
    );

    // 6. Base64 image attachment encoding throughput (1 MiB x 20)
    let raw_img: Vec<u8> = (0..(1024 * 1024)).map(|i| (i % 251) as u8).collect();
    let start = Instant::now();
    for _ in 0..20 {
        black_box(base64_encode(&raw_img));
    }
    let b64_mib_s = 20.0 / start.elapsed().as_secs_f64();
    println!("Base64 image encoding throughput {:.2} MiB/s", b64_mib_s);

    // 7. Native shell-free 2-stage pipeline
    let stages = [
        json!({"program": "git", "args": ["--version"]}),
        json!({"program": "git", "args": ["hash-object", "--stdin"]}),
    ];
    let start = Instant::now();
    let pipe = process::run_pipeline(&stages, dir.path(), None, &cancel).unwrap();
    assert_eq!(pipe.exit, Some(0));
    println!(
        "Native 2-stage pipeline (git | git) {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );

    // 8. Native parallel hit search across 1,000 files
    let hit_dir = tempfile::tempdir().unwrap();
    let hit_src = "pub fn value() -> usize { 42 }\n".repeat(128);
    for i in 0..1000 {
        fs::write(hit_dir.path().join(format!("hit-{i}.rs")), &hit_src).unwrap();
    }
    let hit_ws = Workspace::open(hit_dir.path(), vec![]).unwrap();
    let start = Instant::now();
    let res = hit_ws
        .search(
            &json!({"query": "value", "glob": "*.rs", "limit": 50}),
            &cancel,
        )
        .unwrap();
    assert!(!res["matches"].as_array().unwrap().is_empty());
    let hit_mib = (hit_src.len() * 1000) as f64 / (1024.0 * 1024.0);
    println!(
        "Native hit search (limit 50 over 1,000 files) {:.2} ms ({:.2} MiB/s scanned cap)",
        start.elapsed().as_secs_f64() * 1000.0,
        hit_mib / start.elapsed().as_secs_f64()
    );
}
