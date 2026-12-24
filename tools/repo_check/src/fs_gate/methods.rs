//! The methods that reach the disk, which the root clippy.toml must ban.

const STD_FS: &[&str] = &[
    "read",
    "read_to_string",
    "write",
    "copy",
    "rename",
    "remove_file",
    "remove_dir",
    "remove_dir_all",
    "create_dir",
    "create_dir_all",
    "read_dir",
    "metadata",
    "symlink_metadata",
    "canonicalize",
    "hard_link",
    "read_link",
    "set_permissions",
    "File::open",
    "File::create",
    "File::create_new",
    "File::options",
    "OpenOptions::open",
    "DirBuilder::create",
];

pub const PATH_METHODS: &[&str] = &[
    "exists",
    "try_exists",
    "is_file",
    "is_dir",
    "metadata",
    "symlink_metadata",
    "read_dir",
    "canonicalize",
    "read_link",
];

const MMAP: &[&str] = &[
    "Mmap::map",
    "MmapMut::map_mut",
    "MmapRaw::map_raw",
    "MmapOptions::map",
    "MmapOptions::map_exec",
    "MmapOptions::map_mut",
    "MmapOptions::map_copy",
    "MmapOptions::map_copy_read_only",
    "MmapOptions::map_raw",
    "MmapOptions::map_raw_read_only",
];

pub fn disk_methods() -> Vec<String> {
    let under = |prefix: &'static str, names: &'static [&str]| {
        names.iter().map(move |n| format!("{prefix}::{n}"))
    };
    under("std::fs", STD_FS)
        .chain(under("std::fs", &["exists"]))
        .chain(under("tokio::fs", STD_FS))
        .chain(under("tokio::fs", &["try_exists"]))
        .chain(under("std::path::Path", PATH_METHODS))
        .chain(under("memmap2", MMAP))
        .collect()
}
