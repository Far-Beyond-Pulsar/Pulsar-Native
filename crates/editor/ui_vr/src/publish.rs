//! Handing the renderer what to draw, and only when it changed.

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::helio_renderer::HelioEditorMailbox;
use glam::DVec3;
use pulsar_vr::{Anchor, PanelId, PointerTarget};
use pulsar_vr_overlay::{Follows, OverlayFrame, OverlayPanel, VR_OVERLAY};

use crate::draw::{Outline, Pointed, Scene};
use crate::workspace::Workspace;

/// A panel's content changing (typing in it) moves nothing in the scene: the
/// renderer is woken for it at most this often.
const CONTENT_REFRESH: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(crate) struct Publisher {
    published: Option<Arc<OverlayFrame>>,
    versions: Vec<u64>,
    at: Option<Instant>,
}

/// What `panel` keeps its place against: its hand's, held in one; the view,
/// held in it; else the world.
fn follows(workspace: &Workspace, panel: PanelId, scene: &Scene) -> Follows {
    if workspace.is_in_view(panel) {
        return scene.view;
    }
    match workspace.panels.get(panel).map(|panel| panel.anchor) {
        Some(Anchor::Hand { hand, .. }) => scene.follows(hand),
        _ => Follows::World,
    }
}

/// The panels as overlay quads, farthest first so nearer ones draw over
/// them, with the version of each one's pixels.
fn quads(workspace: &Workspace, scene: &Scene) -> (Vec<OverlayPanel>, Vec<u64>) {
    let hands = &scene.hands;
    let mut placed: Vec<(f64, u64, OverlayPanel)> = workspace
        .panels
        .iter()
        .filter_map(|panel| {
            // A preview of a panel never yet on screen is blank.
            let image = workspace
                .surface_of(panel.id)
                .and_then(|surface| surface.export().latest());
            let corners = panel.corners(hands)?;
            let distance = (panel.pose(hands)?.position - scene.head.position).length();
            Some((
                distance,
                image.as_ref().map_or(0, |image| image.version),
                OverlayPanel {
                    corners,
                    texture: image.map(|image| image.view),
                    follows: follows(workspace, panel.id, scene),
                    translucent: false,
                },
            ))
        })
        .collect();
    placed.sort_by(|a, b| b.0.total_cmp(&a.0));
    placed
        .into_iter()
        .map(|(_, version, panel)| (panel, version))
        .unzip()
}

/// The frames around previews: the shown one, and the one pointed at.
fn outlines(workspace: &Workspace, scene: &Scene) -> Vec<Outline> {
    let pointed = match scene.target {
        PointerTarget::Panel { panel, .. } if panel.is_preview() => Some(panel),
        _ => None,
    };
    let shown = workspace.dock.active().map(|id| id.preview());
    [
        (shown, false),
        (pointed.filter(|id| Some(*id) != shown), true),
    ]
    .into_iter()
    .filter_map(|(id, hovered)| {
        let id = id?;
        Some(Outline {
            corners: workspace.panels.get(id)?.corners(&scene.hands)?,
            hovered,
            follows: follows(workspace, id, scene),
        })
    })
    .collect()
}

impl Publisher {
    pub(crate) fn publish_to(
        &mut self,
        mailbox: &HelioEditorMailbox,
        workspace: &Workspace,
        scene: Scene,
    ) {
        if let Some(frame) = self.changed(workspace, scene, None) {
            mailbox.set_view_payload(VR_OVERLAY.key(), Some(frame));
        }
    }

    /// The overlay to publish, when it differs from the last one given.
    pub(crate) fn changed(
        &mut self,
        workspace: &Workspace,
        scene: Scene,
        menu: Option<crate::draw::Menu>,
    ) -> Option<Arc<OverlayFrame>> {
        let (panels, versions) = quads(workspace, &scene);
        let outlines = outlines(workspace, &scene);
        let pointed = match scene.target {
            PointerTarget::Panel { panel, .. } => workspace
                .panels
                .get(panel)
                .and_then(|shown| shown.pose(&scene.hands))
                .map(|pose| Pointed {
                    normal: pose.rotation * DVec3::Z,
                    follows: follows(workspace, panel, &scene),
                }),
            _ => None,
        };
        let mut frame = crate::draw::frame(panels, &outlines, &scene, pointed);
        if let Some(menu) = menu {
            let hand = scene.hands.get(scene.dominant).map(|pose| pose.position);
            crate::draw::add_menu(&mut frame, menu, hand);
        }
        let moved = self.published.as_deref() != Some(&frame);
        let repainted =
            versions != self.versions && self.at.is_none_or(|at| at.elapsed() >= CONTENT_REFRESH);
        if !(moved || repainted) {
            return None;
        }
        let frame = Arc::new(frame);
        self.published = Some(frame.clone());
        self.versions = versions;
        self.at = Some(Instant::now());
        Some(frame)
    }

    pub(crate) fn withdraw(&mut self, mailbox: &HelioEditorMailbox) {
        if self.published.take().is_some() {
            mailbox.set_view_payload(VR_OVERLAY.key(), None);
        }
    }

    /// Forget what was given, so the next frame is given again.
    pub(crate) fn forget(&mut self) {
        self.published = None;
    }
}
