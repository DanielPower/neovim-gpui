//! Embedding Neovim as a UI client.
//!
//! [`Neovim::spawn`] starts `nvim --embed`, and [`Neovim::ui_attach`] registers us
//! as a UI. Neovim then streams `redraw` notifications, which [`redraw::decode_redraw`]
//! turns into typed [`redraw::RedrawEvent`]s.

pub mod redraw;
pub mod rpc;
pub mod ui;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use rmpv::Value;

pub use rpc::{Client, Notification, RpcError};

/// The oldest Neovim we support. 0.10 is where the UI protocol settled into the
/// shape we decode (e.g. `grid_line`'s `wrap` flag and `win_viewport`'s
/// `scroll_delta`).
pub const MIN_VERSION: Version = Version {
    major: 0,
    minor: 10,
    patch: 0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// How to launch the embedded Neovim.
#[derive(Debug, Clone)]
pub struct SpawnConfig {
    /// Path to the `nvim` binary. Defaults to `$NVIM_GPUI_NVIM`, or `nvim` on `PATH`.
    pub program: PathBuf,
    /// Extra arguments passed after `--embed`, such as files to open.
    pub args: Vec<OsString>,
}

impl Default for SpawnConfig {
    fn default() -> Self {
        let program = std::env::var_os("NVIM_GPUI_NVIM")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("nvim"));
        SpawnConfig {
            program,
            args: Vec::new(),
        }
    }
}

/// UI extensions to request in `nvim_ui_attach`. See `:help ui-option`.
///
/// The defaults are what a native GUI wants for now: per-window grids
/// (`ext_multigrid`, which implies `ext_linegrid`), semantic highlight info
/// (`ext_hlstate`) and 24-bit color. The other `ext_*` options hand a piece of UI
/// (command line, completion menu, messages, tabline) to us instead of having
/// Neovim draw it into a grid; they're off until we render those natively.
#[derive(Debug, Clone)]
pub struct UiOptions {
    pub rgb: bool,
    pub ext_linegrid: bool,
    pub ext_multigrid: bool,
    pub ext_hlstate: bool,
    pub ext_cmdline: bool,
    pub ext_popupmenu: bool,
    pub ext_messages: bool,
    pub ext_tabline: bool,
}

impl Default for UiOptions {
    fn default() -> Self {
        UiOptions {
            rgb: true,
            ext_linegrid: true,
            ext_multigrid: true,
            ext_hlstate: true,
            ext_cmdline: false,
            ext_popupmenu: false,
            ext_messages: false,
            ext_tabline: false,
        }
    }
}

impl UiOptions {
    fn to_value(&self) -> Value {
        let opts = [
            ("rgb", self.rgb),
            ("ext_linegrid", self.ext_linegrid),
            ("ext_multigrid", self.ext_multigrid),
            ("ext_hlstate", self.ext_hlstate),
            ("ext_cmdline", self.ext_cmdline),
            ("ext_popupmenu", self.ext_popupmenu),
            ("ext_messages", self.ext_messages),
            ("ext_tabline", self.ext_tabline),
        ];
        Value::Map(
            opts.into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }
}

/// What `nvim_get_api_info` tells us about the instance.
#[derive(Debug, Clone)]
pub struct ApiInfo {
    pub channel_id: u64,
    pub version: Version,
}

#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("could not start {program}: {source}")]
    Spawn {
        program: String,
        source: std::io::Error,
    },
}

/// A running, embedded Neovim.
pub struct Neovim {
    client: Client,
    child: Mutex<Child>,
}

impl Neovim {
    /// Start `nvim --embed`. Neovim waits for `nvim_ui_attach` before it finishes
    /// startup, so call [`Neovim::ui_attach`] next.
    pub fn spawn(
        config: &SpawnConfig,
    ) -> Result<(Self, async_channel::Receiver<Notification>), SpawnError> {
        let mut child = Command::new(&config.program)
            .arg("--embed")
            .args(&config.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|source| SpawnError::Spawn {
                program: config.program.display().to_string(),
                source,
            })?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let (client, notifications) = Client::new(stdout, stdin);
        Ok((
            Neovim {
                client,
                child: Mutex::new(child),
            },
            notifications,
        ))
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub async fn get_api_info(&self) -> Result<ApiInfo, RpcError> {
        let info = self.client.request("nvim_get_api_info", vec![]).await?;
        parse_api_info(&info)
            .ok_or_else(|| RpcError::UnexpectedResponse(format!("nvim_get_api_info: {info}")))
    }

    pub async fn ui_attach(
        &self,
        width: u64,
        height: u64,
        opts: &UiOptions,
    ) -> Result<(), RpcError> {
        self.client
            .request(
                "nvim_ui_attach",
                vec![width.into(), height.into(), opts.to_value()],
            )
            .await
            .map(drop)
    }

    /// Resize the global grid (and with it Neovim's notion of the screen).
    pub async fn ui_try_resize(&self, width: u64, height: u64) -> Result<(), RpcError> {
        self.client
            .request("nvim_ui_try_resize", vec![width.into(), height.into()])
            .await
            .map(drop)
    }

    /// Send keys as typed by the user, in `nvim_input` notation (e.g. `<C-w>`).
    pub async fn input(&self, keys: &str) -> Result<u64, RpcError> {
        let n = self.client.request("nvim_input", vec![keys.into()]).await?;
        Ok(n.as_u64().unwrap_or(0))
    }

    /// Fire-and-forget versions of the input calls, for the UI thread. They're
    /// sent as notifications, so they never wait on Neovim, and their order is
    /// preserved because every message goes through the same pipe. Errors come
    /// back as `nvim_error_event` notifications.
    pub fn send_input(&self, keys: &str) -> Result<(), RpcError> {
        self.client.notify("nvim_input", vec![keys.into()])
    }

    /// `nvim_input_mouse`. With `ext_multigrid`, `grid` is the grid under the
    /// pointer and `row`/`col` are relative to it.
    pub fn send_mouse(
        &self,
        button: &str,
        action: &str,
        modifiers: &str,
        grid: u64,
        row: u64,
        col: u64,
    ) -> Result<(), RpcError> {
        self.client.notify(
            "nvim_input_mouse",
            vec![
                button.into(),
                action.into(),
                modifiers.into(),
                grid.into(),
                row.into(),
                col.into(),
            ],
        )
    }

    /// Tell Neovim whether the GUI has focus, for `FocusGained`/`FocusLost`.
    pub fn send_focus(&self, gained: bool) -> Result<(), RpcError> {
        self.client.notify("nvim_ui_set_focus", vec![gained.into()])
    }

    pub async fn command(&self, command: &str) -> Result<(), RpcError> {
        self.client
            .request("nvim_command", vec![command.into()])
            .await
            .map(drop)
    }
}

impl Drop for Neovim {
    fn drop(&mut self) {
        // Neovim exits on its own when stdin closes, but don't leave it orphaned if
        // the reader thread is still holding the pipe open.
        if let Ok(child) = self.child.get_mut()
            && matches!(child.try_wait(), Ok(None))
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn parse_api_info(info: &Value) -> Option<ApiInfo> {
    let parts = info.as_array()?;
    let channel_id = parts.first()?.as_u64()?;
    let meta = parts.get(1)?.as_map()?;
    let version = meta
        .iter()
        .find(|(k, _)| k.as_str() == Some("version"))?
        .1
        .as_map()?;
    let field = |name: &str| {
        version
            .iter()
            .find(|(k, _)| k.as_str() == Some(name))
            .and_then(|(_, v)| v.as_u64())
    };
    Some(ApiInfo {
        channel_id,
        version: Version {
            major: field("major")?,
            minor: field("minor")?,
            patch: field("patch")?,
        },
    })
}
