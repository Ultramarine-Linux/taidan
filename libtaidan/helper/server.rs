//! Privileged entry point and request authorization.

use super::{
    Ctx, Operate as _, Verb,
    protocol::{self, Request},
};

/// Run one request, printing helper errors and returning exit code 2 on failure.
#[must_use]
pub fn main() -> i32 {
    serve().unwrap_or_else(|e| {
        eprintln!("taidan-helper: {e}");
        2
    })
}

/// Read, authorize, and execute one request as root.
fn serve() -> Result<i32, String> {
    if uzers::get_effective_uid() != 0 {
        return Err("must be run as root, through pkexec".to_owned());
    }
    let name = std::env::args().nth(1).ok_or("usage: taidan-helper <verb> <request")?;
    let mut stdin = std::io::stdin().lock();
    let Request { verb, proxy } = protocol::read_request(&mut stdin, &name)?;
    let input = protocol::read_input(&mut stdin)?;
    let proxy = validate_proxy(proxy)?;
    let caller = caller_uid();
    authorize(&verb, caller, !crate::marked_unconfigured())?;
    let ctx = Ctx { caller, input, proxy, pass_proxy: verb.uses_network() };
    verb.operate(&ctx)
}

/// Recover the invoking uid from `pkexec`, falling back to the current uid.
fn caller_uid() -> u32 {
    std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|uid| uid.parse().ok())
        .unwrap_or_else(uzers::get_current_uid)
}

/// Enforce setup availability before validating operation-specific arguments.
fn authorize(verb: &Verb, caller: u32, setup_done: bool) -> Result<(), String> {
    if caller != 0 && setup_done && !verb.after_setup() {
        return Err(format!("the setup is done, `{}` isn't taken anymore", verb.name()));
    }
    verb.validate(caller == 0)
}

/// Reject proxy values that cannot safely be passed to privileged commands.
fn validate_proxy(
    proxy: Option<crate::proxy::Proxy>,
) -> Result<Option<crate::proxy::Proxy>, String> {
    match proxy {
        Some(p)
            if crate::proxy::Proxy::new(&p.url, &p.no_proxy).is_none()
                || p.url.contains(char::is_control) =>
        {
            Err("invalid proxy".to_owned())
        }
        p => Ok(p),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_restrictions_apply_only_to_non_root_callers() {
        let verb = crate::helper::Location { on: true }.into();
        assert!(authorize(&verb, 1000, false).is_ok());
        assert!(authorize(&verb, 1000, true).is_err());
        assert!(authorize(&verb, 0, true).is_ok());
        let reboot = crate::helper::Reboot.into();
        assert!(authorize(&reboot, 1000, true).is_ok());
    }

    #[test]
    fn authorization_still_checks_arguments_and_root_only_operations() {
        let custom = crate::helper::RunScript { script: "true".to_owned() }.into();
        assert!(authorize(&custom, 1000, false).is_err());
        assert!(authorize(&custom, 0, true).is_ok());
        let invalid = crate::helper::UnlockUser { user: "root".to_owned() }.into();
        assert!(authorize(&invalid, 0, false).is_err());
    }

    #[test]
    fn proxies_are_validated_before_use() {
        assert!(validate_proxy(None).unwrap().is_none());
        let proxy = crate::proxy::Proxy::new("http://localhost:8080", "").unwrap();
        assert!(validate_proxy(Some(proxy)).unwrap().is_some());
        for url in ["not a URL", "file:///etc/passwd", "http://localhost\n"] {
            let proxy = crate::proxy::Proxy { url: url.to_owned(), no_proxy: String::new() };
            assert!(validate_proxy(Some(proxy)).is_err(), "{url}");
        }
    }
}
