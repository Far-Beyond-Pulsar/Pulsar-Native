//! The user's VR workspace: which panels are where, and the panels as they
//! stand in space this frame. A panel in hand is part of the off hand's dock:
//! a preview above the hand, and the main display when it is the shown one. A
//! panel in view is held at the bottom of it, sliding up as it first shows.

use std::time::Instant;

use glam::{DVec2, DVec3};
use gpui::App;
use pulsar_settings::editor::vr::{Preferences, Watch};
use pulsar_vr::dock::{self, fit, PREVIEW_BOX};
use pulsar_vr::{view, Anchor, Dock, Hand, Panel, PanelId, Panels, Pose};

use crate::panels::{self, PanelKind, PanelSurface, Placement};

/// The most room the dock's main display takes, metres.
const DISPLAY_BOX: DVec2 = DVec2::new(0.30, 0.34);
/// The most room a floating panel takes.
const FLOATING_BOX: DVec2 = DVec2::new(0.46, 0.56);
/// The shape assumed for a panel never yet seen, height over width.
const UNSEEN_ASPECT: f64 = 1.2;

struct Slot {
    kind: PanelKind,
    placement: Placement,
    surface: Option<PanelSurface>,
    /// Where a floating panel stands, once placed.
    stands: Option<Pose>,
    /// When a panel in view first had something to show: it slides up from
    /// then.
    rose: Option<Instant>,
}

/// A panel's height over its width, once it has been seen.
fn aspect(surface: &PanelSurface) -> Option<f64> {
    let image = surface.export().latest()?;
    Some(f64::from(image.height) / f64::from(image.width.max(1)))
}

#[derive(Default)]
pub(crate) struct Workspace {
    /// In the order of [`panels::known`]; a panel's place is its id.
    slots: Vec<Slot>,
    preferences: Option<Watch>,
    pub(crate) panels: Panels,
    pub(crate) dock: Dock,
}

impl Workspace {
    /// List panels drawn since the last step, each where its kind starts.
    pub(crate) fn list_new(&mut self, cx: &App) {
        let have = self.slots.len();
        self.slots
            .extend(panels::known(cx).into_iter().skip(have).map(|kind| Slot {
                kind,
                placement: kind.placement,
                surface: None,
                stands: None,
                rose: None,
            }));
    }

    /// Every panel, with where it is asked to be.
    pub(crate) fn listed(&self) -> Vec<(PanelKind, Placement)> {
        self.slots
            .iter()
            .map(|slot| (slot.kind, slot.placement))
            .collect()
    }

    /// Put `kind` where asked. Asking again for "floating" brings it back in
    /// front of the camera; asking for "in hand" shows it there.
    pub(crate) fn place(&mut self, kind: PanelKind, placement: Placement) {
        let Some(at) = self.slots.iter().position(|slot| slot.kind.id == kind.id) else {
            return;
        };
        let slot = &mut self.slots[at];
        slot.placement = placement;
        slot.stands = None;
        slot.rose = None;
        if placement == Placement::Off {
            slot.surface = None;
        }
        let id = PanelId(at as u32);
        self.panels.remove(id);
        if placement == Placement::View {
            // There is room for one: the last asked for.
            for (other, slot) in self.slots.iter_mut().enumerate() {
                if other != at && slot.placement == Placement::View {
                    slot.placement = Placement::Off;
                    slot.surface = None;
                    slot.rose = None;
                    self.panels.remove(PanelId(other as u32));
                }
            }
        }
        if placement == Placement::Hand {
            // It may not be in the dock until the next step.
            let mut items = self.dock.items().to_vec();
            if !items.contains(&id) {
                items.push(id);
                items.sort_by_key(|id| id.0);
                self.dock.set_items(&items);
            }
            self.dock.select(id);
        }
    }

    /// Let go of every panel's texture, keeping where each is asked to be.
    pub(crate) fn release(&mut self) {
        for slot in &mut self.slots {
            slot.surface = None;
            slot.stands = None;
            slot.rose = None;
        }
        self.panels.clear();
    }

    /// Where `kind` is asked to be.
    pub(crate) fn placement_of(&self, kind: PanelKind) -> Placement {
        self.slots
            .iter()
            .find(|slot| slot.kind.id == kind.id)
            .map_or(Placement::Off, |slot| slot.placement)
    }

    /// Whether `panel` is held in the view.
    pub(crate) fn is_in_view(&self, panel: PanelId) -> bool {
        !panel.is_preview()
            && self
                .slots
                .get(panel.0 as usize)
                .is_some_and(|slot| slot.placement == Placement::View)
    }

    pub(crate) fn surface_of(&self, id: PanelId) -> Option<PanelSurface> {
        self.slots
            .get(id.panel().0 as usize)
            .and_then(|slot| slot.surface.clone())
    }

    /// The panels at working size (floating, or on the main display) that
    /// are not on screen in the editor, so show old pixels or nothing and
    /// take no input.
    pub(crate) fn off_screen(&self) -> Vec<&'static str> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(at, slot)| match slot.placement {
                Placement::Off => false,
                Placement::Floating | Placement::View => true,
                Placement::Hand => self.dock.active() == Some(PanelId(*at as u32)),
            })
            .filter(|(_, slot)| {
                !slot
                    .surface
                    .as_ref()
                    .is_some_and(|surface| surface.export().is_on_screen())
            })
            .map(|(_, slot)| slot.kind.title)
            .collect()
    }

    /// Bring the panels in space up to date: ask for the textures wanted, and
    /// place the dock on `off_hand` and the floating panels about `head`.
    pub(crate) fn sync(&mut self, head: Pose, off_hand: Hand, cx: &mut App) -> Preferences {
        let preferences = self
            .preferences
            .get_or_insert_with(|| Watch::new(engine_state::settings::global_config()))
            .current();
        self.list_new(cx);
        for slot in &mut self.slots {
            if slot.placement != Placement::Off && slot.surface.is_none() {
                slot.surface = Some(panels::request(slot.kind, cx));
            }
        }
        let docked: Vec<PanelId> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.placement == Placement::Hand)
            .map(|(at, _)| PanelId(at as u32))
            .collect();
        self.dock.set_items(&docked);

        let mut wanted = self.floating(head, off_hand, preferences);
        wanted.extend(self.docked(off_hand, preferences.interface_scale));
        wanted.extend(self.in_view(head, Instant::now(), preferences));
        let gone: Vec<PanelId> = self
            .panels
            .iter()
            .map(|panel| panel.id)
            .filter(|id| !wanted.iter().any(|panel| panel.id == *id))
            .collect();
        for id in gone {
            self.panels.remove(id);
        }
        for panel in wanted {
            self.panels.insert(panel);
        }
        preferences
    }

    /// The floating panels, side by side on the dominant hand's side, where
    /// the dock is not.
    fn floating(&mut self, head: Pose, off_hand: Hand, preferences: Preferences) -> Vec<Panel> {
        let side = match off_hand {
            Hand::Left => 1.0,
            Hand::Right => -1.0,
        };
        let mut placed = Vec::new();
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if slot.placement != Placement::Floating {
                continue;
            }
            let Some(aspect) = slot.surface.as_ref().and_then(aspect) else {
                continue;
            };
            let beside = placed.len() as f64;
            let pose = *slot.stands.get_or_insert_with(|| {
                let position = head.transform_point(DVec3::new(
                    side * (0.40 + 0.50 * beside) * preferences.interface_scale,
                    -0.03,
                    -preferences.floating_panel_distance,
                ));
                // Its face, +Z, turned to the eye.
                Pose::looking_at(position, position * 2.0 - head.position, head.up())
            });
            placed.push(Panel {
                id: PanelId(at as u32),
                anchor: Anchor::World(pose),
                size: fit(aspect, FLOATING_BOX) * preferences.interface_scale,
            });
        }
        placed
    }

    /// The panel held at the bottom of the view, once it has been seen: placed
    /// about `head` as it is now, so a ray meets it where it is drawn.
    fn in_view(&mut self, head: Pose, now: Instant, preferences: Preferences) -> Option<Panel> {
        let (at, slot) = self
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| slot.placement == Placement::View)?;
        let aspect = slot.surface.as_ref().and_then(aspect)?;
        let rose = *slot.rose.get_or_insert(now);
        let elapsed = if preferences.animate_panels {
            now.duration_since(rose).as_secs_f64()
        } else {
            view::SLIDE_SECONDS
        };
        let pose = head.then(view::scaled_bottom(elapsed, preferences.interface_scale));
        Some(Panel {
            id: PanelId(at as u32),
            anchor: Anchor::World(pose),
            size: fit(aspect, view::BOX) * preferences.interface_scale,
        })
    }

    /// The dock: the previews, and the main display once its panel has been
    /// seen.
    fn docked(&self, off_hand: Hand, scale: f64) -> Vec<Panel> {
        let shape = |id: PanelId| self.surface_of(id).as_ref().and_then(aspect);
        let display = self
            .dock
            .active()
            .and_then(|id| Some((id, fit(shape(id)?, DISPLAY_BOX))));
        let layout = dock::layout(
            off_hand,
            self.dock.items().len(),
            display.map_or(0.0, |(_, size)| size.y),
        );
        let held = |offset: Pose| Anchor::Hand {
            hand: off_hand,
            offset: Pose::new(offset.position * scale, offset.rotation),
        };
        self.dock
            .items()
            .iter()
            .zip(&layout.previews)
            .map(|(id, offset)| Panel {
                id: id.preview(),
                anchor: held(*offset),
                size: fit(shape(*id).unwrap_or(UNSEEN_ASPECT), PREVIEW_BOX) * scale,
            })
            .chain(display.map(|(id, size)| Panel {
                id,
                anchor: held(layout.display),
                size: size * scale,
            }))
            .collect()
    }
}
