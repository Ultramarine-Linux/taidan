use crate::prelude::*;

// RPM Fusion says to swap before installing `@multimedia`, otherwise `--skip-broken` silently
// drops the codecs (https://rpmfusion.org/Howto/Multimedia). `--allowerasing` doesn't help since
// libsolv drops weak `--skip-broken` jobs before it tries erasing anything
async fn swap_ffmpeg(callback: &impl crate::Callback) {
    let installed = tokio::process::Command::new("rpm")
        .args(["-q", "--quiet", "ffmpeg-free"])
        .status()
        .await
        .inspect_err(|e| crate::command::report_spawn_error("rpm", e))
        .is_ok_and(|s| s.success());
    if !installed {
        return;
    }
    if let Err(e) = crate::dnf::handle_dnf(callback, crate::helper::DnfSwapFfmpeg.into()).await {
        tracing::warn!(?e, "cannot swap ffmpeg-free for ffmpeg, codecs may be left out");
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DnfInstallApps {}

impl super::InstallStep for DnfInstallApps {
    fn stage(&self) -> super::Stage {
        super::Stage::DnfInstallApps
    }

    async fn run(
        &self,
        settings: &crate::settings::Settings,
        cfg: &crate::cfg::Config,
        callback: &impl crate::Callback,
    ) -> Res<()> {
        run(settings, cfg, callback).await
    }
}

pub(super) async fn run(
    settings: &crate::settings::Settings,
    cfg: &crate::cfg::Config,
    sender: &impl crate::Callback,
) -> Res<()> {
    if settings.nointernet {
        return Ok(());
    }
    let dnf = super::can_use_dnf(cfg).await;
    let pkgs: &[String] = if dnf { &settings.actions[1] } else { &[] };
    let codecs = super::_07_drivers_codecs::Codecs::codecs();
    if pkgs.iter().any(|pkg| codecs.contains(&pkg.as_str())) {
        swap_ffmpeg(sender).await;
    }
    super::PackageSelection { refs: &settings.actions[2], pkgs, download_only: false }
        .install(sender)
        .await?;
    if dnf {
        for script in &settings.actions[3] {
            super::root(crate::helper::RunScript { script: script.clone() }.into())
                .await
                .wrap_message(|_| format!("script failed: {script}"))?;
        }
    }
    Ok(())
}
