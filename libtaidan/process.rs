//! Command requests, stdin delivery, and output collection.

use crate::{
    err::{Err, Res},
    helper::{self, Verb},
};
use std::process::Stdio;

/// Output destinations for a spawned command.
pub(crate) struct CommandOutput {
    pub stdout: Stdio,
    pub stderr: Stdio,
}

impl CommandOutput {
    fn captured() -> Self {
        Self { stdout: Stdio::piped(), stderr: Stdio::piped() }
    }
}

/// A command, its diagnostic name, and optional stdin.
pub(crate) struct CommandRequest<'a> {
    pub command: tokio::process::Command,
    pub name: &'static str,
    pub input: Option<&'a [u8]>,
}

impl CommandRequest<'_> {
    /// Spawn a command with explicit output routing and deliver its input.
    pub(crate) async fn spawn(self, output: CommandOutput) -> Res<tokio::process::Child> {
        use tokio::io::AsyncWriteExt;
        let Self { command: mut cmd, name, input } = self;
        cmd.stdout(output.stdout).stderr(output.stderr);
        cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        let program = cmd.as_std().get_program().to_string_lossy().into_owned();
        let mut child = cmd
            .spawn()
            .inspect_err(|e| crate::command::report_spawn_error(&program, e))
            .map_err(Err::_fail_to_run(name))?;
        if let Some(input) = input
            && let Some(mut stdin) = child.stdin.take()
            && let Err(e) = stdin.write_all(input).await
        {
            tracing::error!(?e, name, "cannot write to stdin");
        }
        Ok(child)
    }

    /// Run to completion, collecting output and preserving command-failure diagnostics.
    pub(crate) async fn run(self) -> Res<Vec<u8>> {
        let name = self.name;
        let started = std::time::Instant::now();
        let child = self.spawn(CommandOutput::captured()).await?;
        let p = child.wait_with_output().await.map_err(Err::_fail_to_run(name))?;
        let elapsed = started.elapsed();
        let output =
            format!("{}{}", String::from_utf8_lossy(&p.stdout), String::from_utf8_lossy(&p.stderr));
        crate::command::report_exit(name, p.status, &output);
        log_output(name, "stdout", &p.stdout);
        log_output(name, "stderr", &p.stderr);
        if !p.status.success() {
            let e = Err::program_fail(name, &p);
            tracing::warn!(name, rc = ?p.status.code(), ?elapsed, "command failed");
            return Err(e);
        }
        tracing::debug!(name, ?elapsed, "command succeeded");
        Ok(p.stdout)
    }
}

/// A privileged operation and its binary input, encoded before spawning the helper.
pub(crate) struct HelperRequest<'a> {
    pub verb: &'a Verb,
    pub input: &'a [u8],
}

impl HelperRequest<'_> {
    pub(crate) async fn spawn(self, output: CommandOutput) -> Res<tokio::process::Child> {
        let request = helper::stdin(self.verb, self.input)?;
        CommandRequest {
            command: helper::command(self.verb),
            name: self.verb.name(),
            input: Some(&request),
        }
        .spawn(output)
        .await
    }
}

fn log_output(name: &str, stream: &str, output: &[u8]) {
    for line in String::from_utf8_lossy(output).lines().filter(|l| !l.trim().is_empty()) {
        tracing::debug!("{name} {stream}: {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn requests_preserve_stdin_and_failure_output() {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "read -r line; printf %s \"$line\""]);
        let output =
            CommandRequest { command, name: "test", input: Some(b"hello\n") }.run().await.unwrap();
        assert_eq!(output, b"hello");
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "printf diagnostic >&2; exit 7"]);
        let error = CommandRequest { command, name: "test", input: None }.run().await.unwrap_err();
        assert!(
            matches!(error, Err::ProgramFail { rc: Some(7), output, .. } if output == "diagnostic")
        );
    }
}
