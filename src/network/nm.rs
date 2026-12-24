#![allow(clippy::too_many_arguments, clippy::type_complexity)]

use std::collections::HashMap;

use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::ui::{HiddenSecurity, Security};

pub type ConnSettings<'a> = HashMap<&'static str, HashMap<&'static str, Value<'a>>>;

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager",
    gen_async = false,
    blocking_name = "NetworkManager"
)]
pub trait NetworkManager {
    fn get_devices(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn activate_connection(
        &self,
        connection: &ObjectPath<'_>,
        device: &ObjectPath<'_>,
        specific_object: &ObjectPath<'_>,
    ) -> zbus::Result<OwnedObjectPath>;
    fn add_and_activate_connection(
        &self,
        connection: ConnSettings<'_>,
        device: &ObjectPath<'_>,
        specific_object: &ObjectPath<'_>,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;
    fn deactivate_connection(&self, active_connection: &ObjectPath<'_>) -> zbus::Result<()>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn wireless_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_wireless_enabled(&self, enabled: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn wireless_hardware_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn connectivity(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn connectivity_check_uri(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn primary_connection(&self) -> zbus::Result<OwnedObjectPath>;
    fn check_connectivity(&self) -> zbus::Result<u32>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Device",
    default_service = "org.freedesktop.NetworkManager",
    gen_async = false,
    blocking_name = "Device"
)]
pub trait Device {
    #[zbus(property)]
    fn device_type(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn state_reason(&self) -> zbus::Result<(u32, u32)>;
    #[zbus(property)]
    fn active_connection(&self) -> zbus::Result<OwnedObjectPath>;
    #[zbus(property)]
    fn available_connections(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    #[zbus(property)]
    fn interface(&self) -> zbus::Result<String>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Device.Wireless",
    default_service = "org.freedesktop.NetworkManager",
    gen_async = false,
    blocking_name = "Wireless"
)]
pub trait Wireless {
    fn request_scan(&self, options: HashMap<&str, Value<'_>>) -> zbus::Result<()>;
    fn get_all_access_points(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    #[zbus(property)]
    fn active_access_point(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Device.Wired",
    default_service = "org.freedesktop.NetworkManager",
    gen_async = false,
    blocking_name = "Wired"
)]
pub trait Wired {
    #[zbus(property)]
    fn perm_hw_address(&self) -> zbus::Result<String>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.AccessPoint",
    default_service = "org.freedesktop.NetworkManager",
    gen_async = false,
    blocking_name = "AccessPoint"
)]
pub trait AccessPoint {
    #[zbus(property)]
    fn ssid(&self) -> zbus::Result<Vec<u8>>;
    #[zbus(property)]
    fn strength(&self) -> zbus::Result<u8>;
    #[zbus(property)]
    fn flags(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn wpa_flags(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn rsn_flags(&self) -> zbus::Result<u32>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Settings",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/Settings",
    gen_async = false,
    blocking_name = "Settings"
)]
pub trait Settings {
    fn list_connections(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn add_connection(&self, connection: ConnSettings<'_>) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Settings.Connection",
    default_service = "org.freedesktop.NetworkManager",
    gen_async = false,
    blocking_name = "SettingsConnection"
)]
pub trait SettingsConnection {
    fn get_settings(&self) -> zbus::Result<HashMap<String, HashMap<String, OwnedValue>>>;
    fn get_secrets(
        &self,
        setting_name: &str,
    ) -> zbus::Result<HashMap<String, HashMap<String, OwnedValue>>>;
    fn update(&self, properties: HashMap<String, HashMap<String, OwnedValue>>) -> zbus::Result<()>;
    fn delete(&self) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Connection.Active",
    default_service = "org.freedesktop.NetworkManager",
    gen_async = false,
    blocking_name = "ActiveConnection"
)]
pub trait ActiveConnection {
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn connection(&self) -> zbus::Result<OwnedObjectPath>;
}
pub(super) const STATE_CONNECTED_GLOBAL: u32 = 70;
pub(super) const CONNECTIVITY_PORTAL: u32 = 2;
pub(super) const CONNECTIVITY_FULL: u32 = 4;
pub(super) const DEVICE_TYPE_ETHERNET: u32 = 1;
pub(super) const DEVICE_TYPE_WIFI: u32 = 2;
pub(super) const DEVICE_STATE_DISCONNECTED: u32 = 30;
pub(super) const DEVICE_STATE_PREPARE: u32 = 40;
pub(super) const DEVICE_STATE_ACTIVATED: u32 = 100;
pub(super) const DEVICE_STATE_FAILED: u32 = 120;
pub(super) const ACTIVE_STATE_ACTIVATED: u32 = 2;
pub(super) const ACTIVE_STATE_DEACTIVATED: u32 = 4;
pub(super) const AP_FLAGS_PRIVACY: u32 = 0x1;
pub(super) const AP_SEC_KEY_MGMT_PSK: u32 = 0x100;
pub(super) const AP_SEC_KEY_MGMT_802_1X: u32 = 0x200;
pub(super) const AP_SEC_KEY_MGMT_SAE: u32 = 0x400;
pub(super) const AP_SEC_KEY_MGMT_OWE: u32 = 0x800;
pub(super) const AP_SEC_KEY_MGMT_EAP_SUITE_B_192: u32 = 0x2000;
pub(super) const DEVICE_STATE_REASON_NO_SECRETS: u32 = 7;
pub(super) const DEVICE_STATE_REASON_SUPPLICANT_DISCONNECT: u32 = 8;
pub(super) const REASONS_BAD_SECRETS: [u32; 2] =
    [DEVICE_STATE_REASON_NO_SECRETS, DEVICE_STATE_REASON_SUPPLICANT_DISCONNECT];
pub(super) const SECRET_FLAG_NOT_REQUIRED: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum KeyMgmt {
    Enterprise,
    EnterpriseSuiteB,
    Psk,
    Sae,
    Owe,
    Wep,
    Open,
}

impl KeyMgmt {
    pub(super) const fn from_flags(flags: u32, wpa: u32, rsn: u32) -> Self {
        let sec = wpa | rsn;
        if sec & AP_SEC_KEY_MGMT_802_1X != 0 {
            Self::Enterprise
        } else if sec & AP_SEC_KEY_MGMT_EAP_SUITE_B_192 != 0 {
            Self::EnterpriseSuiteB
        } else if sec & AP_SEC_KEY_MGMT_PSK != 0 {
            Self::Psk
        } else if sec & AP_SEC_KEY_MGMT_SAE != 0 {
            Self::Sae
        } else if sec & AP_SEC_KEY_MGMT_OWE != 0 {
            Self::Owe
        } else if flags & AP_FLAGS_PRIVACY != 0 {
            Self::Wep
        } else {
            Self::Open
        }
    }

    pub(super) const fn security(self) -> Security {
        match self {
            Self::Open | Self::Owe => Security::Open,
            Self::Psk | Self::Sae => Security::Password,
            Self::Enterprise => Security::Enterprise,
            Self::EnterpriseSuiteB => Security::EnterpriseTls,
            Self::Wep => Security::Unsupported,
        }
    }

    pub(super) fn security_section(
        self,
        password: &str,
    ) -> Option<HashMap<&'static str, Value<'_>>> {
        let key_mgmt = match self {
            Self::Psk => "wpa-psk",
            Self::Sae => "sae",
            Self::Owe => "owe",
            Self::Enterprise => "wpa-eap",
            // `wpa-eap` only tries Suite-B-192 with PMF required, which `wpa-eap-suite-b-192` turns on
            Self::EnterpriseSuiteB => "wpa-eap-suite-b-192",
            Self::Open | Self::Wep => return None,
        };
        let mut section = HashMap::from([("key-mgmt", Value::from(key_mgmt))]);
        if matches!(self, Self::Psk | Self::Sae) {
            section.insert("psk", password.into());
        }
        Some(section)
    }

    pub(super) fn check_password(self, password: &str) -> Result<(), Failure> {
        let valid = match password.len() {
            8..=63 => true,
            64 => password.bytes().all(|b| b.is_ascii_hexdigit()),
            _ => false,
        };
        if self == Self::Psk && !valid {
            return Err(FAILED_PSK_LENGTH);
        }
        Ok(())
    }
}

impl From<HiddenSecurity> for KeyMgmt {
    fn from(security: HiddenSecurity) -> Self {
        match security {
            HiddenSecurity::Open => Self::Open,
            HiddenSecurity::Wpa => Self::Psk,
            HiddenSecurity::Wpa3 => Self::Sae,
            HiddenSecurity::Enterprise => Self::Enterprise,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Ap {
    pub ssid: Vec<u8>,
    pub name: String,
    pub strength: u8,
    pub key_mgmt: KeyMgmt,
    pub device: OwnedObjectPath,
}

pub(super) type Failure = &'static str;
pub(super) const FAILED: Failure = "page-internet-error";
pub(super) const FAILED_SECRETS: Failure = "page-internet-error-password";
pub(super) const FAILED_PSK_LENGTH: Failure = "page-internet-error-password-length";
pub(super) const FAILED_TIMEOUT: Failure = "page-internet-error-timeout";
pub(super) const FAILED_IP: Failure = "page-internet-ip-error";
pub(super) const FAILED_IP_RECONNECT: Failure = "page-internet-ip-error-reconnect";
pub(super) const PROXY_INVALID: Failure = "page-internet-proxy-invalid";
pub(super) const PROXY_FAILED: Failure = "page-internet-proxy-error";

pub(super) struct NmSettings(pub HashMap<String, HashMap<String, OwnedValue>>);

impl NmSettings {
    pub(super) fn value(&self, section: &str, key: &str) -> Option<&OwnedValue> {
        self.0.get(section)?.get(key)
    }

    pub(super) fn get<T: TryFrom<OwnedValue>>(&self, section: &str, key: &str) -> Option<T> {
        T::try_from(self.value(section, key)?.try_clone().ok()?).ok()
    }

    pub(super) fn str(&self, section: &str, key: &str) -> Option<&str> {
        self.value(section, key)?.downcast_ref().ok()
    }

    pub(super) fn merge(&mut self, other: HashMap<String, HashMap<String, OwnedValue>>) {
        for (name, values) in other {
            self.0.entry(name).or_default().extend(values);
        }
    }

    pub(super) fn security(&self) -> Option<(KeyMgmt, bool)> {
        let key_mgmt = match self.value("802-11-wireless-security", "key-mgmt") {
            None => KeyMgmt::Open,
            Some(v) => match v.downcast_ref::<&str>().ok()? {
                "wpa-psk" => KeyMgmt::Psk,
                "sae" => KeyMgmt::Sae,
                "owe" => KeyMgmt::Owe,
                _ => return None,
            },
        };
        Some((key_mgmt, self.get("802-11-wireless", "hidden") == Some(true)))
    }
}
