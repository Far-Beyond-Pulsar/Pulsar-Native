use crate::utils::fs_metadata::FsMetadataManager;
use crate::utils::types::FileItem;
use std::path::{Path, PathBuf};
use ui::IconName;

pub fn format_file_size(size: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if size >= GB {
        format!("{:.2} GB", size as f64 / GB as f64)
    } else if size >= MB {
        format!("{:.2} MB", size as f64 / MB as f64)
    } else if size >= KB {
        format!("{:.2} KB", size as f64 / KB as f64)
    } else {
        format!("{} B", size)
    }
}

pub fn format_modified_time(time: Option<std::time::SystemTime>) -> String {
    time.and_then(|t| {
        t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| {
            chrono::DateTime::<chrono::Local>::from(std::time::UNIX_EPOCH + d)
                .format("%b %d, %Y %H:%M")
                .to_string()
        })
    })
    .unwrap_or_else(|| "Unknown".to_string())
}

pub fn get_icon_color_for_file_type(
    item: &FileItem,
    theme: &ui::Theme,
    meta: &mut FsMetadataManager,
) -> gpui::Hsla {
    if let Some(c) = meta.get_color_override(&item.path) {
        return c;
    }
    item.file_type_def
        .as_ref()
        .map(|d| d.color)
        .unwrap_or(theme.muted_foreground)
}

pub fn get_icon_for_file_type(item: &FileItem) -> IconName {
    item.file_type_def
        .as_ref()
        .map(|d| d.icon.clone())
        .unwrap_or(if item.is_folder {
            IconName::Folder
        } else {
            IconName::Page
        })
}

pub fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    let io = |e: anyhow::Error| std::io::Error::other(e.to_string());
    engine_fs::virtual_fs::create_dir_all(dst).map_err(io)?;
    for e in engine_fs::virtual_fs::list_dir_whole(src).map_err(io)? {
        if e.is_dir {
            copy_dir_all(&src.join(&e.name), &dst.join(&e.name))?;
        } else {
            copy_file_new(&src.join(&e.name), &dst.join(&e.name)).map_err(io)?;
        }
    }
    Ok(())
}

/// Copy `src` to `dst`, which must not exist yet: a plain copy would replace
/// a same-named file in the folder being copied into.
fn copy_file_new(src: &Path, dst: &Path) -> anyhow::Result<()> {
    let bytes = engine_fs::virtual_fs::read_file(src)?;
    engine_fs::virtual_fs::create_file(dst, &bytes)
}

pub fn cloud_join(base: &Path, component: &str) -> PathBuf {
    if engine_fs::is_cloud_path(base) {
        let s = base.to_string_lossy().replace('\\', "/");
        PathBuf::from(format!("{}/{}", s.trim_end_matches('/'), component))
    } else {
        base.join(component)
    }
}

/// `2026-11-05 14:32` in local time.
pub fn format_modified(time: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// What the Type column shows: the registered file type, else the extension.
pub fn type_label(item: &FileItem) -> String {
    if let Some(language) = item.class_language {
        return format!("{language} Class");
    }
    if item.file_type_def.is_some() || item.is_folder {
        return pulsar_plugins::translated(item.display_name());
    }
    match item.path.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => format!("{} file", ext.to_uppercase()),
        _ => "File".to_string(),
    }
}
