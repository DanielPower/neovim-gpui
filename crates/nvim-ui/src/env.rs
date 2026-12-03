//! Finding `nvim` and the environment to run it in.
//!
//! An app started from the macOS Finder or Dock (or a Linux desktop launcher)
//! doesn't inherit the user's shell setup: `PATH` is often just
//! `/usr/bin:/bin:/usr/sbin:/sbin`. Homebrew's `nvim`, and the language
//! servers and tools a Neovim config expects on `PATH`, are then missing. Like
//! other editors, we ask the user's login shell for its environment.
//!
//! We never drop what we were started with, though: the app can be started
//! without a terminal from a shell too (`nohup`, `setsid`, tmux `run-shell`, a
//! script), with a virtualenv, `nix develop` or direnv set up. So the login
//! shell only fills in what the inherited environment lacks (see [`merge`]),
//! and `$NVIM_GPUI_NO_LOGIN_SHELL` skips it altogether.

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

/// Set (to anything but `0` or nothing) to run Neovim in the environment the
/// app was started with, without asking the login shell.
pub const OPT_OUT_VAR: &str = "NVIM_GPUI_NO_LOGIN_SHELL";

/// Path lists: the inherited entries stay first, in order, and the login
/// shell's are added after them. Only `PATH`: it's what finds language
/// servers and tools, and appending to it can't change which one is found
/// when the inherited `PATH` has it. (Library and data paths can, and keep
/// their inherited value as everything else does.)
const PATH_LISTS: &[&str] = &["PATH"];

/// Variables that describe the login shell itself, not the user's setup, so
/// they're never taken from it.
const SHELL_ONLY: &[&str] = &["_", "PWD", "OLDPWD", "SHLVL"];

/// Which environment Neovim runs in, and why. Shown by
/// `:checkhealth neovim_gpui`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvSource {
    /// The environment the app was started with, as it is. `reason` says why
    /// the login shell wasn't asked.
    Inherited { reason: String },
    /// `$NVIM_GPUI_NO_LOGIN_SHELL` is set: the inherited environment, as it is.
    OptedOut,
    /// The inherited environment, with what it lacked filled in from the login
    /// shell: the variables in `added`, and the `PATH` entries in `appended`.
    Merged {
        added: Vec<String>,
        appended: Vec<String>,
    },
    /// The login shell was asked but couldn't say (it failed or took too
    /// long), so the inherited environment, as it is.
    ShellFailed { error: String },
}

/// Where Neovim's environment came from: see [`choose`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvReport {
    pub source: EnvSource,
    /// The shell asked, if one was.
    pub shell: Option<String>,
    /// How long it took to answer (or to fail).
    pub elapsed: Option<Duration>,
}

/// Whether we were started outside a terminal, so the environment may lack
/// the user's shell setup.
pub fn launched_outside_terminal() -> bool {
    use std::io::IsTerminal;
    !std::io::stdin().is_terminal() && !std::io::stdout().is_terminal()
}

/// Whether `$NVIM_GPUI_NO_LOGIN_SHELL` asks us to leave the login shell alone.
pub fn opted_out() -> bool {
    std::env::var_os(OPT_OUT_VAR).is_some_and(|v| !v.is_empty() && v != "0")
}

/// The variables to set for Neovim on top of `inherited` (the environment it
/// would otherwise get), and why. `login` asks the login shell; it's only
/// called when we're `outside_terminal` and not `opted_out`.
pub fn choose(
    opted_out: bool,
    outside_terminal: bool,
    inherited: &[(OsString, OsString)],
    login: impl FnOnce() -> Result<Vec<(OsString, OsString)>, String>,
) -> (Vec<(OsString, OsString)>, EnvSource) {
    if opted_out {
        return (Vec::new(), EnvSource::OptedOut);
    }
    if !outside_terminal {
        let reason = if cfg!(windows) {
            "Windows has no login shell to ask"
        } else {
            "started from a terminal"
        }
        .to_string();
        return (Vec::new(), EnvSource::Inherited { reason });
    }
    match login() {
        Ok(vars) => {
            let merged = merge(inherited, vars);
            let source = EnvSource::Merged {
                added: merged.added,
                appended: merged.appended,
            };
            (merged.set, source)
        }
        Err(error) => (Vec::new(), EnvSource::ShellFailed { error }),
    }
}

/// What [`merge`] changes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Merged {
    /// The variables to set on top of the inherited environment.
    pub set: Vec<(OsString, OsString)>,
    /// The names of variables the inherited environment lacked.
    pub added: Vec<String>,
    /// The `PATH` entries added after the inherited ones.
    pub appended: Vec<String>,
}

/// Fill in what `inherited` lacks from `login`, the login shell's environment.
/// A variable `inherited` has keeps its value, even an empty one, except a
/// path list (`PATH`), which gets the login shell's entries it doesn't have
/// appended.
pub fn merge(inherited: &[(OsString, OsString)], login: Vec<(OsString, OsString)>) -> Merged {
    let mut merged = Merged::default();
    let get = |name: &OsStr| {
        inherited
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    };
    for (name, value) in login {
        let name_str = name.to_string_lossy();
        if SHELL_ONLY.contains(&&*name_str) || merged.set.iter().any(|(k, _)| *k == name) {
            continue;
        }
        let Some(have) = get(&name) else {
            merged.added.push(name_str.into_owned());
            merged.set.push((name, value));
            continue;
        };
        if !PATH_LISTS.contains(&&*name_str) {
            continue;
        }
        let have_dirs: Vec<PathBuf> = std::env::split_paths(have).collect();
        let mut extra: Vec<PathBuf> = Vec::new();
        for dir in std::env::split_paths(&value) {
            if !dir.as_os_str().is_empty() && !have_dirs.contains(&dir) && !extra.contains(&dir) {
                extra.push(dir);
            }
        }
        if extra.is_empty() {
            continue;
        }
        let Ok(tail) = std::env::join_paths(&extra) else {
            continue;
        };
        let mut joined = have.clone();
        if !joined.is_empty() {
            joined.push(if cfg!(windows) { ";" } else { ":" });
        }
        joined.push(tail);
        merged
            .appended
            .extend(extra.iter().map(|d| d.to_string_lossy().into_owned()));
        merged.set.push((name, joined));
    }
    merged
}

/// The user's login shell: `$SHELL`, or `/bin/sh`.
pub fn login_shell() -> OsString {
    std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

/// The environment of the login shell `shell` (`$SHELL -l -i`), or why it
/// couldn't be read in time. Interactive too, since many people set `PATH` in
/// `.zshrc` or `.bashrc` rather than a profile.
pub fn login_shell_env(shell: &OsStr) -> Result<Vec<(OsString, OsString)>, String> {
    if cfg!(windows) {
        return Err("there's no login shell to ask on Windows".into());
    }
    let shell_name = Path::new(shell).display().to_string();
    let script = format!("printf '%s' '{MARKER}'; /usr/bin/env -0; printf '%s' '{END_MARKER}'");
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("could not run {shell_name}: {err}"))?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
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
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{shell_name} took longer than {}s to report its environment",
                    SHELL_TIMEOUT.as_secs()
                ));
            }
        }
    }
    let left = SHELL_TIMEOUT.saturating_sub(started.elapsed());
    let Ok(out) = rx.recv_timeout(left.max(Duration::from_millis(500))) else {
        return Err(format!(
            "{shell_name} did not finish reporting its environment"
        ));
    };
    parse_env(&out).ok_or_else(|| format!("could not read the environment of {shell_name}"))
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

    fn vars(list: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        list.iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    #[test]
    fn inherited_values_win_and_missing_ones_are_filled_in() {
        let inherited = vars(&[
            ("VIRTUAL_ENV", "/proj/.venv"),
            ("EMPTY", ""),
            ("HOME", "/h"),
        ]);
        let login = vars(&[
            ("VIRTUAL_ENV", "/other"),
            ("EMPTY", "login"),
            ("HOME", "/h"),
            ("CARGO_HOME", "/h/.cargo"),
            ("PWD", "/h"),
            ("SHLVL", "2"),
            ("_", "/usr/bin/env"),
        ]);
        let merged = merge(&inherited, login);
        assert_eq!(merged.set, vars(&[("CARGO_HOME", "/h/.cargo")]));
        assert_eq!(merged.added, ["CARGO_HOME"]);
        assert!(merged.appended.is_empty());
    }

    #[test]
    fn the_last_inherited_value_counts() {
        // `SpawnConfig::env` comes after our own environment.
        let inherited = vars(&[("X", "ours"), ("X", "config")]);
        assert_eq!(
            merge(&inherited, vars(&[("X", "login")])),
            Merged::default()
        );
    }

    #[test]
    #[cfg(unix)]
    fn path_keeps_inherited_entries_first_and_appends_new_ones_once() {
        let inherited = vars(&[("PATH", "/proj/.venv/bin:/usr/bin:/bin:/usr/bin")]);
        let login = vars(&[(
            "PATH",
            "/h/.cargo/bin:/usr/bin::/opt/x/bin:/h/.cargo/bin:/bin",
        )]);
        let merged = merge(&inherited, login);
        assert_eq!(
            merged.set,
            vars(&[(
                "PATH",
                "/proj/.venv/bin:/usr/bin:/bin:/usr/bin:/h/.cargo/bin:/opt/x/bin"
            )])
        );
        assert_eq!(merged.appended, ["/h/.cargo/bin", "/opt/x/bin"]);
        assert!(merged.added.is_empty());

        // Nothing new: PATH is left alone.
        let login = vars(&[("PATH", "/usr/bin:/bin")]);
        assert_eq!(merge(&inherited, login), Merged::default());
        // An empty inherited PATH gets the login shell's entries.
        let merged = merge(&vars(&[("PATH", "")]), vars(&[("PATH", "/a:/b")]));
        assert_eq!(merged.set, vars(&[("PATH", "/a:/b")]));
        // No inherited PATH: the login shell's, whole.
        let merged = merge(&[], vars(&[("PATH", "/a::/a")]));
        assert_eq!(merged.set, vars(&[("PATH", "/a::/a")]));
        assert_eq!(merged.added, ["PATH"]);
    }

    #[test]
    fn other_path_lists_keep_their_inherited_value() {
        let inherited = vars(&[("LD_LIBRARY_PATH", "/nix/lib")]);
        let login = vars(&[("LD_LIBRARY_PATH", "/usr/lib")]);
        assert_eq!(merge(&inherited, login), Merged::default());
    }

    #[test]
    fn an_empty_login_shell_changes_nothing() {
        let inherited = vars(&[("PATH", "/usr/bin")]);
        assert_eq!(merge(&inherited, Vec::new()), Merged::default());
    }

    #[test]
    #[cfg(unix)]
    fn choose_says_why() {
        let inherited = vars(&[("PATH", "/venv/bin"), ("A", "1")]);
        let never = || -> Result<Vec<(OsString, OsString)>, String> {
            panic!("the login shell must not be asked")
        };
        assert_eq!(
            choose(true, true, &inherited, never),
            (Vec::new(), EnvSource::OptedOut)
        );
        let (set, source) = choose(false, false, &inherited, never);
        assert!(set.is_empty());
        assert!(matches!(source, EnvSource::Inherited { .. }));
        assert_eq!(
            choose(false, true, &inherited, || Err("timed out".into())),
            (
                Vec::new(),
                EnvSource::ShellFailed {
                    error: "timed out".into()
                }
            )
        );
        let (set, source) = choose(false, true, &inherited, || {
            Ok(vars(&[("PATH", "/usr/bin"), ("A", "2"), ("B", "3")]))
        });
        assert_eq!(set, vars(&[("PATH", "/venv/bin:/usr/bin"), ("B", "3")]));
        assert_eq!(
            source,
            EnvSource::Merged {
                added: vec!["B".into()],
                appended: vec!["/usr/bin".into()],
            }
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_shell_that_fails_is_reported() {
        let err = login_shell_env(OsStr::new("/nonexistent/shell")).unwrap_err();
        assert!(err.contains("could not run /nonexistent/shell"), "{err}");
        // Runs, but prints no environment.
        let err = login_shell_env(OsStr::new("/bin/false")).unwrap_err();
        assert!(err.contains("could not read"), "{err}");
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
