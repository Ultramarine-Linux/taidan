use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::nm::{self, CONNECTIVITY_FULL, CONNECTIVITY_PORTAL, STATE_CONNECTED_GLOBAL};
use super::state::Nm;
use super::{PAGE_VISIT, SHUT_DOWN, Visit};

pub(super) const PORTAL_RECHECK_INTERVAL: Duration = Duration::from_secs(10);
pub(super) const PORTAL_BROWSER: &str = "/usr/bin/cog";
/// not taidan's user, which can use the root helper, so a page that escapes `WebKit` can't
pub(super) const PORTAL_USER: &str = "taidan-portal";

pub(super) static PORTAL_CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);

pub(super) fn portal_child() -> MutexGuard<'static, Option<std::process::Child>> {
    PORTAL_CHILD.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
pub(super) struct Portal {
    shown: bool,
    checked: Option<Instant>,
    saw_offline: bool,
}

impl Portal {
    pub(super) fn open(
        &mut self,
        manager: &nm::NetworkManager<'_>,
        uri: &str,
        proxy: Option<(String, String)>,
    ) -> bool {
        if SHUT_DOWN.get() {
            return false;
        }
        if portal_child().is_some() {
            return true;
        }
        let Some((mut cmd, request)) = portal_command(proxy, uri) else { return false };
        let program = cmd.get_program().to_string_lossy().into_owned();
        let mut child = match cmd
            .spawn()
            .inspect_err(|e| libtaidan::command::report_spawn_error(&program, e))
        {
            Ok(child) => child,
            Err(e) => {
                tracing::error!(?e, "cannot open {PORTAL_BROWSER} for the captive portal");
                return false;
            }
        };
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write as _;
            if let Err(e) = stdin.write_all(&request) {
                tracing::error!(?e, "cannot pass the request to the helper");
            }
        }
        tracing::info!(uri, "Opened the captive portal browser");
        {
            let mut slot = portal_child();
            *slot = Some(child);
            if SHUT_DOWN.get() {
                drop(slot);
                kill_portal();
                return false;
            }
        }
        self.checked = None;
        self.saw_offline = manager.connectivity() != Ok(CONNECTIVITY_FULL);
        true
    }

    pub(super) fn close(&mut self) {
        kill_portal();
        self.checked = None;
    }

    pub(super) fn check(&mut self, manager: &nm::NetworkManager<'_>) -> bool {
        let closed = {
            let mut child = portal_child();
            let exited =
                (child.as_mut()).is_some_and(|child| !matches!(child.try_wait(), Ok(None)));
            if exited {
                *child = None;
            }
            exited
        };
        let open = portal_child().is_some();
        let behind_portal = manager.connectivity().is_ok_and(|c| c == CONNECTIVITY_PORTAL);
        if !open && !behind_portal {
            self.checked = None;
            return false;
        }
        if !closed && self.checked.is_some_and(|at| at.elapsed() < PORTAL_RECHECK_INTERVAL) {
            return open;
        }
        self.checked = Some(Instant::now());
        // NetworkManager only rechecks every few minutes on its own
        let online = match manager.check_connectivity() {
            Ok(connectivity) => connectivity == CONNECTIVITY_FULL,
            Err(e) => {
                tracing::debug!(?e, "cannot ask NetworkManager to check connectivity");
                manager.state().is_ok_and(|s| s == STATE_CONNECTED_GLOBAL)
            }
        };
        if !online {
            self.saw_offline = true;
        }
        if online && open && self.saw_offline {
            tracing::info!("Online, closing the captive portal browser");
            kill_portal();
        }
        portal_child().is_some()
    }

    pub(super) fn poll(&mut self, manager: &nm::NetworkManager<'_>) -> Option<bool> {
        let open = self.check(manager);
        (open != self.shown).then(|| {
            self.shown = open;
            open
        })
    }
}

impl Nm {
    pub(super) fn open_portal(&mut self, proxy: Option<(String, String)>, visit: Visit) {
        if !PAGE_VISIT.is_current(visit) {
            return;
        }
        let uri = self.check_uri();
        let open = self.portal.open(&self.manager, &uri, proxy);
        self.push(move |net| net.set_portal_open(open));
    }

    pub(super) fn close_portal(&mut self) {
        self.portal.close();
        self.push(|net| net.set_portal_open(false));
    }
}

pub(super) fn portal_command(
    proxy: Option<(String, String)>,
    uri: &str,
) -> Option<(std::process::Command, Vec<u8>)> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok().filter(|d| d.starts_with('/'))?;
    let display = std::env::var("WAYLAND_DISPLAY").ok().filter(|d| !d.is_empty())?;
    let socket = if display.starts_with('/') { display } else { format!("{runtime}/{display}") };
    if !fits_bind_paths(&socket) {
        tracing::error!(socket, "cannot give the portal browser a display at this path");
        return None;
    }
    let acl = format!("u:{PORTAL_USER}:rw");
    match std::process::Command::new("setfacl")
        .args(["-m", &acl, "--", &socket])
        .status()
        .inspect_err(|e| libtaidan::command::report_spawn_error("setfacl", e))
    {
        Ok(status) if status.success() => {}
        res => {
            tracing::error!(?res, socket, "cannot let the portal browser use the display");
            return None;
        }
    }
    if let Err(e) = stop_portal_unit() {
        tracing::debug!(?e, "no earlier portal browser to stop");
    }
    let lang = std::env::var("LANG").ok();
    let proxy = proxy.and_then(|(url, bypass)| libtaidan::proxy::Proxy::new(&url, &bypass));
    let verb = libtaidan::helper::StartPortal { socket, lang, uri: uri.to_owned() }.into();
    let mut cmd = libtaidan::helper::std_command(&verb);
    let stdin = libtaidan::helper::stdin_with_proxy(&verb, &[], proxy.as_ref());
    cmd.stdin(std::process::Stdio::piped());
    Some((cmd, stdin))
}

pub(super) fn fits_bind_paths(path: &str) -> bool {
    !path.contains(|c: char| c == ':' || c.is_whitespace())
}

pub(super) fn stop_portal_unit() -> libtaidan::prelude::Res<()> {
    std::thread::spawn(|| crate::RT.block_on(libtaidan::root(libtaidan::helper::StopPortal.into())))
        .join()
        .unwrap_or_else(|_| Err(libtaidan::prelude::Err::Msg("stopping the portal panicked")))
}

pub(super) fn kill_portal() {
    let Some(mut child) = portal_child().take() else { return };
    if let Err(e) = stop_portal_unit() {
        tracing::warn!(?e, "cannot stop the captive portal browser");
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    tracing::warn!("systemd-run didn't end with the captive portal browser");
}
