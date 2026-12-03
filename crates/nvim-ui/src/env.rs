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

/// Path lists, which get the login shell's entries they lack (see
/// [`merge_path`]). Only `PATH`: it's what finds language servers and tools.
/// Library and data paths keep their inherited value, as everything else
/// does: adding to them can change what gets loaded.
const PATH_LISTS: &[&str] = &["PATH"];

/// Variables that describe the login shell itself, or the terminal its rc
/// files expect, not the user's setup, so they're never taken from it.
const SHELL_ONLY: &[&str] = &[
    "_",
    "PWD",
    "OLDPWD",
    "SHLVL",
    "TERM",
    "COLORTERM",
    "GPG_TTY",
];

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
    /// shell: the variables in `added`, and the `PATH` entries in
    /// `path_added`.
    Merged {
        added: Vec<String>,
        path_added: Vec<String>,
    },
    /// The login shell was asked but didn't answer, so the inherited
    /// environment, as it is. `error` says what happened ("timed out after
    /// 5 s", "exited with an error (exit code 1)").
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
                path_added: merged.path_added,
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
    /// The `PATH` entries only the login shell had, now added.
    pub path_added: Vec<String>,
}

/// Fill in what `inherited` lacks from `login`, the login shell's environment.
/// A variable `inherited` has keeps its value, even an empty one, except a
/// path list (`PATH`), which gets the login shell's entries it lacks (see
/// [`merge_path`]).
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
        let (dirs, path_added) = merge_path(have, &value);
        if path_added.is_empty() {
            continue;
        }
        let Ok(joined) = std::env::join_paths(&dirs) else {
            continue;
        };
        merged
            .path_added
            .extend(path_added.iter().map(|d| d.to_string_lossy().into_owned()));
        merged.set.push((name, joined));
    }
    merged
}

/// Merge the login shell's `PATH` (`login`) into the inherited one (`have`).
/// Every inherited entry stays, in its order. Each entry only the login
/// shell has goes just before the first entry after it in the login `PATH`
/// that the inherited one has too, or at the end if none does. So a desktop
/// launcher's bare `/usr/bin:/bin` gets the login shell's order
/// (`~/.local/bin`, Homebrew and nvm before `/usr/bin`), while a terminal's
/// `PATH`, which has the login entries already, stays exactly as it was,
/// venv or `nix develop` prefix first. The login shell starts from the
/// system's default `PATH` ([`default_path`]), so what its rc files put in
/// front lands after a venv we were started with, not before it. Where the
/// two order shared entries differently, ours wins. Returns the merged
/// entries and the ones added.
fn merge_path(have: &OsStr, login: &OsStr) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let inherited: Vec<PathBuf> = if have.is_empty() {
        Vec::new()
    } else {
        std::env::split_paths(have).collect()
    };
    let login: Vec<PathBuf> = std::env::split_paths(login).collect();
    let mut dirs = inherited.clone();
    let mut added: Vec<PathBuf> = Vec::new();
    for (i, dir) in login.iter().enumerate() {
        if dir.as_os_str().is_empty() || inherited.contains(dir) || added.contains(dir) {
            continue;
        }
        let at = login[i + 1..]
            .iter()
            .find(|next| !next.as_os_str().is_empty() && inherited.contains(next))
            .and_then(|next| dirs.iter().position(|d| d == next))
            .unwrap_or(dirs.len());
        dirs.insert(at, dir.clone());
        added.push(dir.clone());
    }
    (dirs, added)
}

/// The user's login shell: `$SHELL`, or `/bin/sh`.
pub fn login_shell() -> OsString {
    std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

/// The environment of the login shell `shell` (`$SHELL -l -i`), or what
/// went wrong ("timed out after 5 s"). Interactive too, since many people
/// set `PATH` in `.zshrc` or `.bashrc` rather than a profile.
pub fn login_shell_env(shell: &OsStr) -> Result<Vec<(OsString, OsString)>, String> {
    login_shell_env_within(shell, SHELL_TIMEOUT)
}

/// [`login_shell_env`], giving up after `timeout`.
fn login_shell_env_within(
    shell: &OsStr,
    timeout: Duration,
) -> Result<Vec<(OsString, OsString)>, String> {
    if cfg!(windows) {
        return Err("there's no login shell to ask on Windows".into());
    }
    let mut child = capture_command(shell)
        .spawn()
        .map_err(|err| format!("could not be started ({err})"))?;
    let mut stdout = child.stdout.take().ok_or("could not be read")?;
    // Read up to the end marker rather than EOF: a daemon the rc files
    // start can keep stdout open long after the shell exits, and logout
    // files or an EXIT trap can print, or take their time, after it.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0; 8192];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
            }
            if answer(&out).is_some() {
                break;
            }
        }
        let _ = tx.send(out);
    });
    let started = Instant::now();
    let mut exited: Option<(Instant, std::process::ExitStatus)> = None;
    let out = loop {
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(out) => break out,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break Vec::new(),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if exited.is_none()
            && let Ok(Some(status)) = child.try_wait()
        {
            exited = Some((Instant::now(), status));
        }
        // Exited, but something it started still holds stdout open.
        if let Some((at, status)) = exited
            && at.elapsed() > Duration::from_millis(500)
        {
            return Err(exit_error(status));
        }
        if started.elapsed() >= timeout {
            kill_session(&mut child, exited.is_some());
            return Err(format!("timed out after {} s", timeout.as_secs()));
        }
    };
    // No answer and stdout closed: it's exiting, so say how.
    if answer(&out).is_none() {
        let deadline = Instant::now() + Duration::from_millis(500);
        while exited.is_none() && Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(status)) => exited = Some((Instant::now(), status)),
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
    }
    // Let it finish its logout files without waiting for it, but don't leave
    // it running for long.
    std::thread::spawn(move || {
        let started = Instant::now();
        while matches!(child.try_wait(), Ok(None)) {
            if started.elapsed() >= timeout {
                // `try_wait` just said it's still running: not reaped.
                kill_session(&mut child, false);
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    if answer(&out).is_none()
        && let Some((_, status)) = exited
        && !status.success()
    {
        return Err(exit_error(status));
    }
    parse_env(&out).ok_or_else(|| "exited without printing its environment".to_string())
}

/// Variables startup scripts export to say they've already run, so a nested
/// shell skips them. The login shell starts from the default `PATH`, so it
/// must run them again to put their folders back: without that, rc lines
/// that run starship, zoxide, direnv or mise by name fail.
/// - `__ETC_PROFILE_NIX_SOURCED`: Nix's `nix-daemon.sh` (`~/.nix-profile/bin`,
///   the default profile).
/// - `__NIXOS_SET_ENVIRONMENT_DONE`: NixOS's `/etc/profile` and
///   `set-environment` (`/run/current-system/sw/bin`,
///   `/etc/profiles/per-user/*/bin`).
/// - `__HM_SESS_VARS_SOURCED`: home-manager's `hm-session-vars.sh`.
///
/// Only the capture leaves them out; Neovim gets them as inherited.
const SOURCED_GUARDS: &[&str] = &[
    "__ETC_PROFILE_NIX_SOURCED",
    "__NIXOS_SET_ENVIRONMENT_DONE",
    "__HM_SESS_VARS_SOURCED",
];

/// The command that runs the login shell `shell` and prints its environment.
fn capture_command(shell: &OsStr) -> Command {
    let script = format!("printf '%s' '{MARKER}'; /usr/bin/env -0; printf '%s' '{END_MARKER}'");
    // Found on our PATH, since the shell gets another one.
    let shell = match find_program(Path::new(shell), std::env::var_os("PATH").as_deref()) {
        Ok(path) => path.into_os_string(),
        Err(_) => shell.to_os_string(),
    };
    let mut command = Command::new(&shell);
    command
        .args(["-l", "-i", "-c", &script])
        // The system's default PATH rather than ours, so the login PATH holds
        // only what the profile and rc files add (plus system folders), not
        // ours with their entries put in front of it: see [`merge_path`].
        .env("PATH", default_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for guard in SOURCED_GUARDS {
        command.env_remove(guard);
    }
    // A session of its own, so it has no controlling terminal. Started with
    // `nohup neovim-gpui . &` from a terminal, an interactive shell would
    // otherwise try to take that terminal over, be stopped for it
    // (SIGTTIN), and never answer.
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
}

/// Kill the shell and everything else in its process group (it leads its
/// own, see `setsid` above): a hung rc child, such as `keychain` or
/// `ssh-add`, would otherwise outlive it, and keep the reader thread waiting
/// on the stdout it holds. Then reap the shell. `reaped`: it has been
/// already, so its pid (and so the group id) may belong to someone else by
/// now, and only the shell itself is killed (which does nothing).
fn kill_session(child: &mut std::process::Child, reaped: bool) {
    #[cfg(unix)]
    if !reaped && let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: plain syscall. The shell isn't reaped, so its pid is still
        // its process group's id and can't have been reused.
        unsafe {
            libc::killpg(pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// The system's default `PATH`, what `getconf PATH` prints, else
/// `/usr/local/bin:/usr/bin:/bin`.
pub fn default_path() -> &'static OsStr {
    static PATH: std::sync::OnceLock<OsString> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        #[cfg(unix)]
        {
            let mut buf = vec![0u8; 1024];
            // SAFETY: confstr writes at most `buf.len()` bytes, NUL included,
            // and returns the length the whole value needs.
            let n = unsafe { libc::confstr(libc::_CS_PATH, buf.as_mut_ptr().cast(), buf.len()) };
            if n > 1 && n <= buf.len() {
                buf.truncate(n - 1);
                return bytes_to_os(&buf);
            }
        }
        "/usr/local/bin:/usr/bin:/bin".into()
    })
}

/// What went wrong for a shell that exited with `status` without answering.
fn exit_error(status: std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!("was killed by signal {signal}");
        }
    }
    match status.code() {
        Some(code) if code != 0 => format!("exited with an error (exit code {code})"),
        _ => "exited without printing its environment".to_string(),
    }
}

/// The `env -0` output between [`MARKER`] and the first [`END_MARKER`] after
/// it, once both have arrived. Anything a shell's startup files print comes
/// before it, and what logout files or an EXIT trap print, after.
fn answer(out: &[u8]) -> Option<&[u8]> {
    let start = find(out, MARKER.as_bytes())? + MARKER.len();
    let out = &out[start..];
    Some(&out[..find(out, END_MARKER.as_bytes())?])
}

/// Parse `env -0` output that follows [`MARKER`], up to the first
/// [`END_MARKER`] (or the end, if it never came).
fn parse_env(out: &[u8]) -> Option<Vec<(OsString, OsString)>> {
    let out = answer(out).or_else(|| {
        let start = find(out, MARKER.as_bytes())? + MARKER.len();
        Some(&out[start..])
    })?;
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
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("GPG_TTY", "/dev/pts/3"),
        ]);
        let merged = merge(&inherited, login);
        assert_eq!(merged.set, vars(&[("CARGO_HOME", "/h/.cargo")]));
        assert_eq!(merged.added, ["CARGO_HOME"]);
        assert!(merged.path_added.is_empty());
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

    fn merged_path(inherited: &str, login: &str) -> (String, Vec<String>) {
        let merged = merge(&vars(&[("PATH", inherited)]), vars(&[("PATH", login)]));
        let path = merged
            .set
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.to_string_lossy().into_owned())
            .unwrap_or_else(|| inherited.to_string());
        (path, merged.path_added)
    }

    #[test]
    #[cfg(unix)]
    fn a_desktop_launch_gets_the_login_shells_path_order() {
        let login =
            "/h/.local/bin:/h/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/games";
        let (path, added) = merged_path("/usr/local/bin:/usr/bin:/bin", login);
        assert_eq!(path, login);
        assert_eq!(
            added,
            [
                "/h/.local/bin",
                "/h/.cargo/bin",
                "/opt/homebrew/bin",
                "/usr/games"
            ]
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_terminal_launch_keeps_its_path_exactly() {
        let login = "/h/.local/bin:/h/.nvm/bin:/usr/local/bin:/usr/bin:/bin";
        // A venv, a `PATH=… neovim-gpui` prefix, and `nix develop`.
        for have in [
            "/proj/.venv/bin:/h/.local/bin:/h/.nvm/bin:/usr/local/bin:/usr/bin:/bin",
            "/tmp/tools:/h/.local/bin:/h/.nvm/bin:/usr/local/bin:/usr/bin:/bin",
            "/nix/store/abc-rust/bin:/nix/store/def-ra/bin:/h/.local/bin:/h/.nvm/bin:/usr/local/bin:/usr/bin:/bin",
        ] {
            assert_eq!(merged_path(have, login), (have.to_string(), Vec::new()));
        }
        // The same entries in another order: still left alone.
        let have = "/usr/bin:/bin:/h/.local/bin:/h/.nvm/bin:/usr/local/bin";
        assert_eq!(merged_path(have, login), (have.to_string(), Vec::new()));
    }

    #[test]
    #[cfg(unix)]
    fn an_inherited_entry_the_login_shell_lacks_keeps_its_place() {
        let (path, added) = merged_path("/usr/bin:/opt/x/bin:/bin", "/h/.local/bin:/bin:/usr/bin");
        assert_eq!(path, "/usr/bin:/opt/x/bin:/h/.local/bin:/bin");
        assert_eq!(added, ["/h/.local/bin"]);
        // A venv first, a login entry after a shared one.
        let (path, _) = merged_path("/venv/bin:/usr/bin:/bin", "/usr/bin:/h/bin:/bin");
        assert_eq!(path, "/venv/bin:/usr/bin:/h/bin:/bin");
    }

    #[test]
    #[cfg(unix)]
    fn path_edge_cases() {
        // Inherited duplicates and empty entries stay; login ones are added
        // once, and its empty entries never.
        let (path, added) = merged_path("/usr/bin::/usr/bin", "/a:/a::/usr/bin:/b");
        assert_eq!(path, "/a:/usr/bin::/usr/bin:/b");
        assert_eq!(added, ["/a", "/b"]);
        // Nothing shared: appended in the login shell's order.
        assert_eq!(merged_path("/x", "/a:/b").0, "/x:/a:/b");
        // An empty inherited PATH gets the login shell's entries.
        assert_eq!(merged_path("", "/a::/b:/a").0, "/a:/b");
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
                path_added: vec!["/usr/bin".into()],
            }
        );
    }

    #[test]
    fn output_after_the_end_marker_is_ignored() {
        let out = format!("{MARKER}A=1\0B=2\0{END_MARKER}logout junk\0C=3\0{END_MARKER}");
        assert_eq!(
            parse_env(out.as_bytes()).unwrap(),
            vars(&[("A", "1"), ("B", "2")])
        );
        assert!(answer(format!("{MARKER}A=1\0").as_bytes()).is_none());
    }

    /// A stand-in login shell running `script`, in a folder of its own.
    #[cfg(unix)]
    fn fake_shell(name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("nvim-ui-shell-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shell = dir.join("sh");
        std::fs::write(&shell, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        shell
    }

    /// Run a [`fake_shell`]. While it's being written, another test's
    /// process may fork and hold the file open for a moment, so running it
    /// can fail with "Text file busy": try again then.
    #[cfg(unix)]
    fn run_fake(shell: &Path, timeout: Duration) -> Result<Vec<(OsString, OsString)>, String> {
        for _ in 0..100 {
            match login_shell_env_within(shell.as_os_str(), timeout) {
                Err(err) if err.contains("os error 26") => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                result => return result,
            }
        }
        panic!("{} stayed busy", shell.display());
    }

    #[test]
    #[cfg(unix)]
    fn a_shell_that_fails_says_what_happened() {
        let err = login_shell_env(OsStr::new("/nonexistent/shell")).unwrap_err();
        assert!(err.starts_with("could not be started"), "{err}");
        // Runs, but prints no environment.
        let err = login_shell_env(OsStr::new("true")).unwrap_err();
        assert_eq!(err, "exited without printing its environment");
        let shell = fake_shell("fails", "echo oops; exit 3");
        let err = run_fake(&shell, SHELL_TIMEOUT).unwrap_err();
        assert_eq!(err, "exited with an error (exit code 3)");
    }

    #[test]
    #[cfg(unix)]
    fn the_answer_counts_once_the_end_marker_is_in() {
        // Logout files or an EXIT trap that print after the answer and take
        // their time don't hold it up.
        let shell = fake_shell(
            "slow-logout",
            &format!(
                "trap 'printf junk; sleep 3' EXIT\n\
                 printf '%s' '{MARKER}'; printf 'A=1\\0'; printf '%s' '{END_MARKER}'"
            ),
        );
        let started = Instant::now();
        let env = run_fake(&shell, SHELL_TIMEOUT).unwrap();
        assert_eq!(env, vars(&[("A", "1")]));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    #[cfg(unix)]
    fn path_specs_for_the_default_path_login_shell() {
        // (a) A desktop launch: the login shell's additions go first.
        let (path, _) = merged_path(
            "/usr/local/bin:/usr/bin:/bin",
            "/h/.local/bin:/usr/local/bin:/usr/bin:/bin",
        );
        assert_eq!(path, "/h/.local/bin:/usr/local/bin:/usr/bin:/bin");
        // (b) Detached with a venv, and an rc that prepends ~/.local/bin: the
        // venv stays first.
        let (path, _) = merged_path(
            "/venv/bin:/usr/bin",
            "/h/.local/bin:/usr/local/bin:/usr/bin:/bin",
        );
        assert_eq!(path, "/venv/bin:/h/.local/bin:/usr/local/bin:/usr/bin:/bin");
    }

    #[test]
    fn the_capture_leaves_out_sourced_guards() {
        let command = capture_command(OsStr::new("/bin/sh"));
        let envs: Vec<_> = command.get_envs().collect();
        for guard in [
            "__ETC_PROFILE_NIX_SOURCED",
            "__NIXOS_SET_ENVIRONMENT_DONE",
            "__HM_SESS_VARS_SOURCED",
        ] {
            assert!(
                envs.contains(&(OsStr::new(guard), None)),
                "{guard}: {envs:?}"
            );
        }
        assert!(envs.contains(&(OsStr::new("PATH"), Some(default_path()))));
    }

    #[test]
    #[cfg(unix)]
    fn the_login_shell_starts_from_the_default_path() {
        let shell = fake_shell(
            "path",
            &format!(
                "printf '%s' '{MARKER}'; printf 'PATH=%s\\0' \"$PATH\"; printf '%s' '{END_MARKER}'"
            ),
        );
        let env = run_fake(&shell, SHELL_TIMEOUT).unwrap();
        assert_eq!(env, vec![("PATH".into(), default_path().to_os_string())]);
        assert!(!default_path().is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn a_timeout_kills_what_the_shell_started() {
        // An rc file that starts a child holding stdout (keychain, ssh-add)
        // and hangs.
        let shell = fake_shell("hang", "sleep 30 &\necho $! > \"$0.pid\"\nsleep 30");
        let started = Instant::now();
        let err = run_fake(&shell, Duration::from_millis(300)).unwrap_err();
        assert!(err.starts_with("timed out"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        let pid: libc::pid_t = std::fs::read_to_string(shell.with_extension("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // Gone (or a zombie until init reaps it): `kill -0` fails, or
        // /proc says Z.
        let alive = |pid: libc::pid_t| {
            // SAFETY: signal 0 only checks that the process exists.
            (unsafe { libc::kill(pid, 0) } == 0)
                && !std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|s| s.contains(") Z "))
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(pid), "the shell's child {pid} outlived the timeout");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_shell_has_no_controlling_terminal() {
        // Fields 6 and 7 of /proc/<pid>/stat: the session and the terminal.
        let shell = fake_shell(
            "setsid",
            &format!(
                "set -- $(cat /proc/$$/stat)\n\
                 printf '%s' '{MARKER}'; printf 'PID=%s\\0SID=%s\\0TTY=%s\\0' $$ $6 $7; \
                 printf '%s' '{END_MARKER}'"
            ),
        );
        let env = run_fake(&shell, SHELL_TIMEOUT).unwrap();
        let get = |k: &str| env.iter().find(|(n, _)| n == k).unwrap().1.clone();
        assert_eq!(get("SID"), get("PID"), "a session of its own");
        assert_eq!(get("TTY"), "0", "no controlling terminal");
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
