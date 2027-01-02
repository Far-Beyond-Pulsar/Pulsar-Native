//! A package's page: the same one before it is added and after, apart from
//! the main button. The header, README, links and facts are those of a
//! plugin's page.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use package_manager::{Peek, ReleaseInfo};
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    tab::TabBar,
    v_flex, ActiveTheme as _, Disableable as _, Sizable as _,
};

use super::{heading, text_line};
use crate::components::{render_facts, render_header, render_readme_block};
use crate::model::{of_package, Entry, EntryKind, PackageText};
use crate::packages::state::{Job, VersionsOf};
use crate::screen::{measure_pane, PluginManagerWindow};

/// What differs between the pages of packages.
pub(super) struct PackagePage {
    /// `None`: a folder of the project, which has no releases.
    pub(super) versions: Option<VersionsOf>,
    /// The version the page is about.
    pub(super) current: Option<String>,
    /// How another version is chosen: `Some(true)` moves the added package to
    /// it, `Some(false)` shows its page; `None`, not at all.
    pub(super) change: Option<bool>,
    /// The main button first.
    pub(super) actions: Vec<AnyElement>,
    /// Between the buttons and the tabs.
    pub(super) above: Vec<AnyElement>,
    /// Under the README.
    pub(super) below: Vec<AnyElement>,
}

/// The entry that a look at a release shows.
pub(super) fn peek_entry(peek: &Peek) -> Entry {
    let shown = of_package(PackageText {
        version: Some(&peek.version),
        license: &peek.license,
        repository: Some(&peek.repository),
        folder: peek.folder.as_deref(),
        readme: peek.readme.as_deref(),
        plugin_files: peek.plugin_files.as_ref(),
    });
    Entry {
        id: format!("package:{}", peek.id),
        name: peek.name.clone(),
        description: peek.description.clone(),
        version: shown.version,
        author: shown.author,
        links: shown.links,
        license: shown.license,
        readme: shown.readme,
        changelog: Default::default(),
        kind: EntryKind::Package,
        enabled: false,
        source: peek.source.clone(),
        groups: Vec::new(),
        provides: Vec::new(),
        requirements: Vec::new(),
        required_by: Vec::new(),
        problems: Vec::new(),
        external: Vec::new(),
        package: None,
    }
}

impl PluginManagerWindow {
    pub(super) fn render_package_page(
        &self,
        entry: &Entry,
        page: PackagePage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let shows_versions = page
            .versions
            .as_ref()
            .is_some_and(|of| self.packages.versions_tab.as_ref() == Some(of));
        let mut body = vec![
            measure_pane(cx).into_any_element(),
            render_header(entry, cx).into_any_element(),
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(page.actions)
                .into_any_element(),
        ];
        body.extend(page.above);
        let mut labels = vec![SharedString::from("Details")];
        if page.versions.is_some() {
            labels.push(t!("Packages.Versions.Tab").into_owned().into());
        }
        let shown = labels.clone();
        let named = labels.iter().map(|l| (Some(l.clone()), false)).collect();
        let versions = page.versions.clone();
        body.push(
            TabBar::new("package-tabs")
                .underline()
                .selected_index(usize::from(shows_versions))
                .build_tabs(labels.len(), named, move |ix, _, _| {
                    ui::tab::Tab::new(shown[ix].clone()).mr_5()
                })
                .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                    this.packages.versions_tab = versions.clone().filter(|_| *ix == 1);
                    // Pressing the tab is what asks GitHub.
                    let read = this.packages.session.versions.as_ref().map(|(of, _)| of);
                    if let Some(of) = this.packages.versions_tab.clone() {
                        if read != Some(&of) {
                            this.start_package_job(Job::Versions(of), cx);
                        }
                    }
                    cx.notify();
                }))
                .into_any_element(),
        );
        if shows_versions {
            if let Some(of) = &page.versions {
                body.extend(self.render_versions(
                    of,
                    page.current.as_deref(),
                    page.change,
                    window,
                    cx,
                ));
            }
            return body;
        }
        let mut blocks = Vec::new();
        for (ix, block) in entry.readme.iter().enumerate() {
            blocks.push(render_readme_block(
                &entry.id, "readme", block, ix, window, cx,
            ));
        }
        if blocks.is_empty() {
            blocks.push(text_line(t!("Packages.Peek.NoReadme").into_owned(), cx));
        }
        let readme = v_flex().w_full().gap_3().children(blocks);
        let facts = render_facts(entry, cx);
        body.push(if self.pane_narrow {
            v_flex()
                .w_full()
                .gap_3()
                .child(facts)
                .child(readme)
                .into_any_element()
        } else {
            h_flex()
                .w_full()
                .gap_4()
                .items_start()
                .child(div().flex_1().min_w_0().child(readme))
                .child(div().w(px(220.)).flex_shrink_0().child(facts))
                .into_any_element()
        });
        body.extend(page.below);
        body
    }

    /// The releases, newest first, each with what is new in it.
    fn render_versions(
        &self,
        of: &VersionsOf,
        current: Option<&str>,
        change: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let idle = self.packages.session.is_idle();
        let releases: &[ReleaseInfo] = match &self.packages.session.versions {
            Some((read, releases)) if read == of => releases,
            _ => {
                let again = of.clone();
                return vec![
                    text_line(t!("Packages.Versions.Unread").into_owned(), cx),
                    h_flex()
                        .child(
                            Button::new("read-versions")
                                .small()
                                .label(t!("Packages.Button.ReadAgain").into_owned())
                                .disabled(!idle)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_package_job(Job::Versions(again.clone()), cx)
                                })),
                        )
                        .into_any_element(),
                ];
            }
        };
        if releases.is_empty() {
            return vec![text_line(t!("Packages.Versions.None").into_owned(), cx)];
        }
        let repository = format!("https://github.com/{}", of.repository);
        let mut rows = Vec::new();
        for (n, release) in releases.iter().enumerate() {
            let title = [Some(release.version.as_str()), release.date.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            let is_current = current == Some(release.version.as_str());
            let choose = change.filter(|_| !is_current).map(|added| {
                let version = release.version.clone();
                let id = of.id.clone();
                Button::new(("use-version", n))
                    .small()
                    .ghost()
                    .label(t!("Packages.Versions.Use").into_owned())
                    .disabled(!idle)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_version(&id, &version, added, window, cx)
                    }))
            });
            let notes = match &release.notes {
                Some(notes) => {
                    let blocks = crate::readme::blocks(notes, "README.md", Some(&repository));
                    let document = format!("release-{}", release.version);
                    let mut shown = Vec::new();
                    for (ix, block) in blocks.iter().enumerate() {
                        let shown_block =
                            render_readme_block(&of.id, &document, block, ix, window, cx);
                        shown.push(shown_block);
                    }
                    shown
                }
                None => Vec::new(),
            };
            rows.push(
                v_flex()
                    .w_full()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .child(div().flex_1().child(heading(title, cx)))
                            .when(is_current, |this| {
                                this.child(text_line(
                                    t!("Packages.Versions.Current").into_owned(),
                                    cx,
                                ))
                            })
                            .children(choose),
                    )
                    .children(notes)
                    .into_any_element(),
            );
        }
        rows
    }
}
