use anyhow::{Context, Result, bail, ensure};
use ignore::{Walk, WalkBuilder, overrides::OverrideBuilder};
use regex::RegexBuilder;
use serde_json::{Value, json};
use std::{
    fs::{self, File, Metadata},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use crate::wire::Cancel;

pub const MAX_FILE: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileMeta {
    pub mode: Option<u32>,
    pub readonly: Option<bool>,
}

#[derive(Clone)]
pub struct Workspace {
    root: PathBuf,
    protected: Vec<String>,
}

impl Workspace {
    pub fn open(root: &Path, protected: Vec<String>) -> Result<Self> {
        let root = root.canonicalize().context("open workspace")?;
        ensure!(root.is_dir(), "workspace must be a directory");
        Ok(Self { root, protected })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn protect_local_path(&mut self, path: &Path) {
        if let Ok(absolute) = path.canonicalize()
            && let Some(relative) = self.relative(&absolute)
            && !relative.is_empty()
        {
            self.protected.push(relative);
        }
    }

    fn private_name(name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        matches!(
            name.as_str(),
            ".git"
                | ".hg"
                | ".svn"
                | ".zyra"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | ".npmrc"
                | ".netrc"
                | ".pypirc"
                | "id_ed25519"
                | "id_rsa"
        ) || name == ".env"
            || name.starts_with(".env.")
            || name.ends_with(".pem")
            || name.ends_with(".pfx")
            || name.ends_with(".key")
    }

    fn protected_relative(&self, relative: &str) -> bool {
        let logical = relative.to_ascii_lowercase();
        if logical
            .split('/')
            .any(|name| name.is_empty() || Self::private_name(name) || name.ends_with(['.', ' ']))
        {
            return true;
        }
        self.protected.iter().any(|p| {
            let p = p.trim_end_matches('/').to_ascii_lowercase();
            logical == p
                || logical
                    .strip_prefix(&p)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    pub fn resolve(&self, relative: &str, create: bool) -> Result<PathBuf> {
        let path = Path::new(relative);
        ensure!(
            !relative.contains([':', '\\', '\0']),
            "use a workspace-relative path with forward slashes"
        );
        let mut result = self.root.clone();
        let mut components = path.components().peekable();
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else {
                bail!("path escapes the workspace")
            };
            let name = name.to_str().context("path is not UTF-8")?;
            ensure!(
                !Self::private_name(name) && !name.ends_with(['.', ' ']),
                "protected path"
            );
            result.push(name);
            // Compare case-insensitively so protections also apply on Windows and macOS.
            let logical = result
                .strip_prefix(&self.root)?
                .to_string_lossy()
                .replace('\\', "/");
            ensure!(!self.protected_relative(&logical), "protected path");
            match fs::symlink_metadata(&result) {
                Ok(meta) => {
                    ensure!(!is_link(&meta), "links and reparse points are not allowed");
                    if components.peek().is_some() {
                        ensure!(meta.is_dir(), "parent is not a directory");
                    }
                }
                Err(err)
                    if create
                        && components.peek().is_none()
                        && err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        ensure!(
            result != self.root,
            "expected a file relative to the workspace"
        );
        Ok(result)
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        read_file_into(&self.resolve(name, false)?, &mut bytes)?;
        Ok(bytes)
    }

    pub fn state(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let path = self.resolve(name, true)?;
        let mut bytes = Vec::new();
        match read_file_into(&path, &mut bytes) {
            Ok(()) => Ok(Some(bytes)),
            Err(err)
                if err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    pub fn file_meta(&self, name: &str) -> Result<Option<FileMeta>> {
        let path = self.resolve(name, true)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                ensure!(!is_link(&meta), "links and reparse points are not allowed");
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    Some(meta.permissions().mode() & 0o7777)
                };
                #[cfg(not(unix))]
                let mode = None;
                Ok(Some(FileMeta {
                    mode,
                    readonly: Some(meta.permissions().readonly()),
                }))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    pub fn apply_meta(&self, name: &str, meta: FileMeta) -> Result<()> {
        let path = self.resolve(name, false)?;
        let mut perms = fs::symlink_metadata(&path)?.permissions();
        #[cfg(unix)]
        if let Some(mode) = meta.mode {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(mode);
        }
        if let Some(readonly) = meta.readonly {
            perms.set_readonly(readonly);
        }
        fs::set_permissions(&path, perms)?;
        Ok(())
    }

    pub fn replace(&self, name: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> Result<()> {
        let path = self.resolve(name, true)?;
        if let Some(bytes) = new {
            ensure!(
                bytes.len() as u64 <= MAX_FILE,
                "file exceeds local size limit"
            );
        }
        ensure!(
            self.state(name)?.as_deref() == old,
            "file changed since validation"
        );
        let metadata = if old.is_some() {
            let meta = fs::symlink_metadata(&path)?;
            ensure!(
                !is_link(&meta) && link_count(&path, &meta)? == 1,
                "editing linked files is unsupported"
            );
            ensure!(!meta.permissions().readonly(), "file is read-only");
            Some(meta)
        } else {
            None
        };
        if let Some(bytes) = new {
            let mut staged =
                tempfile::NamedTempFile::new_in(path.parent().context("file has no parent")?)?;
            staged.write_all(bytes)?;
            if let Some(meta) = metadata {
                staged.as_file().set_permissions(meta.permissions())?;
            }
            staged.as_file().sync_all()?;
            ensure!(
                self.resolve(name, true)? == path && self.state(name)?.as_deref() == old,
                "file changed before commit"
            );
            if old.is_some() {
                staged.persist(&path).map_err(|err| err.error)?;
            } else {
                staged.persist_noclobber(&path).map_err(|err| err.error)?;
            }
        } else {
            ensure!(old.is_some(), "file does not exist");
            ensure!(
                self.resolve(name, false)? == path && self.state(name)?.as_deref() == old,
                "file changed before delete"
            );
            fs::remove_file(&path)?;
        }
        #[cfg(unix)]
        {
            File::open(path.parent().context("file has no parent")?)?.sync_all()?;
        }
        Ok(())
    }

    fn walk_builder(&self, glob: Option<&str>) -> Result<WalkBuilder> {
        let mut builder = WalkBuilder::new(&self.root);
        builder
            .hidden(true)
            .follow_links(false)
            .require_git(false)
            .git_global(false)
            .git_exclude(false)
            .parents(false)
            .max_filesize(Some(MAX_FILE))
            .filter_entry(|entry| {
                !Self::private_name(entry.file_name().to_string_lossy().as_ref())
                    && entry.file_type().is_some_and(|kind| !kind.is_symlink())
            });
        if let Some(glob) = glob {
            let mut patterns = OverrideBuilder::new(&self.root);
            patterns.add(glob)?;
            builder.overrides(patterns.build()?);
        }
        Ok(builder)
    }

    pub fn walk(&self, glob: Option<&str>) -> Result<Walk> {
        Ok(self.walk_builder(glob)?.build())
    }

    pub fn relative(&self, path: &Path) -> Option<String> {
        Some(
            path.strip_prefix(&self.root)
                .ok()?
                .to_str()?
                .replace('\\', "/"),
        )
    }

    pub fn explore(
        &self,
        query: &str,
        glob: Option<&str>,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<Value> {
        let terms: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|token| token.len() > 1)
            .take(16)
            .map(str::to_lowercase)
            .collect();
        let mut top = std::collections::BTreeSet::new();
        let mut scanned = 0;
        let mut truncated = false;
        for entry in self.walk(glob)? {
            cancel.check()?;
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let Some(path) = self.relative(entry.path()) else {
                continue;
            };
            if self.protected_relative(&path) || path.contains([':', '\\', '\0']) {
                continue;
            }
            scanned += 1;
            let lower = path.to_lowercase();
            let score = terms
                .iter()
                .filter(|term| lower.contains(term.as_str()))
                .count();
            top.insert((std::cmp::Reverse(score), path));
            if top.len() > limit {
                top.pop_last();
            }
            if scanned >= 250_000 {
                truncated = true;
                break;
            }
        }
        Ok(
            json!({"scanned":scanned,"scan_limited":truncated,"paths":top.into_iter().map(|(_,path)|path).collect::<Vec<_>>() }),
        )
    }

    pub fn search(&self, args: &Value, cancel: &Cancel) -> Result<Value> {
        let query = field(args, "query")?;
        ensure!(
            !query.is_empty() && query.len() <= 4096,
            "search query must be 1–4096 bytes"
        );
        let pattern = if args["regex"] == true {
            query.to_owned()
        } else {
            regex::escape(query)
        };
        let pattern = if args["whole_word"] == true {
            format!(r"\b(?:{pattern})\b")
        } else {
            pattern
        };
        let matcher = RegexBuilder::new(&pattern)
            .case_insensitive(args["case_sensitive"] != true)
            .multi_line(true)
            .size_limit(4 * 1024 * 1024)
            .build()?;
        let limit = number(args, "limit", 30, 100);
        let offset = number(args, "offset", 0, 10_000);
        let glob = args["glob"].as_str();
        if offset == 0 {
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
            if threads > 1 {
                return self.search_parallel(&matcher, glob, limit, threads, cancel);
            }
        }
        let mut matches = Vec::new();
        let mut scanned = 0;
        let mut skipped = 0;
        let mut limited = false;
        let mut buffer = Vec::new();
        'scan: for entry in self.walk(glob)? {
            cancel.check()?;
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let Some(path) = self.relative(entry.path()) else {
                continue;
            };
            if self.protected_relative(&path) || path.contains([':', '\\', '\0']) {
                continue;
            }
            scanned += 1;
            if scanned > 250_000 {
                limited = true;
                break;
            }
            if read_file_into(entry.path(), &mut buffer).is_err() {
                continue;
            }
            let Ok(source) = text_file(&buffer) else {
                continue;
            };
            let (mut line, mut cursor) = (1, 0);
            for found in matcher.find_iter(source) {
                cancel.check()?;
                line += source.as_bytes()[cursor..found.start()]
                    .iter()
                    .filter(|&&b| b == b'\n')
                    .count();
                cursor = found.start();
                if skipped < offset {
                    skipped += 1;
                    continue;
                }
                if matches.len() == limit {
                    limited = true;
                    break 'scan;
                }
                let start = source[..cursor].rfind('\n').map_or(0, |p| p + 1);
                let end = source[cursor..]
                    .find('\n')
                    .map_or(source.len(), |p| cursor + p);
                matches.push(json!({"path":path,"line":line,"preview":preview(source[start..end].trim(), 200)}));
            }
        }
        Ok(
            json!({"matches":matches,"next_offset":limited.then_some(offset + matches.len()),"scanned":scanned}),
        )
    }

    fn search_parallel(
        &self,
        matcher: &regex::Regex,
        glob: Option<&str>,
        limit: usize,
        threads: usize,
        cancel: &Cancel,
    ) -> Result<Value> {
        use ignore::WalkState;
        use std::sync::{
            Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };
        let scanned = AtomicUsize::new(0);
        let limited = AtomicBool::new(false);
        let matches = Mutex::new(Vec::<Value>::new());
        let mut builder = self.walk_builder(glob)?;
        builder.threads(threads);
        let (scanned_ref, limited_ref, matches_ref) = (&scanned, &limited, &matches);
        builder.build_parallel().run(|| {
            let mut buffer = Vec::new();
            Box::new(move |entry| {
                if cancel.active() || limited_ref.load(Ordering::Relaxed) {
                    return WalkState::Quit;
                }
                let Ok(entry) = entry else {
                    return WalkState::Continue;
                };
                if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                    return WalkState::Continue;
                }
                let Some(path) = self.relative(entry.path()) else {
                    return WalkState::Continue;
                };
                if self.protected_relative(&path) || path.contains([':', '\\', '\0']) {
                    return WalkState::Continue;
                }
                if scanned_ref.fetch_add(1, Ordering::Relaxed) >= 250_000 {
                    limited_ref.store(true, Ordering::Relaxed);
                    return WalkState::Quit;
                }
                if read_file_into(entry.path(), &mut buffer).is_err() {
                    return WalkState::Continue;
                }
                let Ok(source) = text_file(&buffer) else {
                    return WalkState::Continue;
                };
                let (mut line, mut cursor) = (1, 0);
                let mut local = Vec::new();
                for found in matcher.find_iter(source) {
                    if cancel.active() {
                        return WalkState::Quit;
                    }
                    line += source.as_bytes()[cursor..found.start()]
                        .iter()
                        .filter(|&&b| b == b'\n')
                        .count();
                    cursor = found.start();
                    if local.len() >= limit {
                        break;
                    }
                    let start = source[..cursor].rfind('\n').map_or(0, |p| p + 1);
                    let end = source[cursor..]
                        .find('\n')
                        .map_or(source.len(), |p| cursor + p);
                    local.push(json!({"path":path,"line":line,"preview":preview(source[start..end].trim(), 200)}));
                }
                if !local.is_empty() {
                    let mut out = matches_ref.lock().unwrap_or_else(|e| e.into_inner());
                    let remaining = limit.saturating_sub(out.len());
                    if local.len() > remaining {
                        out.extend(local.into_iter().take(remaining));
                        limited_ref.store(true, Ordering::Relaxed);
                        return WalkState::Quit;
                    }
                    out.extend(local);
                    if out.len() >= limit {
                        limited_ref.store(true, Ordering::Relaxed);
                        return WalkState::Quit;
                    }
                }
                WalkState::Continue
            })
        });
        cancel.check()?;
        let matches = matches.into_inner().unwrap_or_else(|e| e.into_inner());
        let limited = limited.load(Ordering::Relaxed);
        let scanned = scanned.load(Ordering::Relaxed).min(250_000);
        Ok(
            json!({"matches":matches,"next_offset":limited.then_some(matches.len()),"scanned":scanned}),
        )
    }
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0 || metadata.file_type().is_symlink()
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

#[cfg(unix)]
fn link_count(_path: &Path, meta: &Metadata) -> Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(meta.nlink())
}

#[cfg(windows)]
fn file_info_by_handle(file: &File) -> Result<(u32, u64, u64)> {
    use std::{mem::MaybeUninit, os::windows::io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // The handle remains live and the API initializes info on success.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let info = unsafe { info.assume_init() };
    let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
    Ok((info.dwFileAttributes, size, u64::from(info.nNumberOfLinks)))
}

#[cfg(windows)]
fn link_count(path: &Path, _meta: &Metadata) -> Result<u64> {
    let file = File::open(path)?;
    Ok(file_info_by_handle(&file)?.2)
}

#[cfg(windows)]
fn open_regular_file(path: &Path) -> Result<(File, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let (attrs, size, links) = file_info_by_handle(&file)?;
    ensure!(
        attrs & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0 && size <= MAX_FILE,
        "expected a regular file of at most 8 MiB"
    );
    ensure!(links == 1, "hard-linked files are protected");
    Ok((file, size))
}

#[cfg(unix)]
fn open_regular_file(path: &Path) -> Result<(File, u64)> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        !is_link(&meta) && meta.is_file() && meta.len() <= MAX_FILE,
        "expected a regular file of at most 8 MiB"
    );
    ensure!(meta.nlink() == 1, "hard-linked files are protected");
    Ok((file, meta.len()))
}

fn read_file_into(path: &Path, bytes: &mut Vec<u8>) -> Result<()> {
    let (file, len) = open_regular_file(path)?;
    bytes.clear();
    let reserve = usize::try_from(len).unwrap_or(0);
    if bytes.capacity() < reserve {
        bytes.reserve(reserve - bytes.capacity());
    }
    file.take(MAX_FILE + 1).read_to_end(bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_FILE,
        "file grew past the size limit"
    );
    Ok(())
}

pub fn text_file(bytes: &[u8]) -> Result<&str> {
    ensure!(!bytes.contains(&0), "binary file");
    std::str::from_utf8(bytes).context("expected UTF-8 text")
}

pub fn field<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .with_context(|| format!("expected string field {key}"))
}

pub fn number(args: &Value, key: &str, default: usize, max: usize) -> usize {
    args[key]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(default)
        .min(max)
}

pub fn preview(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_traversal_protected_files_and_hard_links() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".env"), "secret").unwrap();
        fs::write(dir.path().join("file"), "content").unwrap();
        fs::hard_link(dir.path().join("file"), dir.path().join("alias")).unwrap();
        let workspace = Workspace::open(dir.path(), vec![]).unwrap();
        for name in [
            "../file",
            ".env",
            "file",
            "alias",
            "file:stream",
            "dir\\file",
        ] {
            assert!(workspace.read(name).is_err(), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_parents() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/tmp", dir.path().join("linked")).unwrap();
        let workspace = Workspace::open(dir.path(), vec![]).unwrap();
        assert!(workspace.resolve("linked/new", true).is_err());
    }

    #[test]
    fn search_skips_protected_and_hard_links_and_paginates() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".env"), "needle secret\n").unwrap();
        fs::write(
            dir.path().join("one.rs"),
            "needle line 1\nother\nneedle line 3\n",
        )
        .unwrap();
        fs::write(dir.path().join("two.rs"), "needle two\n").unwrap();
        fs::hard_link(dir.path().join("two.rs"), dir.path().join("alias.rs")).unwrap();
        let workspace = Workspace::open(dir.path(), vec![]).unwrap();
        let cancel = Cancel::default();
        let first = workspace
            .search(&json!({"query":"needle","limit":2,"offset":0}), &cancel)
            .unwrap();
        assert_eq!(first["matches"].as_array().unwrap().len(), 2);
        assert!(first["next_offset"].is_number());
        for item in first["matches"].as_array().unwrap() {
            assert_eq!(item["path"], "one.rs");
        }
        let page2 = workspace
            .search(&json!({"query":"needle","limit":2,"offset":1}), &cancel)
            .unwrap();
        assert_eq!(page2["matches"].as_array().unwrap().len(), 1);
        assert_eq!(page2["matches"][0]["path"], "one.rs");
        assert_eq!(page2["matches"][0]["line"], 3);
        assert!(page2["next_offset"].is_null());
    }
}
