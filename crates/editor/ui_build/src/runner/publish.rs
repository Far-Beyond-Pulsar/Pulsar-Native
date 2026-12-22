//! Publishing: a build whose packaged output goes to a publisher plugin
//! ([`pulsar_platforms::Publisher`]) instead of to a device.

use std::path::Path;

use engine_state::build_config::{BuildConfiguration, TargetPlatform, build_cancel};
use gpui::AsyncApp;
use pulsar_platforms::{PublishBuild, PublishRequest, Publisher};
use rust_i18n::t;

use super::cargo::StepError;
use super::package::{self, Built};
use super::plan::{self, Plan};
use crate::text::platform_label;

/// The platforms `config` builds that `publisher` takes. No platforms in the
/// configuration means this machine.
fn targets(
    config: &BuildConfiguration,
    publisher: &Publisher,
    host: Option<TargetPlatform>,
) -> Vec<TargetPlatform> {
    let built: Vec<TargetPlatform> = if config.platforms.is_empty() {
        host.into_iter().collect()
    } else {
        config.platforms.clone()
    };
    built
        .into_iter()
        .filter(|platform| (publisher.handles)(*platform))
        .collect()
}

/// The plan that builds `config` for publishing, or why it cannot be
/// published: it must build, pack the game's content and make something the
/// publisher takes.
pub(super) fn plan(
    config: &BuildConfiguration,
    publisher: &Publisher,
    host: Option<TargetPlatform>,
) -> Result<Plan, String> {
    let steps = config.steps.normalized();
    if !steps.build {
        return Err(t!("Build.Publish.NoBuildStep", configuration = config.name).to_string());
    }
    if !steps.pack_content {
        return Err(t!("Build.Publish.NoPackStep", configuration = config.name).to_string());
    }
    if targets(config, publisher, host).is_empty() {
        return Err(t!(
            "Build.Publish.NoPlatform",
            configuration = config.name,
            publisher = publisher.label
        )
        .to_string());
    }
    // A plan with no launch: nothing is run on this machine.
    plan::plan_for_remote(config, host).map_err(|error| error.to_string())
}

/// What to upload from `built`: every platform the publisher takes, each of
/// which its platform plugin must have packaged.
fn builds(publisher: &Publisher, built: &[Built]) -> Result<Vec<PublishBuild>, String> {
    let builds: Vec<PublishBuild> = built
        .iter()
        .filter(|built| (publisher.handles)(built.platform))
        .map(|built| {
            let artifact = built.artifact.clone().ok_or_else(|| {
                t!(
                    "Build.Publish.NotPackaged",
                    platform = platform_label(built.platform)
                )
                .to_string()
            })?;
            Ok(PublishBuild {
                platform: built.platform,
                artifact,
            })
        })
        .collect::<Result<_, String>>()?;
    if builds.is_empty() {
        return Err(t!("Build.Publish.NothingBuilt", publisher = publisher.label).to_string());
    }
    Ok(builds)
}

/// Upload `built` under an editor task, writing what the publisher says into
/// that task's log and the build's. Cancelling the build stops it.
pub(super) async fn after_build(
    publisher: &'static Publisher,
    built: Vec<Built>,
    plan: &Plan,
    project_root: &Path,
    build_log: tracing::Span,
    async_app: &mut AsyncApp,
) -> Result<String, StepError> {
    let (lines_tx, lines_rx) = smol::channel::bounded::<String>(256);
    let request = builds(publisher, &built).map(|builds| PublishRequest {
        project_root: project_root.to_path_buf(),
        profile: plan.profile,
        builds,
        work_dir: project_root
            .join(".pulsar")
            .join("publish")
            .join(publisher.id),
        log: lines_tx,
    });
    let description = editor_task_queue::TaskDescription::new(
        t!("Build.Publish.Task", publisher = publisher.label).to_string(),
        "Publish",
        editor_task_queue::TaskDuration::Long,
    );
    let executor = async_app.background_executor().clone();
    let cancel = build_cancel().read().0.clone();
    let cancelled = cancel.clone();
    let log = build_log.clone();
    let result = editor_task_queue::tracked(description, async move {
        executor
            .spawn(async move {
                let upload = (publisher.publish)(request?);
                let say = |line: String| tracing::info!(target: "publish", parent: &log, "{line}");
                // The publisher's lines are written as they arrive; the
                // channel closing does not end the upload.
                let following = async {
                    while let Ok(line) = lines_rx.recv().await {
                        say(line);
                    }
                    smol::future::pending::<Result<String, String>>().await
                };
                let stopped = async {
                    package::until_cancelled(&cancelled).await;
                    Err(t!("Build.Notification.Cancelled").to_string())
                };
                let result = smol::future::or(upload, smol::future::or(following, stopped)).await;
                while let Ok(line) = lines_rx.try_recv() {
                    say(line);
                }
                result
            })
            .await
    })
    .await;
    result.map_err(|error: String| {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return StepError::Cancelled;
        }
        tracing::error!(target: "publish", parent: &build_log, "{error}");
        StepError::Failed(
            t!(
                "Build.Publish.Failed",
                publisher = publisher.label,
                error = error
            )
            .to_string(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLISHER: Publisher = Publisher {
        origin: "test",
        id: "test",
        label: "Test",
        handles: |platform| platform == TargetPlatform::WindowsX86_64Msvc,
        requirements: |_| Vec::new(),
        destination: |_| String::new(),
        publish: |_| Box::pin(async { Ok(String::new()) }),
    };

    fn built(platform: TargetPlatform, artifact: Option<&str>) -> Built {
        Built {
            triple: Some(platform),
            platform,
            manifest: None,
            artifact: artifact.map(Into::into),
            followed: None,
            layout: None,
        }
    }

    #[test]
    fn only_what_the_publisher_takes_is_uploaded() {
        let made = [
            built(TargetPlatform::WindowsX86_64Msvc, Some("win")),
            built(TargetPlatform::AndroidAarch64, Some("apk")),
        ];
        let uploads = builds(&PUBLISHER, &made).unwrap();
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0].artifact, std::path::PathBuf::from("win"));
    }

    #[test]
    fn an_unpackaged_build_or_none_at_all_is_not_uploaded() {
        assert!(
            builds(
                &PUBLISHER,
                &[built(TargetPlatform::WindowsX86_64Msvc, None)]
            )
            .is_err()
        );
        assert!(
            builds(
                &PUBLISHER,
                &[built(TargetPlatform::AndroidAarch64, Some("apk"))]
            )
            .is_err()
        );
    }
}
