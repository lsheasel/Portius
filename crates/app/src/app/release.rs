//! Updates from GitHub: asks for the newest release, downloads the file for
//! this installation, checks it and puts it in place once Portius has quit.
//!
//! The network part is `curl`, which Windows and macOS bring along. So the
//! certificates and proxies of the system count, and Portius needs no HTTP
//! library of its own.

use portius_core::update::{Found, MAX_SETUP_BYTES, compare_versions, read_setup, valid_version};
use sha2::Digest;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Owner and name on GitHub.
pub(super) const REPO: &str = "lsheasel/portius";

/// How this Portius was installed, so which file replaces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Install {
    /// The Windows setup
    Setup,
    /// The Debian package
    Deb,
    /// The unpacked archive for Linux, in this folder
    Archive(PathBuf),
    /// The app bundle on macOS
    Bundle(PathBuf),
}

impl Install {
    /// `None`: a development build, or a place we cannot write to.
    pub(super) fn detect() -> Option<Install> {
        if cfg!(any(test, debug_assertions)) {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        if cfg!(windows) {
            return portius_core::update::Manifest::read(dir).map(|_| Install::Setup);
        }
        if cfg!(target_os = "macos") {
            let bundle = dir.parent()?.parent()?;
            // macOS runs apps straight from the disk image in a read-only place
            let fits = bundle.extension()? == "app" && writable(bundle.parent()?);
            return fits.then(|| Install::Bundle(bundle.into()));
        }
        if dir == Path::new("/usr/bin") {
            return Path::new("/var/lib/dpkg/info/portius.list")
                .exists()
                .then_some(Install::Deb);
        }
        let unpacked = dir.join("portius.desktop").is_file() && writable(dir);
        unpacked.then(|| Install::Archive(dir.into()))
    }

    /// Name of the file in a release, before and after the version.
    fn asset(&self) -> (&'static str, &'static str) {
        let arm = cfg!(target_arch = "aarch64");
        match self {
            Install::Setup => ("Portius-Setup-", ".exe"),
            Install::Deb if arm => ("portius_", "_arm64.deb"),
            Install::Deb => ("portius_", "_amd64.deb"),
            Install::Archive(_) if arm => ("portius-", "-linux-aarch64.tar.gz"),
            Install::Archive(_) => ("portius-", "-linux-x86_64.tar.gz"),
            Install::Bundle(_) => ("Portius-", "-macos.dmg"),
        }
    }

    /// The newest finished download in `dir` that is newer than `current`.
    pub(super) fn downloaded(&self, dir: &Path, current: &str) -> Option<Found> {
        let (before, after) = self.asset();
        std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let version = name.strip_prefix(before)?.strip_suffix(after)?;
                let newer = valid_version(version)
                    && compare_versions(version, current) == Ordering::Greater;
                let path = e.path();
                let whole = *self != Install::Setup || read_setup(&path).is_some();
                (newer && whole).then(|| Found {
                    version: version.to_owned(),
                    path,
                })
            })
            .max_by(|a, b| compare_versions(&a.version, &b.version))
    }

    /// Asks GitHub and downloads a newer version into `dir`. `Ok(None)`: up to date.
    pub(super) fn fetch(&self, dir: &Path, current: &str) -> Result<Option<Found>, String> {
        let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
        let out = curl(&["--max-time", "30", "--max-filesize", "4000000", &url])?;
        let Some(answer) = out else {
            return Ok(None); // nothing published yet
        };
        let Some(new) = newer_asset(&answer, self.asset(), current)? else {
            return Ok(None);
        };
        if let Some(have) = self.downloaded(dir, current)
            && have.version == new.version
            && sha256(&have.path).is_ok_and(|h| h == new.sha256)
        {
            return Ok(Some(have));
        }
        let failed = |e: std::io::Error| portius_ssh::io_text(&e);
        // Older downloads and pieces of one that broke off
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).map_err(failed)?;
        let part = dir.join("download.part");
        let target = part.to_string_lossy();
        let limit = MAX_SETUP_BYTES.to_string();
        // Gives up when nothing arrives for a minute
        let args = ["--speed-limit", "1", "--speed-time", "60", "--max-filesize"];
        let got = curl(&[&args[..], &[&limit, "--output", &target, &new.url]].concat())?;
        if got.is_none() {
            return Err("The file is missing from the release.".into());
        }
        if sha256(&part).map_err(failed)? != new.sha256 {
            let _ = std::fs::remove_file(&part);
            return Err("The download is damaged.".into());
        }
        // Only a complete, checked file gets its real name
        let (before, after) = self.asset();
        let path = dir.join(format!("{before}{}{after}", new.version));
        std::fs::rename(&part, &path).map_err(failed)?;
        Ok(Some(Found {
            version: new.version,
            path,
        }))
    }

    /// What has to be there before Portius quits for the update.
    pub(super) fn ready(&self, file: &Path) -> Result<(), String> {
        let pkexec = || {
            std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("pkexec").is_file()))
        };
        if *self == Install::Deb && !pkexec() {
            return Err(format!(
                "Install it with: sudo apt install \"{}\"",
                file.display()
            ));
        }
        Ok(())
    }

    /// Starts the installation. It waits until this process is gone and opens
    /// Portius again, also if something went wrong (then the old version).
    pub(super) fn start(&self, file: &Path) -> std::io::Result<()> {
        let (script, place, open) = match self {
            Install::Setup => {
                let dir = file.parent().unwrap_or(file);
                let mut setup = Command::new(file);
                return setup
                    .args(["--update", "--after-app"])
                    .current_dir(dir)
                    .spawn()
                    .map(drop);
            }
            Install::Deb => (DEB, Path::new("/"), "/usr/bin/portius".into()),
            Install::Archive(dir) => (ARCHIVE, dir.as_path(), dir.join("portius")),
            Install::Bundle(app) => (BUNDLE, app.as_path(), PathBuf::from("/usr/bin/open")),
        };
        run_script(script, std::process::id(), file, place, &open).map(drop)
    }
}

// $1 process to wait for, $2 the download, $3 the place, $4 what opens Portius
const DEB: &str = r#"
pkexec /usr/bin/apt-get install -y "$2"
exec "$4"
"#;
const ARCHIVE: &str = r#"
new=$(mktemp -d "$3/.update-XXXXXX") &&
    tar -xzf "$2" -C "$new" --strip-components=1 &&
    test -x "$new/portius" &&
    mv -f "$new"/* "$3/"
rm -rf "$new"
exec "$4"
"#;
const BUNDLE: &str = r#"
disk=$(mktemp -d)
rm -rf "$3.new" "$3.old"
hdiutil attach -nobrowse -readonly -mountpoint "$disk" "$2" &&
    ditto "$disk/Portius.app" "$3.new" &&
    mv "$3" "$3.old" &&
    { mv "$3.new" "$3" || mv "$3.old" "$3"; }
hdiutil detach "$disk"
rm -rf "$3.new" "$3.old"
exec "$4" "$3"
"#;

fn run_script(
    script: &str,
    wait_for: u32,
    file: &Path,
    place: &Path,
    open: &Path,
) -> std::io::Result<std::process::Child> {
    let wait = "while kill -0 \"$1\" 2>/dev/null; do sleep 0.1; done\n";
    Command::new("/bin/sh")
        .args(["-c", &format!("{wait}{script}"), "portius-update"])
        .arg(wait_for.to_string())
        .args([file, place, open])
        .current_dir("/")
        .spawn()
}

struct Asset {
    version: String,
    url: String,
    sha256: String,
}

/// Picks our file from the answer of GitHub, if the release is newer.
fn newer_asset(
    answer: &[u8],
    (before, after): (&str, &str),
    current: &str,
) -> Result<Option<Asset>, String> {
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
        assets: Vec<File>,
    }
    #[derive(serde::Deserialize)]
    struct File {
        name: String,
        browser_download_url: String,
        digest: Option<String>,
    }
    let release: Release =
        serde_json::from_slice(answer).map_err(|_| "GitHub sent an unexpected answer.")?;
    let version = release.tag_name.trim_start_matches('v');
    if !valid_version(version) || compare_versions(version, current) != Ordering::Greater {
        return Ok(None);
    }
    let name = format!("{before}{version}{after}");
    let file = release
        .assets
        .into_iter()
        .find(|a| a.name == name)
        .ok_or_else(|| format!("Version {version} has no file for this system."))?;
    let ours = format!("https://github.com/{REPO}/releases/download/");
    let sha256 = file
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64)
        .ok_or("The release has no checksum.")?
        .to_lowercase();
    // GitHub does not care about upper and lower case in the name
    let url = file.browser_download_url;
    if !url.to_lowercase().starts_with(&ours) {
        return Err("The download is not from the Portius project.".into());
    }
    Ok(Some(Asset {
        version: version.to_owned(),
        url,
        sha256,
    }))
}

/// Output of curl. `None`: the server says there is no such thing (404).
fn curl(args: &[&str]) -> Result<Option<Vec<u8>>, String> {
    let program = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root).join("System32").join("curl.exe")
    } else if cfg!(target_os = "macos") {
        "/usr/bin/curl".into()
    } else {
        "curl".into()
    };
    let mut c = Command::new(program);
    // -q: the user's own .curlrc must not loosen anything. HTTPS only, also
    // after a redirect
    c.args(["-q", "--silent", "--show-error", "--fail", "--location"])
        .args(["--proto", "=https", "--proto-redir", "=https", "--tlsv1.2"])
        .args(["--connect-timeout", "20", "--user-agent", "Portius"])
        .args(args);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut c, CREATE_NO_WINDOW);
    }
    let out = c
        .output()
        .map_err(|e| format!("curl could not be started: {}", portius_ssh::io_text(&e)))?;
    if out.status.success() {
        return Ok(Some(out.stdout));
    }
    let text = String::from_utf8_lossy(&out.stderr);
    if out.status.code() == Some(22) && text.contains("404") {
        return Ok(None);
    }
    Err(match out.status.code() {
        Some(5..=7) => "GitHub cannot be reached.".into(),
        Some(22) if text.contains("403") || text.contains("429") => {
            "GitHub gets too many questions from this network. Try again later.".into()
        }
        Some(28) => "GitHub does not answer.".into(),
        _ => portius_core::validate::sanitize_display(text.trim()),
    })
}

fn sha256(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hash = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match file.read(&mut buf)? {
            0 => break,
            n => hash.update(&buf[..n]),
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(unix)]
fn writable(dir: &Path) -> bool {
    rustix::fs::access(dir, rustix::fs::Access::WRITE_OK).is_ok()
}

#[cfg(windows)]
fn writable(_: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "4fd0bf8b248d6a2c9f8a2701af24241e577d0995c5bba6cdcc2e4cf81ed13cac";

    fn answer(tag: &str, name: &str, url: &str, digest: Option<&str>) -> Vec<u8> {
        serde_json::json!({
            "tag_name": tag,
            "assets": [
                { "name": "SHA256SUMS.txt", "browser_download_url": "x", "digest": null },
                { "name": name, "browser_download_url": url, "digest": digest },
            ],
        })
        .to_string()
        .into_bytes()
    }

    fn temp(name: &str) -> PathBuf {
        let id = portius_core::model::Id::new();
        let dir = std::env::temp_dir().join(format!("portius-{name}-{}", id.as_str()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_a_newer_release_with_our_file_counts() {
        let asset = Install::Setup.asset();
        let name = "Portius-Setup-0.3.0.exe";
        let url =
            "https://github.com/lsheasel/Portius/releases/download/v0.3.0/Portius-Setup-0.3.0.exe";
        let digest = format!("sha256:{HASH}");
        let good = answer("v0.3.0", name, url, Some(&digest));
        let a = newer_asset(&good, asset, "0.2.0").unwrap().unwrap();
        assert_eq!((a.version.as_str(), a.sha256.as_str()), ("0.3.0", HASH));
        for current in ["0.3.0", "0.10.0"] {
            assert!(newer_asset(&good, asset, current).unwrap().is_none());
        }
        let error = |answer: &[u8]| newer_asset(answer, asset, "0.2.0").err().unwrap();
        assert!(error(&answer("v0.3.0", name, url, None)).contains("checksum"));
        assert!(error(&answer("v0.3.0", "other.exe", url, Some(&digest))).contains("no file"));
        for foreign in [
            "https://github.com/someone/portius/releases/download/v0.3.0/x.exe",
            "http://github.com/lsheasel/portius/releases/download/v0.3.0/x.exe",
        ] {
            let e = error(&answer("v0.3.0", name, foreign, Some(&digest)));
            assert!(e.contains("not from"), "{e}");
        }
        assert!(error(b"<html>").contains("unexpected"));
        // A tag never ends up in a path
        let odd = answer("v../../x", name, url, Some(&digest));
        assert!(newer_asset(&odd, asset, "0.2.0").unwrap().is_none());
    }

    #[test]
    fn finished_downloads_are_found_again() {
        let dir = temp("downloads");
        let archive = Install::Archive(dir.clone());
        let (before, after) = archive.asset();
        for v in ["0.1.0", "0.3.0", "0.10.0", "x"] {
            std::fs::write(dir.join(format!("{before}{v}{after}")), "x").unwrap();
        }
        std::fs::write(dir.join("download.part"), "x").unwrap();
        assert_eq!(archive.downloaded(&dir, "0.2.0").unwrap().version, "0.10.0");
        assert!(archive.downloaded(&dir, "0.10.0").is_none());
        // A cut-off setup is not offered
        std::fs::write(dir.join("Portius-Setup-0.3.0.exe"), "MZ").unwrap();
        assert!(Install::Setup.downloaded(&dir, "0.2.0").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checksums_are_right() {
        let dir = temp("sha");
        std::fs::write(dir.join("f"), "abc").unwrap();
        assert_eq!(
            sha256(&dir.join("f")).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Asks the real GitHub: `cargo test github_answers -- --ignored`
    #[test]
    #[ignore]
    fn github_answers() {
        let url = "https://api.github.com/repos/cli/cli/releases/latest";
        let text = curl(&[url]).unwrap().unwrap();
        // The answer has the fields we read, only the project is a different one
        let e = newer_asset(&text, Install::Setup.asset(), "0.1.0").err();
        assert!(e.unwrap().contains("has no file for this system"));
        let missing = "https://api.github.com/repos/cli/cli/releases/tags/nope";
        assert!(curl(&[missing]).unwrap().is_none());
        assert!(curl(&["http://example.com"]).is_err(), "HTTPS only");
        // A download, with the checksum GitHub gives for it
        let dir = temp("github");
        let d: serde_json::Value = serde_json::from_slice(&text).unwrap();
        let mut sums = d["assets"].as_array().unwrap().iter();
        let sums = sums.find(|a| a["name"].as_str().unwrap().ends_with("checksums.txt"));
        let sums = sums.unwrap();
        let file = dir.join("sums");
        let url = sums["browser_download_url"].as_str().unwrap();
        curl(&["--output", &file.to_string_lossy(), url])
            .unwrap()
            .unwrap();
        assert_eq!(format!("sha256:{}", sha256(&file).unwrap()), sums["digest"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn script(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn an_archive_replaces_the_program_and_opens_it() {
        let dir = temp("archive");
        let (place, new) = (dir.join("my app"), dir.join("portius-0.3.0"));
        std::fs::create_dir_all(&place).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        script(&place.join("portius"), "#!/bin/sh\necho old > opened\n");
        let opened = place.join("opened");
        let text = format!("#!/bin/sh\necho new > '{}'\n", opened.display());
        script(&new.join("portius"), &text);
        std::fs::write(place.join("notes.txt"), "mine").unwrap();
        let file = dir.join("new.tar.gz");
        let tar = Command::new("tar")
            .args(["-czf".as_ref(), file.as_os_str(), "-C".as_ref()])
            .args([dir.as_os_str(), "portius-0.3.0".as_ref()])
            .status();
        assert!(tar.unwrap().success());
        // Waits for the old process
        let mut old = Command::new("sleep").arg("0.3").spawn().unwrap();
        let program = place.join("portius");
        let mut update = run_script(ARCHIVE, old.id(), &file, &place, &program).unwrap();
        assert!(!opened.exists());
        old.wait().unwrap();
        assert!(update.wait().unwrap().success());
        assert_eq!(std::fs::read_to_string(&opened).unwrap(), "new\n");
        assert!(place.join("notes.txt").exists());

        // A broken archive changes nothing, and Portius still opens
        std::fs::write(&file, "broken").unwrap();
        std::fs::remove_file(&opened).unwrap();
        let mut update = run_script(ARCHIVE, 0x7FFF_FFF0, &file, &place, &program).unwrap();
        update.wait().unwrap();
        assert_eq!(std::fs::read_to_string(&opened).unwrap(), "new\n");
        assert_eq!(
            std::fs::read_dir(&place).unwrap().count(),
            3,
            "no leftovers"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_disk_image_replaces_the_app() {
        let dir = temp("bundle");
        let (disk, app) = (dir.join("disk"), dir.join("Portius.app"));
        std::fs::create_dir_all(disk.join("Portius.app")).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(disk.join("Portius.app/version"), "new").unwrap();
        std::fs::write(app.join("version"), "old").unwrap();
        let file = dir.join("new.dmg");
        let made = Command::new("hdiutil")
            .args(["create", "-volname", "Portius", "-fs", "HFS+", "-srcfolder"])
            .args([&disk, &file])
            .status();
        assert!(made.unwrap().success());
        let open = Path::new("/usr/bin/true");
        let mut update = run_script(BUNDLE, 0x7FFF_FFF0, &file, &app, open).unwrap();
        assert!(update.wait().unwrap().success());
        assert_eq!(std::fs::read_to_string(app.join("version")).unwrap(), "new");
        // A broken image leaves the app as it is
        std::fs::write(&file, "broken").unwrap();
        let mut update = run_script(BUNDLE, 0x7FFF_FFF0, &file, &app, open).unwrap();
        update.wait().unwrap();
        assert_eq!(std::fs::read_to_string(app.join("version")).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
