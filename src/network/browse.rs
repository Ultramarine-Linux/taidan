use crate::ui::AppWindow;

use super::Visits;
use super::push;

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
