//! The selected entry's page: a header and its problems, then tabs
//! ([`crate::page`]). The README and what the plugin adds are measured list
//! rows, which the window's `gpui::list` sizes by content; the links and facts
//! stand beside the README, or above it in a narrow window.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::*;
use pulsar_project::external::State;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    text::TextView,
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt,
};
use ui_common::tokens;

use super::plugin_card::render_plugin_icon;
use crate::license_window::{megabytes, LicenseWindow, VendorFiles};
use crate::model::{Entry, EntryKind, Extensions, Group, RowState};
use crate::page::{self, Tab};
use crate::report;
use crate::screen::PluginManagerWindow;
use ui_common::PulsarWindowExt as _;

/// The widest the details column grows, so a wide window stays readable.
const MAX_WIDTH: f32 = 820.0;

/// One section of the details.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailRow {
    Header,
    Problems,
    External,
    /// The links and facts, above the README in a narrow pane.
    Facts,
    /// A block of the README.
    Readme(usize),
    NoReadme,
    Feature(usize),
    NoFeatures,
    /// The heading that opens and closes what follows.
    Developers,
    Requires,
    Provides,
    RequiredBy,
    Group(usize),
    Nothing,
    Changelog(usize),
}

/// What stays above the tabs.
pub fn fixed_rows(entry: &Entry) -> Vec<DetailRow> {
    let mut rows = vec![DetailRow::Header];
    if !entry.problems.is_empty() {
        rows.push(DetailRow::Problems);
    }
    if !entry.external.is_empty() {
        rows.push(DetailRow::External);
    }
    rows
}

/// The sections of `tab`, in order. `developers`: that section is open.
/// `stacked`: the pane is too narrow for a column beside the README.
pub fn detail_rows(entry: &Entry, tab: Tab, developers: bool, stacked: bool) -> Vec<DetailRow> {
    let mut rows = Vec::new();
    match tab {
        Tab::Details => {
            if stacked {
                rows.push(DetailRow::Facts);
            }
            rows.extend((0..entry.readme.len()).map(DetailRow::Readme));
            if entry.readme.is_empty() {
                rows.push(DetailRow::NoReadme);
            }
        }
        Tab::Features => {
            let features = page::features(entry).len();
            rows.extend((0..features).map(DetailRow::Feature));
            if features == 0 {
                rows.push(DetailRow::NoFeatures);
            }
            rows.push(DetailRow::Developers);
            if developers {
                rows.push(DetailRow::Requires);
                if !entry.provides.is_empty() {
                    rows.push(DetailRow::Provides);
                }
                if !entry.required_by.is_empty() {
                    rows.push(DetailRow::RequiredBy);
                }
                rows.extend((0..entry.groups.len()).map(DetailRow::Group));
                if entry.groups.is_empty() {
                    rows.push(DetailRow::Nothing);
                }
            }
        }
        Tab::Changelog => rows.extend((0..entry.changelog.len()).map(DetailRow::Changelog)),
    }
    rows
}

/// Section `row` of `entry`, centered and capped at [`MAX_WIDTH`].
pub fn render_detail_row(
    entry: &Entry,
    model: &Extensions,
    row: DetailRow,
    developers: bool,
    window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) -> AnyElement {
    let body = match row {
        DetailRow::Header => render_header(entry, cx).into_any_element(),
        DetailRow::Facts => render_facts(entry, cx).into_any_element(),
        DetailRow::Readme(ix) => block(entry, "readme", entry.readme.get(ix), ix, window, cx),
        DetailRow::Changelog(ix) => {
            block(entry, "changelog", entry.changelog.get(ix), ix, window, cx)
        }
        DetailRow::NoReadme => muted("This plugin has no README.", cx).into_any_element(),
        DetailRow::Feature(ix) => match page::features(entry).into_iter().nth(ix) {
            Some(feature) => section(
                feature.title,
                line(feature.text, cx.theme().foreground, cx).into_any_element(),
                cx,
            )
            .into_any_element(),
            None => div().into_any_element(),
        },
        DetailRow::NoFeatures => {
            muted("Adds nothing that you work with directly.", cx).into_any_element()
        }
        DetailRow::Developers => Button::new("plugin-developers")
            .small()
            .ghost()
            .icon(if developers {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .label("For developers")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_developers(cx)))
            .into_any_element(),
        DetailRow::Problems => {
            let color = cx.theme().danger;
            let lines: Vec<AnyElement> = entry
                .problems
                .iter()
                .map(|problem| line(problem.clone(), color, cx).into_any_element())
                .collect();
            section(
                "Problems",
                v_flex().gap_1().children(lines).into_any_element(),
                cx,
            )
            .into_any_element()
        }
        DetailRow::External => render_external(entry, cx),
        DetailRow::Requires => {
            let body = render_requirements(entry, cx);
            section("Requires", body, cx).into_any_element()
        }
        DetailRow::Provides => {
            let color = cx.theme().foreground;
            let lines: Vec<AnyElement> = entry
                .provides
                .iter()
                .map(|contract| line(contract.clone(), color, cx).into_any_element())
                .collect();
            section(
                "Provides",
                v_flex().gap_1().children(lines).into_any_element(),
                cx,
            )
            .into_any_element()
        }
        DetailRow::RequiredBy => {
            let color = cx.theme().foreground;
            let lines: Vec<AnyElement> = entry
                .required_by
                .iter()
                .map(|id| {
                    let text = model
                        .entry(id)
                        .map(|entry| format!("{} ({id})", entry.name))
                        .unwrap_or_else(|| id.to_string());
                    line(text, color, cx).into_any_element()
                })
                .collect();
            section(
                "Required by",
                v_flex().gap_1().children(lines).into_any_element(),
                cx,
            )
            .into_any_element()
        }
        DetailRow::Group(ix) => match entry.groups.get(ix) {
            Some(group) => contribution_group(group, cx),
            None => div().into_any_element(),
        },
        DetailRow::Nothing => muted("Registers nothing.", cx).into_any_element(),
    };
    h_flex()
        .w_full()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(px(MAX_WIDTH))
                .px_5()
                .when(row == DetailRow::Header, |this| this.pt_5())
                .pb_4()
                .child(body),
        )
        .into_any_element()
}

pub(crate) fn render_header(
    entry: &Entry,
    cx: &mut Context<PluginManagerWindow>,
) -> impl IntoElement {
    let state = match (entry.kind, entry.enabled) {
        (EntryKind::Engine, _) => "Always present",
        (EntryKind::Library, _) => "Loaded",
        // A look at a release has no row in the list yet.
        (EntryKind::Package, _) if entry.package.is_some() => "In this project",
        (EntryKind::Package, _) => "Not in this project",
        (EntryKind::Project, true) => "Built into this project's game",
        (EntryKind::Project, false) => "Not built into this project's game",
        (_, true) => "Enabled by this project",
        (_, false) => "Disabled for this project",
    };
    h_flex()
        .w_full()
        .gap_4()
        .items_center()
        .child(render_plugin_icon(entry, 64.0, cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_lg()
                                .font_semibold()
                                .text_color(cx.theme().foreground)
                                .child(pulsar_plugins::translated(&entry.name)),
                        )
                        .children(byline(&entry.facts).map(|byline| {
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(byline)
                        }))
                        .child(tag(&entry.kind.label(), cx))
                        .child(tag(state, cx)),
                )
                .when(!entry.description.is_empty(), |this| {
                    this.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(pulsar_plugins::translated(&entry.description)),
                    )
                }),
        )
        .children(super::settings_button::render(entry))
}

/// The version and who made it, as shown after the name.
fn byline(facts: &pulsar_plugins::Facts) -> Option<String> {
    let authors = (!facts.authors.is_empty()).then(|| format!("by {}", facts.authors.join(", ")));
    let parts: Vec<String> = facts.version.clone().into_iter().chain(authors).collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// A top-level block of a README, changelog or release's notes, of the
/// entry `id`.
pub(crate) fn render_readme_block(
    id: &str,
    document: &str,
    text: &str,
    ix: usize,
    window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) -> AnyElement {
    let key = SharedString::from(format!("plugin-{document}-{id}-{ix}"));
    TextView::markdown(key, text.to_owned(), window, cx)
        .selectable()
        .into_any_element()
}

fn block(
    entry: &Entry,
    document: &str,
    text: Option<&String>,
    ix: usize,
    window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) -> AnyElement {
    match text {
        Some(text) => render_readme_block(&entry.id, document, text, ix, window, cx),
        None => div().into_any_element(),
    }
}

/// Copies what an issue about the plugin needs ([`report::issue_details`]).
fn copy_details_button(entry: &Entry) -> Button {
    let entry = entry.clone();
    Button::new("plugin-copy-details")
        .small()
        .ghost()
        .icon(IconName::Copy)
        .label("Copy details")
        .tooltip("Copy the plugin, versions, system and problems to paste into an issue")
        .on_click(move |_, _, cx| {
            let text = report::issue_details(
                &entry,
                &report::Host::this(),
                dirs::home_dir().as_deref(),
                engine_state::get_project_path()
                    .map(PathBuf::from)
                    .as_deref(),
            );
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        })
}

/// The links, in their fixed order, and what else is known of the plugin.
pub(crate) fn render_facts(entry: &Entry, cx: &mut Context<PluginManagerWindow>) -> AnyElement {
    let links = v_flex()
        .gap_1()
        .items_start()
        .children(entry.facts.links.iter().enumerate().map(|(ix, link)| {
            let url = link.url.clone();
            Button::new(("plugin-link", ix))
                .small()
                .ghost()
                .icon(IconName::ExternalLink)
                .label(link.label)
                .tooltip(link.url.clone())
                .on_click(move |_, _, cx| cx.open_url(&url))
        }))
        .when(
            !matches!(entry.kind, EntryKind::Engine | EntryKind::Package),
            |this| this.child(copy_details_button(entry)),
        );
    let source = format!("Source: {}", entry.source);
    let license = entry
        .facts
        .license
        .as_ref()
        .map(|license| format!("License: {license}"));
    let facts = v_flex()
        .gap_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(div().font_family(tokens::MONO).child(entry.id.clone()))
        .child(entry.kind.label())
        .child(source)
        .children(license);
    let heading = |text: &'static str, cx: &mut Context<PluginManagerWindow>| {
        div()
            .text_sm()
            .font_semibold()
            .text_color(cx.theme().foreground)
            .child(text)
    };
    v_flex()
        .w_full()
        .gap_2()
        .child(heading("Resources", cx))
        .child(links)
        .child(heading("About", cx))
        .child(facts)
        .into_any_element()
}

/// Each set of a vendor's files that `entry` needs, with the way to its license.
pub(crate) fn render_external(entry: &Entry, cx: &mut Context<PluginManagerWindow>) -> AnyElement {
    let rows =
        v_flex()
            .gap_2()
            .children(entry.external.iter().enumerate().map(
                |(n, VendorFiles { request, state })| {
                    let external = &request.external;
                    let (note, action) = match state {
                        State::Ready => ("License accepted, downloaded".to_owned(), "License"),
                        State::NeedsFiles(bytes) => (
                            format!("License accepted, {} to download", megabytes(*bytes)),
                            "Download",
                        ),
                        State::NeedsLicense => (
                            "The plugin cannot be used until you accept its license".to_owned(),
                            "Read the license",
                        ),
                    };
                    let request = request.clone();
                    h_flex()
                        .w_full()
                        .gap_3()
                        .items_center()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(cx.theme().foreground)
                                        .child(format!(
                                            "{} {} by {}",
                                            external.name, external.version, external.vendor
                                        )),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(note),
                                ),
                        )
                        .child(
                            Button::new(("external", n))
                                .small()
                                .when(*state != State::Ready, |button| button.primary())
                                .label(action)
                                .on_click(move |_, _, cx| {
                                    LicenseWindow::open(request.clone(), cx);
                                }),
                        )
                },
            ))
            .into_any_element();
    section("Files from its vendor", rows, cx).into_any_element()
}

fn render_requirements(entry: &Entry, cx: &mut Context<PluginManagerWindow>) -> AnyElement {
    if entry.requirements.is_empty() {
        return muted("Requires nothing from other plugins.", cx).into_any_element();
    }
    v_flex()
        .gap_2()
        .children(entry.requirements.iter().map(|requirement| {
            let (icon, color) = match requirement.state {
                RowState::Met => (IconName::Check, cx.theme().success),
                RowState::Absent => (IconName::Info, cx.theme().muted_foreground),
                RowState::Inactive => (IconName::Info, cx.theme().muted_foreground),
                RowState::Unmet => (IconName::CircleX, cx.theme().danger),
            };
            h_flex()
                .gap_2()
                .items_start()
                .child(Icon::new(icon).size(tokens::ICON_BUTTON).text_color(color))
                .child(
                    v_flex()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(tokens::MONO)
                                        .text_color(cx.theme().foreground)
                                        .child(requirement.contract.clone()),
                                )
                                .when(requirement.optional, |this| this.child(tag("optional", cx))),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(color)
                                .child(requirement.note.clone()),
                        ),
                )
        }))
        .into_any_element()
}

fn contribution_group(group: &Group, cx: &mut Context<PluginManagerWindow>) -> AnyElement {
    let muted_color = cx.theme().muted_foreground;
    let foreground = cx.theme().foreground;
    let items: Vec<AnyElement> = group
        .items
        .iter()
        .map(|item| {
            let details: Vec<AnyElement> = item
                .details
                .iter()
                .map(|detail| line(detail.clone(), muted_color, cx).into_any_element())
                .collect();
            v_flex()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(foreground)
                                .child(item.label.clone()),
                        )
                        .when(item.label != item.id, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .font_family(tokens::MONO)
                                    .text_color(muted_color)
                                    .child(item.id.clone()),
                            )
                        }),
                )
                .children(details)
                .into_any_element()
        })
        .collect();
    section_titled(
        format!("{} · {}", group.title, group.items.len()),
        v_flex().gap_2().children(items).into_any_element(),
        cx,
    )
    .into_any_element()
}

fn section(
    title: &'static str,
    body: AnyElement,
    cx: &mut Context<PluginManagerWindow>,
) -> impl IntoElement {
    section_titled(title.to_string(), body, cx)
}

fn section_titled(
    title: String,
    body: AnyElement,
    cx: &mut Context<PluginManagerWindow>,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border.opacity(0.65))
        .bg(cx.theme().sidebar.opacity(0.45))
        .child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child(title),
        )
        .child(body)
}

fn tag(text: &str, cx: &mut Context<PluginManagerWindow>) -> impl IntoElement {
    div()
        .px_1p5()
        .py_px()
        .rounded_sm()
        .bg(cx.theme().secondary.opacity(0.65))
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.to_string())
}

fn muted(text: &'static str, cx: &mut Context<PluginManagerWindow>) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn line(text: String, color: Hsla, cx: &mut Context<PluginManagerWindow>) -> impl IntoElement {
    h_flex()
        .w_full()
        .gap_2()
        .items_start()
        .child(
            Icon::new(IconName::ChevronRight)
                .xsmall()
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(color)
                .child(text),
        )
}
