//! Problems panel findings for placed classes that hold values their class no
//! longer takes (`pulsar_class::conflicts`). The level keeps them and nothing
//! uses them, so somebody has to say what becomes of each.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use engine_backend::scene::PreparedLevelFile;
use pulsar_class::{ClassInstance, ClassTemplate, ClassVariables, CLASS_INSTANCE};
use pulsar_findings::{Category, Finding, Severity};

use super::streaming_findings::select_objects;

/// Classes listed one by one; the rest are summed up.
const LISTED: usize = 20;
/// Objects named in a finding.
const NAMED: usize = 5;

pub(super) fn source(level: &Path) -> String {
    format!("Class overrides#{}", level.display())
}

/// The placed objects of the level, as last saved, that hold such values, one
/// finding for each class. Reads the files of the classes.
pub(crate) fn findings(path: &Path, level: &PreparedLevelFile) -> Vec<Finding> {
    let mut classes: HashMap<String, Option<(Arc<ClassTemplate>, ClassVariables)>> = HashMap::new();
    // By class name and id: each object, with how many values.
    let mut found: BTreeMap<(String, String), Vec<(String, usize)>> = BTreeMap::new();
    let mut records = level.component_records(&|_| true);
    for object in level.objects() {
        let of_object = records.remove(&object.id).unwrap_or_default();
        let instance = of_object
            .iter()
            .find(|record| record.class_name == CLASS_INSTANCE)
            .and_then(|record| ClassInstance::from_json(&record.data));
        let Some(mut instance) = instance else {
            continue;
        };
        if instance.variable_overrides.is_empty() && instance.component_overrides.is_empty() {
            continue;
        }
        let key = format!("{}|{}", instance.class, instance.class_name);
        let class = classes.entry(key).or_insert_with(|| {
            let def = level.registry().definition_for(&instance)?;
            let variables = def.class_variables();
            Some((pulsar_class::template(&def), variables))
        });
        let Some((template, variables)) = class else {
            continue;
        };
        // As it is built: what the class renamed is not a problem.
        pulsar_class::migrate_slot_keys(&template.def, &mut instance);
        let count = pulsar_class::conflicts(template, &instance, variables).len();
        if count > 0 {
            let class = (template.def.name.clone(), template.def.id.to_string());
            found
                .entry(class)
                .or_default()
                .push((object.id.clone(), count));
        }
    }
    let subject = format!(
        "Class overrides: {}",
        path.file_stem().unwrap_or_default().to_string_lossy()
    );
    let more = found.len().saturating_sub(LISTED);
    let name = |id: &str| level.object_name(id).unwrap_or(id).to_owned();
    let mut findings: Vec<Finding> = found
        .into_iter()
        .take(LISTED)
        .map(|((class, id), objects)| describe(path, &class, id, &objects, name))
        .collect();
    if more > 0 {
        findings.push(Finding::new(
            "more",
            Category::Project,
            Severity::Warning,
            format!("Objects of {more} more classes have values that no longer fit"),
        ));
    }
    let all = findings.into_iter();
    all.map(|finding| finding.subject(subject.clone()))
        .collect()
}

fn describe(
    path: &Path,
    class: &str,
    class_id: String,
    objects: &[(String, usize)],
    name: impl Fn(&str) -> String,
) -> Finding {
    let count = objects.len();
    let title = match count {
        1 => format!("1 object of class {class} has values that no longer fit it"),
        many => format!("{many} objects of class {class} have values that no longer fit it"),
    };
    let named = objects.iter().take(NAMED);
    let mut named: Vec<String> = named
        .map(|(id, values)| format!("{} ({values})", name(id)))
        .collect();
    if count > NAMED {
        named.push(format!("{} more", count - NAMED));
    }
    let detail = format!("The class changed after they were placed, so these values are not used: {}. The level keeps them. Select an object, and on its class card in the Properties panel move each value to another part of the class or remove it. Counted in the level as last saved.", named.join(", "));
    let ids = objects.iter().map(|(id, _)| id.clone()).collect();
    let select = select_objects(path, &class_id, ids);
    Finding::new(class_id, Category::Project, Severity::Warning, title)
        .detail(detail)
        .action("Select these objects", select)
}
