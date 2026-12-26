//! Execution and recording of installed tweaks.

use std::path::Path;

use super::{Ctx, Operate, exited_0, is_real_dir, remove_any, validate::check_tweak_id};

const TWEAKS_DIR: &str = "/usr/share/taidan/tweaks";

/// Enable or disable an installed tweak, passing its settings on stdin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunTweak {
    pub id: String,
    pub on: bool,
}

impl Operate for RunTweak {
    fn uses_network(&self) -> bool {
        true
    }

    fn validate(&self, _: bool) -> Result<(), String> {
        check_tweak_id(&self.id)
    }

    fn operate(&self, ctx: &Ctx) -> Result<i32, String> {
        let Self { id, on } = self;
        let dir = Path::new(TWEAKS_DIR).join(id);
        if !is_real_dir(&dir) {
            return Err(format!("no tweak `{id}`"));
        }
        let tweak = crate::tweaks::Tweak::from_dir(dir)
            .map_err(|e| format!("invalid tweak `{id}`: {e}"))?;
        let up = tweak.path.join("up");
        let up = up.to_str().ok_or("invalid tweak path")?;
        Ctx::run(
            ctx.cmd(up).env("PYTHONUNBUFFERED", "1").arg(if *on { "1" } else { "0" }),
            Some(&ctx.input),
        )
    }
}

/// Save enabled tweaks and attempts marked as started.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordTweaks {
    pub ids: Vec<String>,
}

impl Operate for RecordTweaks {
    fn validate(&self, _: bool) -> Result<(), String> {
        self.ids.iter().try_for_each(|id| {
            check_tweak_id(id.strip_prefix(crate::tweaks::STARTED).unwrap_or(id))
        })
    }

    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        exited_0(crate::tweaks::write_on_record(&self.ids), "cannot write the tweaks record")
    }
}

/// Remove the persistent tweak record.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClearTweakRecord;

impl Operate for ClearTweakRecord {
    fn after_setup(&self) -> bool {
        true
    }

    fn operate(&self, _: &Ctx) -> Result<i32, String> {
        exited_0(remove_any(crate::tweaks::ON_RECORD), crate::tweaks::ON_RECORD)
    }
}
