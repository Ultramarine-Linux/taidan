//! Commands run as accounts created by Taidan.

use super::{
    Ctx, Operate,
    account::check_created,
    validate::{check_argv, check_user},
};

/// Run a command as an account created by Taidan, forwarding optional stdin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsUser {
    pub user: String,
    pub argv: Vec<String>,
}

impl Operate for AsUser {
    fn after_setup(&self) -> bool {
        true
    }

    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)?;
        check_argv(&self.argv)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { user, argv } = self;
        check_created(user)?;
        let input = (!ctx.input.is_empty()).then_some(ctx.input.as_slice());
        Ctx::run(ctx.cmd("runuser").args(["-u", user, "--"]).args(argv), input)
    }
}

/// Run a command in a homed account unlocked with the password from stdin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsUserHomed {
    pub user: String,
    pub argv: Vec<String>,
}

impl Operate for AsUserHomed {
    fn after_setup(&self) -> bool {
        true
    }

    fn validate(&self, _: bool) -> Result<(), String> {
        check_user(&self.user)?;
        check_argv(&self.argv)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { user, argv } = self;
        check_created(user)?;
        let password = ctx.input_line()?;
        // homectl reads the password from `$PASSWORD`
        Ctx::run(
            ctx.cmd("homectl")
                .env("PASSWORD", password)
                .args(["with", "--", user, "env", "-u", "PASSWORD", "runuser", "-u", user, "--"])
                .args(argv),
            None,
        )
    }
}
