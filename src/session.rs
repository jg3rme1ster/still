//! Optional playback credentials. Never open a browser profile or modify the
//! user's export: yt-dlp writes its cookie jar back to the supplied path.
use crate::secret::protect;
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

const FILE: &str = "youtube-session.dpapi";
const LIMIT: u64 = 512 * 1024;
const INVALID: &str = "Choose a Netscape cookies.txt file containing only YouTube cookies.";

pub fn saved(directory: &Path) -> bool {
    directory.join(FILE).is_file()
}

fn validate(text: &str, now: i64) -> Result<()> {
    let mut lines = text.lines();
    ensure!(
        matches!(lines.next(), Some("# Netscape HTTP Cookie File" | "# HTTP Cookie File")),
        INVALID
    );
    let mut login = false;
    let mut session = false;
    for line in lines {
        ensure!(!line.contains(['\r', '\0']), INVALID);
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<_> = line.split('\t').collect();
        ensure!(parts.len() == 7, INVALID);
        let domain = parts[0];
        ensure!(
            matches!(domain, ".youtube.com" | "youtube.com" | "www.youtube.com" | "music.youtube.com" | "m.youtube.com")
                && parts[1] == if domain.starts_with('.') { "TRUE" } else { "FALSE" }
                && parts[2].starts_with('/')
                && matches!(parts[3], "TRUE" | "FALSE")
                && !parts[5].is_empty(),
            INVALID
        );
        let expiry = match parts[4] {
            "" => 0,
            value => value.parse::<i64>().context(INVALID)?,
        };
        if (expiry != 0 && expiry <= now)
            || parts[6].trim().is_empty()
            || !matches!(domain, ".youtube.com" | "www.youtube.com")
            || parts[2] != "/"
        {
            continue;
        }
        login |= parts[5] == "LOGIN_INFO";
        session |= matches!(parts[5], "SAPISID" | "__Secure-3PAPISID" | "__Secure-1PAPISID");
    }
    ensure!(login && session, "No current YouTube login found. Import a fresh signed-in session.");
    Ok(())
}

pub fn import(directory: &Path, source: &Path) -> Result<()> {
    let file = File::open(source).context("Could not read the selected file.")?;
    ensure!(file.metadata()?.is_file(), INVALID);
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text).context(INVALID)?;
    ensure!(text.len() as u64 <= LIMIT, INVALID);
    let text = text.trim_start_matches('\u{feff}');
    validate(text, crate::input::now())?;
    let mut tmp = NamedTempFile::new_in(directory)?;
    tmp.write_all(&protect(text.as_bytes(), false)?)?;
    tmp.persist(directory.join(FILE)).map_err(|e| e.error)?;
    Ok(())
}

pub fn forget(directory: &Path) -> Result<()> {
    match fs::remove_file(directory.join(FILE)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => result.context("Could not remove the YouTube session."),
    }
}

// A distinct directory per request prevents a canceled yt-dlp process from
// recreating the cookie file after cleanup, or overwriting the next one.
pub struct PlaybackCopy(TempDir);

impl PlaybackCopy {
    pub fn path(&self) -> PathBuf {
        self.0.path().join("cookies.txt")
    }
}

pub fn playback_copy(directory: &Path) -> Result<Option<PlaybackCopy>> {
    let encrypted = match fs::read(directory.join(FILE)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result.context("Could not read the saved YouTube session.")?,
    };
    let bytes = protect(&encrypted, true)
        .context("Import your YouTube session again or forget it in Settings.")?;
    let text = std::str::from_utf8(&bytes).context(INVALID)?;
    validate(text, crate::input::now())?;
    let copy = PlaybackCopy(tempfile::tempdir()?);
    fs::write(copy.path(), bytes).context("Could not prepare the YouTube session.")?;
    Ok(Some(copy))
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &str = "# Netscape HTTP Cookie File\n#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tLOGIN_INFO\tfixture\n.youtube.com\tTRUE\t/\tTRUE\t4102444800\tSAPISID\tfictional\n";

    #[test]
    fn rejects_expired_anonymous_or_mixed_exports_without_echoing_values() {
        validate(SAMPLE, 123).unwrap();
        validate(&SAMPLE.replace("\t0\t", "\t\t").replace('\n', "\r\n"), 123).unwrap();
        for text in [
            SAMPLE.replace("4102444800", "122"),
            SAMPLE.replace("LOGIN_INFO", "visitor"),
            SAMPLE.replace("youtube.com", "youtube.com.example"),
            format!("{SAMPLE}.example.com\tTRUE\t/\tTRUE\t0\tother\tprivate\n"),
            format!("{SAMPLE}broken"),
            format!("{SAMPLE}# comment\r.example.com\tTRUE\t/\tTRUE\t0\tother\tprivate\n"),
        ] {
            let err = validate(&text, 123).unwrap_err().to_string();
            assert!(!err.contains("fictional") && !err.contains("private"));
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Requires yt-dlp. Uses only synthetic cookies and local metadata."]
    fn resolver_can_read_and_rewrite_the_disposable_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("export.txt");
        fs::write(&source, SAMPLE).unwrap();
        import(dir.path(), &source).unwrap();
        let copy = playback_copy(dir.path()).unwrap().unwrap();
        let info = dir.path().join("fixture.json");
        fs::write(&info, r#"{"id":"local","title":"offline","url":"https://example.invalid/audio.mp3","ext":"mp3","extractor":"generic","extractor_key":"Generic"}"#).unwrap();
        let result = std::process::Command::new(crate::runtime::file("STILL_YT_DLP", "yt-dlp.exe").unwrap())
            .args(["--ignore-config", "--no-cookies-from-browser", "--cookies"])
            .arg(copy.path())
            .args(["--simulate", "--no-cache-dir", "--load-info-json"])
            .arg(info)
            .output()
            .unwrap();
        assert!(result.status.success());
        let updated = fs::read_to_string(copy.path()).unwrap();
        assert!(updated.contains("generated by yt-dlp"));
        validate(&updated, crate::input::now()).unwrap();
        assert_eq!(fs::read_to_string(source).unwrap(), SAMPLE);
    }

    #[cfg(windows)]
    #[test]
    fn protected_session_survives_invalid_replacement_and_forgets_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = root.join("cookies.txt");
        assert!(playback_copy(root).unwrap().is_none());
        fs::write(&source, SAMPLE).unwrap();
        import(root, &source).unwrap();
        assert!(saved(root));
        assert!(!fs::read(root.join(FILE)).unwrap().windows(9).any(|s| s == b"fictional"));
        fs::write(&source, "broken").unwrap();
        assert!(import(root, &source).is_err());
        let copy = playback_copy(root).unwrap().unwrap();
        let path = copy.path();
        assert_eq!(fs::read_to_string(&path).unwrap(), SAMPLE);
        fs::write(&path, "resolver update").unwrap();
        drop(copy);
        assert!(!path.parent().unwrap().exists());
        forget(root).unwrap();
        assert!(!saved(root));
        assert!(playback_copy(root).unwrap().is_none());
        assert_eq!(fs::read_to_string(source).unwrap(), "broken");
    }
}
