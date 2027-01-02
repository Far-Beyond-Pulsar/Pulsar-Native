//! The message that suggests plugins. It does not take the keyboard, so it
//! never interrupts typing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{
    div, AnyElement, AnyWindowHandle, App, Context, IntoElement, ParentElement as _, SharedString,
    Styled as _, UpdateGlobal as _, Window,
};
use pulsar_language::LanguageRegistry;
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    notification::Notification,
    v_flex, ActiveTheme as _, ContextModal as _, Sizable as _,
};
use ui_common::in_task::InTask as _;
use window_manager::WindowRegistry;

use super::{Answers, Offer};

/// Marks the messages, so that a newer one about a file replaces the older.
struct FileNotice;

/// Marks the message of a project's recommendations.
struct ProjectNotice;

/// A project was opened. Offer, in one message, what it recommends and does not
/// have on. Closing it changes nothing.
pub fn project_opened<V: 'static>(window: &mut Window, cx: &mut Context<V>) {
    super::forget_asked();
    let Some(project) = engine_state::get_project_path().map(PathBuf::from) else {
        return;
    };
    let handle = window.window_handle();
    let looked_at = project.clone();
    cx.in_task(
        TaskDescription::new(
            t!("Recommend.Task").to_string(),
            "packages",
            TaskDuration::Short,
        ),
        move |_| {
            let file = looked_at.join(pulsar_plugins::PROJECT_FILE);
            let text = engine_fs::virtual_fs::read_to_string(&file).unwrap_or_default();
            let recommended = pulsar_plugins::recommended_plugins(&text);
            if recommended.is_empty() {
                return (Vec::new(), Vec::new());
            }
            let listed = engine_state::project_plugins(&looked_at)
                .unwrap_or_else(pulsar_plugins::ProjectPlugins::of_unreadable);
            let unchecked = Answers::user().of(&looked_at).unchecked;
            let found = super::listed_recommended(
                &recommended,
                super::listed_already(),
                &super::here(&looked_at),
                &unchecked,
            );
            let ids = super::recommended_and_off(recommended, &listed, &unchecked, |list| {
                pulsar_plugins::resolve_for_project(&looked_at, list)
            });
            (ids, found)
        },
        move |_, (ids, found), cx| {
            let offers = asked_once(&project, ids, found);
            if !offers.is_empty() {
                push_project(handle, project, offers, cx);
            }
        },
    )
    .detach();
}

fn push_project(handle: AnyWindowHandle, project: PathBuf, offers: Vec<Offer>, cx: &mut App) {
    // What is here already starts checked; what must be installed does not.
    let checked: Vec<bool> = offers.iter().map(|offer| offer.listing.is_none()).collect();
    let checked = Arc::new(Mutex::new(checked));
    let _ = handle.update(cx, |_, window, cx| {
        let notice = Notification::info(t!("Recommend.Project.Explain").to_string())
            .id::<ProjectNotice>()
            .title(t!("Recommend.Project.Title").to_string())
            .autohide(false)
            .content(move |_, cx| project_content(&project, &offers, &checked, cx));
        window.push_notification(notice, cx);
    });
}

fn project_content(
    project: &Path,
    offers: &[Offer],
    checked: &Arc<Mutex<Vec<bool>>>,
    cx: &mut Context<Notification>,
) -> AnyElement {
    let now = checked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let rows = offers.iter().zip(now).enumerate().map(|(n, (offer, on))| {
        let checked = checked.clone();
        let mut label = offer.name.clone();
        if let Some(about) = about(offer) {
            label = format!("{label} · {about}");
        }
        Checkbox::new(("recommended", n))
            .label(label)
            .checked(on)
            .on_click(cx.listener(move |_, on: &bool, _, cx| {
                let mut checked = checked.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(slot) = checked.get_mut(n) {
                    *slot = *on;
                }
                cx.notify();
            }))
    });
    let (project, offers, checked) = (project.to_owned(), offers.to_vec(), checked.clone());
    v_flex()
        .gap_2()
        .pt_2()
        .children(rows)
        .child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("recommended-not-now")
                        .xsmall()
                        .ghost()
                        .label(t!("Recommend.NotNow").to_string())
                        .on_click(cx.listener(|notice, _, window, cx| notice.dismiss(window, cx))),
                )
                .child(
                    Button::new("recommended-apply")
                        .xsmall()
                        .primary()
                        .label(t!("Recommend.Apply").to_string())
                        .on_click(cx.listener(move |notice, _, window, cx| {
                            notice.dismiss(window, cx);
                            let checked = checked.lock().unwrap_or_else(PoisonError::into_inner);
                            let (on, off): (Vec<_>, Vec<_>) =
                                offers.iter().zip(checked.iter()).partition(|(_, on)| **on);
                            let take = |rows: Vec<(&Offer, &bool)>| -> Vec<Offer> {
                                rows.into_iter().map(|(offer, _)| offer.clone()).collect()
                            };
                            answer(project.clone(), take(on), take(off), window, cx);
                        })),
                ),
        )
        .into_any_element()
}

/// A file of the open project was opened. Suggest a plugin that is off and
/// would bring the editor or the language server it is missing.
pub fn file_opened<V: 'static>(path: &Path, window: &mut Window, cx: &mut Context<V>) {
    let Some(project) = engine_state::get_project_path().map(PathBuf::from) else {
        return;
    };
    let Some(name) = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
    else {
        return;
    };
    let has_editor = plugin_manager::file_type_by_extension(path).is_some();
    let has_server = LanguageRegistry::current().server_for_path(path).is_some();
    if has_editor && has_server {
        return;
    }
    let handlers = super::handled_by_plugins_that_are_off();
    let wanted = super::wanted(&name, &handlers, has_editor, has_server);
    let handle = window.window_handle();
    let looked_at = project.clone();
    let file = name.clone();
    cx.in_task(
        TaskDescription::new(
            t!("Recommend.Task").to_string(),
            "packages",
            TaskDuration::Short,
        ),
        move |_| {
            let listed = engine_state::project_plugins(&looked_at)
                .unwrap_or_else(pulsar_plugins::ProjectPlugins::of_unreadable);
            let never = Answers::user().of(&looked_at).never;
            let ids = super::to_offer(wanted, &listed, &never, |list| {
                pulsar_plugins::resolve_for_project(&looked_at, list)
            });
            let here = super::here(&looked_at);
            let found = super::listed_for_file(&file, super::listed_already(), &here, &never);
            (ids, found)
        },
        move |_, (ids, found), cx| {
            let offers = asked_once(&project, ids, found);
            if !offers.is_empty() {
                push(handle, project, name, offers, cx);
            }
        },
    )
    .detach();
}

/// One row for each plugin with Yes and Never, and No for all of them.
fn push(handle: AnyWindowHandle, project: PathBuf, file: String, offers: Vec<Offer>, cx: &mut App) {
    let _ = handle.update(cx, |_, window, cx| {
        let notice = Notification::info(t!("Recommend.File.Explain").to_string())
            .id::<FileNotice>()
            .title(t!("Recommend.File.Title", file = file).to_string())
            .autohide(false)
            .content(move |_, cx| content(&project, &offers, cx));
        window.push_notification(notice, cx);
    });
}

/// Those of `ids` and `found` not asked about yet while the project is open.
fn asked_once(
    project: &Path,
    ids: Vec<String>,
    found: Vec<package_manager::Listing>,
) -> Vec<Offer> {
    let all = ids
        .iter()
        .cloned()
        .chain(found.iter().map(|listing| listing.id.clone()))
        .collect();
    let new = super::ask_about(project, all);
    let found = found
        .into_iter()
        .filter(|listing| new.contains(&listing.id) && !ids.contains(&listing.id))
        .collect();
    let ids: Vec<String> = ids.into_iter().filter(|id| new.contains(id)).collect();
    super::offers(&ids, found)
}

/// What to say of a plugin under its name.
fn about(offer: &Offer) -> Option<String> {
    if offer.listing.is_some() {
        Some(t!("Recommend.NotInstalled").to_string())
    } else if offer.comes_with_pulsar {
        Some(t!("Recommend.ComesWithPulsar").to_string())
    } else {
        None
    }
}

fn content(project: &Path, offers: &[Offer], cx: &mut Context<Notification>) -> AnyElement {
    let rows = offers.iter().enumerate().map(|(n, offer)| {
        let (yes, never) = (offer.clone(), offer.id.clone());
        let (yes_in, never_in) = (project.to_owned(), project.to_owned());
        h_flex()
            .gap_2()
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().child(offer.name.clone()))
                    .children(about(offer).map(|about| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(about)
                    })),
            )
            .child(
                Button::new(("recommend-yes", n))
                    .xsmall()
                    .primary()
                    .label(t!("Recommend.Yes").to_string())
                    .on_click(cx.listener(move |notice, _, window, cx| {
                        notice.dismiss(window, cx);
                        answer(yes_in.clone(), vec![yes.clone()], Vec::new(), window, cx);
                    })),
            )
            .child(
                Button::new(("recommend-never", n))
                    .xsmall()
                    .ghost()
                    .label(t!("Recommend.Never").to_string())
                    .on_click(cx.listener(move |notice, _, window, cx| {
                        notice.dismiss(window, cx);
                        refuse(never_in.clone(), never.clone());
                    })),
            )
    });
    v_flex()
        .gap_2()
        .pt_2()
        .children(rows)
        .child(
            h_flex().justify_end().child(
                Button::new("recommend-no")
                    .xsmall()
                    .ghost()
                    .label(t!("Recommend.No").to_string())
                    .on_click(cx.listener(|notice, _, window, cx| notice.dismiss(window, cx))),
            ),
        )
        .into_any_element()
}

fn refuse(project: PathBuf, id: String) {
    editor_task_queue::global().submit(
        TaskDescription::new(
            t!("Recommend.Task").to_string(),
            "packages",
            TaskDuration::Short,
        ),
        move |_| {
            let refused = Answers::user().change(&project, |answered| {
                answered.never.insert(id);
            });
            crate::packages::changed();
            refused
        },
    );
}

/// Turn the `on` plugins on in a task, remember the `off` ones, and say how
/// that went.
fn answer(project: PathBuf, on: Vec<Offer>, off: Vec<Offer>, window: &mut Window, cx: &mut App) {
    let (done, heard) = smol::channel::bounded(1);
    // One that is not installed is added in the Extensions window, which keeps
    // its review and permission steps.
    let (add, on): (Vec<_>, Vec<_>) = on.into_iter().partition(|offer| offer.listing.is_some());
    let add: Vec<_> = add.into_iter().filter_map(|offer| offer.listing).collect();
    let ids =
        |offers: &[Offer]| -> Vec<String> { offers.iter().map(|offer| offer.id.clone()).collect() };
    let (turn, leave) = (ids(&on), ids(&off));
    editor_task_queue::global().submit(
        TaskDescription::new(
            t!("Recommend.Task").to_string(),
            "packages",
            TaskDuration::Short,
        ),
        move |_| {
            let turned = super::apply(&project, &Answers::user(), &turn, &leave);
            let _ = done.send_blocking(turned.clone());
            turned
        },
    );
    let name = on
        .iter()
        .map(|offer| offer.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let name = SharedString::from(name);
    window
        .spawn(cx, async move |cx| {
            let Ok(turned) = heard.recv().await else {
                return;
            };
            let _ = cx.update(|window, cx| {
                crate::packages::changed();
                if !add.is_empty() {
                    super::add_later(add);
                    WindowRegistry::update_global(cx, |registry, cx| {
                        registry.open("PluginManagerWindow", cx)
                    });
                    cx.refresh_windows();
                }
                if name.is_empty() && turned.is_ok() {
                    return;
                }
                let notice = match turned {
                    Ok(()) => {
                        Notification::success(t!("Recommend.TurnedOn", name = name).to_string())
                    }
                    Err(why) => Notification::error(
                        t!("Recommend.Failed", name = name, why = why).to_string(),
                    ),
                };
                window.push_notification(notice, cx);
            });
        })
        .detach();
}
