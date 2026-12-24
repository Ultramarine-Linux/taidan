use std::time::{Duration, Instant};

use futures::{FutureExt as _, StreamExt as _};
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use crate::ui::{EnterpriseLogin, Security};

use super::browse::install_certs;
use super::nm::{
    self, ACTIVE_STATE_ACTIVATED, ACTIVE_STATE_DEACTIVATED, DEVICE_STATE_FAILED, FAILED,
    FAILED_SECRETS, FAILED_TIMEOUT, Failure, KeyMgmt, REASONS_BAD_SECRETS,
};
use super::settings::{IpConfig, WIRED_8021X_ID, enterprise_settings, wifi_settings};
use super::state::Nm;
use super::{Dialog, PAGE_VISIT, POLL_ON_PAGE, Visit};

pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);

impl Nm {
    /// a failed device moves on to disconnected right away and forgets the reason, so polling
    /// rarely sees it
    pub(super) fn watch(&self, dev: &ObjectPath<'_>) -> Option<zbus::proxy::SignalStream<'static>> {
        let dev = self.at::<nm::Device<'_>>(dev).ok()?;
        zbus::block_on(dev.inner().inner().receive_signal("StateChanged"))
            .inspect_err(|e| tracing::warn!(?e, "cannot watch the device state"))
            .ok()
    }

    pub(super) fn wait(
        &mut self,
        path: &ObjectPath<'_>,
        dev: &ObjectPath<'_>,
        mut watch: Option<zbus::proxy::SignalStream<'static>>,
    ) -> Result<(), Failure> {
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let (active, dev) =
            (self.at::<nm::ActiveConnection<'_>>(path), self.at::<nm::Device<'_>>(dev));
        let mut reason = 0;
        let mut drain = |reason: &mut u32| {
            let Some(watch) = &mut watch else { return };
            while let Some(Some(msg)) = watch.next().now_or_never() {
                if let Ok((DEVICE_STATE_FAILED, _, r)) = msg.body().deserialize::<(u32, u32, u32)>()
                {
                    *reason = r;
                }
            }
        };
        let mut published = Instant::now();
        loop {
            drain(&mut reason);
            if let Ok(dev) = &dev
                && dev.state().is_ok_and(|s| s == DEVICE_STATE_FAILED)
                && let Ok((_, r)) = dev.state_reason()
            {
                reason = r;
            }
            match active.as_ref().map(nm::ActiveConnection::state) {
                Ok(Ok(ACTIVE_STATE_ACTIVATED)) => return Ok(()),
                Ok(Ok(ACTIVE_STATE_DEACTIVATED) | Err(_)) | Err(_) => break,
                Ok(Ok(_)) => {}
            }
            if Instant::now() > deadline {
                if let Err(e) = self.manager.deactivate_connection(path) {
                    tracing::warn!(?e, "cannot stop the connection that took too long");
                }
                return Err(FAILED_TIMEOUT);
            }
            if published.elapsed() >= POLL_ON_PAGE {
                published = Instant::now();
                self.publish();
            }
            self.run_quick_cmds();
            std::thread::sleep(Duration::from_millis(300));
        }
        drain(&mut reason);
        if reason == 0
            && let Ok(dev) = &dev
        {
            reason = dev.state_reason().map_or(0, |(_, r)| r);
        }
        tracing::warn!(reason, "connection failed");
        Err(if REASONS_BAD_SECRETS.contains(&reason) { FAILED_SECRETS } else { FAILED })
    }

    pub(super) fn add_and_connect(
        &mut self,
        ssid: &[u8],
        mut settings: nm::ConnSettings<'_>,
    ) -> Result<(), Failure> {
        let dev = self.wifi_device_for(ssid).ok_or(FAILED)?;
        let old = self.known().remove(ssid).unwrap_or_default();
        let was_active = self.active_on(&dev).filter(|active| old.contains(active));
        let ip = self.pending_ip.get(ssid).cloned().or_else(|| {
            let mut ordered = was_active.iter().chain(&old);
            ordered.find_map(|path| {
                let old = self.settings_of(path)?;
                Some(IpConfig::from_settings(&old)).filter(|ip| *ip != IpConfig::default())
            })
        });
        if let Some(ip) = ip {
            for (name, values) in ip.sections() {
                settings.entry(name).or_default().extend(values);
            }
        }
        let res = self.replace(&dev, settings, old, was_active);
        if res.is_ok() {
            self.pending_ip.remove(ssid);
        }
        res
    }

    pub(super) fn replace(
        &mut self,
        dev: &ObjectPath<'_>,
        settings: nm::ConnSettings<'_>,
        old: Vec<OwnedObjectPath>,
        was_active: Option<OwnedObjectPath>,
    ) -> Result<(), Failure> {
        let root = ObjectPath::from_static_str_unchecked("/");
        let watch = self.watch(dev);
        let (conn, active) =
            self.manager.add_and_activate_connection(settings, dev, &root).map_err(|e| {
                tracing::error!(?e, "cannot add connection");
                FAILED
            })?;
        let res = self.wait(&active, dev, watch);
        if res.is_err() {
            self.delete(&conn);
            if let Some(old) = was_active
                && let Err(e) = self.manager.activate_connection(&old, dev, &root)
            {
                tracing::warn!(?e, "cannot reactivate the previous connection");
            }
        } else {
            for old in old {
                self.delete(&old);
            }
        }
        res
    }

    pub(super) fn activate(
        &mut self,
        conn: &ObjectPath<'_>,
        dev: &ObjectPath<'_>,
    ) -> Result<(), Failure> {
        let root = ObjectPath::from_static_str_unchecked("/");
        let watch = self.watch(dev);
        let active = self.manager.activate_connection(conn, dev, &root).map_err(|e| {
            tracing::error!(?e, "cannot activate connection");
            FAILED
        })?;
        self.wait(&active, dev, watch)
    }

    pub(super) fn connect(&mut self, name: &str, password: &str) -> Result<(), Failure> {
        let ssid = self.ssid_of(name);
        let dev = self.wifi_device_for(&ssid).ok_or(FAILED)?;
        let saved = self.known_one(&ssid);
        if password.is_empty()
            && let Some(saved) = &saved
        {
            return self.activate(saved, &dev);
        }
        let saved = saved.and_then(|path| self.settings_of(&path)?.security());
        let (key_mgmt, hidden) = match self.ap(&ssid) {
            Some(ap) => (ap.key_mgmt, saved.is_some_and(|(_, hidden)| hidden)),
            None => saved.ok_or_else(|| {
                tracing::warn!(name, "network is gone");
                FAILED
            })?,
        };
        self.connect_with(&ssid, name, key_mgmt, hidden, password)
    }

    pub(super) fn connect_with(
        &mut self,
        ssid: &[u8],
        name: &str,
        key_mgmt: KeyMgmt,
        hidden: bool,
        password: &str,
    ) -> Result<(), Failure> {
        key_mgmt.check_password(password)?;
        self.add_and_connect(ssid, wifi_settings(ssid, name, key_mgmt, password, hidden))
    }

    pub(super) fn connect_and_report(&mut self, ssid: String, password: &str, visit: Visit) {
        self.start_connecting(&ssid);
        let res = self.connect(&ssid, password);
        let security = self.ap_named(&ssid).map(|ap| ap.key_mgmt.security());
        // on an open network a supplicant disconnect means something else, like a MAC filter
        let failure = match res {
            Ok(()) => "",
            Err(FAILED_SECRETS) if security == Some(Security::Open) => FAILED,
            Err(failure) => failure,
        };
        let security = security.unwrap_or(Security::Unsupported);
        self.push(move |net| {
            let page_current = PAGE_VISIT.is_current(visit);
            net.invoke_connect_finished(ssid.into(), failure.into(), security, page_current);
        });
    }

    pub(super) fn connect_hidden(
        &mut self,
        ssid: &str,
        key_mgmt: KeyMgmt,
        password: &str,
        visit: Visit,
    ) {
        self.start_connecting(ssid);
        let res = self.connect_with(ssid.as_bytes(), ssid, key_mgmt, true, password);
        self.report(Dialog::Hidden, visit, res);
    }

    pub(super) fn connect_enterprise(
        &mut self,
        mut login: EnterpriseLogin,
        tls_only: bool,
        visit: Visit,
    ) {
        if self.ap_named(&login.ssid).is_none() {
            login.ssid = login.ssid.trim().into();
        }
        if !login.wired {
            self.start_connecting(&login.ssid);
        }
        let res = install_certs(&mut login).and_then(|certs| {
            let res = if login.wired {
                self.connect_wired_8021x(&login)
            } else {
                self.connect_wifi_8021x(&login, tls_only)
            };
            certs.finish(res.is_ok());
            res
        });
        self.report(Dialog::Enterprise, visit, res);
    }

    pub(super) fn connect_wifi_8021x(
        &mut self,
        login: &EnterpriseLogin,
        tls_only: bool,
    ) -> Result<(), Failure> {
        let ssid = self.ssid_of(&login.ssid);
        let (key_mgmt, hidden) = match self.seen_key_mgmt.get(&ssid) {
            Some(&key_mgmt) => (key_mgmt, false),
            None if tls_only => (KeyMgmt::EnterpriseSuiteB, true),
            None => (KeyMgmt::Enterprise, true),
        };
        self.add_and_connect(&ssid, enterprise_settings(login, &ssid, hidden, key_mgmt))
    }

    pub(super) fn connect_wired_8021x(&mut self, login: &EnterpriseLogin) -> Result<(), Failure> {
        let dev = self.ethernet_device().ok_or(FAILED)?;
        let old = (self.saved().into_iter())
            .filter(|path| {
                (self.settings_of(path))
                    .is_some_and(|s| s.str("connection", "id") == Some(WIRED_8021X_ID))
            })
            .collect::<Vec<_>>();
        let was_active = self.active_on(&dev).filter(|active| old.contains(active));
        let settings = enterprise_settings(login, &[], false, KeyMgmt::Enterprise);
        self.replace(&dev, settings, old, was_active)
    }
}
