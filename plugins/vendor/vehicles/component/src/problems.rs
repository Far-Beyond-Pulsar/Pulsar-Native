//! What is wrong with the vehicles of a running level, for the Problems panel
//! (`pulsar_findings`) and the log. It stays after play ends, when it is read,
//! and empties when the next level with a vehicle starts.

use std::collections::BTreeMap;

use pulsar_findings::{Category, Finding, Message, Severity};

const SOURCE: &str = "Vehicles";

#[derive(Default)]
pub struct Problems {
    /// By object, then by what it is about.
    found: BTreeMap<(String, String), Finding>,
    changed: bool,
}

impl Problems {
    /// `object` chose no vehicle file.
    pub fn no_file(&mut self, object: &str) {
        self.add(
            object,
            "file",
            Message::new(
                "Vehicles.Problem.NoFileTitle",
                "`%{object}` has no vehicle file",
            ),
            Message::new(
                "Vehicles.Problem.NoFileDetail",
                "It does not drive. Pick a .vehicle file as Vehicle Asset of its VehicleComponent.",
            ),
        );
    }

    /// The file of `object` cannot be used.
    pub fn file(&mut self, object: &str, file: &str, why: &str) {
        self.add(
            object,
            "file",
            Message::new(
                "Vehicles.Problem.FileTitle",
                "The vehicle of `%{object}` cannot be used",
            ),
            Message::new("Vehicles.Problem.FileDetail", "%{file}: %{why}.")
                .with("file", file)
                .with("why", why.trim_end_matches('.')),
        );
    }

    /// Something in the files of `object` is wrong, and it drives anyway.
    pub fn about(&mut self, object: &str, at: &str, what: &str, fix: &str) {
        self.add(
            object,
            &format!("about/{at}/{what}"),
            Message::new(
                "Vehicles.Problem.AboutTitle",
                "The vehicle of `%{object}`: %{what}",
            )
            .with("what", what),
            Message::new("Vehicles.Problem.AboutDetail", "%{at}: %{fix}.")
                .with("at", if at.is_empty() { "The file" } else { at })
                .with("fix", fix.trim_end_matches('.')),
        );
    }

    /// `object` has no component `class`, without which nothing drives.
    pub fn no_component(&mut self, object: &str, class: &str) {
        self.add(
            object,
            class,
            Message::new("Vehicles.Problem.ClassTitle", "`%{object}` has no %{class}")
                .with("class", class),
            Message::new(
                "Vehicles.Problem.ClassDetail",
                "A vehicle is a physics body: add the component to the object.",
            ),
        );
    }

    /// Nothing shows `wheel`: `part` is not there.
    pub fn no_part(&mut self, object: &str, wheel: &str, part: &str, bone: bool) {
        let what = if bone {
            Message::new("Vehicles.Problem.Bone", "bone")
        } else {
            Message::new("Vehicles.Problem.Object", "object")
        };
        self.add(
            object,
            &format!("wheel/{wheel}"),
            Message::new(
                "Vehicles.Problem.PartTitle",
                "Wheel %{wheel} of `%{object}` is not shown: there is no %{what} `%{part}`",
            )
            .with("wheel", wheel)
            .with_part("what", what)
            .with("part", part),
            Message::new(
                "Vehicles.Problem.PartDetail",
                "The wheel drives and is invisible. Name a child object (or a bone of the object's \
                 skinned mesh) so, or give a child a VehicleWheelComponent for this wheel.",
            ),
        );
    }

    /// The object `part` shows `wheel` and has nothing to draw.
    pub fn no_mesh(&mut self, object: &str, wheel: &str, part: &str) {
        self.add(
            object,
            &format!("wheel/{wheel}"),
            Message::new(
                "Vehicles.Problem.MeshTitle",
                "Wheel %{wheel} of `%{object}` has no mesh",
            )
            .with("wheel", wheel),
            Message::new(
                "Vehicles.Problem.MeshDetail",
                "Neither the object `%{part}` nor its wheel file names one. Pick a mesh in either.",
            )
            .with("part", part),
        );
    }

    /// The object `part` shows `wheel` and is solid.
    pub fn solid_wheel(&mut self, object: &str, wheel: &str, part: &str) {
        self.add(
            object,
            &format!("solid/{wheel}"),
            Message::new(
                "Vehicles.Problem.SolidTitle",
                "Wheel %{wheel} of `%{object}` has a collider",
            )
            .with("wheel", wheel),
            Message::new(
                "Vehicles.Problem.SolidDetail",
                "The vehicle stands on it instead of on its springs. Remove the ColliderComponent \
                 of `%{part}`: wheels find the ground by themselves.",
            )
            .with("part", part),
        );
    }

    fn add(&mut self, object: &str, about: &str, title: Message, detail: Message) {
        let key = (object.to_owned(), about.to_owned());
        let title = title.with("object", object);
        let finding = Finding::said(
            format!("{object}/{about}"),
            Category::Project,
            Severity::Warning,
            title,
        )
        .detail_said(detail)
        .subject(object);
        if self.found.get(&key) == Some(&finding) {
            return;
        }
        tracing::warn!("{}. {}", finding.title, finding.detail);
        self.found.insert(key, finding);
        self.changed = true;
    }

    /// `object` is looked at again: what is still wrong is said again.
    pub fn forget(&mut self, object: &str) {
        let before = self.found.len();
        self.found.retain(|(of, _), _| of != object);
        self.changed |= self.found.len() != before;
    }

    /// Start over.
    pub fn clear(&mut self) {
        self.changed = true;
        self.found.clear();
    }

    /// Show what changed since the last call.
    pub fn publish(&mut self) {
        if std::mem::take(&mut self.changed) {
            pulsar_findings::publish(SOURCE, self.found.values().cloned().collect());
        }
    }
}
