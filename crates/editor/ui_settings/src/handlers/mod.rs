//! What the settings screen does: rebuild its pages, search, navigate the
//! tree, jump to a section, follow the scroll, reset a setting, save.

use engine_state::{GlobalSettings, ProjectSettings, SettingInfo};
use gpui::{px, Context, ListOffset, Task, Window};
use rust_i18n::t;
use ui::{confirm::Confirmation, notification::Notification, ContextModal as _};

use crate::components::SettingsScreen;
use crate::utils::model::{self, SettingId, Target, WindowKind, PLUGINS_FOLDER};
use crate::utils::store;
use crate::utils::{game, multiuser};

/// How many settings the "Reset all" question names before it counts the rest.
const NAMED_IN_QUESTION: usize = 12;

/// Rebuild every page from the settings database (the plugin set changed, or
/// the window opened), keeping the selection when its page still exists.
pub fn rebuild(screen: &mut SettingsScreen) {
    screen.plugin_generation = pulsar_plugins::generation();
    screen.all_pages = screen.build_pages();
    screen.fields.clear();
    screen.forget_typing();
    // The pickers list what the project holds now.
    screen.game_pickers.clear();
    refilter(screen);
}

/// Apply the search and "changed only" to the pages and refresh the tree and
/// the content.
fn refilter(screen: &mut SettingsScreen) {
    screen.pages = if screen.changed_only {
        let changed = model::keep_settings(&screen.all_pages, |info| {
            is_changed(screen, &SettingId::of(info))
        });
        model::filter_pages(&changed, &screen.query)
    } else {
        model::filter_pages(&screen.all_pages, &screen.query)
    };
    let selected_shown = screen
        .selected_page
        .as_deref()
        .is_some_and(|id| screen.pages.iter().any(|page| page.id == id));
    if !selected_shown {
        screen.selected_page = screen.pages.first().map(|page| page.id.clone());
        screen.selected_section = None;
    }
    refresh_tree(screen);
    refresh_content(screen);
}

/// The tree rows for the current pages and open rows.
pub fn refresh_tree(screen: &mut SettingsScreen) {
    screen.tree = model::tree_rows(&screen.pages, &screen.expanded, screen.is_narrowed());
}

/// The content rows of the selected page, scrolled to its top.
fn refresh_content(screen: &mut SettingsScreen) {
    layout_rows(screen);
    screen.content.reset(screen.rows.len());
}

/// The rows of the selected page; its advanced sections while they were opened,
/// or the pages are narrowed.
fn layout_rows(screen: &mut SettingsScreen) {
    let (rows, headings) = match screen.current_page() {
        Some((_, page)) => {
            let advanced = screen.advanced_open.contains(&page.id) || screen.is_narrowed();
            model::content_rows(page, shown_tab(screen).as_deref(), advanced)
        }
        None => (Vec::new(), Vec::new()),
    };
    screen.rows = rows;
    screen.headings = headings;
}

/// The tab the selected page shows; `None` when it has no tabs, or the pages
/// are narrowed and show what is left of every tab.
pub fn shown_tab(screen: &SettingsScreen) -> Option<String> {
    if screen.is_narrowed() {
        return None;
    }
    let (_, page) = screen.current_page()?;
    let tabs = page.tabs();
    let chosen = screen.selected_tab.as_deref();
    let tab = chosen.filter(|tab| tabs.contains(tab));
    tab.or(tabs.first().copied()).map(str::to_string)
}

/// Show the tab labelled `tab` of the selected page, from its top.
pub fn select_tab(screen: &mut SettingsScreen, tab: String) {
    screen.selected_tab = Some(tab);
    screen.selected_section = None;
    screen.pending_jump = None;
    refresh_content(screen);
}

/// Show the selected page's advanced sections, leaving the scroll where it is.
pub fn open_advanced(screen: &mut SettingsScreen) {
    let Some(id) = screen.current_page().map(|(_, page)| page.id.clone()) else {
        return;
    };
    if screen.advanced_open.insert(id) && !screen.is_narrowed() {
        let shown = screen.rows.len();
        layout_rows(screen);
        // The rows before the one that stood for them are the same.
        screen.content.splice(
            shown.saturating_sub(1)..shown,
            screen.rows.len() + 1 - shown.max(1),
        );
    }
}

/// The search text changed (`query` is lowercased and trimmed).
pub fn set_query(screen: &mut SettingsScreen, query: String) {
    if screen.query == query {
        return;
    }
    screen.query = query;
    refilter(screen);
}

/// Show only the settings that differ from their default, or all of them. The
/// list is made now: a setting reset while it is shown stays, so the reset can
/// be seen.
pub fn set_changed_only(screen: &mut SettingsScreen, changed_only: bool) {
    if screen.changed_only == changed_only {
        return;
    }
    screen.changed_only = changed_only;
    refilter(screen);
}

/// Open or close a tree row.
pub fn toggle(screen: &mut SettingsScreen, id: &str) {
    if !screen.expanded.remove(id) {
        screen.expanded.insert(id.to_string());
    }
    refresh_tree(screen);
}

/// A tree row was clicked.
pub fn activate(screen: &mut SettingsScreen, target: Target, id: &str) {
    match target {
        Target::Folder => toggle(screen, id),
        Target::Page(ix) => {
            select_page(screen, ix);
            screen.content.scroll_to(ListOffset::default());
        }
        Target::Section(ix, section) => jump_to_section(screen, ix, section),
        // Opens the group at its first section; the chevron closes it.
        Target::Group(ix, first) => {
            screen.expanded.insert(id.to_string());
            jump_to_section(screen, ix, first);
            refresh_tree(screen);
        }
    }
}

/// Show page `ix` of the shown pages (from its top).
fn select_page(screen: &mut SettingsScreen, ix: usize) {
    let Some(page) = screen.pages.get(ix) else {
        return;
    };
    if screen.selected_page.as_deref() == Some(page.id.as_str()) {
        screen.selected_section = None;
        return;
    }
    screen.selected_page = Some(page.id.clone());
    screen.selected_tab = None;
    screen.selected_section = None;
    screen.pending_jump = None;
    refresh_content(screen);
}

/// Show page `ix` scrolled so section `section`'s heading is at the top. On
/// the tab already shown it scrolls now; on another page or tab it waits for
/// the first layout, so the heading's position is measured, not guessed.
fn jump_to_section(screen: &mut SettingsScreen, ix: usize, section: usize) {
    let mut laid_out = screen
        .pages
        .get(ix)
        .is_some_and(|page| screen.selected_page.as_deref() == Some(page.id.as_str()));
    select_page(screen, ix);
    let tab = screen
        .pages
        .get(ix)
        .and_then(|page| page.sections.get(section))
        .map(|section| section.tab_label().to_string());
    if let Some(tab) = tab.filter(|tab| shown_tab(screen).is_some_and(|shown| shown != *tab)) {
        select_tab(screen, tab);
        laid_out = false;
    }
    screen.selected_section = Some(section);
    let advanced = screen
        .current_page()
        .and_then(|(_, page)| page.sections.get(section))
        .is_some_and(|section| section.advanced);
    if advanced {
        open_advanced(screen);
    }
    let Some(&row) = screen.headings.get(section) else {
        return;
    };
    if laid_out {
        screen.content.scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: px(0.0),
        });
    } else {
        screen.pending_jump = Some(row);
    }
}

/// Select the page titled `title` (the footer's "settings" link names a
/// plugin), opening the Plugins folder when it is a plugin's.
pub fn select_page_titled(screen: &mut SettingsScreen, title: &str) {
    let title = title.strip_prefix("Plugin: ").unwrap_or(title);
    let Some(ix) = screen
        .pages
        .iter()
        .position(|page| page.title.eq_ignore_ascii_case(title))
    else {
        return;
    };
    if screen.pages[ix].plugin {
        screen.expanded.insert(PLUGINS_FOLDER.to_string());
    }
    screen.expanded.insert(screen.pages[ix].id.clone());
    select_page(screen, ix);
    refresh_tree(screen);
}

/// The content scrolled so `first` is its first visible row: highlight the
/// section that row is in. Returns whether the highlight moved.
pub fn follow_scroll(screen: &mut SettingsScreen, first: usize) -> bool {
    let section = screen.headings.iter().rposition(|&row| row <= first);
    if section != screen.selected_section {
        screen.selected_section = section;
        return true;
    }
    false
}

/// A setting took a new value: settings the editor shows itself take effect
/// now (the appearance, applied after the current event, so every window
/// can be refreshed).
pub fn applied(id: &SettingId, cx: &mut gpui::App) {
    use pulsar_settings::editor::{ai, appearance, code_editor, editor_background, NS};
    use ui_common::code_background::{self, Target};
    if id.namespace == NS && id.owner == ai::OWNER && id.key == ai::AUTOMATIC_SUBAGENT_QUEUE {
        cx.defer(gpui::App::refresh_windows);
    }
    if id.namespace == appearance::NS && id.owner == appearance::OWNER {
        cx.defer(ui_common::appearance::apply);
    }
    if id.namespace == NS
        && id.owner == code_editor::OWNER
        && matches!(
            id.key.as_str(),
            code_editor::FONT_FAMILY
                | code_editor::FONT_SIZE
                | code_editor::EXTRA_LINE_SPACING
                | code_editor::RULER
        )
    {
        cx.defer(ui_common::appearance::apply_code_font);
    }
    if id.namespace == NS
        && matches!(
            id.key.as_str(),
            editor_background::BACKGROUND_IMAGE
                | editor_background::BACKGROUND_BLUR
                | editor_background::BACKGROUND_TRANSPARENCY
        )
    {
        if let Some(target) = Target::from_owner(&id.owner) {
            cx.defer(move |cx| code_background::apply(target, cx));
        }
    }
}

/// A setting was written: the window has something to save.
pub fn mark_changed(screen: &mut SettingsScreen, requires_restart: bool) {
    screen.has_pending_changes = true;
    screen.edits += 1;
    screen.restart_required |= requires_restart;
}

/// Put one setting back to its default and drop its field state (the field
/// is rebuilt showing the default).
pub fn reset_setting(
    screen: &mut SettingsScreen,
    id: &SettingId,
    requires_restart: bool,
    cx: &mut gpui::App,
) {
    if id.namespace == multiuser::NAMESPACE {
        if let Some(settings) = screen.multiuser.as_mut() {
            settings.reset();
            mark_changed(screen, requires_restart);
        }
        return;
    }
    if id.namespace == game::NAMESPACE {
        if let Some(settings) = screen.game.as_mut() {
            settings.reset(&id.key);
            screen.game_pickers.remove(&id.key);
            mark_changed(screen, requires_restart);
        }
        return;
    }
    let before = store::Before::of(id);
    match store::reset(id) {
        Ok(()) => {
            screen.remember(before);
            mark_changed(screen, requires_restart);
            applied(id, cx);
            if store::moves_others(id) {
                screen.fields.clear();
            }
        }
        Err(error) => tracing::error!("reset {}: {error}", id.key_string()),
    }
    screen.fields.remove(id);
    screen.typed_numbers.remove(id);
    screen.waiting.remove(id);
}

/// The settings the pages show that differ from their default: what "Reset all"
/// resets. Beside each, its page's title.
fn changed_shown(screen: &SettingsScreen) -> Vec<(&str, &SettingInfo)> {
    screen
        .pages
        .iter()
        .flat_map(|page| {
            page.sections
                .iter()
                .flat_map(|section| &section.settings)
                .map(|info| (page.title.as_str(), info))
        })
        .filter(|(_, info)| is_changed(screen, &SettingId::of(info)))
        .collect()
}

/// Whether "Reset all" is offered: in the list of changed settings, while one
/// of them still differs.
pub fn can_reset_all(screen: &SettingsScreen) -> bool {
    screen.changed_only && !changed_shown(screen).is_empty()
}

/// The question "Reset all" asks, naming the settings it will reset (the first
/// [`NAMED_IN_QUESTION`] of them).
fn reset_all_question(changed: &[(&str, &SettingInfo)]) -> Confirmation {
    let mut lines: Vec<String> = Vec::new();
    let mut last_page = None;
    for (page, info) in changed.iter().take(NAMED_IN_QUESTION) {
        let label = info.label.as_deref().unwrap_or(&info.key);
        match lines.last_mut() {
            Some(line) if last_page == Some(*page) => {
                line.push_str(", ");
                line.push_str(label);
            }
            _ => lines.push(format!("{page}: {label}")),
        }
        last_page = Some(*page);
    }
    if let Some(more) = changed
        .len()
        .checked_sub(NAMED_IN_QUESTION)
        .filter(|n| *n > 0)
    {
        lines.push(t!("Settings.ResetAll.More", count = more).to_string());
    }
    let title = match changed.len() {
        1 => t!("Settings.ResetAll.TitleOne").to_string(),
        count => t!("Settings.ResetAll.Title", count = count).to_string(),
    };
    Confirmation::new(title)
        .message(format!(
            "{}\n\n{}",
            lines.join("\n"),
            t!("Settings.ResetAll.Unsaved")
        ))
        .ok_text(t!("Settings.ResetAll.Reset").to_string())
        .danger()
}

/// Ask, then put every changed setting in the list back to its default.
pub fn reset_all(
    screen: &mut SettingsScreen,
    window: &mut Window,
    cx: &mut Context<SettingsScreen>,
) {
    let changed = changed_shown(screen);
    if changed.is_empty() {
        return;
    }
    let what = reset_all_question(&changed);
    // The settings the question names, not the ones changed when it is answered.
    let ids: Vec<_> = changed
        .iter()
        .map(|(_, info)| (SettingId::of(info), info.requires_restart()))
        .collect();
    let confirm = screen.confirm.clone();
    confirm.ask(what, window, cx, move |screen, _, cx| {
        for (id, requires_restart) in &ids {
            reset_setting(screen, id, *requires_restart, cx);
        }
        cx.notify();
    });
    cx.notify();
}

/// Whether the setting differs from its default.
pub fn is_changed(screen: &SettingsScreen, id: &SettingId) -> bool {
    if id.namespace == multiuser::NAMESPACE {
        return id.key == multiuser::SYNC_MODE
            && screen
                .multiuser
                .as_ref()
                .is_some_and(|settings| settings.is_changed());
    }
    if id.namespace == game::NAMESPACE {
        return screen
            .game
            .as_ref()
            .is_some_and(|settings| settings.is_changed(&id.key));
    }
    store::is_changed(id)
}

/// Write the window's settings to disk, off the UI thread: the editor's, or
/// the project's and its plugins'. Quitting and building wait for it.
pub fn save_pending_changes(
    screen: &mut SettingsScreen,
    window: &mut Window,
    cx: &mut Context<SettingsScreen>,
) {
    // How it went is in the notifications.
    drop(save_then(screen, window, cx));
}

/// [`save_pending_changes`], for a caller that waits to hear whether all of it
/// was written.
pub fn save_then(
    screen: &mut SettingsScreen,
    window: &mut Window,
    cx: &mut Context<SettingsScreen>,
) -> Task<Result<(), String>> {
    screen.finish_typing(window, cx);
    let kind = screen.kind;
    let project_path = screen.project_path.clone();
    let mut multiuser = screen.multiuser.clone();
    let mut game = screen.game.clone();
    let edits = screen.edits;
    let saved = editor_task_queue::writes::write("Save settings", move || {
        let errors = write_settings(kind, project_path, &mut multiuser, &mut game);
        (errors, multiuser, game)
    });
    cx.spawn_in(window, async move |screen, cx| {
        // Cancelled: the save panicked, and the changes stay unsaved.
        let Ok((errors, multiuser, game)) = saved.await else {
            return Err("the save did not finish".to_owned());
        };
        let outcome = if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        };
        let shown = screen.update_in(cx, |screen, window, cx| {
            if let (Some(held), Some(written)) = (screen.multiuser.as_mut(), &multiuser) {
                held.accept_saved(written);
            }
            if let (Some(held), Some(written)) = (screen.game.as_mut(), &game) {
                held.accept_saved(written);
            }
            settings_saved(screen, edits, errors, window, cx);
        });
        outcome.and(shown.map_err(|error| error.to_string()))
    })
}

/// The writing half of [`save_pending_changes`]: what could not be written.
fn write_settings(
    kind: WindowKind,
    project_path: Option<std::path::PathBuf>,
    multiuser: &mut Option<multiuser::MultiUserSettings>,
    game: &mut Option<game::GameSettings>,
) -> Vec<String> {
    let mut errors = Vec::new();
    match kind {
        WindowKind::Editor => {
            if let Err(error) = GlobalSettings::new().save_all() {
                tracing::error!("Error saving editor settings: {error:?}");
                errors.push(format!("Editor settings: {error}"));
            }
        }
        WindowKind::Project => match project_path.as_deref().and_then(ProjectSettings::new) {
            Some(project) => {
                if let Err(error) = project.save_all() {
                    tracing::error!("Error saving project settings: {error:?}");
                    errors.push(format!("Project settings: {error}"));
                }
                if let Err(error) = engine_state::plugin_settings::save() {
                    tracing::error!("Error saving plugin settings: {error:?}");
                    errors.push(format!("Plugin settings: {error:#}"));
                }
                if let Some(copy) = multiuser.as_mut() {
                    if let Err(error) = copy.save() {
                        tracing::error!("Error saving the sync mode: {error}");
                        errors.push(format!("Multi user settings: {error}"));
                    }
                }
                if let Some(game) = game.as_mut() {
                    if let Err(error) = game.save() {
                        tracing::error!("Error saving the project file: {error}");
                        errors.push(format!("Game settings: {error}"));
                    }
                }
            }
            None => errors.push("No project is open: project settings cannot be saved.".into()),
        },
    }
    errors
}

/// A save that started after `edits` writes ended with `errors`.
pub(crate) fn settings_saved(
    screen: &mut SettingsScreen,
    edits: u64,
    errors: Vec<String>,
    window: &mut Window,
    cx: &mut Context<SettingsScreen>,
) {
    let edited_since = screen.edits != edits;
    screen.has_pending_changes = edited_since || !errors.is_empty();
    if errors.is_empty() && !edited_since {
        screen.unsaved.clear();
    }
    if errors.is_empty() && screen.restart_required {
        screen.restart_required = false;
        window.push_notification(
            Notification::info("Restart the editor to apply the settings you changed.")
                .title("Restart required"),
            cx,
        );
    }
    if !errors.is_empty() {
        window.push_notification(
            Notification::error(errors.join("\n")).title("Settings were not saved"),
            cx,
        );
    }
    cx.notify();
}
