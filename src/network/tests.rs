use super::browse::FileFilter;
use super::certs::{cert_name, is_pkcs12};
use super::hostname::{derive_hostname, device_hostname};
use super::nm::{
    self, AP_FLAGS_PRIVACY, AP_SEC_KEY_MGMT_802_1X, AP_SEC_KEY_MGMT_EAP_SUITE_B_192,
    AP_SEC_KEY_MGMT_OWE, AP_SEC_KEY_MGMT_PSK, AP_SEC_KEY_MGMT_SAE, FAILED_PSK_LENGTH, KeyMgmt,
    NmSettings, SECRET_FLAG_NOT_REQUIRED,
};
use super::settings::{
    ABOVE_DEFAULT_WIRED_PRIORITY, EnterpriseSettings, IpConfig, WifiSecurity, WifiSettings,
    eap_settings, realm, wired_settings,
};
use super::sync_model;

use slint::Model as _;
use zbus::zvariant::{OwnedValue, Value};

use crate::ui::{CaSource, EapMethod, EnterpriseLogin, IpSettings};

#[test]
fn key_mgmt_merges_across_bands() {
    let psk = KeyMgmt::from_flags(AP_FLAGS_PRIVACY, 0, AP_SEC_KEY_MGMT_PSK);
    let sae = KeyMgmt::from_flags(AP_FLAGS_PRIVACY, 0, AP_SEC_KEY_MGMT_SAE);
    assert_eq!(sae.min(psk), KeyMgmt::Psk);
    assert_eq!(psk.min(sae), KeyMgmt::Psk);
    assert_eq!(sae.min(sae), KeyMgmt::Sae);
    for (a, b) in [
        (AP_SEC_KEY_MGMT_OWE, 0),
        (AP_SEC_KEY_MGMT_SAE, AP_SEC_KEY_MGMT_OWE),
        (AP_SEC_KEY_MGMT_802_1X, AP_SEC_KEY_MGMT_PSK),
        (AP_SEC_KEY_MGMT_EAP_SUITE_B_192, AP_SEC_KEY_MGMT_SAE),
    ] {
        let one = KeyMgmt::from_flags(AP_FLAGS_PRIVACY, 0, a | b);
        let merged = KeyMgmt::from_flags(AP_FLAGS_PRIVACY, 0, a).min(KeyMgmt::from_flags(0, 0, b));
        assert_eq!(merged, one, "{a:#x} {b:#x}");
    }
    assert_eq!(KeyMgmt::Open.min(KeyMgmt::Wep), KeyMgmt::Wep);
}

#[test]
fn hostnames() {
    assert_eq!(derive_hostname("Jane's Laptop"), "janes-laptop");
    assert_eq!(derive_hostname("  -- My  PC 2! "), "my-pc-2");
    assert_eq!(derive_hostname("ノートパソコン"), "");
    assert_eq!(device_hostname("Jane's Laptop", "jane"), "janes-laptop");
    assert_eq!(device_hostname("ノートパソコン", "taro"), "taro-pc");
    assert_eq!(device_hostname("ノートパソコン", "taro_y"), "taro-y-pc");
    assert_eq!(device_hostname("  ", "taro"), "");
    assert_eq!(device_hostname("ノートパソコン", ""), "");
}

#[test]
fn cert_names_are_unique() {
    assert_eq!(cert_name(true, "ignored"), "wired");
    assert_eq!(cert_name(false, "Home"), "home-486f6d65");
    assert_ne!(cert_name(false, "Café"), cert_name(false, "Caf"));
    assert_ne!(cert_name(false, "東京"), cert_name(false, "大阪"));
    assert_eq!(cert_name(false, "東京"), "wifi-e69db1e4baac");
}

#[test]
fn hidden_wifi_settings() {
    let s = WifiSettings {
        ssid: b"Home",
        name: "Home",
        security: WifiSecurity::Sae("hunter22"),
        hidden: false,
    }
    .into_settings();
    assert!(!s["802-11-wireless"].contains_key("hidden"));
    let s = WifiSettings {
        ssid: b"Home",
        name: "Home",
        security: WifiSecurity::Sae("hunter22"),
        hidden: true,
    }
    .into_settings();
    assert_eq!(s["802-11-wireless"]["hidden"], Value::from(true));
    assert_eq!(s["802-11-wireless-security"]["key-mgmt"], Value::from("sae"));
    assert_eq!(s["802-11-wireless-security"]["psk"], Value::from("hunter22"));
    let s =
        WifiSettings { ssid: b"Cafe", name: "Cafe", security: WifiSecurity::Open, hidden: true }
            .into_settings();
    assert!(!s.contains_key("802-11-wireless-security"));
}

#[test]
fn non_utf8_ssid_kept_as_bytes() {
    let ssid = b"Caf\xe9";
    let name = String::from_utf8_lossy(ssid).into_owned();
    let s =
        WifiSettings { ssid, name: &name, security: WifiSecurity::Psk("hunter22"), hidden: false }
            .into_settings();
    assert_eq!(s["802-11-wireless"]["ssid"], Value::from(ssid.to_vec()));
    assert_eq!(s["connection"]["id"], Value::from("Caf\u{fffd}"));
}

fn owned(settings: nm::ConnSettings<'_>) -> NmSettings {
    NmSettings(
        settings
            .into_iter()
            .map(|(name, values)| {
                let values = values
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), OwnedValue::try_from(v).unwrap()))
                    .collect();
                (name.to_owned(), values)
            })
            .collect(),
    )
}

#[test]
fn security_of_saved_connections() {
    let s = WifiSettings {
        ssid: b"Home",
        name: "Home",
        security: WifiSecurity::Sae("hunter22"),
        hidden: true,
    }
    .into_settings();
    assert_eq!(owned(s).security(), Some((KeyMgmt::Sae, true)));
    let s =
        WifiSettings { ssid: b"Cafe", name: "Cafe", security: WifiSecurity::Open, hidden: false }
            .into_settings();
    assert_eq!(owned(s).security(), Some((KeyMgmt::Open, false)));
    let login = login(EapMethod::Peap, "mschapv2");
    let s = WifiSettings {
        ssid: b"Lab",
        name: "Lab",
        security: WifiSecurity::Enterprise(&login),
        hidden: false,
    }
    .into_settings();
    assert_eq!(owned(s).security(), None);
}

#[test]
fn realms() {
    assert_eq!(realm("jane@uni.example.edu"), "uni.example.edu");
    assert_eq!(realm("jane"), "");
}

#[test]
fn key_mgmt_from_flags() {
    assert_eq!(KeyMgmt::from_flags(0, 0, 0), KeyMgmt::Open);
    assert_eq!(KeyMgmt::from_flags(1, 0, 0), KeyMgmt::Wep);
    assert_eq!(KeyMgmt::from_flags(1, 0, AP_SEC_KEY_MGMT_PSK | AP_SEC_KEY_MGMT_SAE), KeyMgmt::Psk);
    assert_eq!(KeyMgmt::from_flags(1, 0, AP_SEC_KEY_MGMT_SAE), KeyMgmt::Sae);
    assert_eq!(KeyMgmt::from_flags(1, 0, AP_SEC_KEY_MGMT_802_1X), KeyMgmt::Enterprise);
    assert_eq!(
        KeyMgmt::from_flags(1, 0, AP_SEC_KEY_MGMT_802_1X | AP_SEC_KEY_MGMT_EAP_SUITE_B_192),
        KeyMgmt::Enterprise
    );
    assert_eq!(
        KeyMgmt::from_flags(1, 0, AP_SEC_KEY_MGMT_EAP_SUITE_B_192),
        KeyMgmt::EnterpriseSuiteB
    );
}

#[test]
fn ip_parse_errors() {
    assert_eq!(IpConfig::parse(&IpSettings::default()), Ok(IpConfig::default()));
    assert_eq!(
        IpConfig::parse(&IpSettings { dns: "1.1.1.1, nope".into(), ..Default::default() }),
        Err("page-internet-ip-error-dns")
    );
    assert_eq!(
        IpConfig::parse(&IpSettings {
            manual: true,
            address: "10.0.0.5/40".into(),
            dns: "1.1.1.1".into(),
            ..Default::default()
        }),
        Err("page-internet-ip-error-address")
    );
    assert_eq!(
        IpConfig::parse(&IpSettings {
            manual: true,
            address: "10.0.0.5".into(),
            gateway: "x".into(),
            dns: "1.1.1.1".into()
        }),
        Err("page-internet-ip-error-gateway")
    );
    assert_eq!(
        IpConfig::parse(&IpSettings {
            manual: true,
            address: "10.0.0.5".into(),
            ..Default::default()
        }),
        Err("page-internet-ip-error-dns-needed")
    );
}

#[test]
fn ip_round_trips_through_nm_settings() {
    let typed = IpSettings {
        manual: true,
        address: "192.168.1.20/24".into(),
        gateway: "192.168.1.1".into(),
        dns: "1.1.1.1 2606:4700:4700::1111".into(),
    };
    let cfg = IpConfig::parse(&typed).unwrap();
    assert_eq!(IpConfig::from_settings(&owned(cfg.sections().into())), cfg);
    let shown = cfg.display();
    assert_eq!(shown.address, "192.168.1.20/24");
    assert_eq!(shown.dns, "1.1.1.1, 2606:4700:4700::1111");
    let dhcp =
        IpConfig::parse(&IpSettings { dns: "9.9.9.9".into(), ..Default::default() }).unwrap();
    assert_eq!(dhcp.sections()[0].1["ignore-auto-dns"], Value::from(true));
    assert_eq!(dhcp.sections()[0].1["method"], Value::from("auto"));
}

fn login(method: EapMethod, inner: &str) -> EnterpriseLogin {
    EnterpriseLogin {
        wired: false,
        ssid: "eduroam".into(),
        method,
        inner: inner.into(),
        username: "jane@uni.example.edu".into(),
        password: "pw".into(),
        anonymous_identity: "anonymous@uni.example.edu".into(),
        ca: CaSource::System,
        ca_cert: "".into(),
        domain: "uni.example.edu".into(),
        peap_version: 0,
        client_cert: "".into(),
        private_key: "".into(),
        private_key_password: "".into(),
        fast_provisioning: 0,
        pac_file: "".into(),
    }
}

#[test]
fn enterprise_settings_verify_server() {
    let login = login(EapMethod::Peap, "mschapv2");
    let enterprise = EnterpriseSettings { login: &login, tls_only: false };
    let s = enterprise.wifi(b"eduroam", Some(KeyMgmt::Enterprise)).into_settings();
    let x = &s["802-1x"];
    assert_eq!(x["eap"], Value::from(vec!["peap"]));
    assert_eq!(x["phase2-auth"], Value::from("mschapv2"));
    assert_eq!(x["anonymous-identity"], Value::from("anonymous@uni.example.edu"));
    assert_eq!(x["domain-suffix-match"], Value::from("uni.example.edu"));
    assert_eq!(x["system-ca-certs"], Value::from(true));
    assert_eq!(x["password"], Value::from(login.password.as_str()));
    assert!(!s["802-11-wireless-security"].contains_key("psk"));
    assert!(!x.contains_key("phase1-peapver"));
    assert!(!s["802-11-wireless"].contains_key("hidden"));
    assert_eq!(s["802-11-wireless-security"]["key-mgmt"], Value::from("wpa-eap"));
    let suite_b = enterprise.wifi(b"eduroam", Some(KeyMgmt::EnterpriseSuiteB)).into_settings();
    assert_eq!(suite_b["802-11-wireless-security"]["key-mgmt"], Value::from("wpa-eap-suite-b-192"));
    assert!(!suite_b["802-11-wireless-security"].contains_key("psk"));
    let hidden = enterprise.wifi(b"eduroam", None).into_settings();
    assert_eq!(hidden["802-11-wireless"]["hidden"], Value::from(true));
    let psk = enterprise.wifi(b"x", Some(KeyMgmt::Psk)).into_settings();
    assert_eq!(psk["802-11-wireless-security"]["key-mgmt"], Value::from("wpa-eap"));
    let wired = EnterpriseLogin { wired: true, ..login };
    let enterprise = EnterpriseSettings { login: &wired, tls_only: false };
    let s = enterprise.wired();
    assert_eq!(s["connection"]["type"], Value::from("802-3-ethernet"));
    assert!(!s.contains_key("802-11-wireless-security"));
    assert_eq!(s["connection"]["autoconnect-priority"], Value::from(ABOVE_DEFAULT_WIRED_PRIORITY));
    let plain = wired_settings("Wired connection", None);
    assert!(!plain["connection"].contains_key("autoconnect-priority"));
}

#[test]
fn wifi_authentication_keeps_personal_and_enterprise_credentials_separate() {
    for (security, key_mgmt, password) in [
        (WifiSecurity::Psk("hunter22"), "wpa-psk", Some("hunter22")),
        (WifiSecurity::Sae("hunter22"), "sae", Some("hunter22")),
        (WifiSecurity::Owe, "owe", None),
    ] {
        security.validate().unwrap();
        let s =
            WifiSettings { ssid: b"Home", name: "Home", hidden: false, security }.into_settings();
        let section = &s["802-11-wireless-security"];
        assert_eq!(section["key-mgmt"], Value::from(key_mgmt));
        assert_eq!(section.get("psk"), password.map(Value::from).as_ref());
        assert!(!s.contains_key("802-1x"));
    }
    assert_eq!(WifiSecurity::Psk("short").validate(), Err(FAILED_PSK_LENGTH));
    for key_mgmt in [KeyMgmt::Enterprise, KeyMgmt::EnterpriseSuiteB] {
        assert!(WifiSecurity::personal(key_mgmt, "unused").is_err());
    }
}

#[test]
fn enterprise_fallback_preserves_tls_only_security() {
    let login = login(EapMethod::Tls, "");
    let enterprise = EnterpriseSettings { login: &login, tls_only: true };
    let hidden = enterprise.wifi(b"eduroam", None).into_settings();
    assert_eq!(hidden["802-11-wireless"]["hidden"], Value::from(true));
    assert_eq!(hidden["802-11-wireless-security"]["key-mgmt"], Value::from("wpa-eap-suite-b-192"));
    assert!(!hidden["802-11-wireless-security"].contains_key("psk"));
    assert!(!hidden["802-1x"].contains_key("password"));
    let seen = enterprise.wifi(b"eduroam", Some(KeyMgmt::Enterprise)).into_settings();
    assert_eq!(seen["802-11-wireless-security"]["key-mgmt"], Value::from("wpa-eap"));
    assert!(!seen["802-11-wireless"].contains_key("hidden"));
}

#[test]
fn ttls_inner_over_eap_or_not() {
    let l = login(EapMethod::Ttls, "mschapv2");
    let x = eap_settings(&l);
    assert_eq!(x["phase2-autheap"], Value::from("mschapv2"));
    assert!(!x.contains_key("phase2-auth"));
    let l = login(EapMethod::Ttls, "mschapv2-plain");
    let x = eap_settings(&l);
    assert_eq!(x["phase2-auth"], Value::from("mschapv2"));
    let l = login(EapMethod::Ttls, "pap");
    let x = eap_settings(&l);
    assert_eq!(x["phase2-auth"], Value::from("pap"));
}

#[test]
fn peap_version_and_ca_file() {
    let mut l = login(EapMethod::Peap, "gtc");
    l.peap_version = 2;
    l.ca = CaSource::File;
    l.ca_cert = "/etc/pki/taidan/8021x/x-ca.pem".into();
    let x = eap_settings(&l);
    assert_eq!(x["phase1-peapver"], Value::from("1"));
    assert_eq!(x["ca-cert"], Value::from(b"file:///etc/pki/taidan/8021x/x-ca.pem\0".to_vec()));
    assert!(!x.contains_key("system-ca-certs"));
    l.ca = CaSource::None;
    let x = eap_settings(&l);
    assert!(!x.contains_key("domain-suffix-match"));
}

#[test]
fn psk_length_is_checked() {
    assert_eq!(KeyMgmt::Psk.check_password("short"), Err(FAILED_PSK_LENGTH));
    assert_eq!(KeyMgmt::Psk.check_password("12345678"), Ok(()));
    assert_eq!(KeyMgmt::Psk.check_password(&"a".repeat(64)), Ok(()));
    assert_eq!(KeyMgmt::Psk.check_password(&"g".repeat(64)), Err(FAILED_PSK_LENGTH));
    assert_eq!(KeyMgmt::Psk.check_password(&"a".repeat(65)), Err(FAILED_PSK_LENGTH));
    assert_eq!(KeyMgmt::Sae.check_password("short"), Ok(()));
    assert_eq!(KeyMgmt::Open.check_password(""), Ok(()));
}

#[test]
fn sync_model_keeps_rows() {
    let model = slint::VecModel::from(vec![(1, 'a'), (2, 'b'), (3, 'c')]);
    sync_model(&model, vec![(3, 'C'), (1, 'a'), (4, 'd')], |r| r.0);
    assert_eq!(model.iter().collect::<Vec<_>>(), [(3, 'C'), (1, 'a'), (4, 'd')]);
    sync_model(&model, vec![], |r| r.0);
    assert_eq!(model.row_count(), 0);
    sync_model(&model, vec![(5, 'e'), (6, 'f')], |r| r.0);
    assert_eq!(model.iter().collect::<Vec<_>>(), [(5, 'e'), (6, 'f')]);
}

#[test]
fn tls_uses_certs_not_password() {
    let mut l = login(EapMethod::Tls, "");
    l.client_cert = "/c/me.p12".into();
    l.private_key_password = "secret".into();
    let x = eap_settings(&l);
    assert!(!x.contains_key("password"));
    assert!(!x.contains_key("anonymous-identity"));
    assert_eq!(x["client-cert"], x["private-key"]);
    assert_eq!(x["private-key-password"], Value::from("secret"));
    assert!(!x.contains_key("private-key-password-flags"));
    assert!(is_pkcs12("/c/ME.PFX"));
    assert!(!is_pkcs12("/c/me.pem"));
}

#[test]
fn tls_unencrypted_key_needs_no_password() {
    let mut l = login(EapMethod::Tls, "");
    l.client_cert = "/c/me.pem".into();
    l.private_key = "/c/me.key".into();
    let x = eap_settings(&l);
    assert!(!x.contains_key("private-key-password"));
    assert_eq!(x["private-key-password-flags"], Value::from(SECRET_FLAG_NOT_REQUIRED));
}

#[test]
fn fast_and_simple_methods() {
    let mut l = login(EapMethod::Fast, "gtc");
    l.fast_provisioning = 3;
    let x = eap_settings(&l);
    assert_eq!(x["phase1-fast-provisioning"], Value::from("3"));
    assert_eq!(x["phase2-auth"], Value::from("gtc"));
    assert!(!x.contains_key("system-ca-certs"));
    for method in [EapMethod::Pwd, EapMethod::Leap, EapMethod::Md5] {
        let l = login(method, "");
        let x = eap_settings(&l);
        assert_eq!(x.len(), 3, "{method:?}: eap, identity, password");
    }
}

#[test]
fn lists_folders_then_certificates() {
    let dir = std::env::temp_dir().join(format!("taidan-browse-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("Sub")).unwrap();
    for f in ["b.pem", "A.p12", "notes.txt", ".hidden.pem", "x.pac"] {
        std::fs::write(dir.join(f), "").unwrap();
    }
    let names = |pac, all| {
        FileFilter::from_flags(pac, all)
            .list(&dir)
            .iter()
            .map(|e| e.name.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(false, false), ["Sub", "A.p12", "b.pem"]);
    assert_eq!(names(true, false), ["Sub", "x.pac"]);
    assert_eq!(names(false, true), ["Sub", "A.p12", "b.pem", "notes.txt", "x.pac"]);
    std::fs::remove_dir_all(dir).unwrap();
}
