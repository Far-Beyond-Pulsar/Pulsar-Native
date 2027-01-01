//! The four Blueprint classes of this sample, written with the Rust API. The
//! README says which node is which call. A test plays the level with these in
//! place of the Blueprints
//! (`plugins/installed/tests/sample_rust_reference.rs`).

use pulsar::events::builtin::{BeginOverlap, MatchEnded};
use pulsar::events::gamma::{DynEvent, DynValue};
use pulsar::prelude::*;
use pulsar::scene::Transform;

use installed_plugins::gameplay_plugin::interaction::InteractableComponent;
use installed_plugins::ui_editor_plugin::model::ValueClass;
use installed_plugins::ui_editor_plugin::widget_component::WidgetComponent;

const NEEDED: i64 = 3;

/// The object a field of an `Interacted` event names: `entity` is what was
/// used, `instigator` who used it.
fn used_object(event: &DynEvent) -> u64 {
    match event.fields.first() {
        Some(DynValue::U64(entity)) => *entity,
        _ => 0,
    }
}

fn set_text(cx: &mut Cx, widget_name: &str, text: &str) {
    let Some(holder) = cx.component::<WidgetComponent>() else {
        return;
    };
    let value = serde_json::Value::from(text);
    if let Err(error) =
        WidgetComponent::set_parameter(cx.world, holder, widget_name, ValueClass::Text, value)
    {
        tracing::warn!("{error}");
    }
}

#[pulsar::class(requires(WidgetComponent))]
pub struct Rules {
    thrown: i64,
    used: Heard<DynEvent>,
    ended: Heard<MatchEnded>,
    /// Seconds until the level starts again, once the match is over.
    restarting_in: Option<f32>,
}

impl Class for Rules {
    fn begin_play(&mut self, cx: &mut Cx) {
        cx.edit::<WidgetComponent, _>(|hud| hud.widget_asset = "ui/HUD.widget".into());
        self.used = cx.listen_named("Interacted");
        self.ended = cx.listen::<MatchEnded>();
        set_text(cx, "Counter", &format!("Switches 0 / {NEEDED}"));
        set_text(cx, "Message", "Throw the three switches to open the door.");
    }

    fn tick(&mut self, cx: &mut Cx, delta_seconds: f32) {
        for _ in self.used.take() {
            self.thrown += 1;
            set_text(
                cx,
                "Counter",
                &format!("Switches {} / {NEEDED}", self.thrown),
            );
            if self.thrown >= NEEDED {
                set_text(cx, "Message", "The door is open. Walk out.");
            }
        }
        if !self.ended.take().is_empty() {
            set_text(cx, "Message", "You are out!");
            self.restarting_in = Some(4.0);
        }
        if let Some(left) = self.restarting_in.as_mut() {
            *left -= delta_seconds;
            if *left <= 0.0 {
                self.restarting_in = None;
                cx.restart_level();
            }
        }
    }
}

#[pulsar::class]
pub struct Switch {
    used: Heard<DynEvent>,
}

impl Class for Switch {
    fn begin_play(&mut self, cx: &mut Cx) {
        self.used = cx.listen_named("Interacted");
    }

    fn tick(&mut self, cx: &mut Cx, _delta_seconds: f32) {
        let me = cx.entity.bits();
        if !self
            .used
            .take()
            .iter()
            .any(|event| used_object(event) == me)
        {
            return;
        }
        cx.edit::<InteractableComponent, _>(|usable| usable.enabled = false);
        if let Some(mut at) = cx.world.get_mut::<Transform>(cx.entity) {
            at.get_mut().position[1] -= 0.3;
        }
    }
}

#[pulsar::class]
pub struct Door {
    thrown: i64,
    used: Heard<DynEvent>,
}

impl Class for Door {
    fn begin_play(&mut self, cx: &mut Cx) {
        self.used = cx.listen_named("Interacted");
    }

    fn tick(&mut self, cx: &mut Cx, delta_seconds: f32) {
        self.thrown += self.used.take().len() as i64;
        if self.thrown < NEEDED {
            return;
        }
        if let Some(mut at) = cx.world.get_mut::<Transform>(cx.entity) {
            let step = f64::from(delta_seconds);
            let at = at.get_mut();
            at.position[1] += (4.7 - at.position[1]) * step;
        }
    }
}

#[pulsar::class]
pub struct Exit {
    entered: Heard<BeginOverlap>,
}

impl Class for Exit {
    fn begin_play(&mut self, cx: &mut Cx) {
        self.entered = cx.listen_own::<BeginOverlap>();
    }

    fn tick(&mut self, cx: &mut Cx, _delta_seconds: f32) {
        for overlap in self.entered.take() {
            if cx.is_mine(Entity::from_bits(overlap.other)) {
                cx.end_match(true);
            }
        }
    }
}
