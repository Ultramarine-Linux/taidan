//! Root-owned certificate storage and attempt cleanup.

use std::path::Path;

use super::{
    Ctx, Operate, exited_0, io, remove_any,
    validate::{check, check_attempt, check_cert_dir},
    write_atomic,
};

/// Root-owned storage for network certificate attempts.
pub const CERT_DIR: &str = "/etc/pki/taidan/8021x";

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
