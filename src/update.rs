use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use reqwest::{Client, redirect::Policy};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{Cursor, Read, Write},
    time::Duration,
};

const REPO: &str = "https://github.com/Thanawatttt/Zyra";
const LATEST: &str = "https://api.github.com/repos/Thanawatttt/Zyra/releases/latest";
const MAX_ARCHIVE: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

pub struct Update {
    pub version: Version,
    pub installed: bool,
}

pub fn check(install: bool) -> Result<Option<Update>> {
    let _lock = if install {
        let cache = crate::config::Paths::discover()?.cache;
        std::fs::create_dir_all(&cache)?;
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(cache.join("update.lock"))?;
        FileExt::try_lock_exclusive(&lock).context("another Zyra update is already in progress")?;
        Some(lock)
    } else {
        None
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = Client::builder()
            .https_only(true)
            .user_agent(concat!("Zyra/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(25))
            .redirect(Policy::custom(|attempt| {
                if attempt.previous().len() < 5
                    && matches!(
                        attempt.url().host_str(),
                        Some(
                            "github.com"
                                | "api.github.com"
                                | "release-assets.githubusercontent.com"
                                | "objects.githubusercontent.com"
                        )
                    )
                {
                    attempt.follow()
                } else {
                    attempt.error("unexpected release redirect")
                }
            }))
            .build()?;
        let release: Release =
            serde_json::from_slice(&download(&client, LATEST, 512 * 1024).await?)?;
        let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
        let Some(version) = stable_update(&release, &current)? else {
            return Ok(None);
        };
        if install {
            let platform = platform_asset()
                .context("prebuilt updates are available on Linux x86-64/ARM64 and Windows x64")?;
            let archive = format!("zyra-{version}-{platform}");
            ensure!(
                [&archive[..], "SHA256SUMS.txt"]
                    .iter()
                    .all(|name| release.assets.iter().any(|asset| &asset.name == name)),
                "release is missing the archive or checksum for this platform"
            );
            let base = format!("{REPO}/releases/download/v{version}");
            let manifest = download(&client, &format!("{base}/SHA256SUMS.txt"), 16 * 1024).await?;
            let bytes = download(&client, &format!("{base}/{archive}"), MAX_ARCHIVE).await?;
            verify_checksum(&manifest, &archive, &bytes)?;
            replace_executable(&bytes)?;
        }
        Ok(Some(Update {
            version,
            installed: install,
        }))
    })
}

fn stable_update(release: &Release, current: &Version) -> Result<Option<Version>> {
    let tag = release
        .tag_name
        .strip_prefix('v')
        .context("invalid Zyra release tag")?;
    let version = Version::parse(tag).context("invalid Zyra release version")?;
    Ok(
        (!release.draft && !release.prerelease && version.pre.is_empty() && version > *current)
            .then_some(version),
    )
}

fn platform_asset() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x86_64-musl.tar.gz"),
        ("linux", "aarch64") => Some("linux-aarch64-musl.tar.gz"),
        ("windows", "x86_64") => Some("windows-x86_64.zip"),
        _ => None,
    }
}

async fn download(client: &Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(reqwest::Error::without_url)?
        .error_for_status()
        .map_err(reqwest::Error::without_url)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            chunk.len() <= limit.saturating_sub(bytes.len()),
            "release download exceeds the size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn verify_checksum(manifest: &[u8], archive: &str, bytes: &[u8]) -> Result<()> {
    let manifest = std::str::from_utf8(manifest)?;
    let mut matches = manifest.lines().filter_map(|line| {
        let (checksum, name) = line.split_once(char::is_whitespace)?;
        (name.trim_start().trim_start_matches('*') == archive).then_some(checksum)
    });
    let expected = matches
        .next()
        .context("archive missing from checksum manifest")?;
    ensure!(matches.next().is_none(), "duplicate archive checksum");
    ensure!(
        expected.eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(bytes))),
        "release archive checksum mismatch"
    );
    Ok(())
}

fn replace_executable(bytes: &[u8]) -> Result<()> {
    let mut staged = tempfile::NamedTempFile::new()?;
    extract_executable(bytes, staged.as_file_mut())?;
    staged.as_file_mut().flush()?;
    staged.as_file().sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o755))?;
    }
    self_replace::self_replace(staged.path()).context("replace Zyra executable")
}

fn extract_executable(bytes: &[u8], mut out: impl Write) -> Result<()> {
    if cfg!(windows) {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes))?;
        let member = zip.by_name("zyra.exe")?;
        ensure!(member.is_file(), "invalid executable in release ZIP");
        copy_bounded(member, &mut out)
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        for member in tar.entries()? {
            let member = member?;
            if member.path()?.as_ref() == std::path::Path::new("zyra") {
                ensure!(
                    member.header().entry_type().is_file(),
                    "invalid executable in release tarball"
                );
                return copy_bounded(member, &mut out);
            }
        }
        anyhow::bail!("Zyra executable missing from release tarball")
    }
}

fn copy_bounded(input: impl Read, out: &mut impl Write) -> Result<()> {
    let written = std::io::copy(&mut input.take(MAX_ARCHIVE as u64 + 1), out)?;
    ensure!(
        written > 0 && written <= MAX_ARCHIVE as u64,
        "invalid release executable size"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_newer_stable_versions_and_matches_named_checksums() {
        let mut release = Release {
            tag_name: "v0.2.10".into(),
            draft: false,
            prerelease: false,
            assets: vec![],
        };
        let current = Version::parse("0.2.5").unwrap();
        assert_eq!(
            stable_update(&release, &current)
                .unwrap()
                .unwrap()
                .to_string(),
            "0.2.10"
        );
        release.tag_name = "v0.3.0-beta.1".into();
        assert!(stable_update(&release, &current).unwrap().is_none());
        let named = format!("{:x}  zyra.zip\n", Sha256::digest(b"fixture"));
        assert!(verify_checksum(named.as_bytes(), "zyra.zip", b"fixture").is_ok());
        assert!(verify_checksum(named.as_bytes(), "zyra.zip", b"altered").is_err());
        assert!(verify_checksum(named.as_bytes(), "other.zip", b"fixture").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn extracts_only_the_named_executable() {
        let writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar = tar::Builder::new(writer);
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "zyra", &b"test"[..]).unwrap();
        let bytes = tar.into_inner().unwrap().finish().unwrap();
        let mut extracted = Vec::new();
        extract_executable(&bytes, &mut extracted).unwrap();
        assert_eq!(extracted, b"test");
    }

    #[cfg(windows)]
    #[test]
    fn extracts_deflated_windows_executable() {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        archive
            .start_file(
                "zyra.exe",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        archive.write_all(b"test").unwrap();
        let bytes = archive.finish().unwrap().into_inner();
        let mut extracted = Vec::new();
        extract_executable(&bytes, &mut extracted).unwrap();
        assert_eq!(extracted, b"test");
    }
}
