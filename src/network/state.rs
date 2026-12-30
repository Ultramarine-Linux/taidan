use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use slint::Model as _;
use zbus::blocking::Connection;
use zbus::proxy::{CacheProperties, Defaults};
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use crate::ui::{AppWindow, NetState, Network, WifiNetwork};

use super::nm::{
    self, Ap, CONNECTIVITY_PORTAL, DEVICE_STATE_ACTIVATED, DEVICE_STATE_DISCONNECTED,
    DEVICE_STATE_PREPARE, DEVICE_TYPE_ETHERNET, DEVICE_TYPE_WIFI, Failure, KeyMgmt, NmSettings,
};
use super::portal::Portal;
use super::settings::{IpConfig, parse_mac};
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
                super::connect::HiddenConnection { ssid: &ssid, key_mgmt, password: &password }
                    .connect(self, visit);
            }
            Cmd::ConnectEnterprise { login, tls_only, visit } => {
                self.connect_enterprise(login, tls_only, visit);
            }
            Cmd::SetProxy { url, bypass, persist, visit } => {
                super::proxy::ProxySettings { url, bypass, persist }.apply(self, visit);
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
}
