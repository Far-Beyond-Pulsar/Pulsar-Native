//! Throwaway (packages-grids): makes a project's Windows entry package as the editor's Build does and prints cargo's arguments.
use pulsar_platforms::entry::{prepare, standalone_main, Entry, EntryKind};
use pulsar_platforms::{TargetContext, TargetPlatform};

fn main() {
    let project = std::env::args().nth(1).expect("a project folder");
    let entry = Entry {
        platform: "windows",
        kind: EntryKind::Program,
        attributes: "#![cfg_attr(not(debug_assertions), windows_subsystem = \"windows\")]",
        main: standalone_main,
    };
    let context = TargetContext {
        platform: TargetPlatform::host().expect("a host"),
        project_root: std::path::Path::new(&project),
    };
    for argument in prepare(&context, &entry).expect("the entry package").cargo_args() {
        println!("{argument}");
    }
}
