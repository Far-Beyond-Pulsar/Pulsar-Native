//! Problems panel findings for numbers in a level that are outside the limits
//! their component declares (`pulsar_world_registry::property_limits`). They are
//! loaded as they are saved, so somebody has to say which one is meant.

use std::collections::BTreeMap;
use std::path::Path;

use engine_backend::scene::PreparedLevelFile;
use pulsar_findings::{Category, Finding, Severity};
use pulsar_world_registry::property_limits::{outside_in_data, OutsideLimits};

use super::streaming_findings::select_objects;

/// Properties listed one by one; the rest are summed up.
const LISTED: usize = 20;
/// Objects named in a finding.
const NAMED: usize = 5;

pub(super) fn source(level: &Path) -> String {
    format!("Property limits#{}", level.display())
}

/// The objects whose property of a class is outside its limits, by id.
type Found = BTreeMap<(String, String), Vec<(String, OutsideLimits)>>;

/// What of the level, as last saved, is outside its limits.
pub(super) fn findings(path: &Path, level: &PreparedLevelFile) -> Vec<Finding> {
    let mut found = Found::new();
    let mut records = level.component_records(&|_| true);
    for object in level.objects() {
        for record in records.remove(&object.id).unwrap_or_default() {
            for outside in outside_in_data(&record.class_name, &record.data) {
                let property = (record.class_name.clone(), outside.display_name.clone());
                let objects = found.entry(property).or_default();
                objects.push((object.id.clone(), outside));
            }
        }
    }
    let subject = format!(
        "Property limits: {}",
        path.file_stem().unwrap_or_default().to_string_lossy()
    );
    let more = found.len().saturating_sub(LISTED);
    let name = |id: &str| level.object_name(id).unwrap_or(id).to_owned();
    let mut findings: Vec<Finding> = found
        .into_iter()
        .take(LISTED)
        .map(|(property, objects)| describe(path, property, &objects, name))
        .collect();
    if more > 0 {
        findings.push(Finding::new(
            "more",
            Category::Project,
            Severity::Warning,
            format!("{more} more properties are outside their limits"),
        ));
    }
    let all = findings.into_iter();
    all.map(|finding| finding.subject(subject.clone()))
        .collect()
}

fn describe(
    path: &Path,
    (class, property): (String, String),
    objects: &[(String, OutsideLimits)],
    name: impl Fn(&str) -> String,
) -> Finding {
    let key = format!("{class}|{property}");
    let count = objects.len();
    let title = match count {
        1 => format!("{property} of 1 object is outside its limits"),
        many => format!("{property} of {many} objects is outside its limits"),
    };
    let named = objects.iter().take(NAMED);
    let mut named: Vec<String> = named
        .map(|(id, outside)| format!("{} ({})", name(id), outside.value))
        .collect();
    if count > NAMED {
        named.push(format!("{} more", count - NAMED));
    }
    let limits = objects[0].1.limits;
    let detail = format!("{class} takes a number {limits}, and the level has {}. It is used as it is, and may not do what you expect. Type a number within the limits, and save the level.", named.join(", "));
    let ids = objects.iter().map(|(id, _)| id.clone()).collect();
    let select = select_objects(path, &key, ids);
    Finding::new(key, Category::Project, Severity::Warning, title)
        .detail(detail)
        .action("Select these objects", select)
}

#[cfg(test)]
mod tests {
    use installed_plugins as _;

    use super::*;

    #[test]
    fn the_objects_outside_a_limit_are_listed_by_property() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("town.level");
        let object = |id: &str| {
            serde_json::json!({ "id": id, "name": format!("Lamp {id}"), "object_type": "Empty",
                "visible": true, "locked": false, "props": {},
                "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0],
                               "scale": [1.0, 1.0, 1.0] } })
        };
        let fog = |density: f32| {
            serde_json::json!([{ "class_name": "RayFogComponent", "enabled": true,
                                 "data": { "density": density } }])
        };
        let level = serde_json::json!({ "version": "2.1",
            "objects": [object("a"), object("b"), object("c")],
            "components": { "a": fog(7.0), "b": fog(0.5), "c": fog(-1.0) } });
        std::fs::write(&path, level.to_string()).unwrap();
        let level =
            engine_backend::scene::RuntimeLevel::prepare(&path, &Default::default()).unwrap();
        let found = findings(&path, &level);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].title, "Density of 2 objects is outside its limits");
        let detail = &found[0].detail;
        assert!(detail.contains("from 0 to 1"), "{detail}");
        assert!(detail.contains("Lamp a (7.0), Lamp c (-1.0)"), "{detail}");
        assert_eq!(found[0].actions.len(), 1);
    }
}
