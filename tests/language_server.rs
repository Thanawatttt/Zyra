use std::{
    collections::BTreeMap,
    fs, thread,
    time::{Duration, Instant},
};
use zyra::{config::LanguageServer, lsp::Manager, wire::Cancel, workspace::Workspace};

#[test]
#[ignore = "requires the rust-analyzer and rust-src components"]
fn real_rust_analyzer_renames_across_files() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("src")).unwrap();
    fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='zyra-lsp-fixture'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(
        root.path().join("src/lib.rs"),
        "mod profile;\npub fn score() -> u32 { profile::health() }\n",
    )
    .unwrap();
    fs::write(
        root.path().join("src/profile.rs"),
        "pub fn health() -> u32 { 42 }\n",
    )
    .unwrap();
    let workspace = Workspace::open(root.path(), vec![]).unwrap();
    let configurations = BTreeMap::from([(
        "rs".into(),
        LanguageServer {
            program: "rust-analyzer".into(),
            language_id: "rust".into(),
            args: vec![],
            timeout_ms: 15_000,
        },
    )]);
    let mut manager = Manager::default();
    let cancel = Cancel::default();
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        match manager.rename(
            &configurations,
            &workspace,
            "src/profile.rs",
            1,
            8,
            "vitality",
            &cancel,
        ) {
            Ok(changes) if changes.len() == 2 => {
                assert!(changes.iter().all(|change| {
                    String::from_utf8_lossy(change.after.as_ref().unwrap()).contains("vitality")
                }));
                break;
            }
            result if Instant::now() >= deadline => {
                panic!("language server did not report a cross-file rename: {result:?}")
            }
            _ => thread::sleep(Duration::from_millis(300)),
        }
    }
}
