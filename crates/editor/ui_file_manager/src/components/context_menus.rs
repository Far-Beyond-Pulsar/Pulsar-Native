use gpui::{Context, Styled, Window};
use rust_i18n::t;
use std::collections::HashMap;
use std::path::PathBuf;
use ui::Icon;
use ui_common::tokens;

use crate::utils::actions::*;
use crate::utils::types::FileItem;

/// What a path inside a read-only mount offers: copying it out, and a line
/// saying why nothing else is offered. A class folder additionally offers
/// copying it into the project as a new, editable class.
pub fn read_only_context_menu(
    mount: String,
    path: PathBuf,
    is_class: bool,
) -> impl Fn(
    ui::popup_menu::PopupMenu,
    &mut Window,
    &mut Context<ui::popup_menu::PopupMenu>,
) -> ui::popup_menu::PopupMenu
       + 'static {
    move |menu, _window, _cx| {
        let mut menu = menu
            .label(format!("Read-only: served by '{mount}'"))
            .separator()
            .menu_with_icon(
                t!("FileManager.Copy").to_string(),
                ui::Icon::new(ui::IconName::Copy),
                Box::new(Copy),
            );
        if is_class {
            menu = menu.menu_with_icon(
                t!("FileManager.CopyClassToProject").to_string(),
                ui::Icon::new(ui::IconName::Copy),
                Box::new(CopyClassToProject {
                    item_path: path.to_string_lossy().to_string(),
                }),
            );
        }
        menu
    }
}

/// Build a context menu for folders
pub fn folder_context_menu(
    path: PathBuf,
    has_clipboard: bool,
    file_types: Vec<plugin_editor_api::FileTypeDefinition>,
) -> impl Fn(
    ui::popup_menu::PopupMenu,
    &mut Window,
    &mut Context<ui::popup_menu::PopupMenu>,
) -> ui::popup_menu::PopupMenu
       + 'static {
    move |menu, window, cx| {
        let file_types_clone = file_types.clone();
        let path_str = path.to_string_lossy().to_string();

        let mut menu = menu
            .submenu_with_icon(
                Some(ui::Icon::new(ui::IconName::Plus)),
                t!("FileManager.NewItem").to_string(),
                window,
                cx,
                move |submenu, window, cx| {
                    let mut submenu = submenu
                        .menu_with_icon(
                            t!("FileManager.NewFolder").to_string(),
                            ui::Icon::new(ui::IconName::FolderPlus),
                            Box::new(NewFolder {
                                folder_path: path_str.clone(),
                            }),
                        )
                        .separator();

                    let mut category_tree: HashMap<String, CategoryNode> = HashMap::new();
                    let mut top_level_items: Vec<plugin_editor_api::FileTypeDefinition> =
                        Vec::new();

                    for file_type in file_types_clone.iter().filter(|t| t.is_creatable()) {
                        if file_type.categories.is_empty() {
                            top_level_items.push(file_type.clone());
                        } else if file_type.categories.len() == 1 {
                            category_tree
                                .entry(file_type.categories[0].clone())
                                .or_default()
                                .items
                                .push(file_type.clone());
                        } else if file_type.categories.len() == 2 {
                            let root_cat = file_type.categories[0].clone();
                            let sub_cat = file_type.categories[1].clone();

                            category_tree
                                .entry(root_cat)
                                .or_default()
                                .subcategories
                                .entry(sub_cat)
                                .or_default()
                                .items
                                .push(file_type.clone());
                        }
                    }

                    top_level_items.sort_by_cached_key(|file_type| {
                        pulsar_plugins::translated(&file_type.display_name)
                    });

                    for file_type in top_level_items {
                        let icon = Icon::new(file_type.icon.clone())
                            .size(tokens::ICON_BUTTON)
                            .text_color(file_type.color);
                        submenu = submenu.menu_with_icon(
                            pulsar_plugins::translated(&file_type.display_name),
                            icon,
                            Box::new(CreateAsset {
                                file_type_id: file_type.id.as_str().to_string(),
                                display_name: file_type.display_name.clone(),
                                extension: file_type.extension.clone(),
                                default_content: file_type.default_content.clone(),
                            }),
                        );
                    }

                    let mut sorted_categories: Vec<_> = category_tree.into_iter().collect();
                    sorted_categories.sort_by(|a, b| a.0.cmp(&b.0));

                    for (cat_name, mut cat_node) in sorted_categories {
                        cat_node.items.sort_by_cached_key(|file_type| {
                            pulsar_plugins::translated(&file_type.display_name)
                        });

                        let subcategories = cat_node.subcategories.clone();

                        submenu = submenu.submenu(
                            &cat_name,
                            window,
                            cx,
                            move |mut cat_submenu, window, cx| {
                                for file_type in &cat_node.items {
                                    let icon = Icon::new(file_type.icon.clone())
                                        .text_color(file_type.color);
                                    cat_submenu = cat_submenu.menu_with_icon(
                                        pulsar_plugins::translated(&file_type.display_name),
                                        icon,
                                        Box::new(CreateAsset {
                                            file_type_id: file_type.id.as_str().to_string(),
                                            display_name: file_type.display_name.clone(),
                                            extension: file_type.extension.clone(),
                                            default_content: file_type.default_content.clone(),
                                        }),
                                    );
                                }

                                let mut sorted_subcats: Vec<_> =
                                    subcategories.clone().into_iter().collect();
                                sorted_subcats.sort_by(|a, b| a.0.cmp(&b.0));

                                for (subcat_name, mut subcat_node) in sorted_subcats {
                                    subcat_node.items.sort_by_cached_key(|file_type| {
                                        pulsar_plugins::translated(&file_type.display_name)
                                    });

                                    cat_submenu = cat_submenu.submenu(
                                        &subcat_name,
                                        window,
                                        cx,
                                        move |mut sub_submenu, _window, _cx| {
                                            for file_type in &subcat_node.items {
                                                let icon = Icon::new(file_type.icon.clone())
                                                    .text_color(file_type.color);
                                                sub_submenu = sub_submenu.menu_with_icon(
                                                    pulsar_plugins::translated(
                                                        &file_type.display_name,
                                                    ),
                                                    icon,
                                                    Box::new(CreateAsset {
                                                        file_type_id: file_type
                                                            .id
                                                            .as_str()
                                                            .to_string(),
                                                        display_name: file_type
                                                            .display_name
                                                            .clone(),
                                                        extension: file_type.extension.clone(),
                                                        default_content: file_type
                                                            .default_content
                                                            .clone(),
                                                    }),
                                                );
                                            }
                                            sub_submenu
                                        },
                                    );
                                }

                                cat_submenu
                            },
                        );
                    }

                    submenu
                },
            )
            .separator()
            .menu_with_icon(
                t!("FileManager.Cut").to_string(),
                ui::Icon::new(ui::IconName::Scissor),
                Box::new(Cut),
            )
            .menu_with_icon(
                t!("FileManager.Copy").to_string(),
                ui::Icon::new(ui::IconName::Copy),
                Box::new(Copy),
            );

        if has_clipboard {
            menu = menu.menu_with_icon(
                t!("FileManager.Paste").to_string(),
                ui::Icon::new(ui::IconName::PasteClipboard),
                Box::new(Paste),
            );
        }

        menu = menu.separator().menu_with_icon(
            "Sketchfab Viewer".to_string(),
            ui::Icon::new(ui::IconName::Globe),
            Box::new(ui_common::menu::OpenSketchfabViewer),
        );

        menu = menu
            .separator()
            .menu_with_icon(
                t!("FileManager.References").to_string(),
                ui::Icon::new(ui::IconName::Link),
                Box::new(ShowReferences::default()),
            )
            .menu_with_icon(
                t!("FileManager.Rename").to_string(),
                ui::Icon::new(ui::IconName::EditPencil),
                Box::new(RenameItem::default()),
            )
            .menu_with_icon(
                t!("FileManager.Delete").to_string(),
                ui::Icon::new(ui::IconName::Trash),
                Box::new(DeleteItem::default()),
            )
            .separator()
            .menu_with_icon(
                t!("FileManager.Duplicate").to_string(),
                ui::Icon::new(ui::IconName::Copy),
                Box::new(DuplicateItem::default()),
            )
            .separator()
            .menu_with_icon(
                t!("FileManager.OpenInFileManager").to_string(),
                ui::Icon::new(ui::IconName::ExternalLink),
                Box::new(OpenInFileManager::default()),
            )
            .menu_with_icon(
                t!("FileManager.OpenTerminalHere").to_string(),
                ui::Icon::new(ui::IconName::Terminal),
                Box::new(OpenTerminalHere::default()),
            )
            .separator()
            .menu_with_icon(
                t!("FileManager.Refresh").to_string(),
                ui::Icon::new(ui::IconName::Refresh),
                Box::new(RefreshFileManager),
            );

        menu
    }
}

#[derive(Clone, Default)]
struct CategoryNode {
    items: Vec<plugin_editor_api::FileTypeDefinition>,
    subcategories: HashMap<String, CategoryNode>,
}

/// Import actions for a file with an import state, followed by a
/// separator; nothing for other files.
fn import_items(
    menu: ui::popup_menu::PopupMenu,
    path: &std::path::Path,
    import: Option<&asset_import::FileImportState>,
) -> ui::popup_menu::PopupMenu {
    use asset_import::FileImportState;
    let item_path = path.to_string_lossy().to_string();
    match import {
        None => menu,
        Some(FileImportState::Unlinked | FileImportState::Ignored) => menu
            .menu_with_icon(
                t!("FileManager.ImportSource").to_string(),
                ui::Icon::new(ui::IconName::Import),
                Box::new(ImportSource { item_path }),
            )
            .separator(),
        Some(
            state @ (FileImportState::LinkedSource { .. } | FileImportState::LinkedAsset { .. }),
        ) => {
            let from_asset = matches!(state, FileImportState::LinkedAsset { .. });
            let (reimport, unlink) = if from_asset {
                (
                    t!("FileManager.ReimportFromSource"),
                    t!("FileManager.UnlinkFromSource"),
                )
            } else {
                (t!("FileManager.Reimport"), t!("FileManager.UnlinkSource"))
            };
            menu.menu_with_icon(
                reimport.to_string(),
                ui::Icon::new(ui::IconName::Refresh),
                Box::new(ReimportSource {
                    item_path: item_path.clone(),
                }),
            )
            .menu_with_icon(
                unlink.to_string(),
                ui::Icon::new(ui::IconName::LinkSlash),
                Box::new(UnlinkSource { item_path }),
            )
            .separator()
        }
    }
}

/// Build a context menu for files and other items
pub fn item_context_menu(
    path: PathBuf,
    has_clipboard: bool,
    is_class: bool,
    import: Option<asset_import::FileImportState>,
    selection: Vec<PathBuf>,
) -> impl Fn(
    ui::popup_menu::PopupMenu,
    &mut Window,
    &mut Context<ui::popup_menu::PopupMenu>,
) -> ui::popup_menu::PopupMenu
       + 'static {
    let path_for_submenu = path.clone();

    move |menu, window, cx| {
        let mut menu = menu;

        if is_class {
            menu = menu
                .menu_with_icon(
                    t!("FileManager.Open").to_string(),
                    ui::Icon::new(ui::IconName::BookOpen),
                    Box::new(OpenItem {
                        item_path: path_for_submenu.to_string_lossy().to_string(),
                    }),
                )
                .separator();
        }

        menu = menu
            .menu_with_icon(
                t!("FileManager.Cut").to_string(),
                ui::Icon::new(ui::IconName::Scissor),
                Box::new(Cut),
            )
            .menu_with_icon(
                t!("FileManager.Copy").to_string(),
                ui::Icon::new(ui::IconName::Copy),
                Box::new(Copy),
            );

        menu = menu.separator().menu_with_icon(
            "Sketchfab Viewer".to_string(),
            ui::Icon::new(ui::IconName::Globe),
            Box::new(ui_common::menu::OpenSketchfabViewer),
        );

        if has_clipboard {
            menu = menu.menu_with_icon(
                t!("FileManager.Paste").to_string(),
                ui::Icon::new(ui::IconName::PasteClipboard),
                Box::new(Paste),
            );
        }

        menu = menu
            .separator()
            .menu_with_icon(
                t!("FileManager.References").to_string(),
                ui::Icon::new(ui::IconName::Link),
                Box::new(ShowReferences::default()),
            )
            .menu_with_icon(
                t!("FileManager.Rename").to_string(),
                ui::Icon::new(ui::IconName::EditPencil),
                Box::new(RenameItem::default()),
            )
            .menu_with_icon(
                t!("FileManager.Delete").to_string(),
                ui::Icon::new(ui::IconName::Trash),
                Box::new(DeleteItem::default()),
            )
            .separator()
            .menu_with_icon(
                t!("FileManager.Duplicate").to_string(),
                ui::Icon::new(ui::IconName::Copy),
                Box::new(DuplicateItem::default()),
            )
            .separator();

        menu = import_items(menu, &path_for_submenu, import.as_ref());
        menu = crate::utils::export::export_items(menu, &path_for_submenu);
        menu = crate::utils::asset_switches::switch_items(
            menu,
            &path_for_submenu,
            &selection,
            window,
            cx,
        );

        menu = menu
            .menu_with_icon(
                t!("FileManager.ValidateAsset").to_string(),
                ui::Icon::new(ui::IconName::CircleCheck),
                Box::new(ValidateAsset::default()),
            )
            .menu_with_icon(
                t!("FileManager.ToggleFavorite").to_string(),
                ui::Icon::new(ui::IconName::Star),
                Box::new(ToggleFavorite::default()),
            )
            .separator();

        let submenu_path = path_for_submenu.clone();
        menu = menu.submenu_with_icon(
            Some(ui::Icon::new(ui::IconName::Palette)),
            t!("FileManager.SetColor").to_string(),
            window,
            cx,
            move |submenu, _window, _cx| {
                submenu
                    .menu(
                        t!("FileManager.ClearColor").to_string(),
                        Box::new(SetColorOverride {
                            item_path: submenu_path.to_string_lossy().to_string(),
                            color: None,
                        }),
                    )
                    .separator()
                    .menu(
                        "🔴 Red".to_string(),
                        Box::new(SetColorOverride {
                            item_path: submenu_path.to_string_lossy().to_string(),
                            color: Some(ColorData {
                                r: 255,
                                g: 80,
                                b: 80,
                            }),
                        }),
                    )
                    .menu(
                        "🟠 Orange".to_string(),
                        Box::new(SetColorOverride {
                            item_path: submenu_path.to_string_lossy().to_string(),
                            color: Some(ColorData {
                                r: 255,
                                g: 160,
                                b: 80,
                            }),
                        }),
                    )
                    .menu(
                        "🟡 Yellow".to_string(),
                        Box::new(SetColorOverride {
                            item_path: submenu_path.to_string_lossy().to_string(),
                            color: Some(ColorData {
                                r: 255,
                                g: 220,
                                b: 80,
                            }),
                        }),
                    )
                    .menu(
                        "🟢 Green".to_string(),
                        Box::new(SetColorOverride {
                            item_path: submenu_path.to_string_lossy().to_string(),
                            color: Some(ColorData {
                                r: 80,
                                g: 200,
                                b: 120,
                            }),
                        }),
                    )
                    .menu(
                        "🔵 Blue".to_string(),
                        Box::new(SetColorOverride {
                            item_path: submenu_path.to_string_lossy().to_string(),
                            color: Some(ColorData {
                                r: 80,
                                g: 160,
                                b: 255,
                            }),
                        }),
                    )
                    .menu(
                        "🟣 Purple".to_string(),
                        Box::new(SetColorOverride {
                            item_path: submenu_path.to_string_lossy().to_string(),
                            color: Some(ColorData {
                                r: 180,
                                g: 100,
                                b: 255,
                            }),
                        }),
                    )
                    .menu(
                        "🟤 Pink".to_string(),
                        Box::new(SetColorOverride {
                            item_path: submenu_path.to_string_lossy().to_string(),
                            color: Some(ColorData {
                                r: 255,
                                g: 120,
                                b: 180,
                            }),
                        }),
                    )
            },
        );

        menu = menu
            .menu_with_icon(
                t!("FileManager.ToggleGitignore").to_string(),
                ui::Icon::new(ui::IconName::Gitignore),
                Box::new(ToggleGitignore::default()),
            )
            .menu_with_icon(
                t!("FileManager.ToggleHidden").to_string(),
                ui::Icon::new(ui::IconName::EyeOff),
                Box::new(ToggleHidden::default()),
            )
            .separator()
            .menu_with_icon(
                t!("FileManager.CheckMultiuserSync").to_string(),
                ui::Icon::new(ui::IconName::Globe),
                Box::new(CheckMultiuserSync::default()),
            )
            .menu_with_icon(
                t!("FileManager.ShowHistory").to_string(),
                ui::Icon::new(ui::IconName::Calendar),
                Box::new(ShowHistory::default()),
            );

        menu
    }
}

/// Build a context menu for ghost (deleted) file items from git history
pub fn deleted_item_context_menu(
    item: &FileItem,
) -> impl Fn(
    ui::popup_menu::PopupMenu,
    &mut Window,
    &mut Context<ui::popup_menu::PopupMenu>,
) -> ui::popup_menu::PopupMenu
       + 'static {
    let path = item.path.clone();
    let commit = item.restore_commit.clone().unwrap_or_default();

    move |menu, _window, _cx| {
        menu.menu_with_icon(
            t!("FileManager.RestoreFile").to_string(),
            ui::Icon::new(ui::IconName::Undo),
            Box::new(RestoreFile {
                item_path: path.to_string_lossy().to_string(),
                commit: commit.clone(),
            }),
        )
        .separator()
        .menu_with_icon(
            t!("FileManager.Copy").to_string(),
            ui::Icon::new(ui::IconName::Copy),
            Box::new(Copy),
        )
    }
}
