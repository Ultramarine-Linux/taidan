//! Typed privileged operations and the helper's public client interface.

mod account;
mod certs;
mod client;
mod context;
mod fs;
mod packages;
mod portal;
mod protocol;
mod proxy;
mod server;
mod settings;
mod tweaks;
mod user_command;
mod validate;

pub use account::{
    AddToVideo, ClearRecord, HomedCreate, HomedUnlock, RecordCreated, RemoveUser, SetAvatar,
    UnlockUser, UserAdd,
};
pub use certs::{CERT_DIR, InstallCert, PruneCerts, RemoveCertAttempt};
pub use client::{PATH, command, std_command, stdin, stdin_with_proxy};
pub use packages::{
    Akmods, CoprEnable, DnfDrivers, DnfExtras, DnfOfflineArm, DnfOfflineClean, DnfSwapFfmpeg,
    DnfUpgradeOffline, EnableRepo, FlatpakInstall, RepoQuery, RpmOstreeInstall, RunScript,
};
pub use portal::{
    DebugShell, KillLeftovers, KillLeftoversNow, StartPortal, StopPortal, cmdline_has_debug_shell,
};
pub use proxy::{ProxyClear, ProxyPersist, ProxyRepoOverrides};
pub use server::main;
pub use settings::{
    DefaultKernel, DropPolkitRule, EnableNtp, GDM_DCONF_PROFILE, GdmScreenReader, Location,
    MarkConfigured, NvidiaPrimaryGpu, PowerOff, Reboot, SetGrubTheme, SetHostname, SetLocale,
    SetTimezone, SetX11Keymap,
};
pub use tweaks::{ClearTweakRecord, RecordTweaks, RunTweak};
pub use user_command::{AsUser, AsUserHomed};

use context::{Ctx, ExitCode, exited_0, io};
use fs::{RUN_DIR, ensure_run_dir, is_real_dir};
pub(crate) use fs::{remove_any, write_atomic};

/// Closed set of privileged operations, serialized with kebab-case verb tags.
#[enum_dispatch::enum_dispatch(Operate)]
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    strum::IntoStaticStr,
    strum::EnumCount,
)]
#[serde(tag = "verb", rename_all = "kebab-case", deny_unknown_fields)]
#[strum(serialize_all = "kebab-case")]
pub enum Verb {
    MarkConfigured(MarkConfigured),
    Reboot(Reboot),
    PowerOff(PowerOff),
    DebugShell(DebugShell),
    StartPortal(StartPortal),
    StopPortal(StopPortal),
    KillLeftovers(KillLeftovers),
    KillLeftoversNow(KillLeftoversNow),
    DropPolkitRule(DropPolkitRule),
    RecordCreated(RecordCreated),
    ClearRecord(ClearRecord),
    RemoveUser(RemoveUser),
    UserAdd(UserAdd),
    HomedCreate(HomedCreate),
    SetAvatar(SetAvatar),
    UnlockUser(UnlockUser),
    HomedUnlock(HomedUnlock),
    AddToVideo(AddToVideo),
    AsUser(AsUser),
    AsUserHomed(AsUserHomed),
    RunTweak(RunTweak),
    RecordTweaks(RecordTweaks),
    ClearTweakRecord(ClearTweakRecord),
    ProxyPersist(ProxyPersist),
    ProxyRepoOverrides(ProxyRepoOverrides),
    ProxyClear(ProxyClear),
    Location(Location),
    GdmScreenReader(GdmScreenReader),
    EnableNtp(EnableNtp),
    SetTimezone(SetTimezone),
    SetHostname(SetHostname),
    SetLocale(SetLocale),
    SetX11Keymap(SetX11Keymap),
    RepoQuery(RepoQuery),
    EnableRepo(EnableRepo),
    CoprEnable(CoprEnable),
    DnfExtras(DnfExtras),
    DnfSwapFfmpeg(DnfSwapFfmpeg),
    DnfDrivers(DnfDrivers),
    RpmOstreeInstall(RpmOstreeInstall),
    FlatpakInstall(FlatpakInstall),
    RunScript(RunScript),
    DnfUpgradeOffline(DnfUpgradeOffline),
    DnfOfflineClean(DnfOfflineClean),
    DnfOfflineArm(DnfOfflineArm),
    NvidiaPrimaryGpu(NvidiaPrimaryGpu),
    DefaultKernel(DefaultKernel),
    SetGrubTheme(SetGrubTheme),
    Akmods(Akmods),
    InstallCert(InstallCert),
    PruneCerts(PruneCerts),
    RemoveCertAttempt(RemoveCertAttempt),
}

/// Validation, permissions, and execution dispatched through `Verb`.
/// Operations are setup-only and receive no proxy variables unless they opt in.
#[enum_dispatch::enum_dispatch]
trait Operate {
    /// Validate arguments, allowing root-only requests when `root_caller` is true.
    fn validate(&self, _: bool) -> Result<(), String> {
        Ok(())
    }

    /// Allow non-root callers to use this operation after setup is complete.
    fn after_setup(&self) -> bool {
        false
    }

    /// Pass proxy environment variables to this operation's commands.
    fn uses_network(&self) -> bool {
        false
    }

    /// Execute an authorized operation and return its exit code.
    fn operate(&self, ctx: &Ctx) -> Result<i32, String>;
}

impl Verb {
    /// Return the command-line name, which matches the serialized verb tag.
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.into()
    }

    /// Whether non-root callers may request this operation after setup.
    #[must_use]
    pub fn after_setup(&self) -> bool {
        Operate::after_setup(self)
    }

    /// Validate arguments without executing the operation.
    pub fn validate(&self, root_caller: bool) -> Result<(), String> {
        Operate::validate(self, root_caller)
    }
}

#[cfg(test)]
mod tests;
