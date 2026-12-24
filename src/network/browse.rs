use crate::ui::{AppWindow, EnterpriseLogin};

use super::Visits;
use super::hostname::derive_hostname;
use super::nm::Failure;
use super::push;

use libtaidan::helper::CERT_DIR;

pub(super) fn is_pkcs12(path: &str) -> bool {
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default();
    ext.eq_ignore_ascii_case("p12") || ext.eq_ignore_ascii_case("pfx")
}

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

pub(super) struct Certs {
    network: String,
    attempt: Option<String>,
}

impl Certs {
    pub(super) fn finish(&self, worked: bool) {
        let network = self.network.clone();
        let verb = if worked {
            if !std::path::Path::new(CERT_DIR).join(&self.network).is_dir() {
                return;
            }
            libtaidan::helper::PruneCerts { network, keep: self.attempt.clone() }.into()
        } else if let Some(attempt) = &self.attempt {
            libtaidan::helper::RemoveCertAttempt { network, attempt: attempt.clone() }.into()
        } else {
            return;
        };
        if let Err(e) = crate::RT.block_on(libtaidan::root(verb)) {
            tracing::warn!(?e, network = self.network, "cannot remove old certificates");
        }
    }
}

pub(super) fn install_certs(login: &mut EnterpriseLogin) -> Result<Certs, Failure> {
    let network = cert_name(login.wired, &login.ssid);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_string();
    let mut certs = Certs { network: network.clone(), attempt: None };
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
            certs.finish(false);
            return Err("page-internet-8021x-error-file");
        }
        *path = dest.into();
    }
    Ok(certs)
}

pub(super) fn helper_accepted_extension(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .map_or_default(|e| format!(".{}", e.to_ascii_lowercase()))
}

pub(super) const CERT_EXTS: [&str; 7] = ["der", "pem", "crt", "cer", "p12", "pfx", "key"];

pub(super) fn list_dir(dir: &std::path::Path, pac: bool, all: bool) -> Vec<crate::ui::FileEntry> {
    let Ok(read) = std::fs::read_dir(dir) else { return vec![] };
    let mut entries = read
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let is_dir = entry.path().is_dir();
            let ext =
                entry.path().extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
            let wanted = all
                || ext.is_some_and(
                    |e| if pac { e == "pac" } else { CERT_EXTS.contains(&e.as_str()) },
                );
            (is_dir || wanted).then(|| crate::ui::FileEntry {
                name: name.into(),
                path: entry.path().to_string_lossy().as_ref().into(),
                dir: is_dir,
            })
        })
        .collect::<Vec<_>>();
    entries.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase()));
    entries
}

pub(super) fn browse_places() -> Vec<crate::ui::FileEntry> {
    let mut places = vec![];
    if let Some(user) = uzers::get_current_username() {
        let media = std::path::Path::new("/run/media").join(user);
        if media.is_dir() {
            places.push(("page-internet-files-drives", media));
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from)
        && home.is_dir()
    {
        places.push(("page-internet-files-home", home));
    }
    places.push(("page-internet-files-root", "/".into()));
    places
        .into_iter()
        .map(|(name, path)| crate::ui::FileEntry {
            name: name.into(),
            path: path.to_string_lossy().as_ref().into(),
            dir: true,
        })
        .collect()
}

pub(super) fn browse(ui: &slint::Weak<AppWindow>, dir: &str, pac: bool, all: bool) {
    static LATEST: Visits = Visits::new();
    let this = LATEST.next();
    let (ui, dir) = (ui.clone(), dir.to_owned());
    std::thread::spawn(move || {
        let places = browse_places();
        let dir = if dir.is_empty() {
            places.first().map_or_else(|| "/".to_owned(), |p| p.path.to_string())
        } else {
            dir
        };
        let path = std::path::Path::new(&dir);
        let parent = path.parent().map_or_default(|p| p.to_string_lossy().into_owned());
        let entries = list_dir(path, pac, all);
        push(&ui, move |net| {
            if !LATEST.is_current(this) {
                return;
            }
            net.set_browse_entries(slint::ModelRc::new(slint::VecModel::from(entries)));
            net.set_browse_places(slint::ModelRc::new(slint::VecModel::from(places)));
            net.set_browse_parent(parent.into());
            net.set_browse_dir(dir.into());
        });
    });
}
