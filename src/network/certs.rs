//! Certificate installation and explicit setup-attempt finalization.

use crate::ui::EnterpriseLogin;
use libtaidan::helper::CERT_DIR;

use super::{hostname::derive_hostname, nm::Failure};

/// Recognize PKCS#12 bundles by their extension.
pub(super) fn is_pkcs12(path: &str) -> bool {
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default();
    ext.eq_ignore_ascii_case("p12") || ext.eq_ignore_ascii_case("pfx")
}

/// Combine a readable network name with its bytes to avoid directory-name collisions.
pub(super) fn cert_name(wired: bool, ssid: &str) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    if wired {
        return "wired".to_owned();
    }
    let hex: String = ssid
        .bytes()
        .flat_map(|b| [DIGITS[usize::from(b >> 4)], DIGITS[usize::from(b & 0xf)]])
        .map(char::from)
        .collect();
    match derive_hostname(ssid) {
        readable if readable.is_empty() => format!("wifi-{hex}"),
        readable => format!("{readable}-{hex}"),
    }
}

/// Installed files awaiting either commit or rollback; finalization consumes the attempt.
#[must_use]
pub(super) struct CertificateAttempt {
    network: String,
    attempt: Option<String>,
}

impl CertificateAttempt {
    /// Keep this attempt's files and remove older certificate attempts.
    pub(super) fn commit(self) {
        if std::path::Path::new(CERT_DIR).join(&self.network).is_dir() {
            self.cleanup(self.commit_request());
        }
    }

    /// Remove only files installed during this failed attempt.
    pub(super) fn rollback(self) {
        if let Some(verb) = self.rollback_request() {
            self.cleanup(verb);
        }
    }

    /// Describe successful finalization without invoking the privileged helper.
    fn commit_request(&self) -> libtaidan::Verb {
        libtaidan::helper::PruneCerts { network: self.network.clone(), keep: self.attempt.clone() }
            .into()
    }

    /// Describe rollback; an attempt that copied no files needs no cleanup.
    fn rollback_request(&self) -> Option<libtaidan::Verb> {
        self.attempt.as_ref().map(|attempt| {
            libtaidan::helper::RemoveCertAttempt {
                network: self.network.clone(),
                attempt: attempt.clone(),
            }
            .into()
        })
    }

    /// Best-effort certificate cleanup must not replace the original connection result.
    fn cleanup(&self, verb: libtaidan::Verb) {
        if let Err(e) = crate::RT.block_on(libtaidan::root(verb)) {
            tracing::warn!(?e, network = self.network, "cannot remove old certificates");
        }
    }
}

/// Copy selected certificates through the helper, rolling back partial installation on error.
pub(super) fn install_certs(login: &mut EnterpriseLogin) -> Result<CertificateAttempt, Failure> {
    let network = cert_name(login.wired, &login.ssid);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_string();
    let mut certs = CertificateAttempt { network: network.clone(), attempt: None };
    let files = [
        ("ca", &mut login.ca_cert),
        ("client", &mut login.client_cert),
        ("key", &mut login.private_key),
        ("pac", &mut login.pac_file),
    ];
    for (kind, path) in files {
        if path.is_empty() {
            continue;
        }
        let file = format!("{kind}{}", helper_accepted_extension(path));
        let dest = format!("{CERT_DIR}/{network}/{stamp}/{file}");
        certs.attempt = Some(stamp.clone());
        let res =
            std::fs::read(path.as_str()).map_err(libtaidan::prelude::Err::Io).and_then(|content| {
                let verb = libtaidan::helper::InstallCert {
                    network: network.clone(),
                    attempt: stamp.clone(),
                    file: file.clone(),
                }
                .into();
                crate::RT.block_on(libtaidan::root_with_stdin(verb, &content))
            });
        if let Err(e) = res {
            tracing::error!(?e, %path, dest, "cannot copy certificate");
            certs.rollback();
            return Err("page-internet-8021x-error-file");
        }
        *path = dest.into();
    }
    Ok(certs)
}

/// Retain only extensions accepted by the root certificate installer.
pub(super) fn helper_accepted_extension(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .map_or_default(|e| format!(".{}", e.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_retains_this_attempt_and_rollback_removes_only_this_attempt() {
        let attempt =
            CertificateAttempt { network: "wired".to_owned(), attempt: Some("123".to_owned()) };
        assert_eq!(
            attempt.commit_request(),
            libtaidan::helper::PruneCerts {
                network: "wired".to_owned(),
                keep: Some("123".to_owned()),
            }
            .into()
        );
        assert_eq!(
            attempt.rollback_request(),
            Some(
                libtaidan::helper::RemoveCertAttempt {
                    network: "wired".to_owned(),
                    attempt: "123".to_owned(),
                }
                .into()
            )
        );
    }

    #[test]
    fn no_copied_files_require_no_rollback() {
        let attempt = CertificateAttempt { network: "wired".to_owned(), attempt: None };
        assert_eq!(attempt.rollback_request(), None);
        assert_eq!(
            attempt.commit_request(),
            libtaidan::helper::PruneCerts { network: "wired".to_owned(), keep: None }.into()
        );
    }
}
