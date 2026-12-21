//! Install only verified upstream files, with explicit permission before network access.
use crate::updates;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::Path,
    process::Command,
    time::Duration,
};

struct Asset {
    name: &'static str,
    override_var: &'static str,
    url: &'static str,
    size: u64,
    archive: Option<&'static str>,
    digest: &'static str,
}

const ASSETS: [Asset; 3] = [
    Asset {
        name: "libmpv-2.dll",
        override_var: "STILL_MPV",
        url: "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z",
        size: 32_156_873,
        archive: Some("9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5"),
        digest: "0cdea144d82472c0fa7b74e6184d30cbea123d2bcad9f4f8dec9bded4fccb62a",
    },
    Asset {
        name: "yt-dlp.exe",
        override_var: "STILL_YT_DLP",
        url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.exe",
        size: 23_676_803,
        archive: None,
        digest: "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6",
    },
    Asset {
        name: "deno.exe",
        override_var: "STILL_DENO",
        url: "https://github.com/denoland/deno/releases/download/v2.9.9/deno-x86_64-pc-windows-msvc.zip",
        size: 44_360_302,
        archive: Some("efdeb5d780faba02b4af2dddaaae6b360c188f97f0e43774df56e0240b7aeade"),
        digest: "0c4af03c7512cd49fb3133539a75d4df13359ea4dc60fbf0029c8303ec061b88",
    },
];

fn verified(path: &Path, digest: &str) -> Result<bool> {
    if !path.try_exists()? {
        return Ok(false);
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.file_attributes() & 0x400 == 0,
        "Invalid runtime file {}",
        path.display()
    );
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()) == digest)
}

async fn install(client: &reqwest::Client, lib: &Path, asset: &Asset) -> Result<()> {
    let stage = tempfile::Builder::new().prefix(".setup-").tempdir_in(lib)?;
    let target = stage.path().join(asset.name);
    let download = if asset.archive.is_some() {
        stage.path().join("download")
    } else {
        target.clone()
    };
    let mut response = client
        .get(asset.url)
        .timeout(Duration::from_secs(300))
        .send()
        .await?
        .error_for_status()?;
    let mut output = File::create_new(&download)?;
    let mut length = 0;
    while let Some(bytes) = response.chunk().await? {
        length += bytes.len() as u64;
        ensure!(length <= asset.size, "Unexpected download size.");
        output.write_all(&bytes)?;
    }
    output.sync_all()?;
    drop(output);
    ensure!(length == asset.size, "Incomplete download.");
    if let Some(digest) = asset.archive {
        ensure!(verified(&download, digest)?, "Archive checksum mismatch.");
        let status = Command::new(updates::system_dir()?.join("tar.exe"))
            .current_dir(stage.path())
            .args(["-xf", "download", asset.name])
            .creation_flags(0x0800_0000)
            .status()
            .context("Windows tar.exe is required to unpack the runtime.")?;
        ensure!(
            status.success(),
            "Windows tar could not extract {}. See the manual setup instructions.",
            asset.name
        );
    }
    ensure!(verified(&target, asset.digest)?, "File checksum mismatch.");
    fs::rename(target, lib.join(asset.name))?;
    Ok(())
}

fn missing(lib: &Path, respect_overrides: bool) -> Result<Vec<&'static Asset>> {
    if lib.try_exists()? {
        let meta = lib.symlink_metadata()?;
        ensure!(
            meta.is_dir() && meta.file_attributes() & 0x400 == 0,
            "The lib folder must be a regular directory."
        );
    }
    let mut needed = Vec::new();
    for asset in &ASSETS {
        if respect_overrides && std::env::var_os(asset.override_var).is_some() {
            crate::runtime::file(asset.override_var, asset.name)?;
        } else if !verified(&lib.join(asset.name), asset.digest)? {
            needed.push(asset);
        }
    }
    Ok(needed)
}

pub(crate) fn ensure_runtime() -> Result<bool> {
    let lib = std::env::current_exe()?.with_file_name("lib");
    let needed = missing(&lib, true)?;
    if needed.is_empty() {
        return Ok(true);
    }
    let names = needed.iter().map(|a| a.name).collect::<Vec<_>>().join(", ");
    let mb = needed
        .iter()
        .map(|a| a.size)
        .sum::<u64>()
        .div_ceil(1_000_000);
    let answer = rfd::MessageDialog::new()
        .set_title("still. · Playback setup")
        .set_description(format!(
            "Download and verify {names} ({mb} MB) from the projects’ GitHub releases?\n\nMissing or mismatched files in {} will be installed or replaced. Your library is unchanged. The player will open when setup finishes.",
            lib.display()))
        .set_buttons(rfd::MessageButtons::YesNo).show();
    if answer != rfd::MessageDialogResult::Yes {
        return Ok(false);
    }
    fs::create_dir_all(&lib).context("Extract still. into a writable folder.")?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let client = updates::client()?;
            for asset in missing(&lib, true)? {
                ensure!(
                    needed.iter().any(|a| a.name == asset.name),
                    "Runtime files changed. Restart still."
                );
                install(&client, &lib, asset).await.map_err(|e| {
                    anyhow::anyhow!(
                        "Could not install {}. Restart still. to retry.\n{}",
                        asset.name,
                        e
                    )
                })?;
            }
            Ok::<_, anyhow::Error>(())
        })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_corrupt_files_require_consent() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        assert_eq!(missing(tmp.path(), false)?.len(), 3);
        let path = tmp.path().join("deno.exe");
        fs::write(&path, b"bad")?;
        assert_eq!(missing(tmp.path(), false)?.len(), 3);
        assert_eq!(fs::read(&path)?, b"bad");
        assert!(verified(&path, &format!("{:x}", Sha256::digest(b"bad")))?);
        assert!(missing(&path, false).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "Downloads the three pinned runtime files from GitHub into a temporary folder"]
    fn upstream_runtime_roundtrip() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let client = updates::client()?;
                for asset in &ASSETS {
                    install(&client, tmp.path(), asset)
                        .await
                        .with_context(|| asset.name)?;
                }
                Ok::<_, anyhow::Error>(())
            })?;
        assert!(missing(tmp.path(), false)?.is_empty());
        Ok(())
    }
}
