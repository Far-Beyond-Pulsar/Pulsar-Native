//! The message that suggests plugins. It does not take the keyboard, so it
//! never interrupts typing.

use std::path::{Path, PathBuf};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{
    div, AnyElement, AnyWindowHandle, App, AppContext as _, Context, IntoElement,
    ParentElement as _, SharedString, Styled as _, Window,
};
use pulsar_language::LanguageRegistry;
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    notification::Notification,
    v_flex, ActiveTheme as _, ContextModal as _, Sizable as _,
};
use ui_common::in_task::InTask as _;

use super::{Answers, Offer};

/// Marks the messages, so that a newer one about a file replaces the older.
struct FileNotice;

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
                        accept(yes_in.clone(), yes.clone(), window, cx);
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
            Answers::user().change(&project, |answered| {
                answered.never.insert(id);
            })
        },
    );
}

/// Turn the plugin on in a task, and say how that went.
fn accept(project: PathBuf, offer: Offer, window: &mut Window, cx: &mut App) {
    let (done, heard) = smol::channel::bounded(1);
    let id = offer.id.clone();
    editor_task_queue::global().submit(
        TaskDescription::new(
            t!("Recommend.Task").to_string(),
            "packages",
            TaskDuration::Short,
        ),
        move |_| {
            let turned = super::turn_on(&project, &[id]);
            let _ = done.send_blocking(turned.clone());
            turned
        },
    );
    let name = SharedString::from(offer.name);
    window
        .spawn(cx, async move |cx| {
            let Ok(turned) = heard.recv().await else {
                return;
            };
            let _ = cx.update(|window, cx| {
                crate::packages::changed();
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
