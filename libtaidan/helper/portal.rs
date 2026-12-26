//! Captive-portal browser, debug terminal, and leftover-process cleanup.

use std::{
    os::unix::fs::{FileTypeExt as _, MetadataExt as _},
    path::{Path, PathBuf},
};

use super::{
    Ctx, Operate, RUN_DIR, ensure_run_dir, io,
    validate::{check, word},
    write_atomic,
};

const PORTAL_UNIT: &str = "taidan-portal.service";
const PORTAL_USER: &str = "taidan-portal";
const PORTAL_DISPLAY: &str = "wayland-0";
const PORTAL_BROWSER: &str = "/usr/bin/cog";

/// Open a root terminal only when the boot command line enables debugging.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DebugShell {
    pub wayland_display: String,
}

impl Operate for DebugShell {
    fn validate(&self, _: bool) -> Result<(), String> {
        check(word(&self.wayland_display, "._-"), "display", &self.wayland_display)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let cmdline = std::fs::read_to_string("/proc/cmdline").map_err(io("/proc/cmdline"))?;
        if !cmdline_has_debug_shell(&cmdline) {
            return Err("boot with taidan.debug_shell for the debug terminal".to_owned());
        }
        Ctx::run(
            ctx.cmd("xdg-terminal-exec")
                .env("WAYLAND_DISPLAY", &self.wayland_display)
                .env("XDG_RUNTIME_DIR", format!("/run/user/{}", ctx.caller))
                .args(["--", "sh", "-c", DEBUG_SHELL_SCRIPT]),
            None,
        )
    }
}

/// Start a restricted portal browser using the caller's Wayland socket.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartPortal {
    pub socket: String,
    pub lang: Option<String>,
    pub uri: String,
}

impl Operate for StartPortal {
    fn validate(&self, _: bool) -> Result<(), String> {
        let Self { socket, lang, uri } = self;
        check(
            socket.starts_with("/run/user/")
                && !socket.contains("/../")
                && !socket.contains(|c: char| c == ':' || c.is_whitespace() || c.is_control()),
            "socket",
            socket,
        )?;
        if let Some(lang) = lang {
            check(word(lang, "_.@-"), "language", lang)?;
        }
        let url = reqwest::Url::parse(uri).map_err(|e| format!("invalid uri: {e}"))?;
        check(matches!(url.scheme(), "http" | "https"), "uri", uri)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { socket, lang, uri } = self;
        if !socket.starts_with(&format!("/run/user/{}/", ctx.caller)) {
            return Err(format!("`{socket}` isn't in the caller's runtime dir"));
        }
        let meta = std::fs::symlink_metadata(socket).map_err(io(socket))?;
        if !meta.file_type().is_socket() || meta.uid() != ctx.caller {
            return Err(format!("`{socket}` isn't the caller's socket"));
        }
        let home = format!("/run/{PORTAL_USER}");
        let mut cmd = ctx.cmd("systemd-run");
        cmd.args(["--quiet", "--wait", "--collect"])
            .arg(format!("--unit={PORTAL_UNIT}"))
            .arg(format!("--uid={PORTAL_USER}"))
            .arg(format!("--property=RuntimeDirectory={PORTAL_USER}"))
            .args([
                "--property=NoNewPrivileges=yes",
                "--property=PrivateTmp=yes",
                "--property=ProtectHome=yes",
                "--property=ProtectSystem=full",
            ])
            .arg(format!("--property=BindReadOnlyPaths={socket}:{home}/{PORTAL_DISPLAY}"))
            .arg(format!("--setenv=WAYLAND_DISPLAY={PORTAL_DISPLAY}"))
            .arg(format!("--setenv=XDG_RUNTIME_DIR={home}"))
            .arg(format!("--setenv=HOME={home}"));
        if let Some(lang) = lang {
            cmd.arg(format!("--setenv=LANG={lang}"));
        }
        if let Some(proxy) = &ctx.proxy {
            ensure_run_dir().map_err(io(RUN_DIR))?;
            match write_portal_proxy_env(proxy) {
                Ok(file) => _ = cmd.arg(format!("--property=EnvironmentFile={}", file.display())),
                Err(e) => {
                    eprintln!("taidan-helper: cannot pass the proxy to the portal browser: {e}")
                }
            }
        }
        cmd.args(["--", PORTAL_BROWSER, "--platform", "gtk4", uri]);
        Ctx::run(&mut cmd, None)
    }
}

/// Stop the portal browser's systemd unit.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StopPortal;

impl Operate for StopPortal {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("systemctl", &["stop", PORTAL_UNIT])
    }
}

/// Send SIGTERM to other root processes in the helper's cgroup.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KillLeftovers;

impl Operate for KillLeftovers {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.kill_leftovers("-TERM")
    }
}

/// Send SIGKILL to other root processes in the helper's cgroup.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KillLeftoversNow;

impl Operate for KillLeftoversNow {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.kill_leftovers("-KILL")
    }
}

impl Ctx {
    /// Signal root-owned cgroup peers, excluding the current helper process.
    fn kill_leftovers(&self, signal: &str) -> Result<i32, String> {
        // `pkexec` keeps the helper in the caller's cgroup
        let cgroup =
            std::fs::read_to_string("/proc/self/cgroup").map_err(io("/proc/self/cgroup"))?;
        let cgroup = cgroup.lines().find_map(|l| l.strip_prefix("0::")).ok_or("no cgroup v2")?;
        let procs = format!("/sys/fs/cgroup{cgroup}/cgroup.procs");
        let me = std::process::id().to_string();
        let pids = std::fs::read_to_string(&procs).map_err(io(&procs))?;
        let pids = pids
            .lines()
            .filter(|pid| *pid != me && word(pid, ""))
            .filter(|pid| std::fs::metadata(format!("/proc/{pid}")).is_ok_and(|m| m.uid() == 0))
            .collect::<Vec<_>>();
        if pids.is_empty() {
            return Ok(0);
        }
        let mut args = vec![signal];
        args.extend(pids);
        self.exec("kill", &args)
    }
}

/// Write a private systemd environment file selecting GLib's libproxy resolver.
fn write_portal_proxy_env(proxy: &crate::proxy::Proxy) -> std::io::Result<PathBuf> {
    let mut vars = String::new();
    for (key, value) in proxy.vars().into_iter().chain([("GIO_USE_PROXY_RESOLVER", "libproxy")]) {
        vars.extend([key, "=\"", &systemd_quote(value), "\"\n"]);
    }
    let file = Path::new(RUN_DIR).join("portal-proxy.env");
    write_atomic(&file, vars.as_bytes(), 0o600)?;
    Ok(file)
}

/// Escape backslashes and quotes inside a systemd environment-file value.
fn systemd_quote(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

const DEBUG_SHELL_SCRIPT: &str = "echo 'Taidan has detected Alt+Shift+T. A terminal with superuser privilege is opened for debugging purposes. Only proceed if you know what you are doing, OTHERWISE YOU MAY RISK DATA LOSS OR CAUSE DAMAGES TO YOUR DEVICE. To exit the terminal, press Ctrl+D.' && sh";

/// Recognize an enabled `taidan.debug_shell` boot command-line flag.
#[must_use]
pub fn cmdline_has_debug_shell(cmdline: &str) -> bool {
    cmdline.split_ascii_whitespace().any(|arg| match arg.split_once('=') {
        None => arg == "taidan.debug_shell",
        Some((key, value)) => {
            key == "taidan.debug_shell" && matches!(value, "1" | "yes" | "y" | "true" | "on")
        }
    })
}
