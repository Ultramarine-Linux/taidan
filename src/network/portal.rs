use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::nm::{self, CONNECTIVITY_FULL, CONNECTIVITY_PORTAL, STATE_CONNECTED_GLOBAL};
use super::state::Nm;
use super::{PAGE_VISIT, SHUT_DOWN, Visit};

pub(super) const PORTAL_RECHECK_INTERVAL: Duration = Duration::from_secs(10);
pub(super) const PORTAL_BROWSER: &str = "/usr/bin/cog";
/// not taidan's user, which can use the root helper, so a page that escapes `WebKit` can't
pub(super) const PORTAL_USER: &str = "taidan-portal";

static PORTAL_PROCESS: Mutex<PortalProcess> = Mutex::new(PortalProcess {
    child: None,
    connectivity: PortalConnectivity { checked: None, saw_offline: false },
});

/// Process ownership and connectivity history shared with the shutdown path.
struct PortalProcess {
    child: Option<std::process::Child>,
    connectivity: PortalConnectivity,
}

/// The browser state observed during a connectivity poll.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BrowserStatus {
    Running,
    Exited,
    Absent,
}

/// Connectivity decisions independent of process management and D-Bus.
#[derive(Default)]
struct PortalConnectivity {
    checked: Option<Instant>,
    saw_offline: bool,
}

impl PortalConnectivity {
    /// Start a new browser session without carrying over the previous session's history.
    const fn opened(&mut self, online: bool) {
        self.checked = None;
        self.saw_offline = !online;
    }

    /// Rate-limit checks, except immediately after the browser exits.
    fn should_check(&mut self, status: BrowserStatus, behind_portal: bool, now: Instant) -> bool {
        if status != BrowserStatus::Running && !behind_portal {
            self.checked = None;
            return false;
        }
        if status != BrowserStatus::Exited
            && self.checked.is_some_and(|at| now.duration_since(at) < PORTAL_RECHECK_INTERVAL)
        {
            return false;
        }
        self.checked = Some(now);
        true
    }

    /// Close only after a running browser has observed the transition from offline to online.
    fn should_close(&mut self, online: bool, status: BrowserStatus) -> bool {
        if !online {
            self.saw_offline = true;
        }
        online && status == BrowserStatus::Running && self.saw_offline
    }
}

impl PortalProcess {
    /// Reap an exited child and distinguish it from a browser that was already absent.
    fn status(&mut self) -> BrowserStatus {
        let Some(child) = self.child.as_mut() else { return BrowserStatus::Absent };
        if matches!(child.try_wait(), Ok(None)) {
            BrowserStatus::Running
        } else {
            self.child = None;
            BrowserStatus::Exited
        }
    }
}

/// Lock process state without allowing a poisoned mutex to block shutdown.
fn portal_process() -> MutexGuard<'static, PortalProcess> {
    PORTAL_PROCESS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Last browser visibility published to the network page.
#[derive(Default)]
pub(super) struct Portal {
    shown: bool,
}

/// Start the shared browser process, retaining ownership for the shutdown path.
fn open_browser(
    manager: &nm::NetworkManager<'_>,
    uri: &str,
    proxy: Option<(String, String)>,
) -> bool {
    if SHUT_DOWN.get() {
        return false;
    }
    if portal_process().child.is_some() {
        return true;
    }
    let Some((mut cmd, request)) = portal_command(proxy, uri) else { return false };
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child =
        match cmd.spawn().inspect_err(|e| libtaidan::command::report_spawn_error(&program, e)) {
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
        let mut slot = portal_process();
        slot.child = Some(child);
        if SHUT_DOWN.get() {
            drop(slot);
            kill_portal();
            return false;
        }
    }
    let online = manager.connectivity() == Ok(CONNECTIVITY_FULL);
    portal_process().connectivity.opened(online);
    true
}

/// Reap the browser and apply the connectivity policy without publishing UI state.
fn check_browser(manager: &nm::NetworkManager<'_>) -> bool {
    let status = portal_process().status();
    let open = status == BrowserStatus::Running;
    let behind_portal = manager.connectivity().is_ok_and(|c| c == CONNECTIVITY_PORTAL);
    if !portal_process().connectivity.should_check(status, behind_portal, Instant::now()) {
        return open;
    }
    // NetworkManager only rechecks every few minutes on its own
    let online = match manager.check_connectivity() {
        Ok(connectivity) => connectivity == CONNECTIVITY_FULL,
        Err(e) => {
            tracing::debug!(?e, "cannot ask NetworkManager to check connectivity");
            manager.state().is_ok_and(|s| s == STATE_CONNECTED_GLOBAL)
        }
    };
    if portal_process().connectivity.should_close(online, status) {
        tracing::info!("Online, closing the captive portal browser");
        kill_portal();
    }
    portal_process().child.is_some()
}

impl Portal {
    pub(super) fn poll(&mut self, manager: &nm::NetworkManager<'_>) -> Option<bool> {
        let open = check_browser(manager);
        (open != self.shown).then(|| {
            self.shown = open;
            open
        })
    }
}

impl Nm {
    pub(super) fn open_portal(&self, proxy: Option<(String, String)>, visit: Visit) {
        if !PAGE_VISIT.is_current(visit) {
            return;
        }
        let uri = self.check_uri();
        let open = open_browser(&self.manager, &uri, proxy);
        self.push(move |net| net.set_portal_open(open));
    }

    pub(super) fn close_portal(&self) {
        kill_portal();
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
    let stdin = libtaidan::helper::stdin_with_proxy(&verb, &[], proxy.as_ref())
        .inspect_err(|e| tracing::error!(?e, "cannot encode the portal request"))
        .ok()?;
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
    let child = {
        let mut process = portal_process();
        process.connectivity.checked = None;
        process.child.take()
    };
    let Some(mut child) = child else { return };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_checks_are_throttled_but_exit_triggers_an_immediate_recheck() {
        let now = Instant::now();
        let mut connectivity = PortalConnectivity::default();
        assert!(connectivity.should_check(BrowserStatus::Running, true, now));
        assert!(!connectivity.should_check(
            BrowserStatus::Running,
            true,
            now + Duration::from_secs(1)
        ));
        assert!(connectivity.should_check(
            BrowserStatus::Exited,
            true,
            now + Duration::from_secs(2)
        ));
        assert!(!connectivity.should_check(
            BrowserStatus::Absent,
            false,
            now + Duration::from_secs(3)
        ));
        assert!(connectivity.should_check(
            BrowserStatus::Running,
            true,
            now + Duration::from_secs(4)
        ));
    }

    #[test]
    fn online_browser_is_not_closed_until_offline_has_been_observed() {
        let mut connectivity = PortalConnectivity::default();
        connectivity.opened(true);
        assert!(!connectivity.should_close(true, BrowserStatus::Running));
        assert!(!connectivity.should_close(false, BrowserStatus::Running));
        assert!(connectivity.should_close(true, BrowserStatus::Running));
        assert!(!connectivity.should_close(true, BrowserStatus::Absent));
        connectivity.opened(true);
        assert!(!connectivity.should_close(true, BrowserStatus::Running));
        connectivity.opened(false);
        assert!(connectivity.should_close(true, BrowserStatus::Running));
    }
}
