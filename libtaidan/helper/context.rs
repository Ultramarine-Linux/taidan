//! Shared command execution and operation input.

use std::{
    io::Write as _,
    process::{Command, Stdio},
};

const SAFE_PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";

/// Caller identity, binary input, and proxy policy for one authorized request.
pub(super) struct Ctx {
    pub(super) caller: u32,
    pub(super) input: Vec<u8>,
    pub(super) proxy: Option<crate::proxy::Proxy>,
    pub(super) pass_proxy: bool,
}

/// Attach an operation description to an I/O error.
pub(super) fn io(what: &str) -> impl FnOnce(std::io::Error) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// Convert successful filesystem work to helper exit code zero.
pub(super) fn exited_0(done: std::io::Result<()>, what: &str) -> Result<i32, String> {
    done.map(|()| 0).map_err(io(what))
}

/// Chain helper actions without hiding an earlier error or nonzero exit code.
pub(super) trait ExitCode {
    /// Run the next action only after exit code zero.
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
    /// Build a root command with only locale variables and permitted proxy settings.
    pub(super) fn cmd(&self, program: &str) -> Command {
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

    /// Run a command with optional stdin; missing programs return exit code 127.
    pub(super) fn run(cmd: &mut Command, input: Option<&[u8]>) -> Result<i32, String> {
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
        let written = input.map_or(Ok(()), |input| {
            let mut stdin = child.stdin.take().ok_or_else(|| format!("no stdin for {name}"))?;
            stdin.write_all(input).map_err(|e| format!("cannot write stdin for {name}: {e}"))
        });
        if let Err(error) = written {
            // A child may keep running after closing stdin. Stop and reap it before returning.
            if let Err(e) = child.kill() {
                eprintln!("taidan-helper: cannot stop {name} after an input error: {e}");
            }
            if let Err(e) = child.wait() {
                eprintln!("taidan-helper: cannot reap {name} after an input error: {e}");
            }
            return Err(error);
        }
        let status = child.wait().map_err(|e| format!("cannot wait for {name}: {e}"))?;
        Ok(status.code().unwrap_or(1))
    }

    /// Run a sanitized command with arguments and no stdin.
    pub(super) fn exec<S: AsRef<std::ffi::OsStr>>(
        &self,
        program: &str,
        args: &[S],
    ) -> Result<i32, String> {
        Self::run(self.cmd(program).args(args), None)
    }

    /// Borrow binary input if it fits the operation's limit.
    pub(super) fn input(&self, max: usize) -> Result<&[u8], String> {
        if self.input.len() > max {
            return Err(format!("the input is over {max} bytes"));
        }
        Ok(&self.input)
    }

    /// Borrow one nonempty UTF-8 line, removing an optional trailing newline.
    pub(super) fn input_line(&self) -> Result<&str, String> {
        let input = std::str::from_utf8(&self.input).map_err(|_| "the input isn't UTF-8")?;
        let line = input.strip_suffix('\n').unwrap_or(input);
        if line.is_empty() || line.contains(['\n', '\0']) {
            return Err("expected one line of input".to_owned());
        }
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(input: &[u8]) -> Ctx {
        Ctx { caller: 1000, input: input.to_vec(), proxy: None, pass_proxy: false }
    }

    #[test]
    fn input_accessors_enforce_their_limits() {
        let ctx = context(b"hello\n");
        assert_eq!(ctx.input(6).unwrap(), b"hello\n");
        assert!(ctx.input(5).is_err());
        assert_eq!(ctx.input_line().unwrap(), "hello");
        assert_eq!(context(b"hello").input_line().unwrap(), "hello");
        for input in [b"".as_slice(), b"\n", b"a\nb", b"a\0b", b"\xff"] {
            assert!(context(input).input_line().is_err(), "{input:?}");
        }
    }

    #[test]
    fn command_environment_is_restricted() {
        let mut ctx = context(b"");
        ctx.proxy = crate::proxy::Proxy::new("http://localhost:8080", "");
        let cmd = ctx.cmd("true");
        assert_eq!(cmd.get_current_dir(), Some(std::path::Path::new("/")));
        let vars: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
        assert_eq!(vars[std::ffi::OsStr::new("PATH")], Some(std::ffi::OsStr::new(SAFE_PATH)));
        assert_eq!(vars[std::ffi::OsStr::new("HOME")], Some(std::ffi::OsStr::new("/root")));
        assert!(vars.keys().all(|key| {
            let key = key.as_encoded_bytes();
            matches!(key, b"PATH" | b"HOME" | b"LANG" | b"LANGUAGE") || key.starts_with(b"LC_")
        }));
        let output = ctx.cmd("/usr/bin/env").output().unwrap();
        assert!(output.status.success());
        assert!(std::str::from_utf8(&output.stdout).unwrap().lines().all(|line| {
            let (key, _) = line.split_once('=').unwrap();
            matches!(key, "PATH" | "HOME" | "LANG" | "LANGUAGE") || key.starts_with("LC_")
        }));
        ctx.pass_proxy = true;
        let cmd = ctx.cmd("true");
        let vars: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
        for (key, value) in ctx.proxy.as_ref().unwrap().vars() {
            assert_eq!(vars[std::ffi::OsStr::new(key)], Some(std::ffi::OsStr::new(value)));
        }
    }

    #[test]
    fn exit_code_chaining_preserves_failures() {
        assert_eq!(Ok(0).then_on_success(|| Ok(7)), Ok(7));
        assert_eq!(Ok(3).then_on_success(|| panic!("must not run")), Ok(3));
        assert_eq!(
            Err("failed".to_owned()).then_on_success(|| panic!("must not run")),
            Err("failed".to_owned())
        );
    }

    #[test]
    fn commands_preserve_exit_codes_and_input() {
        let ctx = context(b"");
        assert_eq!(ctx.exec("/bin/sh", &["-c", "exit 7"]), Ok(7));
        assert_eq!(
            Ctx::run(
                ctx.cmd("/bin/sh").args(["-c", "read -r line; test \"$line\" = hello"]),
                Some(b"hello\n")
            ),
            Ok(0)
        );
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Ctx::run(&mut Command::new(dir.path().join("missing")), None), Ok(127));
    }

    #[test]
    fn closed_stdin_is_an_error_even_when_the_child_exits_successfully() {
        let input = vec![0; 1 << 20];
        let result =
            Ctx::run(context(b"").cmd("/bin/sh").args(["-c", "exec 0<&-; exit 0"]), Some(&input));
        assert!(result.unwrap_err().starts_with("cannot write stdin for /bin/sh:"));
    }

    #[test]
    fn input_failure_stops_and_reaps_a_child_that_keeps_running() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let mut cmd = context(b"").cmd("/bin/sh");
        cmd.args(["-c", "echo $$ > \"$1\"; exec 0<&-; while :; do :; done", "sh"]).arg(&pid_file);
        let input = vec![0; 1 << 20];
        assert!(Ctx::run(&mut cmd, Some(&input)).is_err());
        let pid = std::fs::read_to_string(pid_file).unwrap();
        assert!(!std::path::Path::new("/proc").join(pid.trim()).exists());
    }
}
