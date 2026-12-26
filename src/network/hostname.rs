pub(super) fn device_hostname(name: &str, username: &str) -> String {
    if name.trim().is_empty() {
        return String::new();
    }
    let hostname = derive_hostname(name);
    if !hostname.is_empty() {
        return hostname;
    }
    let user = derive_hostname(username);
    if user.is_empty() { String::new() } else { derive_hostname(&format!("{user}-pc")) }
}

pub(super) fn derive_hostname(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().filter(|c| !matches!(c, '\'' | '’')) {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(63);
    out.trim_end_matches('-').to_owned()
}
