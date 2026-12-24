use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use zbus::zvariant::{OwnedValue, Value};

use crate::ui::{CaSource, EapMethod, EnterpriseLogin, IpSettings};

use super::Failure;
use super::nm::{self, FAILED, KeyMgmt, NmSettings, SECRET_FLAG_NOT_REQUIRED};

/// Authentication for a Wi-Fi profile; only personal networks carry a shared password.
pub(super) enum WifiSecurity<'a> {
    Open,
    Owe,
    Wep,
    Psk(&'a str),
    Sae(&'a str),
    Enterprise(&'a EnterpriseLogin),
    EnterpriseSuiteB(&'a EnterpriseLogin),
}

impl<'a> WifiSecurity<'a> {
    /// Select non-enterprise authentication from an access point or hidden-network dialog.
    pub(super) const fn personal(key_mgmt: KeyMgmt, password: &'a str) -> Result<Self, Failure> {
        match key_mgmt {
            KeyMgmt::Open => Ok(Self::Open),
            KeyMgmt::Owe => Ok(Self::Owe),
            KeyMgmt::Wep => Ok(Self::Wep),
            KeyMgmt::Psk => Ok(Self::Psk(password)),
            KeyMgmt::Sae => Ok(Self::Sae(password)),
            KeyMgmt::Enterprise | KeyMgmt::EnterpriseSuiteB => Err(FAILED),
        }
    }

    /// Validate shared passwords without treating EAP credentials as a Wi-Fi PSK.
    pub(super) fn validate(&self) -> Result<(), Failure> {
        match self {
            Self::Psk(password) => KeyMgmt::Psk.check_password(password),
            Self::Sae(password) => KeyMgmt::Sae.check_password(password),
            _ => Ok(()),
        }
    }

    /// Build the wireless security section, omitting it for open and unsupported WEP profiles.
    fn section(&self) -> Option<HashMap<&'static str, Value<'a>>> {
        let key_mgmt = match self {
            Self::Psk(_) => "wpa-psk",
            Self::Sae(_) => "sae",
            Self::Owe => "owe",
            Self::Enterprise(_) => "wpa-eap",
            // This key management setting enables mandatory PMF for Suite-B-192.
            Self::EnterpriseSuiteB(_) => "wpa-eap-suite-b-192",
            Self::Open | Self::Wep => return None,
        };
        let mut section = HashMap::from([("key-mgmt", Value::from(key_mgmt))]);
        if let Self::Psk(password) | Self::Sae(password) = self {
            section.insert("psk", Value::from(*password));
        }
        Some(section)
    }
}

/// A Wi-Fi connection's raw SSID, display name, visibility, and authentication.
pub(super) struct WifiSettings<'a> {
    pub ssid: &'a [u8],
    pub name: &'a str,
    pub hidden: bool,
    pub security: WifiSecurity<'a>,
}

impl<'a> WifiSettings<'a> {
    /// Convert the typed profile to `NetworkManager` sections without logging credentials.
    pub(super) fn into_settings(self) -> nm::ConnSettings<'a> {
        let mut wifi = HashMap::from([
            ("ssid", Value::from(self.ssid.to_vec())),
            ("mode", "infrastructure".into()),
        ]);
        if self.hidden {
            wifi.insert("hidden", true.into());
        }
        let mut settings = HashMap::from([
            (
                "connection",
                HashMap::from([("id", self.name.into()), ("type", "802-11-wireless".into())]),
            ),
            ("802-11-wireless", wifi),
        ]);
        settings
            .extend(self.security.section().map(|section| ("802-11-wireless-security", section)));
        if let WifiSecurity::Enterprise(login) | WifiSecurity::EnterpriseSuiteB(login) =
            self.security
        {
            settings.insert("802-1x", eap_settings(login));
        }
        settings
    }
}

pub(super) fn wired_settings(id: &str, priority: Option<i32>) -> nm::ConnSettings<'_> {
    let mut connection = HashMap::from([("id", id.into()), ("type", "802-3-ethernet".into())]);
    connection.extend(priority.map(|p| ("autoconnect-priority", Value::from(p))));
    HashMap::from([("connection", connection), ("802-3-ethernet", HashMap::new())])
}

pub(super) const WIRED_8021X_ID: &str = "Wired 802.1X";
pub(super) const ABOVE_DEFAULT_WIRED_PRIORITY: i32 = 10;

pub(super) fn realm(username: &str) -> &str {
    username.rsplit_once('@').map_or("", |(_, realm)| realm.trim())
}

/// Enterprise credentials and the fallback security policy for an unseen access point.
pub(super) struct EnterpriseSettings<'a> {
    pub login: &'a EnterpriseLogin,
    pub tls_only: bool,
}

impl EnterpriseSettings<'_> {
    /// Use advertised security, or the TLS-only fallback for an unseen access point.
    pub(super) fn wifi<'a>(&'a self, ssid: &'a [u8], seen: Option<KeyMgmt>) -> WifiSettings<'a> {
        let suite_b = seen == Some(KeyMgmt::EnterpriseSuiteB) || (seen.is_none() && self.tls_only);
        WifiSettings {
            ssid,
            name: &self.login.ssid,
            hidden: seen.is_none(),
            security: if suite_b {
                WifiSecurity::EnterpriseSuiteB(self.login)
            } else {
                WifiSecurity::Enterprise(self.login)
            },
        }
    }

    /// Build a wired 802.1X profile with priority above ordinary wired profiles.
    pub(super) fn wired(&self) -> nm::ConnSettings<'_> {
        let mut settings = wired_settings(WIRED_8021X_ID, Some(ABOVE_DEFAULT_WIRED_PRIORITY));
        settings.insert("802-1x", eap_settings(self.login));
        settings
    }
}

pub(super) fn cert_path(path: &str) -> Value<'static> {
    Value::from(format!("file://{path}\0").into_bytes())
}

pub(super) fn eap_settings(login: &EnterpriseLogin) -> HashMap<&'static str, Value<'_>> {
    let method = match login.method {
        EapMethod::Peap => "peap",
        EapMethod::Ttls => "ttls",
        EapMethod::Tls => "tls",
        EapMethod::Fast => "fast",
        EapMethod::Pwd => "pwd",
        EapMethod::Leap => "leap",
        EapMethod::Md5 => "md5",
    };
    let mut x = HashMap::from([
        ("eap", Value::from(vec![method])),
        ("identity", login.username.as_str().into()),
    ]);
    if login.method != EapMethod::Tls {
        x.insert("password", login.password.as_str().into());
    }
    if matches!(login.method, EapMethod::Peap | EapMethod::Ttls | EapMethod::Fast) {
        if !login.anonymous_identity.is_empty() {
            x.insert("anonymous-identity", login.anonymous_identity.as_str().into());
        }
        let (key, inner) = match (login.method, login.inner.as_str()) {
            (EapMethod::Ttls, "mschapv2-plain") => ("phase2-auth", "mschapv2"),
            (EapMethod::Ttls, inner @ ("mschapv2" | "md5" | "gtc")) => ("phase2-autheap", inner),
            (_, inner) => ("phase2-auth", inner),
        };
        x.insert(key, inner.into());
    }
    if login.method == EapMethod::Peap && matches!(login.peap_version, 1 | 2) {
        x.insert("phase1-peapver", (login.peap_version - 1).to_string().into());
    }
    if matches!(login.method, EapMethod::Peap | EapMethod::Ttls | EapMethod::Tls) {
        match login.ca {
            CaSource::System => {
                x.insert("system-ca-certs", true.into());
            }
            CaSource::File => {
                x.insert("ca-cert", cert_path(&login.ca_cert));
            }
            CaSource::None => {}
        }
        if login.ca != CaSource::None && !login.domain.is_empty() {
            x.insert("domain-suffix-match", login.domain.as_str().into());
        }
    }
    if login.method == EapMethod::Tls {
        x.insert("client-cert", cert_path(&login.client_cert));
        let key_or_pkcs12_bundle =
            if login.private_key.is_empty() { &login.client_cert } else { &login.private_key };
        x.insert("private-key", cert_path(key_or_pkcs12_bundle));
        if login.private_key_password.is_empty() {
            x.insert("private-key-password-flags", Value::from(SECRET_FLAG_NOT_REQUIRED));
        } else {
            x.insert("private-key-password", login.private_key_password.as_str().into());
        }
    }
    if login.method == EapMethod::Fast {
        x.insert("phase1-fast-provisioning", login.fast_provisioning.to_string().into());
        if !login.pac_file.is_empty() {
            x.insert("pac-file", login.pac_file.as_str().into());
        }
    }
    x
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct IpConfig {
    manual: Option<(Ipv4Addr, u32, Option<Ipv4Addr>)>,
    dns4: Vec<Ipv4Addr>,
    dns6: Vec<Ipv6Addr>,
}

pub(super) const IP_KEYS: [&str; 7] =
    ["method", "addresses", "address-data", "gateway", "dns", "dns-data", "ignore-auto-dns"];

impl IpConfig {
    pub(super) fn parse(ip: &IpSettings) -> Result<Self, Failure> {
        let mut cfg = Self::default();
        for server in ip.dns.split([',', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
            match server.parse() {
                Ok(IpAddr::V4(addr)) => cfg.dns4.push(addr),
                Ok(IpAddr::V6(addr)) => cfg.dns6.push(addr),
                Err(_) => return Err("page-internet-ip-error-dns"),
            }
        }
        if !ip.manual {
            return Ok(cfg);
        }
        let (addr, prefix) =
            ip.address.trim().split_once('/').unwrap_or_else(|| (ip.address.trim(), "24"));
        let addr = addr.parse().map_err(|_| "page-internet-ip-error-address")?;
        let prefix = (prefix.parse().ok())
            .filter(|p| (1..=32).contains(p))
            .ok_or("page-internet-ip-error-address")?;
        let gateway = match ip.gateway.trim() {
            "" => None,
            gw => Some(gw.parse().map_err(|_| "page-internet-ip-error-gateway")?),
        };
        if cfg.dns4.is_empty() && cfg.dns6.is_empty() {
            return Err("page-internet-ip-error-dns-needed");
        }
        cfg.manual = Some((addr, prefix, gateway));
        Ok(cfg)
    }

    pub(super) fn display(&self) -> IpSettings {
        let dns = (self.dns4.iter().map(ToString::to_string))
            .chain(self.dns6.iter().map(ToString::to_string))
            .collect::<Vec<_>>()
            .join(", ");
        let Some((addr, prefix, gateway)) = self.manual else {
            return IpSettings { dns: dns.into(), ..Default::default() };
        };
        IpSettings {
            manual: true,
            address: format!("{addr}/{prefix}").into(),
            gateway: gateway.map_or_default(|gw| gw.to_string()).into(),
            dns: dns.into(),
        }
    }

    pub(super) fn sections(&self) -> [(&'static str, HashMap<&'static str, Value<'static>>); 2] {
        let custom_dns = !self.dns4.is_empty() || !self.dns6.is_empty();
        let mut v4 = HashMap::from([("ignore-auto-dns", Value::from(custom_dns))]);
        if let Some((addr, prefix, gateway)) = self.manual {
            v4.insert("method", "manual".into());
            let address = HashMap::from([
                ("address", Value::from(addr.to_string())),
                ("prefix", Value::from(prefix)),
            ]);
            v4.insert("address-data", Value::from(vec![address]));
            if let Some(gw) = gateway {
                v4.insert("gateway", gw.to_string().into());
            }
        } else {
            v4.insert("method", "auto".into());
        }
        // NetworkManager wants these as integers in network byte order
        let dns4 = self.dns4.iter().map(|a| u32::from_ne_bytes(a.octets())).collect::<Vec<_>>();
        v4.insert("dns", dns4.into());
        let dns6 = self.dns6.iter().map(|a| a.octets().to_vec()).collect::<Vec<_>>();
        let v6 = HashMap::from([
            ("method", "auto".into()),
            ("ignore-auto-dns", Value::from(custom_dns)),
            ("dns", dns6.into()),
        ]);
        [("ipv4", v4), ("ipv6", v6)]
    }

    pub(super) fn from_settings(settings: &NmSettings) -> Self {
        let mut cfg = Self::default();
        let dns = |section: &str| -> Option<Vec<IpAddr>> {
            // newer NetworkManager has the servers as strings, maybe with a `#name` for DoT
            if settings.value(section, "dns-data").is_some() {
                let data = settings.get::<Vec<String>>(section, "dns-data")?;
                return Some(
                    data.iter().filter_map(|s| s.split('#').next()?.parse().ok()).collect(),
                );
            }
            if let Some(v4) = settings.get::<Vec<u32>>(section, "dns") {
                return Some(v4.into_iter().map(|n| IpAddr::from(n.to_ne_bytes())).collect());
            }
            let v6 = settings.get::<Vec<Vec<u8>>>(section, "dns")?;
            Some(
                v6.into_iter()
                    .filter_map(|b| <[u8; 16]>::try_from(b).ok().map(IpAddr::from))
                    .collect(),
            )
        };
        for server in [dns("ipv4"), dns("ipv6")].into_iter().flatten().flatten() {
            match server {
                IpAddr::V4(a) => cfg.dns4.push(a),
                IpAddr::V6(a) => cfg.dns6.push(a),
            }
        }
        if settings.str("ipv4", "method") != Some("manual") {
            return cfg;
        }
        let first = (settings.get::<Vec<HashMap<String, OwnedValue>>>("ipv4", "address-data"))
            .and_then(|addrs| addrs.into_iter().next());
        let Some(first) = first else { return cfg };
        let addr = first.get("address").and_then(|a| a.downcast_ref::<&str>().ok()?.parse().ok());
        let prefix = first.get("prefix").and_then(|p| p.downcast_ref::<u32>().ok());
        let gateway = settings.str("ipv4", "gateway").and_then(|g| g.parse().ok());
        if let (Some(addr), Some(prefix)) = (addr, prefix) {
            cfg.manual = Some((addr, prefix, gateway));
        }
        cfg
    }
}

pub(super) fn parse_mac(s: &str) -> Option<Vec<u8>> {
    s.split(':')
        .map(|b| u8::from_str_radix(b, 16).ok())
        .collect::<Option<Vec<_>>>()
        .filter(|b| b.len() == 6)
}
