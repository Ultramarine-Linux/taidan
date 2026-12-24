use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use slint::Model as _;
use zbus::blocking::Connection;
use zbus::proxy::{CacheProperties, Defaults};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

use crate::ui::{AppWindow, IpSettings, NetState, Network, WifiNetwork};

use super::nm::{
    self, Ap, CONNECTIVITY_PORTAL, DEVICE_STATE_ACTIVATED, DEVICE_STATE_DISCONNECTED,
    DEVICE_STATE_PREPARE, DEVICE_TYPE_ETHERNET, DEVICE_TYPE_WIFI, FAILED_IP, FAILED_IP_RECONNECT,
    Failure, KeyMgmt, NmSettings, PROXY_FAILED, PROXY_INVALID,
};
use super::portal::Portal;
use super::settings::{IP_KEYS, IpConfig, parse_mac, wired_settings};
use super::{Cmd, Dialog, SCAN_RESULTS_DELAY, Visit, bars, push, sync_model};

pub(super) const CHECK_URI: &str = "http://fedoraproject.org/static/hotspot.txt";

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Snapshot {
    pub state: NetState,
    pub primary: String,
    pub wifi: bool,
    pub radio: Radio,
    pub ethernet: bool,
    pub wired: bool,
    pub networks: Vec<WifiNetwork>,
}

impl Snapshot {
    pub(super) fn apply(self, net: &Network<'_>) {
        net.set_state(self.state);
        net.set_primary_connection(self.primary.into());
        net.set_wifi_available(self.wifi);
        net.set_wifi_enabled(self.radio == Radio::On);
        net.set_wifi_hardware_enabled(self.radio != Radio::HardwareOff);
        net.set_ethernet(self.ethernet);
        net.set_wired(self.wired);
        net.set_connected_ssid(
            self.networks.iter().find(|n| n.connected).map_or_default(|n| n.ssid.clone()),
        );
        let model = net.get_networks();
        if let Some(model) = model.as_any().downcast_ref::<slint::VecModel<WifiNetwork>>() {
            sync_model(model, self.networks, |n| n.ssid.clone());
        } else {
            net.set_networks(slint::ModelRc::new(slint::VecModel::from(self.networks)));
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Radio {
    #[default]
    On,
    Off,
    HardwareOff,
}

pub(super) struct Nm {
    pub conn: Connection,
    pub manager: nm::NetworkManager<'static>,
    pub ui: slint::Weak<AppWindow>,
    pub aps: Vec<Ap>,
    pub seen_key_mgmt: HashMap<Vec<u8>, KeyMgmt>,
    pub pending_ip: HashMap<Vec<u8>, IpConfig>,
    pub last_published: Option<Snapshot>,
    pub portal: Portal,
    pub scanning_until: Option<Instant>,
    pub rx: Option<mpsc::Receiver<Cmd>>,
    pub deferred: VecDeque<Cmd>,
    pub proxy_rechecked_for: String,
}

impl Nm {
    pub(super) fn new(ui: slint::Weak<AppWindow>) -> zbus::Result<Self> {
        let conn = Connection::system()?;
        let manager = zbus::blocking::proxy::Builder::new(&conn)
            .cache_properties(CacheProperties::No)
            .build()?;
        Ok(Self {
            conn,
            manager,
            ui,
            aps: vec![],
            seen_key_mgmt: HashMap::new(),
            pending_ip: HashMap::new(),
            last_published: None,
            portal: Portal::default(),
            scanning_until: None,
            rx: None,
            deferred: VecDeque::new(),
            proxy_rechecked_for: String::new(),
        })
    }

    pub(super) fn push(&self, f: impl FnOnce(&Network<'_>) + Send + 'static) {
        push(&self.ui, f);
    }

    pub(super) fn report(&self, dialog: Dialog, visit: Visit, res: Result<(), Failure>) {
        self.push(move |net| _ = dialog.report(net, visit, res));
    }

    pub(super) fn start_connecting(&self, ssid: &str) {
        let ssid = slint::SharedString::from(ssid);
        self.push(move |net| net.invoke_connecting(ssid));
    }

    pub(super) fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Refresh => self.refresh(),
            Cmd::Connect { ssid, password, visit } => {
                self.connect_and_report(ssid, &password, visit);
            }
            Cmd::ConnectHidden { ssid, key_mgmt, password, visit } => {
                self.connect_hidden(&ssid, key_mgmt, &password, visit);
            }
            Cmd::ConnectEnterprise { login, tls_only, visit } => {
                self.connect_enterprise(login, tls_only, visit);
            }
            Cmd::SetProxy { url, bypass, persist, visit } => {
                self.set_proxy(url, bypass, persist, visit);
            }
            Cmd::OpenPortal { proxy, visit } => self.open_portal(proxy, visit),
            Cmd::ClosePortal => self.close_portal(),
            Cmd::LoadIp { ssid, visit } => self.load_ip_into_dialog(&ssid, visit),
            Cmd::SaveIp { ssid, ip, visit } => self.save_ip_from_dialog(&ssid, &ip, visit),
            Cmd::EnableWifi => self.enable_wifi(),
        }
    }

    pub(super) fn refresh(&mut self) {
        self.push(|net| net.set_scanning(true));
        self.scan();
        self.scanning_until = Some(Instant::now() + SCAN_RESULTS_DELAY);
    }

    pub(super) fn enable_wifi(&mut self) {
        if let Err(e) = self.manager.set_wireless_enabled(true) {
            tracing::error!(?e, "cannot turn on wi-fi");
            return;
        }
        self.push(|net| net.set_scanning(true));
        self.scanning_until = Some(Instant::now() + SCAN_RESULTS_DELAY * 2);
    }

    pub(super) fn primary(&self) -> String {
        self.manager.primary_connection().map_or_else(|_| "/".to_owned(), |p| p.as_str().to_owned())
    }

    pub(super) fn check_uri(&self) -> String {
        (self.manager.connectivity_check_uri().ok())
            .filter(|uri| !uri.is_empty())
            .unwrap_or_else(|| CHECK_URI.to_owned())
    }

    pub(super) fn recheck_proxy(&self, primary: String) {
        let (ui, uri) = (self.ui.clone(), self.check_uri());
        self.push(move |net| {
            if net.get_proxy_checked_on().as_str() == primary {
                return;
            }
            let Some(proxy) =
                libtaidan::proxy::Proxy::new(&net.get_proxy_url(), &net.get_proxy_bypass())
            else {
                return;
            };
            std::thread::spawn(move || check_proxy_on(&ui, proxy, &uri, primary));
        });
    }

    pub(super) fn set_proxy(&self, url: String, bypass: String, persist: bool, visit: Visit) {
        let (uri, primary, ui) = (self.check_uri(), self.primary(), self.ui.clone());
        std::thread::spawn(move || {
            let res = if url.is_empty() {
                Ok(None)
            } else {
                libtaidan::proxy::Proxy::new(&url, &bypass)
                    .ok_or(PROXY_INVALID)
                    .and_then(|proxy| check_proxy(&proxy, &uri).map(|()| Some(proxy)))
            };
            push(&ui, move |net| {
                let Some(proxy) = Dialog::Proxy.report(net, visit, res) else { return };
                let public = proxy.as_ref().map(libtaidan::proxy::Proxy::public_url);
                net.set_proxy_public(public.unwrap_or_default().into());
                let (url, bypass) = proxy.map_or_else(
                    || (String::new(), DEFAULT_BYPASS.to_owned()),
                    |p| (p.url, p.no_proxy.replace(',', ", ")),
                );
                net.set_proxy_checked_on(if url.is_empty() { "" } else { primary.as_str() }.into());
                net.set_proxy_url(url.into());
                net.set_proxy_persist(persist);
                net.set_proxy_bypass(bypass.into());
            });
        });
    }

    pub(super) fn next_cmd(&mut self, timeout: Duration) -> Result<Cmd, mpsc::RecvTimeoutError> {
        if let Some(cmd) = self.deferred.pop_front() {
            return Ok(cmd);
        }
        let rx = self.rx.as_ref().ok_or(mpsc::RecvTimeoutError::Disconnected)?;
        rx.recv_timeout(timeout)
    }

    pub(super) fn run_quick_cmds(&mut self) {
        let Some(rx) = self.rx.take() else { return };
        while let Ok(cmd) = rx.try_recv() {
            let quick = matches!(cmd, Cmd::Refresh | Cmd::LoadIp { .. } | Cmd::SetProxy { .. });
            if quick && self.deferred.is_empty() {
                self.handle(cmd);
            } else {
                self.deferred.push_back(cmd);
            }
        }
        self.rx = Some(rx);
    }

    pub(super) fn ap(&self, ssid: &[u8]) -> Option<&Ap> {
        self.aps.iter().find(|ap| ap.ssid == ssid)
    }

    pub(super) fn ap_named(&self, name: &str) -> Option<&Ap> {
        self.aps.iter().find(|ap| ap.name == name)
    }

    pub(super) fn ssid_of(&self, name: &str) -> Vec<u8> {
        self.ap_named(name).map_or_else(|| name.as_bytes().to_vec(), |ap| ap.ssid.clone())
    }

    pub(super) fn at<'a, P>(&self, path: &'a ObjectPath<'a>) -> zbus::Result<P>
    where
        P: From<zbus::Proxy<'a>> + Defaults,
    {
        zbus::blocking::proxy::Builder::<P>::new(&self.conn)
            .path(path)?
            .cache_properties(CacheProperties::No)
            .build()
    }

    pub(super) fn device_state(&self, path: &ObjectPath<'_>) -> zbus::Result<u32> {
        self.at::<nm::Device<'_>>(path).and_then(|d| d.state())
    }

    pub(super) fn devices_of(&self, kind: u32) -> Vec<OwnedObjectPath> {
        let devices = self.manager.get_devices().unwrap_or_default();
        devices
            .into_iter()
            .filter(|path| {
                self.at::<nm::Device<'_>>(path)
                    .and_then(|d| d.device_type())
                    .is_ok_and(|t| t == kind)
            })
            .collect()
    }

    pub(super) fn best_device(&self, kind: u32) -> Option<OwnedObjectPath> {
        self.ranked_devices(kind).into_iter().next()
    }

    pub(super) fn ranked_devices(&self, kind: u32) -> Vec<OwnedObjectPath> {
        let rank = |path: &OwnedObjectPath| match self.device_state(path) {
            Ok(DEVICE_STATE_PREPARE..=DEVICE_STATE_ACTIVATED) => 0,
            Ok(s) if s >= DEVICE_STATE_DISCONNECTED => 1,
            _ => 2,
        };
        let mut devices = self.devices_of(kind);
        devices.sort_by_cached_key(rank);
        devices
    }

    pub(super) fn wifi_device_for(&self, ssid: &[u8]) -> Option<OwnedObjectPath> {
        (self.ap(ssid).map(|ap| ap.device.clone())).or_else(|| self.best_device(DEVICE_TYPE_WIFI))
    }

    pub(super) fn scan(&self) {
        for dev in self.devices_of(DEVICE_TYPE_WIFI) {
            if let Err(e) =
                self.at::<nm::Wireless<'_>>(&dev).and_then(|w| w.request_scan(HashMap::new()))
            {
                tracing::debug!(?e, ?dev, "cannot request wi-fi scan");
            }
        }
    }

    pub(super) fn settings(&self) -> zbus::Result<nm::Settings<'static>> {
        zbus::blocking::proxy::Builder::new(&self.conn).build()
    }

    pub(super) fn saved(&self) -> Vec<OwnedObjectPath> {
        self.settings().and_then(|s| s.list_connections()).unwrap_or_default()
    }

    pub(super) fn settings_of(&self, path: &ObjectPath<'_>) -> Option<NmSettings> {
        self.at::<nm::SettingsConnection<'_>>(path).ok()?.get_settings().ok().map(NmSettings)
    }

    pub(super) fn known(&self) -> HashMap<Vec<u8>, Vec<OwnedObjectPath>> {
        let mut known: HashMap<Vec<u8>, Vec<OwnedObjectPath>> = HashMap::new();
        for path in self.saved() {
            let ssid = self.settings_of(&path).and_then(|s| s.get("802-11-wireless", "ssid"));
            if let Some(ssid) = ssid {
                known.entry(ssid).or_default().push(path);
            }
        }
        known
    }

    pub(super) fn known_one(&self, ssid: &[u8]) -> Option<OwnedObjectPath> {
        let saved = self.known().remove(ssid)?;
        let active = (self.devices_of(DEVICE_TYPE_WIFI).iter())
            .filter_map(|dev| self.active_on(dev))
            .find(|active| saved.contains(active));
        active.or_else(|| saved.into_iter().next())
    }

    pub(super) fn access_points(&self, devs: &[OwnedObjectPath]) -> (Vec<Ap>, Vec<Vec<u8>>) {
        let mut aps: Vec<Ap> = vec![];
        let mut active = vec![];
        for dev in devs {
            let Ok(wireless) = self.at::<nm::Wireless<'_>>(dev) else { continue };
            let read = |path: &ObjectPath<'_>| -> zbus::Result<Ap> {
                let ap = self.at::<nm::AccessPoint<'_>>(path)?;
                let ssid = ap.ssid()?;
                Ok(Ap {
                    name: String::from_utf8_lossy(&ssid).into_owned(),
                    ssid,
                    strength: ap.strength()?,
                    key_mgmt: KeyMgmt::from_flags(ap.flags()?, ap.wpa_flags()?, ap.rsn_flags()?),
                    device: dev.clone(),
                })
            };
            let on = wireless
                .active_access_point()
                .ok()
                .filter(|path| path.as_str() != "/")
                .and_then(|path| read(&path).ok())
                .map(|ap| ap.ssid);
            for path in wireless.get_all_access_points().unwrap_or_default() {
                let Ok(ap) = read(&path) else { continue };
                if ap.ssid.is_empty() {
                    continue;
                }
                let connected = on.as_ref() == Some(&ap.ssid);
                match aps.iter_mut().find(|a| a.ssid == ap.ssid) {
                    Some(a)
                        if connected || (a.strength < ap.strength && !active.contains(&a.ssid)) =>
                    {
                        let key_mgmt = a.key_mgmt.min(ap.key_mgmt);
                        *a = Ap { key_mgmt, ..ap };
                    }
                    Some(a) => a.key_mgmt = a.key_mgmt.min(ap.key_mgmt),
                    None => aps.push(ap),
                }
            }
            active.extend(on);
        }
        (aps, active)
    }

    pub(super) fn snapshot(&mut self) -> Snapshot {
        let portal = self.manager.connectivity().is_ok_and(|c| c == CONNECTIVITY_PORTAL);
        let state = match self.manager.state().unwrap_or_default() {
            _ if portal => NetState::Portal,
            70 => NetState::Online,
            50 | 60 => NetState::Limited,
            40 => NetState::Connecting,
            _ => NetState::Offline,
        };
        let ethernet_devices = self.devices_of(DEVICE_TYPE_ETHERNET);
        let radio = if !self.manager.wireless_hardware_enabled().unwrap_or(true) {
            Radio::HardwareOff
        } else if !self.manager.wireless_enabled().unwrap_or(true) {
            Radio::Off
        } else {
            Radio::On
        };
        let devs = self.ranked_devices(DEVICE_TYPE_WIFI);
        let mut snap = Snapshot {
            state,
            primary: self.primary(),
            wifi: !devs.is_empty(),
            radio,
            ethernet: !ethernet_devices.is_empty(),
            wired: (ethernet_devices.iter())
                .any(|path| self.device_state(path).is_ok_and(|s| s == DEVICE_STATE_ACTIVATED)),
            networks: vec![],
        };
        if devs.is_empty() {
            self.aps.clear();
            return snap;
        }
        let (aps, active) = self.access_points(&devs);
        let known = self.known();
        snap.networks = aps
            .iter()
            .map(|ap| WifiNetwork {
                ssid: ap.name.as_str().into(),
                strength: bars(ap.strength),
                security: ap.key_mgmt.security(),
                known: known.contains_key(&ap.ssid),
                connected: active.contains(&ap.ssid),
            })
            .collect();
        snap.networks.sort_by(|a, b| {
            (b.connected, b.strength).cmp(&(a.connected, a.strength)).then(a.ssid.cmp(&b.ssid))
        });
        self.seen_key_mgmt.extend(aps.iter().map(|ap| (ap.ssid.clone(), ap.key_mgmt)));
        self.aps = aps;
        snap
    }

    pub(super) fn delete(&self, path: &ObjectPath<'_>) {
        if let Err(e) = self.at::<nm::SettingsConnection<'_>>(path).and_then(|c| c.delete()) {
            tracing::warn!(?e, ?path, "cannot delete connection");
        }
    }

    pub(super) fn ethernet_device(&self) -> Option<OwnedObjectPath> {
        self.best_device(DEVICE_TYPE_ETHERNET)
    }

    pub(super) fn active_on(&self, dev: &ObjectPath<'_>) -> Option<OwnedObjectPath> {
        let active = self.at::<nm::Device<'_>>(dev).ok()?.active_connection().ok()?;
        if active.as_str() == "/" {
            return None;
        }
        self.at::<nm::ActiveConnection<'_>>(&active).ok()?.connection().ok()
    }

    pub(super) fn ethernet_connection(&self, dev: &ObjectPath<'_>) -> Option<OwnedObjectPath> {
        let device = self.at::<nm::Device<'_>>(dev).ok()?;
        self.active_on(dev)
            .or_else(|| device.available_connections().ok()?.into_iter().next())
            .or_else(|| {
                let iface = device.interface().ok()?;
                let mac = self
                    .at::<nm::Wired<'_>>(dev)
                    .and_then(|w| w.perm_hw_address())
                    .ok()
                    .and_then(|a| parse_mac(&a));
                self.saved().into_iter().find(|path| {
                    let Some(s) = self.settings_of(path) else { return false };
                    let is_port = ["controller", "master"]
                        .iter()
                        .any(|key| s.str("connection", key).is_some_and(|c| !c.is_empty()));
                    let bound_to_other_card = (s.get::<Vec<u8>>("802-3-ethernet", "mac-address"))
                        .is_some_and(|m| {
                            !m.is_empty() && mac.as_ref().is_some_and(|mac| *mac != m)
                        });
                    s.str("connection", "type") == Some("802-3-ethernet")
                        && (s.str("connection", "interface-name"))
                            .is_none_or(|name| name.is_empty() || name == iface)
                        && !is_port
                        && !bound_to_other_card
                })
            })
    }

    pub(super) fn ip_connection(&self, ssid: &str) -> Option<OwnedObjectPath> {
        if ssid.is_empty() {
            let dev = self.ethernet_device()?;
            self.ethernet_connection(&dev)
        } else {
            self.known_one(&self.ssid_of(ssid))
        }
    }

    pub(super) fn load_ip(&self, ssid: &str) -> IpConfig {
        let settings = self.ip_connection(ssid).and_then(|path| self.settings_of(&path));
        settings.map_or_else(
            || self.pending_ip.get(&self.ssid_of(ssid)).cloned().unwrap_or_default(),
            |settings| IpConfig::from_settings(&settings),
        )
    }

    pub(super) fn load_ip_into_dialog(&self, ssid: &str, visit: Visit) {
        let ip = self.load_ip(ssid).display();
        self.push(move |net| {
            if Dialog::Ip.is_current(net, visit) {
                net.set_ip(ip);
                net.set_ip_loading(false);
            }
        });
    }

    pub(super) fn save_ip_from_dialog(&mut self, ssid: &str, ip: &IpSettings, visit: Visit) {
        let res = IpConfig::parse(ip).and_then(|ip| self.save_ip(ssid, ip));
        self.report(Dialog::Ip, visit, res);
    }

    pub(super) fn update_ip(&self, path: &ObjectPath<'_>, ip: &IpConfig) -> zbus::Result<()> {
        let conn = self.at::<nm::SettingsConnection<'_>>(path)?;
        let mut settings = NmSettings(conn.get_settings()?);
        // secrets aren't part of the settings, and updating without them would drop them
        for name in ["802-11-wireless-security", "802-1x"] {
            if settings.0.contains_key(name)
                && let Ok(secrets) = conn.get_secrets(name)
            {
                settings.merge(secrets);
            }
        }
        // NetworkManager refuses DNS servers without IPv6 addressing
        let no_v6 =
            matches!(settings.str("ipv6", "method"), Some("ignore" | "disabled" | "link-local"));
        for (name, values) in ip.sections() {
            let v6 = name == "ipv6";
            if v6 && no_v6 {
                continue;
            }
            let replaced = |key: &str| {
                IP_KEYS.contains(&key)
                    && (!v6 || matches!(key, "dns" | "dns-data" | "ignore-auto-dns"))
            };
            let section = settings.0.entry(name.to_owned()).or_default();
            section.retain(|key, _| !replaced(key));
            for (key, value) in values.into_iter().filter(|(key, _)| replaced(key)) {
                if let Ok(value) = OwnedValue::try_from(value) {
                    section.insert(key.to_owned(), value);
                }
            }
        }
        conn.update(settings.0)
    }

    pub(super) fn save_ip(&mut self, ssid: &str, ip: IpConfig) -> Result<(), Failure> {
        let failed = |e: zbus::Error| {
            tracing::error!(?e, ssid, "cannot save IP settings");
            FAILED_IP
        };
        if !ssid.is_empty() {
            let bytes = self.ssid_of(ssid);
            let Some(conn) = self.known_one(&bytes) else {
                self.pending_ip.insert(bytes, ip);
                return Ok(());
            };
            self.pending_ip.remove(&bytes);
            self.update_ip(&conn, &ip).map_err(failed)?;
            for dev in self.devices_of(DEVICE_TYPE_WIFI) {
                if self.active_on(&dev).as_ref() == Some(&conn) {
                    return self.activate(&conn, &dev).map_err(|_| FAILED_IP_RECONNECT);
                }
            }
            return Ok(());
        }
        let dev = self.ethernet_device().ok_or(FAILED_IP)?;
        let conn = if let Some(conn) = self.ethernet_connection(&dev) {
            self.update_ip(&conn, &ip).map_err(failed)?;
            conn
        } else {
            let mut settings = wired_settings("Wired connection", None);
            settings.extend(ip.sections());
            self.settings().map_err(failed)?.add_connection(settings).map_err(failed)?
        };
        let plugged = self.device_state(&dev).is_ok_and(|s| s >= DEVICE_STATE_DISCONNECTED);
        if plugged { self.activate(&conn, &dev).map_err(|_| FAILED_IP_RECONNECT) } else { Ok(()) }
    }
}

pub(super) fn check_proxy(proxy: &libtaidan::proxy::Proxy, uri: &str) -> Result<(), Failure> {
    let client = proxy.client().map_err(|_| PROXY_INVALID)?;
    let res = crate::RT.block_on(async {
        client.get(uri).timeout(Duration::from_secs(15)).send().await?.error_for_status()
    });
    res.map(|_| ()).map_err(|e| {
        tracing::warn!(?e, uri, "cannot reach the internet through the proxy");
        PROXY_FAILED
    })
}

pub(super) fn check_proxy_on(
    ui: &slint::Weak<AppWindow>,
    proxy: libtaidan::proxy::Proxy,
    uri: &str,
    primary: String,
) {
    if check_proxy(&proxy, uri).is_ok() {
        push(ui, move |net| {
            if net.get_proxy_url().as_str() == proxy.url {
                net.set_proxy_checked_on(primary.into());
            }
        });
    }
}

pub(super) const DEFAULT_BYPASS: &str = "localhost, 127.0.0.1, ::1";
