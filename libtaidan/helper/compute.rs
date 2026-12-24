//! User commands, tweaks, package installation, proxies, and certificates.

use std::path::Path;

use super::{
    Ctx, Operate,
    account::check_created,
    exited_0, io, is_real_dir, remove_any,
    validate::{
        allowed_extra, check, check_argv, check_attempt, check_cert_dir, check_pkgs,
        check_tweak_id, check_user, flatpak_ref, root_only, word,
    },
    write_atomic,
};

/// Root-owned storage for network certificate attempts.
pub const CERT_DIR: &str = "/etc/pki/taidan/8021x";

const TWEAKS_DIR: &str = "/usr/share/taidan/tweaks";

/// Run a command as an account created by Taidan, forwarding optional stdin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsUser {
    pub user: String,
    pub argv: Vec<String>,
}

impl Operate for AsUser {
    fn after_setup(&self) -> bool {
        true
    }

    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)?;
        check_argv(&self.argv)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { user, argv } = self;
        check_created(user)?;
        let input = (!ctx.input.is_empty()).then_some(ctx.input.as_slice());
        Ctx::run(ctx.cmd("runuser").args(["-u", user, "--"]).args(argv), input)
    }
}

/// Run a command in a homed account unlocked with the password from stdin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsUserHomed {
    pub user: String,
    pub argv: Vec<String>,
}

impl Operate for AsUserHomed {
    fn after_setup(&self) -> bool {
        true
    }

    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)?;
        check_argv(&self.argv)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { user, argv } = self;
        check_created(user)?;
        let password = ctx.input_line()?;
        // homectl reads the password from `$PASSWORD`
        Ctx::run(
            ctx.cmd("homectl")
                .env("PASSWORD", password)
                .args(["with", "--", user, "env", "-u", "PASSWORD", "runuser", "-u", user, "--"])
                .args(argv),
            None,
        )
    }
}

/// Enable or disable an installed tweak, passing its settings on stdin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunTweak {
    pub id: String,
    pub on: bool,
}

impl Operate for RunTweak {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, _: bool) -> Result<(), String> {
        check_tweak_id(&self.id)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { id, on } = self;
        let dir = Path::new(TWEAKS_DIR).join(id);
        if !is_real_dir(&dir) {
            return Err(format!("no tweak `{id}`"));
        }
        let tweak = crate::tweaks::Tweak::from_dir(dir)
            .map_err(|e| format!("invalid tweak `{id}`: {e}"))?;
        let up = tweak.path.join("up");
        let up = up.to_str().ok_or("invalid tweak path")?;
        Ctx::run(
            ctx.cmd(up).env("PYTHONUNBUFFERED", "1").arg(if *on { "1" } else { "0" }),
            Some(&ctx.input),
        )
    }
}

/// Save enabled tweaks and attempts marked as started.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordTweaks {
    pub ids: Vec<String>,
}

impl Operate for RecordTweaks {
    fn validate(&self, _: bool) -> Result<(), String> {
        self.ids.iter().try_for_each(|id| {
            check_tweak_id(id.strip_prefix(crate::tweaks::STARTED).unwrap_or(id))
        })
    }

    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        exited_0(crate::tweaks::write_on_record(&self.ids), "cannot write the tweaks record")
    }
}

/// Remove the persistent tweak record.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClearTweakRecord;

impl Operate for ClearTweakRecord {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        exited_0(remove_any(crate::tweaks::ON_RECORD), crate::tweaks::ON_RECORD)
    }
}

/// Persist the proxy supplied with this request.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProxyPersist;

impl Operate for ProxyPersist {
    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.request_proxy()?.persist_as_root().map(|()| 0)
    }
}

/// Write per-repository overrides for the request's proxy.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProxyRepoOverrides;

impl Operate for ProxyRepoOverrides {
    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        exited_0(
            ctx.request_proxy()?.write_repo_overrides_as_root(),
            "cannot write the dnf proxy overrides",
        )
    }
}

/// Remove saved proxy configuration.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProxyClear;

impl Operate for ProxyClear {
    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        exited_0(crate::proxy::clear_as_root(), "cannot remove the saved proxy")
    }
}

impl Ctx {
    /// Require a proxy in the current request.
    fn request_proxy(&self) -> Result<&crate::proxy::Proxy, String> {
        self.proxy.as_ref().ok_or_else(|| "the request has no proxy".to_owned())
    }
}

/// Query the latest available package names from configured repositories.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoQuery {
    pub pkgs: Vec<String>,
}

impl Operate for RepoQuery {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, _: bool) -> Result<(), String> {
        check_pkgs(&self.pkgs, |_| true)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let pkgs = &self.pkgs;
        let mut args = vec!["-q", "repoquery", "--latest-limit", "1", "--qf", "%{name}\\n"];
        args.extend(pkgs.iter().map(String::as_str));
        ctx.exec("dnf5", &args)
    }
}

/// Enable a repository or add an HTTPS repository file; root callers only.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnableRepo {
    pub repo: String,
}

impl Operate for EnableRepo {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, root_caller: bool) -> Result<(), String> {
        root_only(root_caller, "a custom repo")?;
        let repo = &self.repo;
        check(
            !repo.starts_with('-')
                && !repo.starts_with("http://")
                && !repo.contains(char::is_control),
            "repo",
            repo,
        )
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let repo = &self.repo;
        if repo.starts_with("https://") {
            let from = format!("--from-repofile={repo}");
            ctx.exec("dnf5", &["config-manager", "addrepo", "--overwrite", &from])
        } else {
            ctx.exec("dnf5", &["config-manager", "setopt", &format!("{repo}.enabled=1")])
        }
    }
}

/// Enable a COPR repository; root callers only.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoprEnable {
    pub copr: String,
}

impl Operate for CoprEnable {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, root_caller: bool) -> Result<(), String> {
        root_only(root_caller, "a copr")?;
        check(word(&self.copr, "/._-") && !self.copr.starts_with('-'), "copr", &self.copr)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("dnf5", &["copr", "enable", "-y", &self.copr])
    }
}

/// Install or download permitted extra packages with DNF.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DnfExtras {
    pub pkgs: Vec<String>,
    pub download_only: bool,
}

impl Operate for DnfExtras {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, root_caller: bool) -> Result<(), String> {
        check_pkgs(&self.pkgs, |p| root_caller || allowed_extra(p))
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { pkgs, download_only } = self;
        let mut args = crate::steps::DNF_EXTRAS_ARGS.to_vec();
        if *download_only {
            args.push("--downloadonly");
        }
        args.extend(pkgs.iter().map(String::as_str));
        ctx.exec("dnf5", &args)
    }
}

/// Replace ffmpeg-free with the full ffmpeg package.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DnfSwapFfmpeg;

impl Operate for DnfSwapFfmpeg {
    fn uses_network(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("dnf5", &["swap", "-y", "--allowerasing", "ffmpeg-free", "ffmpeg"])
    }
}

/// Install permitted driver packages with DNF.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DnfDrivers {
    pub pkgs: Vec<String>,
}

impl Operate for DnfDrivers {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, root_caller: bool) -> Result<(), String> {
        check_pkgs(&self.pkgs, |p| root_caller || crate::steps::driver_packages().contains(&p))
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let pkgs = &self.pkgs;
        let mut args = vec!["in", "-y", "--allowerasing", "--best"];
        args.extend(pkgs.iter().map(String::as_str));
        ctx.exec("dnf", &args)
    }
}

/// Layer permitted driver packages onto an rpm-ostree system.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpmOstreeInstall {
    pub pkgs: Vec<String>,
}

impl Operate for RpmOstreeInstall {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, root_caller: bool) -> Result<(), String> {
        check_pkgs(&self.pkgs, |p| root_caller || crate::steps::driver_packages().contains(&p))
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let pkgs = &self.pkgs;
        crate::proxy::rpm_ostreed_as_root(ctx.proxy.as_ref())?;
        let mut args = vec!["install", "-y", "--idempotent"];
        args.extend(pkgs.iter().map(String::as_str));
        ctx.exec("rpm-ostree", &args)
    }
}

/// Download Flatpak applications or deploy previously downloaded applications.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlatpakInstall {
    pub refs: Vec<String>,
    pub download_only: bool,
}

impl Operate for FlatpakInstall {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, _: bool) -> Result<(), String> {
        if self.refs.is_empty() {
            return Err("no flatpaks".to_owned());
        }
        self.refs.iter().try_for_each(|r| check(flatpak_ref(r), "flatpak", r))
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { refs, download_only } = self;
        let stage = if *download_only { "--no-deploy" } else { "--no-pull" };
        let mut args = vec!["install", "-y", "--noninteractive", stage];
        args.extend(refs.iter().map(String::as_str));
        ctx.exec("flatpak", &args)
    }
}

/// Execute a custom shell script; root callers only.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunScript {
    pub script: String,
}

impl Operate for RunScript {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, root_caller: bool) -> Result<(), String> {
        root_only(root_caller, "a custom script")
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("sh", &["-c", &self.script])
    }
}

/// Download an upgrade for DNF's offline transaction.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DnfUpgradeOffline;

impl Operate for DnfUpgradeOffline {
    fn uses_network(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("dnf5", &["upgrade", "--offline", "-y"])
    }
}

/// Clear pending DNF offline transactions.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DnfOfflineClean;

impl Operate for DnfOfflineClean {
    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("dnf5", &["offline", "clean", "-y"])
    }
}

/// Arm a DNF offline transaction without rebooting immediately.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DnfOfflineArm;

impl Operate for DnfOfflineArm {
    fn uses_network(&self) -> bool {
        true
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        Ctx::run(
            ctx.cmd("dnf5")
                .env("DNF_SYSTEM_UPGRADE_NO_REBOOT", "1")
                .args(["offline", "reboot", "-y"]),
            None,
        )
    }
}

/// Build installed akmod modules for a specific kernel.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Akmods {
    pub kernel: String,
}

impl Operate for Akmods {
    fn validate(&self, _: bool) -> Result<(), String> {
        check(
            word(&self.kernel, "._+-") && !self.kernel.starts_with(['-', '.']),
            "kernel",
            &self.kernel,
        )
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        ctx.exec("akmods", &["--kernels", &self.kernel])
    }
}

/// Store binary certificate input in a network's setup attempt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallCert {
    pub network: String,
    pub attempt: String,
    pub file: String,
}

impl Operate for InstallCert {
    fn validate(&self, _: bool) -> Result<(), String> {
        let Self { network, attempt, file } = self;
        check_cert_dir(network)?;
        check_attempt(attempt)?;
        let (kind, ext) = file.split_once('.').unwrap_or((file, ""));
        check(
            matches!(kind, "ca" | "client" | "key" | "pac")
                && ext.len() <= 8
                && ext.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && (ext.is_empty() == !file.contains('.')),
            "certificate file",
            file,
        )
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { network, attempt, file } = self;
        let dest = Path::new(CERT_DIR).join(network).join(attempt).join(file);
        let content = ctx.input(1 << 20)?;
        exited_0(write_atomic(&dest, content, 0o600), &dest.to_string_lossy())
    }
}

/// Remove a network's certificate attempts except the optional retained attempt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PruneCerts {
    pub network: String,
    pub keep: Option<String>,
}

impl Operate for PruneCerts {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_cert_dir(&self.network)?;
        self.keep.as_deref().map_or(Ok(()), check_attempt)
    }

    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        let Self { network, keep } = self;
        let dir = Path::new(CERT_DIR).join(network);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        };
        for entry in entries {
            let entry = entry.map_err(io(&dir.to_string_lossy()))?;
            if keep.as_deref().is_some_and(|keep| entry.file_name() == *keep) {
                continue;
            }
            remove_any(entry.path()).map_err(io(&entry.path().to_string_lossy()))?;
        }
        Ok(0)
    }
}

/// Remove one network certificate attempt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveCertAttempt {
    pub network: String,
    pub attempt: String,
}

impl Operate for RemoveCertAttempt {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_cert_dir(&self.network)?;
        check_attempt(&self.attempt)
    }

    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        let Self { network, attempt } = self;
        let dir = Path::new(CERT_DIR).join(network).join(attempt);
        exited_0(remove_any(&dir), &dir.to_string_lossy())
    }
}
