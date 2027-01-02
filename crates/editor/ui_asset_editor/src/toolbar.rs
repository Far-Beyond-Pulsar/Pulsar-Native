//! The file/undo controls an asset editor's toolbar starts with, its status
//! tag and the banners about its file.

use gpui::prelude::FluentBuilder;
use gpui::*;
use ui::button::{Button, ButtonVariants};
use ui::confirm::ConfirmHost;
use ui::tag::Tag;
use ui::{h_flex, Disableable, IconName, Sizable};
use ui_common::chrome;

use crate::document::{Document, Kind, Status, Text};

/// Save, revert, undo and redo for `doc`, as one toolbar group. `id` keeps
/// the button ids unique when two editors are open.
pub fn document_controls<K: Kind<A>, A: Clone + PartialEq + Send + 'static>(
    id: &'static str,
    doc: &Entity<Document<K, A>>,
    confirm: &ConfirmHost,
    cx: &App,
) -> impl IntoElement {
    let d = doc.read(cx);
    let (dirty, can_save, can_undo, can_redo) =
        (d.is_dirty(), d.can_save(), d.can_undo(), d.can_redo());
    let asking = d.changed_on_disk();
    let undo_tip = d
        .undo_label()
        .filter(|l| !l.is_empty())
        .map_or_else(|| K::text(Text::Undo), |l| K::text(Text::UndoNamed(&l)));
    let redo_tip = d
        .redo_label()
        .filter(|l| !l.is_empty())
        .map_or_else(|| K::text(Text::Redo), |l| K::text(Text::RedoNamed(&l)));

    let (save_doc, revert_doc, undo_doc, redo_doc) =
        (doc.clone(), doc.clone(), doc.clone(), doc.clone());

    let confirm = confirm.clone();

    h_flex()
        .gap_1()
        .items_center()
        .child(
            Button::new(SharedString::from(format!("{id}-save")))
                .debug_selector(|| "save".into())
                .icon(IconName::FloppyDisk)
                .label(K::text(Text::Save))
                .small()
                .when(dirty, |b| b.primary())
                .when(!dirty, |b| b.ghost())
                // A save would write nothing until the banner is answered.
                .disabled(!can_save || asking)
                .tooltip(K::text(Text::SaveTip))
                .on_click(move |_, _, cx| save_doc.update(cx, |d, cx| d.save(cx))),
        )
        .child(
            Button::new(SharedString::from(format!("{id}-revert")))
                .debug_selector(|| "revert".into())
                .icon(IconName::Refresh)
                .ghost()
                .small()
                .disabled(!dirty || !can_save)
                .tooltip(K::text(Text::RevertTip))
                .on_click(move |_, window, cx| {
                    revert_doc.update(cx, |d, cx| d.request_revert(&confirm, window, cx))
                }),
        )
        .child(chrome::divider(cx))
        .child(
            Button::new(SharedString::from(format!("{id}-undo")))
                .debug_selector(|| "undo".into())
                .icon(IconName::Undo)
                .ghost()
                .small()
                .disabled(!can_undo)
                .tooltip(undo_tip)
                .on_click(move |_, _, cx| undo_doc.update(cx, |d, cx| d.undo(cx))),
        )
        .child(
            Button::new(SharedString::from(format!("{id}-redo")))
                .debug_selector(|| "redo".into())
                .icon(IconName::Redo)
                .ghost()
                .small()
                .disabled(!can_redo)
                .tooltip(redo_tip)
                .on_click(move |_, _, cx| redo_doc.update(cx, |d, cx| d.redo(cx))),
        )
}

/// A tag saying where the document stands: unsaved, saved, or a save failed.
pub fn status_tag<K: Kind<A>, A: Clone + PartialEq + Send + 'static>(
    doc: &Entity<Document<K, A>>,
    cx: &App,
) -> AnyElement {
    let d = doc.read(cx);
    if d.unreadable().is_some() {
        return Tag::danger()
            .small()
            .child(K::text(Text::StatusUnreadable))
            .into_any_element();
    }
    match d.status() {
        Some(Status::SaveFailed(_)) => Tag::danger()
            .small()
            .child(K::text(Text::StatusSaveFailed))
            .into_any_element(),
        _ if d.is_dirty() => Tag::warning()
            .small()
            .child(K::text(Text::StatusUnsaved))
            .into_any_element(),
        _ if d.path().is_none() => Tag::secondary()
            .small()
            .child(K::text(Text::StatusNotOnDisk))
            .into_any_element(),
        Some(Status::Reverted) => Tag::info()
            .small()
            .child(K::text(Text::StatusReloaded))
            .into_any_element(),
        _ => Tag::success()
            .small()
            .child(K::text(Text::StatusSaved))
            .into_any_element(),
    }
}

/// Banners for problems with the file itself: unreadable, failed save, or
/// repairs made while loading. Empty when the file is fine.
pub fn file_banners<K: Kind<A>, A: Clone + PartialEq + Send + 'static>(
    id: &'static str,
    doc: &Entity<Document<K, A>>,
    cx: &App,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let d = doc.read(cx);

    if let Some(error) = d.unreadable() {
        let fresh = doc.clone();
        out.push(if d.is_newer() {
            chrome::message(chrome::Severity::Warning, K::newer_text(error), cx).into_any_element()
        } else {
            chrome::message(
                chrome::Severity::Error,
                K::text(Text::BannerUnreadable(error)),
                cx,
            )
            .child(
                Button::new(SharedString::from(format!("{id}-start-over")))
                    .label(K::text(Text::StartOver))
                    .small()
                    .on_click(move |_, _, cx| fresh.update(cx, |d, cx| d.start_fresh(cx))),
            )
            .into_any_element()
        });
    }
    if let Some(Status::SaveFailed(error)) = d.status() {
        out.push(
            chrome::message(
                chrome::Severity::Error,
                K::text(Text::BannerSaveFailed(error)),
                cx,
            )
            .into_any_element(),
        );
    }
    if d.changed_on_disk() {
        let (mine, theirs, cancel) = (doc.clone(), doc.clone(), doc.clone());
        let button = |action: &'static str| {
            Button::new(SharedString::from(format!("{id}-{action}")))
                .debug_selector(move || action.into())
                .small()
        };
        out.push(
            chrome::message(
                chrome::Severity::Warning,
                K::text(Text::BannerChangedOnDisk),
                cx,
            )
            .child(
                button("keep-mine")
                    .label(K::text(Text::KeepMine))
                    .on_click(move |_, _, cx| mine.update(cx, |d, cx| d.keep_mine(cx))),
            )
            .child(
                button("load-theirs")
                    .label(K::text(Text::LoadTheirs))
                    .on_click(move |_, _, cx| theirs.update(cx, |d, cx| d.load_theirs(cx))),
            )
            .child(
                button("cancel-save")
                    .label(K::text(Text::CancelSave))
                    .ghost()
                    .on_click(move |_, _, cx| cancel.update(cx, |d, cx| d.cancel_save(cx))),
            )
            .into_any_element(),
        );
    }
    if !d.load_notes().is_empty() {
        let dismiss = doc.clone();
        out.push(
            chrome::message(
                chrome::Severity::Warning,
                K::text(Text::BannerRepaired(&d.load_notes().join("; "))),
                cx,
            )
            .child(
                Button::new(SharedString::from(format!("{id}-dismiss-notes")))
                    .label(K::text(Text::Dismiss))
                    .ghost()
                    .small()
                    .on_click(move |_, _, cx| dismiss.update(cx, |d, cx| d.dismiss_load_notes(cx))),
            )
            .into_any_element(),
        );
    }
    out
}
