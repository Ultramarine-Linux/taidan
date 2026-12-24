use std::os::unix::fs::PermissionsExt as _;

use super::{
    Operate as _, Request, Verb,
    account::{check_crypt_hash, sanitized_homed_identity},
    portal::cmdline_has_debug_shell,
    remove_any,
    settings::gfxterm_grub_defaults,
    stdin, write_atomic,
};

fn s(v: &str) -> String {
    v.to_owned()
}

fn every_verb() -> Vec<Verb> {
    let user = s("cypress");
    vec![
        super::MarkConfigured.into(),
        super::Reboot.into(),
        super::PowerOff.into(),
        super::DebugShell { wayland_display: s("wayland-0") }.into(),
        super::StartPortal {
            socket: s("/run/user/990/wayland-0"),
            lang: Some(s("en_US.UTF-8")),
            uri: s("http://nmcheck.gnome.org/check_network_status.txt"),
        }
        .into(),
        super::StopPortal.into(),
        super::KillLeftovers.into(),
        super::KillLeftoversNow.into(),
        super::DropPolkitRule.into(),
        super::RecordCreated { user: user.clone(), keep_home: false }.into(),
        super::ClearRecord.into(),
        super::RemoveUser { user: user.clone(), keep_home: true }.into(),
        super::UserAdd { user: user.clone(), fullname: s("Cypress Reed"), uid: Some(1000) }.into(),
        super::HomedCreate {
            user: user.clone(),
            fullname: s("Cypress"),
            skel: Some("/tmp/libtaidan-x/skel".into()),
        }
        .into(),
        super::SetAvatar { user: user.clone() }.into(),
        super::UnlockUser { user: user.clone() }.into(),
        super::HomedUnlock { user: user.clone() }.into(),
        super::AddToVideo { user: user.clone() }.into(),
        super::AsUser {
            user: user.clone(),
            argv: vec![s("kwriteconfig6"), s("--file"), s("kxkbrc")],
        }
        .into(),
        super::AsUserHomed { user, argv: vec![s("sh"), s("-c"), s("true")] }.into(),
        super::RunTweak { id: s("mtu-probing"), on: true }.into(),
        super::RecordTweaks { ids: vec![s("mtu-probing"), s("?cachyos-kernel")] }.into(),
        super::ClearTweakRecord.into(),
        super::ProxyPersist.into(),
        super::ProxyRepoOverrides.into(),
        super::ProxyClear.into(),
        super::Location { on: false }.into(),
        super::GdmScreenReader { on: true }.into(),
        super::EnableNtp.into(),
        super::SetTimezone { timezone: s("America/Denver") }.into(),
        super::SetHostname { hostname: s("cypresss-laptop"), pretty: false }.into(),
        super::SetLocale { locale: s("en_US.UTF-8") }.into(),
        super::SetX11Keymap {
            layouts: s("us,ru"),
            variants: s(","),
            options: s("grp:alt_shift_toggle"),
        }
        .into(),
        super::RepoQuery { pkgs: vec![s("langpacks-pt_BR")] }.into(),
        super::EnableRepo { repo: s("terra") }.into(),
        super::CoprEnable { copr: s("owner/project") }.into(),
        super::DnfExtras { pkgs: vec![s("@multimedia")], download_only: true }.into(),
        super::DnfSwapFfmpeg.into(),
        super::DnfDrivers { pkgs: vec![s("akmod-nvidia")] }.into(),
        super::RpmOstreeInstall { pkgs: vec![s("broadcom-wl")] }.into(),
        super::FlatpakInstall { refs: vec![s("org.mozilla.firefox")], download_only: false }.into(),
        super::RunScript { script: s("true") }.into(),
        super::DnfUpgradeOffline.into(),
        super::DnfOfflineClean.into(),
        super::DnfOfflineArm.into(),
        super::NvidiaPrimaryGpu.into(),
        super::DefaultKernel.into(),
        super::SetGrubTheme { theme: crate::theme::GrubTheme::Darker }.into(),
        super::Akmods { kernel: s("6.17.1-300.fc43.x86_64") }.into(),
        super::InstallCert {
            network: s("corp-wifi-436f7270"),
            attempt: s("1760000000"),
            file: s("ca.pem"),
        }
        .into(),
        super::PruneCerts { network: s("wired"), keep: Some(s("1760000000")) }.into(),
        super::RemoveCertAttempt { network: s("wired"), attempt: s("1760000000") }.into(),
    ]
}

#[test]
fn names_are_the_serde_tags() {
    for verb in every_verb() {
        let json = serde_json::to_value(&verb).unwrap();
        assert_eq!(json["verb"], verb.name(), "{verb:?}");
        assert_eq!(serde_json::from_value::<Verb>(json).unwrap(), verb);
    }
}

#[test]
fn samples_are_valid_for_root() {
    for verb in every_verb() {
        assert_eq!(verb.validate(true), Ok(()), "{verb:?}");
    }
}

#[test]
fn dispatch_covers_every_verb() {
    // enum_dispatch requires an Operation implementation for every variant.
    let samples = every_verb();
    assert_eq!(samples.len(), <Verb as strum::EnumCount>::COUNT);
    let mut names: Vec<_> = samples.iter().map(Verb::name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), samples.len(), "every_verb lists a verb twice");
}

#[test]
fn wire_format_is_unchanged() {
    let cases: [(Verb, serde_json::Value); 3] = [
        (super::Reboot.into(), serde_json::json!({"verb": "reboot"})),
        (
            super::SetLocale { locale: s("C") }.into(),
            serde_json::json!({"verb": "set-locale", "locale": "C"}),
        ),
        (
            super::HomedCreate { user: s("cypress"), fullname: s("Cypress"), skel: None }.into(),
            serde_json::json!({
                "verb": "homed-create", "user": "cypress", "fullname": "Cypress", "skel": null,
            }),
        ),
    ];
    for (verb, json) in cases {
        assert_eq!(serde_json::to_value(&verb).unwrap(), json);
        assert_eq!(serde_json::from_value::<Verb>(json).unwrap(), verb);
    }
}

#[test]
fn network_permissions_are_unchanged() {
    let network: Vec<_> = every_verb()
        .into_iter()
        .filter(super::Operate::uses_network)
        .map(|verb| verb.name())
        .collect();
    assert_eq!(
        network,
        [
            "run-tweak",
            "repo-query",
            "enable-repo",
            "copr-enable",
            "dnf-extras",
            "dnf-swap-ffmpeg",
            "dnf-drivers",
            "rpm-ostree-install",
            "flatpak-install",
            "run-script",
            "dnf-upgrade-offline",
            "dnf-offline-arm",
            "set-grub-theme",
        ]
    );
}

#[test]
fn dispatch_preserves_execution_errors() {
    let ctx = super::Ctx { caller: 1000, input: vec![], proxy: None, pass_proxy: false };
    for verb in [Verb::from(super::ProxyPersist), Verb::from(super::ProxyRepoOverrides)] {
        assert_eq!(verb.operate(&ctx), Err(s("the request has no proxy")));
    }
}

#[test]
fn grub_defaults_switch_to_gfxterm() {
    let fedora = "GRUB_TIMEOUT=5\nGRUB_TERMINAL_OUTPUT=\"console\"\nGRUB_THEME=/boot/x/theme.txt\n";
    assert_eq!(
        gfxterm_grub_defaults(fedora),
        "GRUB_TIMEOUT=5\nGRUB_TERMINAL_OUTPUT=\"gfxterm\"\n#GRUB_THEME=/boot/x/theme.txt\n"
    );
    assert_eq!(
        gfxterm_grub_defaults(&gfxterm_grub_defaults(fedora)),
        gfxterm_grub_defaults(fedora)
    );
    assert_eq!(gfxterm_grub_defaults(""), "GRUB_TERMINAL_OUTPUT=\"gfxterm\"\n");
    assert_eq!(
        gfxterm_grub_defaults("#GRUB_TERMINAL_OUTPUT=console\n"),
        "GRUB_TERMINAL_OUTPUT=\"gfxterm\"\n"
    );
}

#[test]
fn root_only_verbs() {
    for verb in [
        Verb::from(super::EnableRepo { repo: s("terra") }),
        Verb::from(super::CoprEnable { copr: s("owner/project") }),
        Verb::from(super::RunScript { script: s("true") }),
    ] {
        assert!(verb.validate(false).is_err(), "{verb:?}");
        assert!(verb.validate(true).is_ok(), "{verb:?}");
    }
    assert!(super::EnableRepo { repo: s("http://evil/x.repo") }.validate(true).is_err());
    assert!(super::EnableRepo { repo: s("--setopt=x") }.validate(true).is_err());
}

#[test]
fn unknown_fields_and_verbs_are_refused() {
    let parse = |j: &str| serde_json::from_str::<Request>(j);
    assert!(parse(r#"{"verb":{"verb":"reboot"}}"#).is_ok());
    // serde ignores extra fields on unit variants only
    assert!(parse(r#"{"verb":{"verb":"set-locale","locale":"C","argv":["sh"]}}"#).is_err());
    assert!(parse(r#"{"verb":{"verb":"as-user","user":"a","argv":["sh"],"env":[]}}"#).is_err());
    assert!(parse(r#"{"verb":{"verb":"exec","argv":["sh"]}}"#).is_err());
    assert!(parse(r#"{"verb":{"verb":"reboot"},"env":{"LD_PRELOAD":"x"}}"#).is_err());
    assert!(parse(r#"{"verb":{"verb":"set-locale"}}"#).is_err());
}

#[test]
fn users() {
    let ok = |u: &str| super::UnlockUser { user: s(u) }.validate(false).is_ok();
    assert!(ok("cypress"));
    assert!(ok("a-b_c1"));
    for bad in ["root", "taidan", "nobody", "-r", "Cypress", "a b", "a:b", "", "../x", "a/b"] {
        assert!(!ok(bad), "{bad}");
    }
    let add = |fullname: &str, uid| {
        super::UserAdd { user: s("cypress"), fullname: s(fullname), uid }.validate(false)
    };
    assert!(add("Cypress Reed", None).is_ok());
    assert!(add("Cypress Reed", Some(1001)).is_ok());
    assert!(add("Cypress Reed", Some(0)).is_err());
    assert!(add("Cypress Reed", Some(60001)).is_err());
    assert!(add("evil:0:0", None).is_err());
    assert!(add("two\nlines", None).is_err());
    assert!(add("a,b", None).is_err());
    let skel = |p: &str| {
        super::HomedCreate { user: s("cypress"), fullname: s("C"), skel: Some(p.into()) }
            .validate(false)
    };
    assert!(skel("/tmp/libtaidan-x/skel").is_ok());
    assert!(skel("skel").is_err());
}

#[test]
fn as_user_argv() {
    let ok = |argv: &[&str]| {
        super::AsUser { user: s("cypress"), argv: argv.iter().map(|a| s(a)).collect() }
            .validate(false)
            .is_ok()
    };
    assert!(ok(&["kwriteconfig6", "--file", "x"]));
    assert!(!ok(&[]));
    assert!(!ok(&["--preserve-environment"]));
    assert!(!ok(&[""]));
    assert!(!ok(&["sh", "a\0b"]));
    assert!(super::AsUser { user: s("root"), argv: vec![s("sh")] }.validate(true).is_err());
}

#[test]
fn packages() {
    let extras = |pkgs: &[&str], root| {
        super::DnfExtras { pkgs: pkgs.iter().map(|p| s(p)).collect(), download_only: false }
            .validate(root)
    };
    assert!(extras(&["@multimedia", "langpacks-pt_BR", "ultramarine-langpacks-zh"], false).is_ok());
    assert!(extras(&["fcitx5-autostart", "ibus-wayland", "fcitx5-chinese-addons"], false).is_ok());
    assert!(extras(&["fcitx5-mozc", "ibus-chewing"], false).is_ok());
    assert!(extras(&["sudo"], false).is_err());
    assert!(extras(&["sudo"], true).is_ok());
    assert!(extras(&[], true).is_err());
    assert!(extras(&["--setopt=reposdir=/tmp"], true).is_err());
    assert!(extras(&["-y"], true).is_err());
    assert!(extras(&["kernel*"], true).is_err());
    assert!(extras(&["/tmp/evil.rpm"], true).is_err());
    assert!(extras(&["https://evil/x.rpm"], true).is_err());
    assert!(extras(&["langpacks-../x"], false).is_err());
    let drivers = |pkgs: &[&str], root| {
        super::DnfDrivers { pkgs: pkgs.iter().map(|p| s(p)).collect() }.validate(root)
    };
    assert!(
        drivers(&["terra-release-nvidia", "nvidia-driver-580xx", "broadcom-wl"], false).is_ok()
    );
    assert!(drivers(&["@multimedia"], false).is_err());
    let ostree = super::RpmOstreeInstall { pkgs: vec![s("akmod-wl"), s("broadcom-wl")] };
    assert!(ostree.validate(false).is_ok());
    let flatpak =
        |r: &str| super::FlatpakInstall { refs: vec![s(r)], download_only: true }.validate(false);
    assert!(flatpak("org.mozilla.firefox").is_ok());
    assert!(flatpak("app/org.gimp.GIMP/x86_64/stable").is_ok());
    assert!(flatpak("app/org.gimp.GIMP/aarch64/beta").is_ok());
    assert!(flatpak("io.github.some_dev.App-Name").is_ok());
    assert!(flatpak("--from=https://evil/x.flatpakref").is_err());
    assert!(flatpak("/tmp/x.flatpak").is_err());
    for bad in [
        "evil.app.flatpakref",
        "org.evil.App.flatpak",
        "org.evil.App.FLATPAKREF",
        "tmp/x.flatpakref",
        "x.flatpak",
        "./org.evil.App",
        "../org.evil.App",
        "org.evil.App/../x",
        "runtime/org.gnome.Platform/x86_64/49",
        "app/org.gimp.GIMP/x86_64",
        "app/org.gimp.GIMP/x86_64/../x",
        "org.mozilla",
        "org..firefox",
        "org.mozilla.-firefox",
    ] {
        assert!(flatpak(bad).is_err(), "{bad}");
    }
}

#[test]
fn tweaks() {
    let ok = |id: &str| super::RunTweak { id: s(id), on: true }.validate(false).is_ok();
    assert!(ok("mtu-probing"));
    assert!(ok("cachyos_kernel"));
    for bad in ["", "..", "../../bin", "a/b", ".hidden", "-x", "a b"] {
        assert!(!ok(bad), "{bad}");
    }
    let record = |ids: &[&str]| {
        super::RecordTweaks { ids: ids.iter().map(|i| s(i)).collect() }.validate(false)
    };
    assert!(record(&["a", "?b"]).is_ok());
    assert!(record(&[]).is_ok());
    assert!(record(&["a\nroot"]).is_err());
    assert!(record(&["??b"]).is_err());
}

#[test]
fn system_settings() {
    let tz = |t: &str| super::SetTimezone { timezone: s(t) }.validate(false).is_ok();
    assert!(tz("America/Argentina/Buenos_Aires"));
    assert!(tz("Etc/GMT+5"));
    assert!(tz("UTC"));
    for bad in ["/etc/passwd", "../../etc/passwd", "America/../../x", "a//b", "", "a b"] {
        assert!(!tz(bad), "{bad}");
    }
    let host =
        |h: &str, pretty| super::SetHostname { hostname: s(h), pretty }.validate(false).is_ok();
    assert!(host("cypresss-laptop", false));
    assert!(!host("-x", false));
    assert!(!host("a b", false));
    assert!(!host(&"a".repeat(65), false));
    assert!(host("Cypress's Laptop", true));
    assert!(!host("a\nb", true));
    assert!(!host("  ", true));
    let locale = |l: &str| super::SetLocale { locale: s(l) }.validate(false).is_ok();
    assert!(locale("pt_BR.UTF-8"));
    assert!(locale("sr_RS@latin"));
    assert!(!locale("en_US.UTF-8 LC_ALL=C"));
    assert!(!locale("--help"));
    let keymap = |l: &str, o: &str| {
        super::SetX11Keymap { layouts: s(l), variants: s(""), options: s(o) }
            .validate(false)
            .is_ok()
    };
    assert!(keymap("us,ru", "grp:win_space_toggle"));
    assert!(!keymap("us ru", ""));
    assert!(!keymap("us", "a\nb"));
    let kernel = |k: &str| super::Akmods { kernel: s(k) }.validate(false).is_ok();
    assert!(kernel("6.17.1-300.fc43.x86_64+debug"));
    assert!(!kernel("--all"));
    assert!(!kernel("../x"));
}

#[test]
fn certs() {
    let file = |f: &str| {
        super::InstallCert { network: s("wired"), attempt: s("123"), file: s(f) }
            .validate(false)
            .is_ok()
    };
    assert!(file("ca.pem"));
    assert!(file("key"));
    assert!(file("pac.p12"));
    for bad in ["ca.", "evil.pem", "ca.pem/x", "ca.PEM", "ca.toolongext", "../ca.pem", "ca.p.m"] {
        assert!(!file(bad), "{bad}");
    }
    let net = |n: &str, a: &str| {
        super::RemoveCertAttempt { network: s(n), attempt: s(a) }.validate(false).is_ok()
    };
    assert!(net("cafe-436166c3a9", "1760000000"));
    assert!(!net("..", "1"));
    assert!(!net("wired", ".."));
    assert!(!net("wired", ""));
    assert!(!net("a/b", "1"));
    assert!(super::PruneCerts { network: s("wired"), keep: None }.validate(false).is_ok());
    assert!(
        super::PruneCerts { network: s("wired"), keep: Some(s("../x")) }.validate(false).is_err()
    );
}

#[test]
fn portal_and_debug_shell() {
    let portal = |socket: &str, uri: &str| {
        super::StartPortal { socket: s(socket), lang: None, uri: s(uri) }.validate(false).is_ok()
    };
    assert!(portal("/run/user/990/wayland-0", "https://example.com/"));
    assert!(!portal("/run/user/990/wayland-0", "file:///etc/shadow"));
    assert!(!portal("/run/user/990/wayland-0", "javascript:alert(1)"));
    assert!(!portal("/tmp/wayland-0", "http://example.com/"));
    assert!(!portal("/run/user/990/../0/wayland-0", "http://example.com/"));
    assert!(!portal("/run/user/990/a:b", "http://example.com/"));
    let lang = super::StartPortal {
        socket: s("/run/user/1/w"),
        lang: Some(s("C\nX=1")),
        uri: s("http://a/"),
    };
    assert!(lang.validate(false).is_err());
    let display = |d: &str| super::DebugShell { wayland_display: s(d) }.validate(false).is_ok();
    assert!(display("wayland-0"));
    assert!(!display("../../../tmp/sock"));
    assert!(!display(""));
}

#[test]
fn debug_shell_needs_the_flag() {
    assert!(cmdline_has_debug_shell("BOOT_IMAGE=/vmlinuz ro taidan.debug_shell quiet\n"));
    assert!(cmdline_has_debug_shell("ro taidan.debug_shell=1"));
    assert!(cmdline_has_debug_shell("ro taidan.debug_shell=yes"));
    assert!(!cmdline_has_debug_shell("BOOT_IMAGE=/vmlinuz ro rhgb quiet\n"));
    assert!(!cmdline_has_debug_shell("ro taidan.debug_shell=0"));
    assert!(!cmdline_has_debug_shell("ro taidan.debug_shell=no"));
    assert!(!cmdline_has_debug_shell("ro systemd.debug_shell"));
    assert!(!cmdline_has_debug_shell("ro taidan.debug_shellx"));
}

#[test]
fn hashes_and_identities() {
    assert!(check_crypt_hash("$y$j9T$abc$def/.").is_ok());
    assert!(check_crypt_hash("plain").is_err());
    assert!(check_crypt_hash("$y$a:b").is_err());
    assert!(check_crypt_hash("$y$a\nroot:x").is_err());
    let identity =
        br#"{"secret":{"password":["pw"]},"privileged":{"hashedPassword":["$y$x"]},"locked":true}"#;
    let out: serde_json::Value =
        serde_json::from_slice(&sanitized_homed_identity(identity).unwrap()).unwrap();
    assert_eq!(out["locked"], true);
    assert_eq!(out["privileged"]["hashedPassword"][0], "$y$x");
    let extra = br#"{"secret":{"password":["pw"]},"privileged":{"hashedPassword":["$y$x"]},"locked":false,"uid":0}"#;
    assert!(sanitized_homed_identity(extra).is_err());
    let groups = br#"{"secret":{"password":["pw"]},"privileged":{"hashedPassword":["$y$x"],"memberOf":["root"]},"locked":false}"#;
    assert!(sanitized_homed_identity(groups).is_err());
    let two = br#"{"secret":{"password":["a","b"]},"privileged":{"hashedPassword":["$y$x"]},"locked":false}"#;
    assert!(sanitized_homed_identity(two).is_err());
}

#[test]
fn after_setup_is_narrow() {
    let after: Vec<_> =
        every_verb().into_iter().filter(Verb::after_setup).map(|v| v.name()).collect();
    assert_eq!(
        after,
        [
            "mark-configured",
            "reboot",
            "power-off",
            "stop-portal",
            "kill-leftovers",
            "kill-leftovers-now",
            "drop-polkit-rule",
            "clear-record",
            "as-user",
            "as-user-homed",
            "clear-tweak-record",
            "gdm-screen-reader",
        ]
    );
}

#[test]
fn stdin_is_a_request_line_then_the_input() {
    let verb = super::SetAvatar { user: s("cypress") }.into();
    let bytes = stdin(&verb, b"\x89PNG\n\0binary");
    let newline = bytes.iter().position(|&b| b == b'\n').unwrap();
    let request: Request = serde_json::from_slice(&bytes[..newline]).unwrap();
    assert_eq!(request.verb, verb);
    assert_eq!(&bytes[newline + 1..], b"\x89PNG\n\0binary");
}

#[test]
fn writes_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a/b/file");
    write_atomic(&path, b"one", 0o600).unwrap();
    write_atomic(&path, b"two", 0o644).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"two");
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o644);
    assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    remove_any(dir.path().join("a")).unwrap();
    remove_any(dir.path().join("a")).unwrap();
    assert!(!dir.path().join("a").exists());
}
