mod account;
mod compute;
mod portal;
mod settings;
mod validate;

pub use account::{
    AddToVideo, ClearRecord, HomedCreate, HomedUnlock, RecordCreated, RemoveUser, SetAvatar,
    UnlockUser, UserAdd,
};
pub use compute::{
    Akmods, AsUser, AsUserHomed, CERT_DIR, ClearTweakRecord, CoprEnable, DnfDrivers, DnfExtras,
    DnfOfflineArm, DnfOfflineClean, DnfSwapFfmpeg, DnfUpgradeOffline, EnableRepo, FlatpakInstall,
    InstallCert, ProxyClear, ProxyPersist, ProxyRepoOverrides, PruneCerts, RecordTweaks,
    RemoveCertAttempt, RepoQuery, RpmOstreeInstall, RunScript, RunTweak,
};
pub use portal::{
    DebugShell, KillLeftovers, KillLeftoversNow, StartPortal, StopPortal, cmdline_has_debug_shell,
};
pub use settings::{
    DefaultKernel, DropPolkitRule, EnableNtp, GDM_DCONF_PROFILE, GdmScreenReader, Location,
    MarkConfigured, NvidiaPrimaryGpu, PowerOff, Reboot, SetGrubTheme, SetHostname, SetLocale,
    SetTimezone, SetX11Keymap,
};

use std::{
    ffi::OsString,
    io::{BufRead as _, Read as _, Write as _},
    os::unix::fs::PermissionsExt as _,
    path::Path,
    process::{Command, Stdio},
};

pub const PATH: &str = "/usr/libexec/taidan-helper";

const SAFE_PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";

const RUN_DIR: &str = "/run/taidan-helper";

const MAX_REQUEST_BYTES: u64 = 1 << 20;
const MAX_INPUT_BYTES: u64 = 32 << 20;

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

/// The helper dispatches only the operations represented by `Verb`.
/// Operations are setup-only and do not receive proxy variables unless they opt in.
#[enum_dispatch::enum_dispatch]
trait Operate {
    fn validate(&self, _: bool) -> Result<(), String> {
        Ok(())
    }

    fn after_setup(&self) -> bool {
        false
    }

    fn uses_network(&self) -> bool {
        false
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String>;
}

// `pkexec` clears the environment and logs the arguments, so the request goes on stdin
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    verb: Verb,
    #[serde(default)]
    proxy: Option<crate::proxy::Proxy>,
}

impl Verb {
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.into()
    }

    #[must_use]
    pub fn after_setup(&self) -> bool {
        Operate::after_setup(self)
    }

    pub fn validate(&self, root_caller: bool) -> Result<(), String> {
        Operate::validate(self, root_caller)
    }
}

#[must_use]
pub fn main() -> i32 {
    serve().unwrap_or_else(|e| {
        eprintln!("taidan-helper: {e}");
        2
    })
}

fn serve() -> Result<i32, String> {
    if uzers::get_effective_uid() != 0 {
        return Err("must be run as root, through pkexec".to_owned());
    }
    let name = std::env::args().nth(1).ok_or("usage: taidan-helper <verb> <request")?;
    let mut stdin = std::io::stdin().lock();
    let mut line = String::new();
    (&mut stdin)
        .take(MAX_REQUEST_BYTES)
        .read_line(&mut line)
        .map_err(|e| format!("cannot read the request: {e}"))?;
    let request: Request = if line.trim().is_empty() {
        let verb = serde_json::from_value(serde_json::json!({ "verb": name }))
            .map_err(|e| format!("`{name}` needs a request on stdin: {e}"))?;
        Request { verb, proxy: None }
    } else {
        serde_json::from_str(&line).map_err(|e| format!("invalid request: {e}"))?
    };
    let verb = request.verb;
    if verb.name() != name {
        return Err(format!("the request is for `{}`, not `{name}`", verb.name()));
    }
    let mut input = vec![];
    stdin
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut input)
        .map_err(|e| format!("cannot read the input: {e}"))?;
    if input.len() as u64 > MAX_INPUT_BYTES {
        return Err(format!("the input is over {MAX_INPUT_BYTES} bytes"));
    }
    let proxy = match request.proxy {
        Some(p)
            if crate::proxy::Proxy::new(&p.url, &p.no_proxy).is_none()
                || p.url.contains(char::is_control) =>
        {
            return Err("invalid proxy".to_owned());
        }
        p => p,
    };
    let caller = caller_uid();
    let setup_done = !crate::marked_unconfigured();
    if caller != 0 && setup_done && !verb.after_setup() {
        return Err(format!("the setup is done, `{name}` isn't taken anymore"));
    }
    verb.validate(caller == 0)?;
    let ctx = Ctx { caller, input, proxy, pass_proxy: verb.uses_network() };
    verb.operate(&ctx)
}

fn caller_uid() -> u32 {
    std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|uid| uid.parse().ok())
        .unwrap_or_else(uzers::get_current_uid)
}

struct Ctx {
    caller: u32,
    input: Vec<u8>,
    proxy: Option<crate::proxy::Proxy>,
    pass_proxy: bool,
}

fn io(what: &str) -> impl FnOnce(std::io::Error) -> String + '_ {
    move |e| format!("{what}: {e}")
}

fn exited_0(done: std::io::Result<()>, what: &str) -> Result<i32, String> {
    done.map(|()| 0).map_err(io(what))
}

trait ExitCode {
    fn then_on_success(self, next: impl FnOnce() -> Self) -> Self;
}

impl ExitCode for Result<i32, String> {
    fn then_on_success(self, next: impl FnOnce() -> Self) -> Self {
        match self? {
            0 => next(),
            code => Ok(code),
        }
    }
}

impl Ctx {
    fn cmd(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.env_clear().env("PATH", SAFE_PATH).env("HOME", "/root").current_dir("/");
        for (key, value) in std::env::vars_os() {
            let k = key.as_encoded_bytes();
            if k == b"LANG" || k == b"LANGUAGE" || k.starts_with(b"LC_") {
                cmd.env(key, value);
            }
        }
        if let Some(proxy) = self.proxy.as_ref().filter(|_| self.pass_proxy) {
            cmd.envs(proxy.vars());
        }
        cmd
    }

    fn run(cmd: &mut Command, input: Option<&[u8]>) -> Result<i32, String> {
        let name = cmd.get_program().to_string_lossy().into_owned();
        cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("taidan-helper: missing executable `{name}`: {e}");
                return Ok(127);
            }
            Err(e) => return Err(format!("cannot run {name}: {e}")),
        };
        if let Some(input) = input
            && let Some(mut stdin) = child.stdin.take()
        {
            _ = stdin.write_all(input);
        }
        let status = child.wait().map_err(|e| format!("cannot wait for {name}: {e}"))?;
        Ok(status.code().unwrap_or(1))
    }

    fn exec<S: AsRef<std::ffi::OsStr>>(&self, program: &str, args: &[S]) -> Result<i32, String> {
        Self::run(self.cmd(program).args(args), None)
    }

    fn input(&self, max: usize) -> Result<&[u8], String> {
        if self.input.len() > max {
            return Err(format!("the input is over {max} bytes"));
        }
        Ok(&self.input)
    }

    fn input_line(&self) -> Result<String, String> {
        let input = std::str::from_utf8(&self.input).map_err(|_| "the input isn't UTF-8")?;
        let line = input.strip_suffix('\n').unwrap_or(input);
        if line.is_empty() || line.contains(['\n', '\0']) {
            return Err("expected one line of input".to_owned());
        }
        Ok(line.to_owned())
    }
}

fn ensure_run_dir() -> std::io::Result<()> {
    std::fs::create_dir_all(RUN_DIR)?;
    std::fs::set_permissions(RUN_DIR, std::fs::Permissions::from_mode(0o700))
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

pub(crate) fn remove_any(path: impl AsRef<Path>) -> std::io::Result<()> {
    let path = path.as_ref();
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
    }
}

pub(crate) fn write_atomic(path: &Path, content: &[u8], mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no parent directory"))?;
    let name = path.file_name().ok_or_else(|| std::io::Error::other("no file name"))?;
    std::fs::create_dir_all(dir)?;
    let mut tmp_name = OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(".taidan-tmp");
    let tmp = dir.join(tmp_name);
    remove_any(&tmp)?;
    let mut file =
        std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
    file.set_permissions(std::fs::Permissions::from_mode(mode))?;
    file.write_all(content)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)?;
    std::fs::File::open(dir)?.sync_all()
}

fn program() -> OsString {
    #[cfg(debug_assertions)]
    if let Some(helper) = std::env::var_os("TAIDAN_HELPER") {
        return helper;
    }
    PATH.into()
}

#[must_use]
pub fn stdin(verb: &Verb, input: &[u8]) -> Vec<u8> {
    stdin_with_proxy(verb, input, crate::proxy::get().as_ref())
}

#[must_use]
pub fn stdin_with_proxy(verb: &Verb, input: &[u8], proxy: Option<&crate::proxy::Proxy>) -> Vec<u8> {
    let request = Request { verb: verb.clone(), proxy: proxy.cloned() };
    let mut out = serde_json::to_vec(&request).unwrap_or_default();
    out.push(b'\n');
    out.extend_from_slice(input);
    out
}

#[must_use]
pub fn command(verb: &Verb) -> tokio::process::Command {
    std_command(verb).into()
}

#[must_use]
pub fn std_command(verb: &Verb) -> Command {
    let mut cmd = Command::new("pkexec");
    cmd.arg(program()).arg(verb.name());
    cmd
}

#[cfg(test)]
mod tests;
