//! Argument checks shared by privileged operations.

/// Report a failed check without allowing control characters into its diagnostic.
pub(super) fn check(ok: bool, what: &str, value: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(format!("invalid {what} `{}`", value.escape_debug())) }
}

/// Accept a nonempty, bounded ASCII word with explicitly allowed punctuation.
pub(super) fn word(s: &str, extra: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

/// Accept an application ID or full application ref, not a file or option.
pub(super) fn flatpak_ref(r: &str) -> bool {
    const MIN_APP_ID_PARTS: usize = 3;
    let id = |id: &str| {
        let lower = id.to_ascii_lowercase();
        id.split('.').count() >= MIN_APP_ID_PARTS
            && id.split('.').all(|part| word(part, "_-") && !part.starts_with('-'))
            && !lower.ends_with(".flatpakref")
            && !lower.ends_with(".flatpak")
    };
    match r.split('/').collect::<Vec<_>>().as_slice() {
        [app] => id(app),
        ["app", app, arch, branch] => {
            id(app) && word(arch, "_") && word(branch, "._-") && !branch.starts_with(['-', '.'])
        }
        _ => false,
    }
}

/// Require a syntactically valid, non-reserved setup account name.
pub(super) fn check_user(user: &str) -> Result<(), String> {
    match crate::passwd::username_syntax_problem(user) {
        None => Ok(()),
        Some(problem) => {
            Err(format!("username `{}` can't be used: {problem:?}", user.escape_debug()))
        }
    }
}

/// Require a full name that needs no account-database sanitization.
pub(super) fn check_fullname(fullname: &str) -> Result<(), String> {
    check(crate::passwd::sanitize_fullname(fullname) == fullname, "full name", fullname)
}

/// Reject an operation unless its invoking caller is root.
pub(super) fn root_only(root_caller: bool, what: &str) -> Result<(), String> {
    if root_caller { Ok(()) } else { Err(format!("{what} is only taken from root")) }
}

/// Require a command name and arguments without embedded NUL bytes.
pub(super) fn check_argv(argv: &[String]) -> Result<(), String> {
    match argv.first() {
        None => Err("nothing to run".to_owned()),
        Some(cmd) if cmd.is_empty() || cmd.starts_with('-') => {
            Err(format!("invalid command `{cmd}`"))
        }
        Some(_) if argv.iter().any(|a| a.contains('\0')) => Err("NUL in an argument".to_owned()),
        Some(_) => Ok(()),
    }
}

/// Require a tweak directory name that cannot traverse paths or become an option.
pub(super) fn check_tweak_id(id: &str) -> Result<(), String> {
    check(word(id, "._-") && !id.starts_with(['.', '-']), "tweak", id)
}

/// Require a single safe network-certificate directory name.
pub(super) fn check_cert_dir(name: &str) -> Result<(), String> {
    check(word(name, "-") && !name.starts_with('-'), "network", name)
}

/// Require a nonempty decimal certificate-attempt identifier.
pub(super) fn check_attempt(attempt: &str) -> Result<(), String> {
    check(word(attempt, "") && attempt.chars().all(|c| c.is_ascii_digit()), "attempt", attempt)
}

/// Check a nonempty package list for safe syntax and operation-specific permission.
pub(super) fn check_pkgs(pkgs: &[String], allowed: impl Fn(&str) -> bool) -> Result<(), String> {
    if pkgs.is_empty() {
        return Err("no packages".to_owned());
    }
    pkgs.iter().try_for_each(|p| {
        check(word(p, "@_+.:-") && !p.starts_with(['-', '.', ':']), "package", p)?;
        if allowed(p) { Ok(()) } else { Err(format!("package `{p}` isn't one Taidan installs")) }
    })
}

/// Recognize the language, codec, and input-method packages Taidan installs.
pub(super) fn allowed_extra(pkg: &str) -> bool {
    use crate::i18n::I18nImf;
    let langpack = crate::steps::LANGPACK_PREFIXES
        .iter()
        .find_map(|prefix| pkg.strip_prefix(prefix))
        .is_some_and(|lang| word(lang, "_@"));
    langpack
        || crate::steps::Codecs::codecs().contains(&pkg)
        || [I18nImf::Fcitx5, I18nImf::IBus]
            .iter()
            .any(|&imf| crate::steps::imf_packages(imf).contains(&pkg))
        || crate::i18n::IMS
            .values()
            .flat_map(|ims| ims.values())
            .any(|im| im.fcitx5_pkg == Some(pkg) || im.ibus_pkg == Some(pkg))
        || pkg == "fcitx5-chinese-addons"
}
