//! Showing a picture in a viewport instead of drawing its level, while a
//! headset draws the level itself. The frame still does what the editor asks
//! of this renderer: pointer events (selecting, moving, undo) and queued
//! commands.

use super::super::super::picture_blit::PictureBlit;
use super::*;
use crate::services::render_runtimes::Picture;

impl HelioRenderer {
    /// Show `picture` from the next frame on (`None`: draw the level again).
    pub fn set_stand_in(&mut self, picture: Option<Picture>) {
        if picture.is_none() && self.stand_in.is_some() {
            // The level moved on unseen: a clean start.
            self.reset_taa_next_frame = true;
            self.gizmo_dirty = true;
            self.blit = None;
        }
        self.stand_in = picture;
    }

    /// A frame of the picture. `None` when there is none to show, or no
    /// renderer yet to take the editor's commands.
    pub(super) fn show_stand_in(
        &mut self,
        req: &FrameRequest<'_>,
    ) -> Option<Option<wgpu::SubmissionIndex>> {
        let picture = self.stand_in.clone()?;
        let mut inner = self.inner.take()?;
        self.apply_pending_editor_commands(&mut inner);
        self.inner = Some(inner);
        let SurfaceSpec {
            width,
            height,
            format,
        } = req.surface;
        if !self
            .blit
            .as_ref()
            .is_some_and(|blit| blit.suits(req.device, format))
        {
            self.blit = Some(PictureBlit::new(req.device, format));
        }
        let blit = self.blit.as_ref()?;
        let mut encoder = req
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Headset mirror"),
            });
        blit.draw(
            req.queue,
            &mut encoder,
            (&picture.view, picture.size),
            (req.view, [width, height]),
        );
        Some(Some(req.queue.submit([encoder.finish()])))
    }
}
