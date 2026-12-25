//! Loading, editing, and saving connection IP configuration.

use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

use crate::ui::IpSettings;

use super::{
    Dialog, Visit,
    nm::{
        self, DEVICE_STATE_DISCONNECTED, DEVICE_TYPE_WIFI, FAILED_IP, FAILED_IP_RECONNECT, Failure,
        NmSettings,
    },
    settings::{IP_KEYS, IpConfig, wired_settings},
    state::Nm,
};

impl IpConfig {
    /// Replace IP keys while leaving authentication and IPv6 addressing untouched.
    fn apply(&self, settings: &mut NmSettings) -> Result<(), zbus::zvariant::Error> {
        // NetworkManager refuses DNS servers without IPv6 addressing.
        let no_v6 =
            matches!(settings.str("ipv6", "method"), Some("ignore" | "disabled" | "link-local"));
        for (name, values) in self.sections() {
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
                section.insert(key.to_owned(), OwnedValue::try_from(value)?);
            }
        }
        Ok(())
    }
}

impl Nm {
    /// Resolve the saved profile selected by the IP dialog.
    pub(super) fn ip_connection(&self, ssid: &str) -> Option<OwnedObjectPath> {
        if ssid.is_empty() {
            let dev = self.ethernet_device()?;
            self.ethernet_connection(&dev)
        } else {
            self.known_one(&self.ssid_of(ssid))
        }
    }

    /// Load saved IP settings or the pending configuration for an unsaved network.
    pub(super) fn load_ip(&self, ssid: &str) -> IpConfig {
        let settings = self.ip_connection(ssid).and_then(|path| self.settings_of(&path));
        settings.map_or_else(
            || self.pending_ip.get(&self.ssid_of(ssid)).cloned().unwrap_or_default(),
            |settings| IpConfig::from_settings(&settings),
        )
    }

    /// Publish loaded settings only to the current IP dialog.
    pub(super) fn load_ip_into_dialog(&self, ssid: &str, visit: Visit) {
        let ip = self.load_ip(ssid).display();
        self.push(move |net| {
            if Dialog::Ip.is_current(net, visit) {
                net.set_ip(ip);
                net.set_ip_loading(false);
            }
        });
    }

    /// Validate the dialog's input and report the save result.
    pub(super) fn save_ip_from_dialog(&mut self, ssid: &str, ip: &IpSettings, visit: Visit) {
        let res = IpConfig::parse(ip).and_then(|ip| self.save_ip(ssid, ip));
        self.report(Dialog::Ip, visit, res);
    }

    /// Retrieve available secrets before updating a saved connection.
    pub(super) fn update_ip(&self, path: &ObjectPath<'_>, ip: &IpConfig) -> zbus::Result<()> {
        let conn = self.at::<nm::SettingsConnection<'_>>(path)?;
        let mut settings = NmSettings(conn.get_settings()?);
        // Secrets aren't part of the settings; updating without them would drop them.
        for name in ["802-11-wireless-security", "802-1x"] {
            if settings.0.contains_key(name)
                && let Ok(secrets) = conn.get_secrets(name)
            {
                settings.merge(secrets);
            }
        }
        ip.apply(&mut settings)?;
        conn.update(settings.0)
    }

    /// Save or stage IP settings, reactivating an existing connected profile when needed.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use zbus::zvariant::Value;

    fn settings(v6_method: &str) -> NmSettings {
        let sections = HashMap::from([
            ("802-1x", HashMap::from([("password", Value::from("keep-secret"))])),
            ("ipv4", HashMap::from([("dns-data", Value::from(vec!["old"]))])),
            (
                "ipv6",
                HashMap::from([
                    ("method", Value::from(v6_method)),
                    ("gateway", Value::from("2001:db8::1")),
                    ("dns-data", Value::from(vec!["old"])),
                ]),
            ),
        ]);
        NmSettings(
            sections
                .into_iter()
                .map(|(name, values)| {
                    (
                        name.to_owned(),
                        values
                            .into_iter()
                            .map(|(key, value)| {
                                (key.to_owned(), OwnedValue::try_from(value).unwrap())
                            })
                            .collect(),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn editing_dns_preserves_secrets_and_ipv6_addressing() {
        let ip = IpConfig::parse(&IpSettings {
            dns: "1.1.1.1, 2001:db8::2".into(),
            ..Default::default()
        })
        .unwrap();
        let mut settings = settings("manual");
        ip.apply(&mut settings).unwrap();
        assert_eq!(settings.str("802-1x", "password"), Some("keep-secret"));
        assert_eq!(settings.str("ipv6", "method"), Some("manual"));
        assert_eq!(settings.str("ipv6", "gateway"), Some("2001:db8::1"));
        assert!(settings.value("ipv4", "dns-data").is_none());
        assert!(settings.value("ipv6", "dns-data").is_none());
        assert_eq!(settings.get::<bool>("ipv6", "ignore-auto-dns"), Some(true));
    }

    #[test]
    fn disabled_ipv6_settings_are_not_rewritten() {
        for method in ["ignore", "disabled", "link-local"] {
            let mut settings = settings(method);
            IpConfig::default().apply(&mut settings).unwrap();
            assert_eq!(settings.str("ipv6", "method"), Some(method));
            assert!(settings.value("ipv6", "dns-data").is_some());
            assert!(settings.value("ipv6", "ignore-auto-dns").is_none());
        }
    }
}
