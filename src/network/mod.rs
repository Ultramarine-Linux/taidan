//! Network page: state, `NetworkManager` proxies, and the background worker.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle as _, Model as _};

use crate::ui::{AppWindow, EnterpriseLogin, IpSettings, NetState, Network};

mod browse;
mod certs;
mod connect;
mod hostname;
mod ip;
mod nm;
mod portal;
mod proxy;
mod settings;
mod state;
#[cfg(test)]
mod tests;
mod transaction;

use browse::{BrowseRequest, FileFilter};
use certs::is_pkcs12;
use hostname::device_hostname;
use nm::{FAILED, FAILED_IP, Failure, KeyMgmt, PROXY_FAILED};
use portal::kill_portal;
use settings::realm;
use state::Nm;

const POLL_ON_PAGE: Duration = Duration::from_secs(3);
const POLL_OFF_PAGE: Duration = Duration::from_secs(10);
const SCAN_RESULTS_DELAY: Duration = Duration::from_secs(3);

struct Flag(AtomicBool);

impl Flag {
    const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    fn get(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    fn set(&self, on: bool) {
        self.0.store(on, Ordering::SeqCst);
    }
}

type Visit = i32;

struct Visits(AtomicI32);

impl Visits {
    const fn new() -> Self {
        Self(AtomicI32::new(0))
    }

    fn current(&self) -> Visit {
        self.0.load(Ordering::SeqCst)
    }

    fn next(&self) -> Visit {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn is_current(&self, visit: Visit) -> bool {
        self.current() == visit
    }
}

static ON_PAGE: Flag = Flag::new();
static SHUT_DOWN: Flag = Flag::new();
static PAGE_VISIT: Visits = Visits::new();

enum Cmd {
    Refresh,
    Connect { ssid: String, password: String, visit: Visit },
    ConnectEnterprise { login: EnterpriseLogin, tls_only: bool, visit: Visit },
    ConnectHidden { ssid: String, key_mgmt: KeyMgmt, password: String, visit: Visit },
    SetProxy { url: String, bypass: String, persist: bool, visit: Visit },
    OpenPortal { proxy: Option<(String, String)>, visit: Visit },
    ClosePortal,
    LoadIp { ssid: String, visit: Visit },
    SaveIp { ssid: String, ip: IpSettings, visit: Visit },
    EnableWifi,
}

#[derive(Clone, Copy)]
enum Dialog {
    Hidden,
    Enterprise,
    Proxy,
    Ip,
}

impl Dialog {
    const ALL: [Self; 4] = [Self::Hidden, Self::Enterprise, Self::Proxy, Self::Ip];

    fn busy(self, net: &Network<'_>) -> bool {
        match self {
            Self::Hidden => !net.get_connecting_ssid().is_empty(),
            Self::Enterprise => net.get_enterprise_busy(),
            Self::Proxy => net.get_proxy_busy(),
            Self::Ip => net.get_ip_busy() || net.get_ip_loading(),
        }
    }

    fn stop_busy(self, net: &Network<'_>) {
        match self {
            Self::Hidden => net.set_connecting_ssid("".into()),
            Self::Enterprise => {
                net.set_connecting_ssid("".into());
                net.set_enterprise_busy(false);
            }
            Self::Proxy => net.set_proxy_busy(false),
            Self::Ip => {
                net.set_ip_busy(false);
                net.set_ip_loading(false);
            }
        }
    }

    fn set_error(self, net: &Network<'_>, failure: Failure) {
        match self {
            Self::Hidden => {
                net.set_error_ssid(net.get_connecting_ssid());
                net.set_error_id(failure.into());
            }
            Self::Enterprise => net.set_enterprise_error_id(failure.into()),
            Self::Proxy => net.set_proxy_error_id(failure.into()),
            Self::Ip => net.set_ip_error_id(failure.into()),
        }
    }

    fn close(self, net: &Network<'_>) {
        match self {
            Self::Hidden => net.set_hidden_open(false),
            Self::Enterprise => net.set_enterprise_open(false),
            Self::Proxy => net.set_proxy_open(false),
            Self::Ip => net.set_ip_open(false),
        }
    }

    fn is_current(self, net: &Network<'_>, visit: Visit) -> bool {
        match self {
            Self::Hidden => net.get_hidden_open() && net.get_hidden_visit() == visit,
            Self::Enterprise => net.get_enterprise_open() && net.get_enterprise_visit() == visit,
            Self::Proxy => net.get_proxy_open() && net.get_proxy_visit() == visit,
            Self::Ip => net.get_ip_open() && net.get_ip_visit() == visit,
        }
    }

    fn report<T>(self, net: &Network<'_>, visit: Visit, res: Result<T, Failure>) -> Option<T> {
        let current = self.is_current(net, visit);
        if current && let Err(failure) = res {
            self.set_error(net, failure);
        }
        self.stop_busy(net);
        let value = res.ok().filter(|_| current)?;
        self.close(net);
        Some(value)
    }

    fn abandon(self, net: &Network<'_>) {
        if !self.busy(net) {
            return;
        }
        let failure = match self {
            Self::Hidden | Self::Enterprise => FAILED,
            Self::Proxy => PROXY_FAILED,
            Self::Ip => FAILED_IP,
        };
        self.set_error(net, failure);
        self.stop_busy(net);
    }
}

fn stop_busy(net: &Network<'_>) {
    for dialog in Dialog::ALL {
        dialog.abandon(net);
    }
    net.set_portal_open(false);
}

const fn bars(strength: u8) -> i32 {
    match strength {
        75.. => 3,
        50..75 => 2,
        25..50 => 1,
        _ => 0,
    }
}

pub fn shutdown() {
    SHUT_DOWN.set(true);
    kill_portal();
}

impl Nm {
    fn publish(&mut self) {
        if self.scanning_until.is_some_and(|until| Instant::now() >= until) {
            self.scanning_until = None;
            self.push(|net| net.set_scanning(false));
        }
        if let Some(open) = self.portal.poll(&self.manager) {
            self.push(move |net| net.set_portal_open(open));
        }
        let snap = self.snapshot();
        if matches!(snap.state, NetState::Limited | NetState::Portal)
            && snap.primary != "/"
            && self.proxy_rechecked_for != snap.primary
        {
            self.proxy_rechecked_for.clone_from(&snap.primary);
            self.recheck_proxy(snap.primary.clone());
        }
        if self.last_published.as_ref() != Some(&snap) {
            self.last_published = Some(snap.clone());
            self.push(move |net| snap.apply(net));
        }
    }
}

fn push(ui: &slint::Weak<AppWindow>, f: impl FnOnce(&Network<'_>) + Send + 'static) {
    if let Err(e) = ui.upgrade_in_event_loop(move |ui| f(&ui.global::<Network<'_>>())) {
        tracing::error!(?e, "cannot update network state");
    }
}

fn sync_model<T: Clone + PartialEq + 'static, K: PartialEq>(
    model: &slint::VecModel<T>,
    rows: Vec<T>,
    key: impl Fn(&T) -> K,
) {
    let keys = rows.iter().map(&key).collect::<Vec<_>>();
    for i in (0..model.row_count()).rev() {
        if model.row_data(i).is_none_or(|r| !keys.contains(&key(&r))) {
            model.remove(i);
        }
    }
    for (i, (row, k)) in rows.into_iter().zip(&keys).enumerate() {
        let found =
            (i..model.row_count()).find(|&j| model.row_data(j).is_some_and(|r| key(&r) == *k));
        match found {
            Some(j) => {
                if j != i {
                    let moved = model.remove(j);
                    model.insert(i, moved);
                }
                if model.row_data(i).as_ref() != Some(&row) {
                    model.set_row_data(i, row);
                }
            }
            None => model.insert(i, row),
        }
    }
}

fn connect_nm(ui: &slint::Weak<AppWindow>, rx: &mpsc::Receiver<Cmd>) -> Option<Nm> {
    const MAX_BACKOFF: Duration = Duration::from_secs(30);
    let mut backoff = Duration::from_secs(1);
    loop {
        if SHUT_DOWN.get() {
            return None;
        }
        let e = match Nm::new(ui.clone()) {
            Ok(nm) => return Some(nm),
            Err(e) => e,
        };
        if backoff == Duration::from_secs(1) {
            tracing::error!(?e, "cannot talk to NetworkManager");
            push(ui, |net| net.set_wifi_available(false));
        } else {
            tracing::debug!(?e, "still cannot talk to NetworkManager");
        }
        let deadline = Instant::now() + backoff;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(_) => push(ui, stop_busy),
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

fn run_worker(ui: &slint::Weak<AppWindow>, rx: mpsc::Receiver<Cmd>) {
    let Some(mut nm) = connect_nm(ui, &rx) else { return };
    nm.rx = Some(rx);
    nm.scan();
    nm.publish();
    while !SHUT_DOWN.get() {
        let poll = if ON_PAGE.get() { POLL_ON_PAGE } else { POLL_OFF_PAGE };
        let timeout = (nm.scanning_until)
            .map_or(poll, |until| until.saturating_duration_since(Instant::now()).min(poll));
        match nm.next_cmd(timeout) {
            Ok(cmd) => nm.handle(cmd),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return kill_portal(),
        }
        nm.publish();
    }
}

struct WorkerGone(slint::Weak<AppWindow>);

impl Drop for WorkerGone {
    fn drop(&mut self) {
        if SHUT_DOWN.get() && !std::thread::panicking() {
            tracing::debug!("network worker stopped for the shutdown");
        } else {
            tracing::error!("network worker stopped");
        }
        push(&self.0, stop_busy);
    }
}

#[derive(Clone)]
struct Worker {
    tx: mpsc::Sender<Cmd>,
    ui: slint::Weak<AppWindow>,
}

impl Worker {
    fn spawn(ui: &slint::Weak<AppWindow>) -> Self {
        let (tx, rx) = mpsc::channel();
        let worker_ui = ui.clone();
        std::thread::spawn(move || {
            let _guard = WorkerGone(worker_ui.clone());
            run_worker(&worker_ui, rx);
        });
        Self { tx, ui: ui.clone() }
    }

    fn send(&self, cmd: Cmd) {
        if let Err(e) = self.tx.send(cmd) {
            tracing::error!(?e, "network worker is gone");
            push(&self.ui, stop_busy);
        }
    }
}

macro_rules! fwd {
    ($worker:expr, || $cmd:expr) => {{
        let worker = $worker.clone();
        move || worker.send($cmd)
    }};
    ($worker:expr, |$($arg:ident),*| $cmd:expr) => {{
        let worker = $worker.clone();
        move |$($arg),*| worker.send($cmd)
    }};
}

fn init_helpers(net: &Network<'_>) {
    net.on_derive_hostname(|name, username| device_hostname(&name, &username).into());
    net.on_realm(|username| realm(&username).into());
    net.on_is_pkcs12(|path| is_pkcs12(&path));
    net.on_trim(|text| text.trim().into());
    net.on_file_name(|path| {
        std::path::Path::new(path.as_str())
            .file_name()
            .map_or_else(|| path.clone(), |name| name.to_string_lossy().as_ref().into())
    });
}

pub fn initialize_ui(ui: &slint::Weak<AppWindow>, net: &Network<'_>) {
    let worker = Worker::spawn(ui);
    net.set_persist_offline_btn(crate::CFG.persist_no_internet_btn());
    init_helpers(net);
    net.on_browse({
        let ui = ui.clone();
        move |dir, pac, all| {
            BrowseRequest { directory: dir.to_string(), filter: FileFilter::from_flags(pac, all) }
                .run(&ui);
        }
    });
    net.on_refresh(fwd!(worker, || Cmd::Refresh));
    net.on_enable_wifi(fwd!(worker, || Cmd::EnableWifi));
    net.on_connect(fwd!(worker, |ssid, password| Cmd::Connect {
        ssid: ssid.into(),
        password: password.into(),
        visit: PAGE_VISIT.current(),
    }));
    net.on_connect_hidden(fwd!(worker, |ssid, security, password, visit| Cmd::ConnectHidden {
        ssid: ssid.into(),
        key_mgmt: security.into(),
        password: password.into(),
        visit,
    }));
    net.on_connect_enterprise(fwd!(worker, |login, tls_only, visit| Cmd::ConnectEnterprise {
        login,
        tls_only,
        visit
    }));
    net.on_set_proxy(fwd!(worker, |url, bypass, persist, visit| Cmd::SetProxy {
        url: url.trim().into(),
        bypass: bypass.into(),
        persist,
        visit,
    }));
    net.on_load_ip(fwd!(worker, |ssid, visit| Cmd::LoadIp { ssid: ssid.into(), visit }));
    net.on_save_ip(fwd!(worker, |ssid, ip, visit| Cmd::SaveIp { ssid: ssid.into(), ip, visit }));
    net.on_open_portal(fwd!(worker, |url, bypass| Cmd::OpenPortal {
        proxy: (!url.is_empty()).then(|| (url.into(), bypass.into())),
        visit: PAGE_VISIT.current(),
    }));
    net.on_close_portal(fwd!(worker, || Cmd::ClosePortal));
    net.on_page_changed(|on_page| {
        ON_PAGE.set(on_page);
        PAGE_VISIT.next();
    });
    net.on_save({
        let ui = ui.clone();
        move || {
            PAGE_VISIT.next();
            std::thread::spawn(kill_portal);
            if let Some(ui) = ui.upgrade() {
                save(&ui.global::<Network<'_>>());
            }
        }
    });
}

fn save(net: &Network<'_>) {
    net.set_portal_open(false);
    net.set_password_ssid("".into());
    net.set_enterprise_open(false);
    let mut settings = crate::SETTINGS.write();
    settings.proxy = libtaidan::proxy::Proxy::new(&net.get_proxy_url(), &net.get_proxy_bypass());
    net.get_device_name().trim().clone_into(&mut settings.device_name);
    settings.hostname = net.get_hostname().into();
}
