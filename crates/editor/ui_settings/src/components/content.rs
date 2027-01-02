//! The selected page: its header, then each section's heading and settings,
//! one `list` row each. The list measures every row (`measure_all`), so a
//! wrapped description makes its row taller instead of spilling into the
//! next one, and a section jump scrolls to the heading's measured position.

use gpui::{
    div, list, prelude::FluentBuilder as _, px, AnyElement, Context, IntoElement,
    ParentElement as _, SharedString, Styled, Window,
};
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    label::Label,
    scroll::Scrollbar,
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, IconName, Sizable as _,
};

use super::{empty_note, SettingsScreen};
use crate::utils::model::{ContentRow, SettingId};

/// Rows never grow wider than this, so a wide window stays readable.
const MAX_WIDTH: f32 = 880.0;

impl SettingsScreen {
    pub(crate) fn render_content(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.rows.is_empty() {
            return empty_note(
                if self.changed_only && self.query.is_empty() {
                    "Every setting is at its default."
                } else if self.query.is_empty() {
                    "Choose a page on the left."
                } else {
                    "No setting matches your search."
                },
                cx,
            )
            .into_any_element();
        }
        div()
            .relative()
            .size_full()
            .child(
                list(
                    self.content.clone(),
                    cx.processor(|this, ix: usize, window, cx| this.render_row(ix, window, cx)),
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(px(12.0))
                    .child(Scrollbar::vertical(&self.content_scrollbar, &self.content)),
            )
            .into_any_element()
    }

    fn render_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(ix).cloned() else {
            return div().into_any_element();
        };
        let body = match row {
            ContentRow::PageHeader => self.render_page_header(window, cx),
            ContentRow::Tabs => self.render_tabs(cx),
            ContentRow::SectionHeader(section) => self.render_section_header(section, cx),
            ContentRow::Setting(section, setting) => {
                self.render_setting(section, setting, window, cx)
            }
            ContentRow::ShowAdvanced(settings) => self.render_show_advanced(settings, cx),
        };
        // Center the column, capped at MAX_WIDTH.
        h_flex()
            .w_full()
            .justify_center()
            .child(div().w_full().max_w(px(MAX_WIDTH)).px_8().child(body))
            .into_any_element()
    }

    fn render_page_header(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ai_page = self
            .current_page()
            .is_some_and(|(_, page)| page.id == "editor:ai");
        if ai_page && self.ai_connections.is_none() {
            if let Some(factory) = cx.try_global::<crate::AiConnectionsFactory>().copied() {
                self.ai_connections = Some((factory.0)(self.confirm.clone(), window, cx));
            }
        }
        let temp_files = self
            .current_page()
            .is_some_and(|(_, page)| page.id == "project:temp-files");
        let temp_files = temp_files.then(|| self.render_temp_files(cx));
        let disk_usage = self
            .current_page()
            .is_some_and(|(_, page)| page.id.ends_with(":disk-usage"));
        let disk_usage = disk_usage.then(|| self.render_disk_usage(cx));
        let theme = cx.theme();
        let Some((_, page)) = self.current_page() else {
            return div().into_any_element();
        };
        v_flex()
            .pt_6()
            .pb_2()
            .gap_1()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(page.title.clone()),
            )
            .when_some(page.description.clone(), |this, description| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(description),
                )
            })
            .children(temp_files)
            .children(disk_usage)
            .when(ai_page, |this| {
                this.child(div().pt_4().children(self.ai_connections.clone()))
            })
            .into_any_element()
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let labels: Vec<SharedString> = self
            .current_page()
            .map(|(_, page)| {
                let tabs = page.tabs().into_iter();
                tabs.map(|tab| tab.to_string().into()).collect()
            })
            .unwrap_or_default();
        let shown = crate::handlers::shown_tab(self);
        let selected = labels
            .iter()
            .position(|l| Some(l.as_ref()) == shown.as_deref());
        let named = labels.iter().map(|l| (Some(l.clone()), false)).collect();
        let tabs = labels.clone();
        div()
            .pt_4()
            .child(
                TabBar::new("settings-tabs")
                    .underline()
                    .selected_index(selected.unwrap_or(0))
                    .build_tabs(tabs.len(), named, move |ix, _, _| {
                        Tab::new(tabs[ix].clone()).mr_5()
                    })
                    .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                        if let Some(label) = labels.get(*ix) {
                            crate::handlers::select_tab(this, label.to_string());
                            cx.notify();
                        }
                    })),
            )
            .into_any_element()
    }

    fn render_section_header(&self, section: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let title = self
            .current_page()
            .and_then(|(_, page)| page.sections.get(section))
            .map(|section| section.title.clone())
            .unwrap_or_default();
        div()
            .pt_6()
            .pb_2()
            .border_b_1()
            .border_color(theme.border)
            .text_sm()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(theme.foreground)
            .child(title)
            .into_any_element()
    }

    /// What stands for the page's advanced sections until they are opened.
    fn render_show_advanced(&self, settings: usize, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .pt_6()
            .pb_6()
            .gap_3()
            .items_center()
            .child(
                Button::new("show-advanced")
                    .label("Show Advanced Settings")
                    .outline()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        crate::handlers::open_advanced(this);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{settings} settings most projects never need")),
            )
            .into_any_element()
    }

    fn render_setting(
        &mut self,
        section: usize,
        setting: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(info) = self
            .current_page()
            .and_then(|(_, page)| page.sections.get(section))
            .and_then(|section| section.settings.get(setting))
            .cloned()
        else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let id = SettingId::of(&info);
        let restart = info.requires_restart();
        let label: SharedString = info
            .label
            .clone()
            .unwrap_or_else(|| info.key.clone())
            .into();
        let changed = crate::handlers::is_changed(self, &id);
        let given = crate::utils::store::given_by(&id);
        let no_effect = pulsar_settings::project::no_effect_note(
            engine_state::global_config(),
            &info.namespace,
            &info.owner,
            &info.key,
        );
        let overridden = pulsar_settings::overrides::of(&id.namespace, &id.owner, &id.key);
        let unit = pulsar_settings::project::unit_of(&info.tags).map(|unit| format!("In {unit}."));
        let prompt_editor = id.namespace == pulsar_settings::editor::NS
            && id.owner == pulsar_settings::editor::ai::OWNER
            && id.key == pulsar_settings::editor::ai::SYSTEM_PROMPT;
        let field = self.render_field(&info, window, cx);

        h_flex()
            .w_full()
            .py_3()
            .gap_6()
            .when(prompt_editor, |el| el.flex_col().gap_2())
            .items_start()
            .justify_between()
            .border_b_1()
            .border_color(theme.border.opacity(0.4))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Label::new(label).text_sm())
                            .when(changed, |this| {
                                this.child(div().size(px(6.0)).rounded_full().bg(theme.primary))
                            }),
                    )
                    .when(!info.description.is_empty(), |this| {
                        this.child(
                            div()
                                .w_full()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(info.description.clone()),
                        )
                    })
                    .children([
                        unit,
                        given.map(|(choice, option)| {
                            format!("Set by {choice}: {option}. Changing it here turns {choice} to Custom.")
                        }),
                    ]
                    .into_iter()
                    .flatten()
                    .map(|note| div().text_xs().text_color(theme.muted_foreground).child(note)))
                    .children(no_effect.map(|note| {
                        div().text_xs().text_color(theme.warning).child(note)
                    }))
                    .children(overridden.into_iter().map(|by| {
                        div().text_xs().text_color(theme.warning).child(format!(
                            "Overridden by {}: the viewport draws {}, so this value has no effect.",
                            by.object, by.value
                        ))
                    }))
                    .when(restart, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.warning)
                                .child("Applies after the editor restarts."),
                        )
                    }),
            )
            .child(
                h_flex()
                    .when(prompt_editor, |el| el.w_full())
                    .flex_shrink_0()
                    .gap_1()
                    .items_center()
                    .child(field)
                    .child(div().w(px(24.0)).when(changed, |this| {
                        let id = id.clone();
                        this.child(
                            Button::new(SharedString::from(format!("reset-{}", id.key_string())))
                                .icon(IconName::Undo2)
                                .ghost()
                                .xsmall()
                                .tooltip("Reset to default")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    crate::handlers::reset_setting(this, &id, restart, cx);
                                    cx.notify();
                                })),
                        )
                    })),
            )
            .into_any_element()
    }
}
