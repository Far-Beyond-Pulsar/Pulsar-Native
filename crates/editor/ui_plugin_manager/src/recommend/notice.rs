//! The message that suggests plugins. It does not take the keyboard, so it
//! never interrupts typing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{
    div, AnyElement, AnyWindowHandle, App, AppContext as _, Context, IntoElement,
    ParentElement as _, SharedString, Styled as _, Window,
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
                return Vec::new();
            }
            let listed = engine_state::project_plugins(&looked_at)
                .unwrap_or_else(pulsar_plugins::ProjectPlugins::of_unreadable);
            let unchecked = Answers::user().of(&looked_at).unchecked;
            super::recommended_and_off(recommended, &listed, &unchecked, |list| {
                pulsar_plugins::resolve_for_project(&looked_at, list)
            })
        },
        move |_, ids, cx| {
            let offers = super::offers(&super::ask_about(&project, ids));
            if !offers.is_empty() {
                push_project(handle, project, offers, cx);
            }
        },
    )
    .detach();
}

fn push_project(handle: AnyWindowHandle, project: PathBuf, offers: Vec<Offer>, cx: &mut App) {
    // What comes with Pulsar, or is here already, starts checked.
    let checked = Arc::new(Mutex::new(vec![true; offers.len()]));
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
        if offer.comes_with_pulsar {
            label = format!("{label} · {}", t!("Recommend.ComesWithPulsar"));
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
    let handlers = super::handled_by_plugins_that_are_off();
    if handlers.is_empty() {
        return;
    }
    let wanted = super::wanted(
        &name,
        &handlers,
        plugin_manager::file_type_by_extension(path).is_some(),
        LanguageRegistry::current().server_for_path(path).is_some(),
    );
    if wanted.is_empty() {
        return;
    }
    let handle = window.window_handle();
    let looked_at = project.clone();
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
            super::to_offer(wanted, &listed, &never, |list| {
                pulsar_plugins::resolve_for_project(&looked_at, list)
            })
        },
        move |_, ids, cx| {
            let offers = super::offers(&super::ask_about(&project, ids));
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
                    .children(offer.comes_with_pulsar.then(|| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("Recommend.ComesWithPulsar").to_string())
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
