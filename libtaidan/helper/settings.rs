//! System settings, setup completion, and boot configuration.

use std::path::Path;

use super::{
    Ctx, ExitCode as _, Operate, exited_0, io, remove_any,
    validate::{check, word},
    write_atomic,
};

const POLKIT_RULE: &str = "/run/polkit-1/rules.d/100-taidan.rules";

/// Installed GDM dconf profile used to detect login-screen settings support.
pub const GDM_DCONF_PROFILE: &str = "/usr/share/dconf/profile/gdm";

const GDM_SCREEN_READER: &str = "/etc/dconf/db/gdm.d/50-taidan-screen-reader";
const GDM_SCREEN_READER_KEYFILE: &str = "# written by Taidan, the screen reader was on during setup
[org/gnome/desktop/a11y/applications]
screen-reader-enabled=true
";

const GEOCLUE_UNIT: &str = "geoclue.service";
const LOCATION_OFF: &str = "/etc/dconf/db/local.d/50-taidan-location";
const LOCATION_OFF_KEYFILE: &str = "# written by Taidan, location services were off during setup
[org/gnome/system/location]
enabled=false
";

const GRUB_DEFAULTS: &str = "/etc/default/grub";
const GRUB_CFG: &str = "/boot/grub2/grub.cfg";

/// Remove setup markers and disable initial-setup reconfiguration.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MarkConfigured;

impl Operate for MarkConfigured {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        for marker in crate::UNCONFIGURED_MARKERS {
            remove_any(marker).map_err(io(marker))?;
        }
        ctx.exec("systemctl", &["disable", "taidan-initial-setup-reconfiguration"])
    }
}

/// Request a system reboot.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Reboot;

impl Operate for Reboot {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("systemctl", &["reboot"])
    }
}

/// Request system power-off.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PowerOff;

impl Operate for PowerOff {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("systemctl", &["poweroff"])
    }
}

/// Remove Taidan's temporary polkit rule.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DropPolkitRule;

impl Operate for DropPolkitRule {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        exited_0(remove_any(POLKIT_RULE), POLKIT_RULE)
    }
}

/// Set location availability through GeoClue and GNOME's system defaults.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub on: bool,
}

impl Operate for Location {
    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let on = self.on;
        // a masked GeoClue would keep GNOME's location switch from turning it back on
        let gnome = Path::new("/usr/bin/gnome-shell").exists();
        let mask = !on && !gnome;
        ctx.exec("systemctl", &[if mask { "mask" } else { "unmask" }, GEOCLUE_UNIT])
            .then_on_success(|| {
                let keyfile = (!on && gnome).then_some(LOCATION_OFF_KEYFILE);
                ctx.dconf_keyfile(LOCATION_OFF, keyfile)
            })
    }
}

/// Set the login-screen screen reader default when GDM supports it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GdmScreenReader {
    pub on: bool,
}

impl Operate for GdmScreenReader {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        if !Path::new(GDM_DCONF_PROFILE).exists() {
            return Ok(0);
        }
        ctx.dconf_keyfile(GDM_SCREEN_READER, self.on.then_some(GDM_SCREEN_READER_KEYFILE))
    }
}

/// Enable network time synchronization.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EnableNtp;

impl Operate for EnableNtp {
    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("timedatectl", &["set-ntp", "true"])
    }
}

/// Select an installed system time zone.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetTimezone {
    pub timezone: String,
}

impl Operate for SetTimezone {
    fn validate(&self, _: bool) -> Result<(), String> {
        let timezone = &self.timezone;
        check(
            word(timezone, "/_-+")
                && !timezone.starts_with('/')
                && !timezone.split('/').any(|c| c.is_empty() || c.starts_with('.')),
            "timezone",
            timezone,
        )
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let timezone = &self.timezone;
        if !Path::new("/usr/share/zoneinfo").join(timezone).is_file() {
            return Err(format!("no time zone `{timezone}`"));
        }
        ctx.exec("timedatectl", &["set-timezone", "--", timezone])
    }
}

/// Set either the static hostname or its human-readable form.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetHostname {
    pub hostname: String,
    pub pretty: bool,
}

impl Operate for SetHostname {
    fn validate(&self, _: bool) -> Result<(), String> {
        let hostname = &self.hostname;
        if self.pretty {
            check(
                !hostname.trim().is_empty()
                    && hostname.len() <= 255
                    && !hostname.contains(char::is_control),
                "pretty hostname",
                hostname,
            )
        } else {
            check(
                hostname.len() <= 64
                    && word(hostname, "-.")
                    && !hostname.starts_with(['-', '.'])
                    && !hostname.ends_with(['-', '.']),
                "hostname",
                hostname,
            )
        }
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let kind = if self.pretty { "--pretty" } else { "--static" };
        ctx.exec("hostnamectl", &["hostname", kind, "--", &self.hostname])
    }
}

/// Set the system's default language locale.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetLocale {
    pub locale: String,
}

impl Operate for SetLocale {
    fn validate(&self, _: bool) -> Result<(), String> {
        check(word(&self.locale, "_.@-") && !self.locale.starts_with('-'), "locale", &self.locale)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("localectl", &["set-locale", &format!("LANG={}", self.locale)])
    }
}

/// Set system keyboard layouts, variants, and XKB options.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetX11Keymap {
    pub layouts: String,
    pub variants: String,
    pub options: String,
}

impl Operate for SetX11Keymap {
    fn validate(&self, _: bool) -> Result<(), String> {
        [&self.layouts, &self.variants, &self.options].into_iter().try_for_each(|value| {
            check(value.is_empty() || word(value, "_,:()+-"), "keymap", value)
        })
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("localectl", &["set-x11-keymap", &self.layouts, "", &self.variants, &self.options])
    }
}

/// Install the Xorg configuration selecting NVIDIA as the primary GPU.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NvidiaPrimaryGpu;

impl Operate for NvidiaPrimaryGpu {
    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        const DEST: &str = "/etc/X11/xorg.conf.d/10-nvidia-primary.conf";
        let conf = crate::steps::NVIDIA_PRIMARY_GPU_CONF.as_bytes();
        exited_0(write_atomic(Path::new(DEST), conf, 0o644), DEST)
    }
}

/// Print the kernel selected for the next boot.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DefaultKernel;

impl Operate for DefaultKernel {
    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("grubby", &["--default-kernel"])
    }
}

/// Install the chosen GRUB theme and enable graphical terminal output.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetGrubTheme {
    pub theme: crate::theme::GrubTheme,
}

impl Operate for SetGrubTheme {
    fn uses_network(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let pkg = self.theme.package();
        let installed = ctx.exec("rpm", &["-q", "--quiet", pkg])? == 0;
        let install = || {
            if installed {
                return Ok(0);
            }
            ctx.exec("dnf5", &["install", "-y", "--allowerasing", pkg])
        };
        install()
            .then_on_success(|| {
                let defaults = match std::fs::read_to_string(GRUB_DEFAULTS) {
                    Ok(defaults) => defaults,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                    Err(e) => return Err(format!("{GRUB_DEFAULTS}: {e}")),
                };
                let themed = gfxterm_grub_defaults(&defaults);
                exited_0(
                    write_atomic(Path::new(GRUB_DEFAULTS), themed.as_bytes(), 0o644),
                    GRUB_DEFAULTS,
                )
            })
            .then_on_success(|| {
                if !Path::new(GRUB_CFG).exists() {
                    return Ok(0);
                }
                ctx.exec("grub2-mkconfig", &["-o", GRUB_CFG])
            })
    }
}

impl Ctx {
    /// Write or remove a dconf keyfile, then update the system databases.
    fn dconf_keyfile(&self, path: &str, content: Option<&str>) -> Result<i32, String> {
        if !Path::new("/usr/bin/dconf").exists() {
            return Ok(0);
        }
        let file = Path::new(path);
        match content {
            Some(content) => write_atomic(file, content.as_bytes(), 0o644).map_err(io(path))?,
            None if std::fs::symlink_metadata(file).is_ok() => {
                remove_any(file).map_err(io(path))?;
            }
            None => return Ok(0),
        }
        self.exec("dconf", &["update"])
    }
}

/// Enable gfxterm output and comment out an explicit GRUB theme override.
pub(super) fn gfxterm_grub_defaults(defaults: &str) -> String {
    const GFXTERM: &str = "GRUB_TERMINAL_OUTPUT=\"gfxterm\"";
    let mut has_output = false;
    let mut lines = defaults
        .lines()
        .map(|line| {
            if line.trim_start_matches('#').starts_with("GRUB_TERMINAL_OUTPUT=") {
                has_output = true;
                GFXTERM.to_owned()
            } else if line.starts_with("GRUB_THEME=") {
                format!("#{line}")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>();
    if !has_output {
        lines.push(GFXTERM.to_owned());
    }
    lines.push(String::new());
    lines.join("\n")
}
