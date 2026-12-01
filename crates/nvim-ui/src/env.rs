//! Finding `nvim` and the environment to run it in.
//!
//! An app started from the macOS Finder or Dock (or a Linux desktop launcher)
//! doesn't inherit the user's shell setup: `PATH` is often just
//! `/usr/bin:/bin:/usr/sbin:/sbin`. Homebrew's `nvim`, and the language
//! servers and tools a Neovim config expects on `PATH`, are then missing. Like
//! other editors, we ask the user's login shell for its environment and run
//! Neovim in that.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long to wait for the login shell before giving up on it.
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);

const MARKER: &str = "__NEOVIM_GPUI_ENV__";
/// Printed after the environment, so reading can stop without waiting for
/// EOF.
const END_MARKER: &str = "__NEOVIM_GPUI_ENV_END__";

/// Whether we were started outside a terminal, so the environment is probably
/// not the user's shell environment.
pub fn launched_outside_terminal() -> bool {
    use std::io::IsTerminal;
    !std::io::stdin().is_terminal() && !std::io::stdout().is_terminal()
}

/// The environment of the user's login shell (`$SHELL -l -i`), or `None` if it
/// couldn't be read in time. Interactive too, since many people set `PATH` in
/// `.zshrc` or `.bashrc` rather than a profile.
pub fn login_shell_env() -> Option<Vec<(OsString, OsString)>> {
    if cfg!(windows) {
        return None;
    }
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
    let script = format!("printf '%s' '{MARKER}'; /usr/bin/env -0; printf '%s' '{END_MARKER}'");
    let mut child = Command::new(&shell)
        .args(["-l", "-i", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| log::warn!("could not run {}: {err}", shell.display()))
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read up to the end marker rather than EOF: a daemon the rc files
    // start can keep stdout open long after the shell exits.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0; 8192];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
            }
            if out.ends_with(END_MARKER.as_bytes()) {
                break;
            }
        }
        let _ = tx.send(out);
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < SHELL_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => {
                log::warn!(
                    "{} took too long to report its environment",
                    shell.display()
                );
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let left = SHELL_TIMEOUT.saturating_sub(started.elapsed());
    let Ok(out) = rx.recv_timeout(left.max(Duration::from_millis(500))) else {
        log::warn!(
            "{} did not finish reporting its environment",
            shell.display()
        );
        return None;
    };
    let env = parse_env(&out);
    if env.is_none() {
        log::warn!("could not read the environment of {}", shell.display());
    }
    env
}

/// Parse `env -0` output that follows [`MARKER`] (anything a shell's startup
/// files print comes before it).
fn parse_env(out: &[u8]) -> Option<Vec<(OsString, OsString)>> {
    let start = find(out, MARKER.as_bytes())? + MARKER.len();
    let out = &out[start..];
    let out = out.strip_suffix(END_MARKER.as_bytes()).unwrap_or(out);
    let vars = out
        .split(|&b| b == 0)
        .filter_map(|entry| {
            let eq = entry.iter().position(|&b| b == b'=')?;
            let (k, v) = (&entry[..eq], &entry[eq + 1..]);
            (!k.is_empty()).then(|| (bytes_to_os(k), bytes_to_os(v)))
        })
        .collect::<Vec<_>>();
    (!vars.is_empty()).then_some(vars)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(unix)]
fn bytes_to_os(b: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStrExt;
    OsStr::from_bytes(b).to_os_string()
}

#[cfg(not(unix))]
fn bytes_to_os(b: &[u8]) -> OsString {
    String::from_utf8_lossy(b).into_owned().into()
}

/// Folders where people's `nvim` commonly lives, searched after `PATH`.
#[cfg(windows)]
fn fallback_dirs() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let mut dirs = Vec::new();
    // The MSI installer, then winget, Scoop and Chocolatey.
    for base in [var("ProgramFiles"), var("ProgramFiles(x86)")]
        .into_iter()
        .flatten()
    {
        dirs.push(base.join("Neovim").join("bin"));
    }
    if let Some(local) = var("LOCALAPPDATA") {
        dirs.push(local.join("Microsoft").join("WinGet").join("Links"));
        dirs.push(local.join("Programs").join("Neovim").join("bin"));
    }
    if let Some(home) = var("USERPROFILE") {
        dirs.push(home.join("scoop").join("shims"));
    }
    if let Some(choco) = var("ChocolateyInstall") {
        dirs.push(choco.join("bin"));
    }
    dirs
}

/// Folders where people's `nvim` commonly lives, searched after `PATH`.
#[cfg(not(windows))]
fn fallback_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/nix/var/nix/profiles/default/bin",
        "/run/current-system/sw/bin",
        "/snap/bin",
        "/usr/bin",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel in [
            ".local/bin",
            ".local/share/bob/nvim-bin",
            ".nix-profile/bin",
            "bin",
        ] {
            dirs.push(home.join(rel));
        }
    }
    dirs
}

/// Resolve `program` to a path to run. A bare name (`nvim`) is looked up in
/// `path` (a `PATH` value), then in common install folders. Anything with a
/// slash is used as given. On failure, returns the folders searched.
pub fn find_program(program: &Path, path: Option<&OsStr>) -> Result<PathBuf, Vec<PathBuf>> {
    if program.components().count() > 1 || program.is_absolute() {
        return if program.exists() {
            Ok(program.to_path_buf())
        } else {
            Err(Vec::new())
        };
    }
    let mut searched = Vec::new();
    let dirs = path
        .map(|p| std::env::split_paths(p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(fallback_dirs());
    for dir in dirs {
        if dir.as_os_str().is_empty() || searched.contains(&dir) {
            continue;
        }
        let candidate = dir.join(program);
        if is_executable(&candidate) {
            return Ok(candidate);
        }
        // `nvim` names `nvim.exe` on Windows.
        if cfg!(windows) && candidate.extension().is_none() {
            let exe = candidate.with_extension("exe");
            if is_executable(&exe) {
                return Ok(exe);
            }
        }
        searched.push(dir);
    }
    Err(searched)
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_after_marker_is_parsed() {
        let out = format!("motd junk\n{MARKER}PATH=/a:/b\0EMPTY=\0X=1=2\0{END_MARKER}");
        let env = parse_env(out.as_bytes()).unwrap();
        assert_eq!(
            env,
            vec![
                ("PATH".into(), "/a:/b".into()),
                ("EMPTY".into(), "".into()),
                ("X".into(), "1=2".into()),
            ]
        );
        assert!(parse_env(b"no marker").is_none());
    }

    #[test]
    #[cfg(unix)]
    fn programs_are_found_on_path_then_reported_missing() {
        let found = find_program(Path::new("sh"), Some(OsStr::new("/nonexistent:/bin")));
        assert!(found.unwrap().ends_with("sh"));
        let missing = find_program(Path::new("no-such-program-xyz"), Some(OsStr::new("/bin")));
        let searched = missing.unwrap_err();
        assert_eq!(searched[0], PathBuf::from("/bin"));
        assert!(searched.contains(&PathBuf::from("/opt/homebrew/bin")));
    }
}
