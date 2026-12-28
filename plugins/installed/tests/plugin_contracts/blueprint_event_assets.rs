//! A Blueprint class compiled against the actions of an input mapping follows
//! them: the module is stale once an action it hears is renamed or retyped, the
//! class is found from the action, and no compile path keeps the old name.
//!
//! The class is the default player character's (its graph, prefab, mapping and
//! actions), copied into a project so its actions can be edited.

use std::path::{Path, PathBuf};

use installed_plugins::blueprint_editor_plugin::palette_nodes_from_files;
use installed_plugins::blueprint_editor_plugin::validation::{
    compile_project_classes, validate_project_classes,
};
use installed_plugins::gameplay_plugin::files::FILES;
use installed_plugins::input_plugin::model::{ActionAsset, Asset};
use pulsar_class::{ClassEntry, ClassRegistry, ModuleStore};
use pulsar_reflection::{AssetKind, InputActionAssetKind, InputMapAssetKind};
use serde_json::{json, Value};

const JUMP: &str = "input/actions/IA_Jump.inputaction";
const MAPPING: &str = "input/mappings/IMC_Default.inputmap";

pub(crate) struct Project {
    dir: tempfile::TempDir,
    hero: ClassEntry,
}

impl Project {
    /// The player character as the project's own class `Hero`, with assets of
    /// its own (other ids than the plugin's, which the project also holds).
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Pulsar")).unwrap();
        for file in FILES {
            let path = root.join(file.path.replace("PlayerCharacter.class", "Hero.class"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text = std::str::from_utf8(file.bytes).unwrap();
            assert!(!text.contains("7c0d3e4a-") && !text.contains("4f6b2c1e-"));
            let text = text
                .replace("6c0d3e4a-", "7c0d3e4a-")
                .replace("3f6b2c1e-", "4f6b2c1e-")
                .replace("plugins/Gameplay/", "");
            std::fs::write(path, text).unwrap();
        }
        let registry = ClassRegistry::scan(root);
        let hero = registry
            .by_name("Hero")
            .expect("a class of the project")
            .clone();
        Self { dir, hero }
    }

    pub(crate) fn root(&self) -> &Path {
        self.dir.path()
    }

    fn natives() -> pulsar_script_vm::NativeRegistry {
        pulsar_script_vm::NativeRegistry::with_engine_natives()
    }

    pub(crate) fn compile(&self) {
        let problems = compile_project_classes(self.root(), &Self::natives());
        assert!(problems.is_empty(), "{problems:?}");
    }

    fn module(&self) -> PathBuf {
        ModuleStore::of_project(self.root()).module_path(&self.hero.id)
    }

    fn module_text(&self) -> String {
        std::fs::read_to_string(self.module()).expect("the class has a module")
    }

    fn source_hash(&self) -> String {
        ModuleStore::of_project(self.root())
            .source(&self.hero.id)
            .expect("the module records its source")
            .source_hash
    }

    /// Change one field of the jump action, as its editor saves it.
    fn edit_jump(&self, field: &str, value: Value) {
        let path = self.root().join(JUMP);
        let mut action: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        action[field] = value;
        engine_fs::virtual_fs::write_file(&path, action.to_string().as_bytes()).unwrap();
        engine_fs::events::emit(path, engine_fs::events::FsChangeKind::Modified);
    }

    fn id_of(&self, file: &str) -> String {
        let text = std::fs::read_to_string(self.root().join(file)).unwrap();
        let asset: Value = serde_json::from_str(&text).unwrap();
        asset["id"].as_str().unwrap().to_owned()
    }

    fn classes_using(&self, kind: &str, id: &str) -> Vec<String> {
        engine_fs::open_project_file_index(self.root())
            .unwrap()
            .expect("the project has an index")
            .asset_used_by(kind, id)
            .unwrap()
            .into_iter()
            .map(|user| user.dep.source_id)
            .collect()
    }
}

#[test]
fn a_class_is_recorded_under_the_action_and_the_mapping_it_listens_to() {
    let project = Project::new();
    project.compile();
    let hero = vec![project.hero.id.as_str().to_owned()];
    let action = InputActionAssetKind::KIND;
    assert_eq!(project.classes_using(action, &project.id_of(JUMP)), hero);
    let mapping = project.id_of(MAPPING);
    assert_eq!(
        project.classes_using(InputMapAssetKind::KIND, &mapping),
        hero
    );
}

/// The palette keeps what it read of the project, but not past a change to it.
#[test]
fn a_palette_rebuild_sees_an_action_added_since_the_last_one() {
    let project = Project::new();
    project.compile();
    let class = project.root().join("classes/Hero.class");
    let offers = || {
        palette_nodes_from_files(&class)
            .unwrap()
            .iter()
            .any(|node| node.contains("IA_Added"))
    };
    assert!(!offers());

    let mut action = ActionAsset::new();
    action.identifier = "IA_Added".into();
    let path = project.root().join("input/actions/IA_Added.inputaction");
    engine_fs::virtual_fs::write_file(&path, Asset::to_text(&action).as_bytes()).unwrap();
    assert!(offers());
}

#[test]
fn a_project_compile_follows_a_renamed_action() {
    let project = Project::new();
    project.compile();
    assert!(project.module_text().contains("input::IA_Jump."));

    project.edit_jump("identifier", json!("IA_Leap"));
    project.compile();
    let module = project.module_text();
    assert!(module.contains("input::IA_Leap."), "the new name");
    assert!(!module.contains("input::IA_Jump."), "and not the old one");
}

/// Play of a project with code of its own only validates its classes, and its
/// game then runs the stored modules.
#[test]
fn validation_recompiles_only_what_is_stale() {
    let project = Project::new();
    validate_project_classes(project.root()).unwrap();
    assert!(
        project.module_text().contains("input::IA_Jump."),
        "a missing module is stored"
    );

    // A mark validation would overwrite if it stored the module again.
    let compiled = project.module_text();
    std::fs::write(project.module(), format!("{compiled}\n")).unwrap();
    validate_project_classes(project.root()).unwrap();
    assert_eq!(
        project.module_text(),
        format!("{compiled}\n"),
        "a current module is left alone"
    );

    project.edit_jump("identifier", json!("IA_Leap"));
    validate_project_classes(project.root()).unwrap();
    let renamed = project.module_text();
    assert!(renamed.contains("input::IA_Leap.") && !renamed.contains("input::IA_Jump."));

    // The event keeps its name and its fields: only the action's value type,
    // which types the node's pins, says the module is stale.
    let before = project.source_hash();
    project.edit_jump("value_type", json!("axis1d"));
    validate_project_classes(project.root()).unwrap();
    assert_ne!(
        project.source_hash(),
        before,
        "a retyped action makes the module stale"
    );
}
