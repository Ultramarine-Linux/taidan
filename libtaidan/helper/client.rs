//! Client-side command construction and stdin framing.

use std::{ffi::OsString, process::Command};

use super::{Verb, protocol};

/// Installed path of the privileged helper.
pub const PATH: &str = "/usr/libexec/taidan-helper";

/// Select the installed helper, allowing an override in debug builds.
fn program() -> OsString {
    #[cfg(debug_assertions)]
    if let Some(helper) = std::env::var_os("TAIDAN_HELPER") {
        return helper;
    }
    PATH.into()
}

/// Frame a request and binary input using the current proxy settings.
pub fn stdin(verb: &Verb, input: &[u8]) -> Result<Vec<u8>, serde_json::Error> {
    stdin_with_proxy(verb, input, crate::proxy::get().as_ref())
}

/// Frame a request and binary input using an explicit proxy.
pub fn stdin_with_proxy(
    verb: &Verb,
    input: &[u8],
    proxy: Option<&crate::proxy::Proxy>,
) -> Result<Vec<u8>, serde_json::Error> {
    protocol::encode(verb, input, proxy)
}

/// Build an asynchronous `pkexec` command; the caller supplies stdin.
#[must_use]
pub fn command(verb: &Verb) -> tokio::process::Command {
    std_command(verb).into()
}

/// Build a synchronous `pkexec` command without putting request data in argv.
#[must_use]
pub fn std_command(verb: &Verb) -> Command {
    let mut cmd = Command::new("pkexec");
    cmd.arg(program()).arg(verb.name());
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_keep_request_fields_out_of_argv() {
        let verb = crate::helper::SetAvatar { user: "cypress".to_owned() }.into();
        let cmd = std_command(&verb);
        assert_eq!(cmd.get_program(), "pkexec");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args.len(), 2);
        assert!(!args[0].is_empty());
        assert_eq!(args[1], "set-avatar");
        let asynchronous = command(&verb);
        assert_eq!(asynchronous.as_std().get_args().collect::<Vec<_>>(), args);
    }
}
