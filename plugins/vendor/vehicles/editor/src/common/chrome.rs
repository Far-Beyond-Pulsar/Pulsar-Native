//! What surrounds every vehicle editor: the file's buttons, the messages about
//! the file, its sections and findings.

use gpui::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, Window, div, px,
};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::confirm::{ConfirmHost, Confirmation};
use ui::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use vehicles_assets::{Finding, Severity};

use super::document::{Asset, Document, State};

/// Save, undo, redo and revert.
pub fn file_buttons<A: Asset>(
    doc: &Entity<Document<A>>,
    confirm: &ConfirmHost,
    cx: &App,
) -> impl IntoElement + use<A> {
    let read = doc.read(cx);
    let (dirty, open) = (read.is_dirty(), read.is_open());
    let (undo, redo) = read.steps();
    let named = |plain: String, label: &Option<String>| match label {
        Some(label) if !label.is_empty() => format!("{plain}: {label}"),
        _ => plain,
    };
    let on = |act: fn(&mut Document<A>, &mut gpui::Context<Document<A>>)| {
        let doc = doc.clone();
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| doc.update(cx, act)
    };
    let (reverted, confirm) = (doc.clone(), confirm.clone());
    h_flex()
        .gap_1()
        .child(
            Button::new("save")
                .debug_selector(|| "save".into())
                .outline()
                .small()
                .icon(IconName::FloppyDisk)
                .label(t!("Vehicles.File.Save").to_string())
                .tooltip(t!("Vehicles.File.SaveTip").to_string())
                .disabled(!dirty || !open || read.conflict())
                .on_click(on(Document::save)),
        )
        .child(
            Button::new("undo")
                .debug_selector(|| "undo".into())
                .ghost()
                .small()
                .icon(IconName::Undo)
                .tooltip(named(t!("Vehicles.File.Undo").to_string(), &undo))
                .disabled(undo.is_none() || !open)
                .on_click(on(Document::undo)),
        )
        .child(
            Button::new("redo")
                .debug_selector(|| "redo".into())
                .ghost()
                .small()
                .icon(IconName::Redo)
                .tooltip(named(t!("Vehicles.File.Redo").to_string(), &redo))
                .disabled(redo.is_none() || !open)
                .on_click(on(Document::redo)),
        )
        .child(
            Button::new("revert")
                .debug_selector(|| "revert".into())
                .ghost()
                .small()
                .label(t!("Vehicles.File.Revert").to_string())
                .tooltip(t!("Vehicles.File.RevertTip").to_string())
                .disabled(!dirty || !open)
                .on_click(move |_, window, cx| {
                    reverted.update(cx, |doc, cx| {
                        let what = Confirmation::discard_unsaved(&[doc.file_name().into()]);
                        confirm.ask(what, window, cx, |doc, _, cx| doc.revert(cx));
                    });
                }),
        )
}

/// What is wrong with the file itself, across the top.
pub fn banners<A: Asset>(doc: &Entity<Document<A>>, cx: &App) -> Vec<AnyElement> {
    let read = doc.read(cx);
    let theme = cx.theme();
    let mut found = Vec::new();
    match read.state() {
        State::Unreadable(why) => found.push(banner(
            theme.danger,
            t!("Vehicles.File.Unreadable", why = why).to_string(),
            Vec::new(),
        )),
        State::Newer(why) => found.push(banner(theme.warning, why.clone(), Vec::new())),
        State::Loading | State::Open => {}
    }
    if read.conflict() {
        let (mine, theirs) = (doc.clone(), doc.clone());
        let keep = Button::new("keep-mine")
            .debug_selector(|| "keep-mine".into())
            .outline()
            .xsmall()
            .label(t!("Vehicles.File.KeepMine").to_string())
            .on_click(move |_, _, cx| mine.update(cx, Document::keep_mine));
        let load = Button::new("load-theirs")
            .debug_selector(|| "load-theirs".into())
            .outline()
            .xsmall()
            .label(t!("Vehicles.File.LoadTheirs").to_string())
            .on_click(move |_, _, cx| theirs.update(cx, Document::load_theirs));
        found.push(banner(
            theme.warning,
            t!("Vehicles.File.ChangedElsewhere").to_string(),
            vec![keep, load],
        ));
    }
    if let Some(why) = read.save_error() {
        let text = t!("Vehicles.File.NotSaved", why = why).to_string();
        found.push(banner(theme.danger, text, Vec::new()));
    }
    found
}

fn banner(color: gpui::Hsla, text: String, actions: Vec<Button>) -> AnyElement {
    h_flex()
        .w_full()
        .flex_wrap()
        .gap_2()
        .px_3()
        .py_1()
        .text_sm()
        .bg(color.opacity(0.12))
        .border_b_1()
        .border_color(color.opacity(0.4))
        .child(div().flex_1().min_w_0().child(text))
        .children(actions)
        .into_any_element()
}

/// Saved or not, and how many findings the file has.
pub fn status_bar<A: Asset>(doc: &Entity<Document<A>>, cx: &App) -> impl IntoElement + use<A> {
    let read = doc.read(cx);
    let theme = cx.theme();
    let state = match read.state() {
        State::Loading => t!("Vehicles.Status.Loading"),
        State::Unreadable(_) | State::Newer(_) => t!("Vehicles.Status.ReadOnly"),
        State::Open if read.is_dirty() => t!("Vehicles.Status.Unsaved"),
        State::Open => t!("Vehicles.Status.Saved"),
    };
    let count = if read.is_open() {
        read.value().findings().len()
    } else {
        0
    };
    let findings = (count > 0).then(|| {
        let text = if count == 1 {
            t!("Vehicles.Status.Finding").to_string()
        } else {
            t!("Vehicles.Status.Findings", count = count).to_string()
        };
        div().text_color(theme.warning).child(text)
    });
    h_flex()
        .w_full()
        .flex_none()
        .h(px(24.0))
        .px_3()
        .gap_3()
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_t_1()
        .border_color(theme.border)
        .child(state.to_string())
        .children(findings)
}

/// A titled part of an inspector.
pub fn section(
    title: impl Into<SharedString>,
    rows: impl IntoIterator<Item = AnyElement>,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .gap_1()
        .px_3()
        .py_2()
        .child(div().pb_1().text_sm().font_semibold().child(title.into()))
        .children(rows)
}

/// What `vehicles_assets` says about the value at `at`, under its row.
pub fn findings_at(findings: &[Finding], at: &str, cx: &App) -> Vec<AnyElement> {
    let theme = cx.theme();
    let here = findings.iter().filter(|finding| finding.at == at);
    here.map(|finding| {
        let color = match finding.severity {
            Severity::Error => theme.danger,
            Severity::Warning => theme.warning,
        };
        let selector = format!("finding-{at}");
        v_flex()
            .debug_selector(move || selector)
            .w_full()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .text_xs()
            .bg(color.opacity(0.12))
            .border_1()
            .border_color(color.opacity(0.4))
            .child(finding.what.clone())
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(finding.fix.clone()),
            )
            .into_any_element()
    })
    .collect()
}
