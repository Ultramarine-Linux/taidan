//! Creation, cleanup, and unlocking of accounts managed by Taidan.

use std::{
    ffi::OsString,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

use super::{
    Ctx, ExitCode as _, Operate, ensure_run_dir, exited_0, io, remove_any,
    validate::{check_fullname, check_user},
    write_atomic,
};

const CREATED_USER_THIS_BOOT: &str = "/run/taidan-helper/created-user";

/// Record an account that the current setup attempt intends to create.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordCreated {
    pub user: String,
    pub keep_home: bool,
}

/// Remove the persistent record of the account created during setup.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClearRecord;

/// Remove a recorded account from an earlier attempt, preserving its home when required.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveUser {
    pub user: String,
    pub keep_home: bool,
}

/// Create and lock a regular account using a password hash from stdin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserAdd {
    pub user: String,
    pub fullname: String,
    pub uid: Option<u32>,
}

/// Create a homed account using a restricted identity document from stdin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomedCreate {
    pub user: String,
    pub fullname: String,
    pub skel: Option<PathBuf>,
}

/// Install an AccountsService avatar supplied as binary input.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAvatar {
    pub user: String,
}

/// Unlock a regular account created by Taidan.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnlockUser {
    pub user: String,
}

/// Unlock a homed account using the password supplied on stdin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomedUnlock {
    pub user: String,
}

/// Add an account created by Taidan to the video group.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddToVideo {
    pub user: String,
}

impl Operate for RecordCreated {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)
    }

    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        let Self { user, keep_home } = self;
        if user_exists(user) {
            return Err(format!("`{user}` exists already, only a new user is recorded"));
        }
        let created = std::fs::read_to_string(CREATED_USER_THIS_BOOT).ok();
        let live = [crate::passwd::recorded_user(), created.map(|u| u.trim().to_owned())]
            .into_iter()
            .flatten()
            .find(|u| user_exists(u));
        if let Some(live) = live {
            return Err(format!("`{live}` was made already, remove it first"));
        }
        exited_0(crate::passwd::write_record(user, *keep_home), "cannot write the record")
    }
}

impl Operate for ClearRecord {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        let record = crate::passwd::CREATED_RECORD;
        exited_0(remove_any(record), record)
    }
}

impl Operate for RemoveUser {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { user, keep_home } = self;
        let record = crate::passwd::record()
            .filter(|r| r.user == *user)
            .ok_or_else(|| format!("`{user}` isn't the user an earlier attempt made"))?;
        let Some(found) = uzers::get_user_by_name(user) else { return Ok(0) };
        let uid = found.uid();
        if !crate::passwd::removable(user, uid) {
            return Err(format!("`{user}` isn't a regular user (uid {uid})"));
        }
        let logins = crate::passwd::login_state(user);
        if logins == Some(true) {
            return Err(format!("`{user}` has logged in, it's someone's account now"));
        }
        let login_unknown = logins.is_none();
        let keep_home = *keep_home || record.keep_home || login_unknown;
        let removed = if crate::passwd::HOMED_UIDS.contains(&uid) {
            // homectl can't remove a user and keep its home
            if login_unknown {
                return Err(format!("cannot tell whether `{user}` has been used"));
            }
            ctx.exec("homectl", &["remove", user])
        } else if keep_home {
            ctx.exec("userdel", &["--", user])
        } else {
            ctx.exec("userdel", &["-r", "--", user])
        };
        removed.then_on_success(|| {
            for dir in ["icons", "users"] {
                let path = format!("/var/lib/AccountsService/{dir}/{user}");
                if let Err(e) = remove_any(&path) {
                    eprintln!("taidan-helper: cannot remove {path}: {e}");
                }
            }
            Ok(0)
        })
    }
}

impl Operate for UserAdd {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)?;
        check_fullname(&self.fullname)?;
        match self.uid {
            Some(uid) if !crate::passwd::REGULAR_UIDS.contains(&uid) => {
                Err(format!("uid {uid} isn't a regular one"))
            }
            _ => Ok(()),
        }
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { user, fullname, uid } = self;
        check_new_recorded(user)?;
        let hash = ctx.input_line()?;
        check_crypt_hash(hash)?;
        if let Some(uid) = uid
            && crate::steps::previous_uid(user) != Some(*uid)
        {
            return Err(format!("uid {uid} doesn't own `{user}`'s home"));
        }
        let uid = uid.map(|u| u.to_string());
        let mut args = vec!["-c", fullname, "-m", "-G", "wheel"];
        if let Some(uid) = &uid {
            args.extend(["-u", uid]);
        }
        args.extend(["--", user]);
        ctx.exec("useradd", &args)
            .then_on_success(|| {
                write_created(user)?;
                let input = format!("{user}:{hash}\n");
                Ctx::run(ctx.cmd("chpasswd").arg("-e"), Some(input.as_bytes()))
            })
            .then_on_success(|| ctx.exec("usermod", &["-L", "--", user]))
    }
}

impl Ctx {
    /// Require a canonical directory owned by the invoking user.
    fn check_caller_owned_dir(&self, dir: &Path) -> Result<(), String> {
        let meta = std::fs::symlink_metadata(dir).map_err(io(&dir.to_string_lossy()))?;
        let canonical = std::fs::canonicalize(dir).map_err(io(&dir.to_string_lossy()))?;
        if !meta.is_dir() || meta.uid() != self.caller || canonical != dir {
            return Err(format!("`{}` isn't a directory of the caller's", dir.display()));
        }
        Ok(())
    }
}

impl Operate for HomedCreate {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)?;
        check_fullname(&self.fullname)?;
        match &self.skel {
            Some(skel) if !skel.is_absolute() || skel.to_str().is_none() => {
                Err(format!("invalid skel `{}`", skel.display()))
            }
            _ => Ok(()),
        }
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { user, fullname, skel } = self;
        check_new_recorded(user)?;
        let identity = sanitized_homed_identity(&ctx.input)?;
        let mut args: Vec<OsString> = vec![
            "create".into(),
            "--identity=-".into(),
            "--real-name".into(),
            fullname.as_str().into(),
            // homectl leaves out groups that don't exist
            "--member-of=wheel,video".into(),
            "--enforce-password-policy=no".into(),
        ];
        if let Some(skel) = skel {
            ctx.check_caller_owned_dir(skel)?;
            let mut arg = OsString::from("--skel=");
            arg.push(skel);
            args.push(arg);
        }
        args.push(user.as_str().into());
        Ctx::run(ctx.cmd("homectl").args(&args), Some(&identity)).then_on_success(|| {
            write_created(user)?;
            Ok(0)
        })
    }
}

impl Operate for SetAvatar {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let user = &self.user;
        check_created(user)?;
        let icon = format!("/var/lib/AccountsService/icons/{user}");
        write_atomic(Path::new(&icon), &ctx.input, 0o644).map_err(io(&icon))?;
        let dest = format!("/var/lib/AccountsService/users/{user}");
        let content = format!("[User]\nIcon={icon}\nSystemAccount=false\n");
        exited_0(write_atomic(Path::new(&dest), content.as_bytes(), 0o600), &dest)
    }
}

impl Operate for UnlockUser {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let user = &self.user;
        check_created(user)?;
        ctx.exec("usermod", &["-U", "--", user])
    }
}

impl Operate for HomedUnlock {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let user = &self.user;
        check_created(user)?;
        let password = ctx.input_line()?;
        Ctx::run(
            ctx.cmd("homectl").env("PASSWORD", password).args([
                "update",
                "--locked=no",
                "--",
                user,
            ]),
            None,
        )
    }
}

impl Operate for AddToVideo {
    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let user = &self.user;
        check_created(user)?;
        ctx.exec("usermod", &["-aG", "video", "--", user])
    }
}

/// Check whether the system user database contains an account.
fn user_exists(user: &str) -> bool {
    uzers::get_user_by_name(user).is_some()
}

/// Require a recorded account name that does not yet exist.
fn check_new_recorded(user: &str) -> Result<(), String> {
    if crate::passwd::recorded_user().as_deref() != Some(user) {
        return Err(format!("`{user}` isn't recorded, see record-created"));
    }
    if user_exists(user) {
        return Err(format!("`{user}` exists already"));
    }
    Ok(())
}

/// Restrict account operations to regular users recorded or created by Taidan.
pub(super) fn check_created(user: &str) -> Result<(), String> {
    let recorded = crate::passwd::recorded_user().as_deref() == Some(user);
    let created = std::fs::read_to_string(CREATED_USER_THIS_BOOT).is_ok_and(|u| u.trim() == user);
    if !recorded && !created {
        return Err(format!("`{user}` isn't the user Taidan made"));
    }
    match uzers::get_user_by_name(user) {
        Some(u) if !crate::passwd::regular_uid(u.uid()) => {
            Err(format!("`{user}` isn't a regular user (uid {})", u.uid()))
        }
        _ => Ok(()),
    }
}

/// Record the account created during this boot in the private runtime directory.
fn write_created(user: &str) -> Result<(), String> {
    ensure_run_dir().map_err(io(super::RUN_DIR))?;
    write_atomic(Path::new(CREATED_USER_THIS_BOOT), format!("{user}\n").as_bytes(), 0o600)
        .map_err(io(CREATED_USER_THIS_BOOT))
}

/// Reject password hashes unsafe for a single `chpasswd` entry.
pub(super) fn check_crypt_hash(hash: &str) -> Result<(), String> {
    if hash.starts_with('$')
        && hash.len() <= 512
        && hash.chars().all(|c| c.is_ascii_graphic() && c != ':')
    {
        Ok(())
    } else {
        Err("invalid password hash".to_owned())
    }
}

/// Accept only a lock flag, one password, and one hash in a homed identity.
pub(super) fn sanitized_homed_identity(input: &[u8]) -> Result<Vec<u8>, String> {
    /// Restricted homed identity accepted from the setup client.
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Identity {
        secret: Secret,
        privileged: Privileged,
        locked: bool,
    }
    /// Plaintext password used to unlock the new home.
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Secret {
        password: Vec<String>,
    }
    /// Password hash stored in the privileged identity section.
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct Privileged {
        hashed_password: Vec<String>,
    }
    let id: Identity =
        serde_json::from_slice(input).map_err(|e| format!("invalid identity: {e}"))?;
    if id.secret.password.len() != 1 || id.privileged.hashed_password.len() != 1 {
        return Err("expected one password and one hash".to_owned());
    }
    check_crypt_hash(&id.privileged.hashed_password[0])?;
    let out = serde_json::json!({
        "secret": { "password": id.secret.password },
        "privileged": { "hashedPassword": id.privileged.hashed_password },
        "locked": id.locked,
    });
    serde_json::to_vec(&out).map_err(|e| e.to_string())
}
