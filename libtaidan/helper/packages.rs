//! Repository configuration and package installation.

use super::{
    Ctx, Operate,
    validate::{allowed_extra, check, check_pkgs, flatpak_ref, root_only, word},
};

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
