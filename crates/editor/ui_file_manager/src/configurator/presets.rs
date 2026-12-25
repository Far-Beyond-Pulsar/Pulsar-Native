//! Presets in the import window: the heading over a format's settings, with
//! the menu that applies, saves and deletes them.

use asset_import::{FormatPresets, ImportPresets, ImportSettings};
use ui::input::{InputEvent, InputState, TextInput};
use ui::menu::PopupMenuItem;
use ui::Sizable as _;

use super::*;

/// The longest name of a preset, in characters: the button shows it.
const NAME_LENGTH: usize = 40;

/// A preset that gets its name.
pub(super) struct NewPreset {
    ext: String,
    name: Entity<InputState>,
    _subscription: Subscription,
}

/// Change the presets of the format `ext` on the disk. `host` hears of a
/// failure.
pub(crate) fn save_presets(
    project_root: PathBuf,
    ext: String,
    edit: impl FnOnce(&mut FormatPresets) + Send + 'static,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    let (tx, rx) = smol::channel::bounded(1);
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Save import presets",
            "import",
            editor_task_queue::TaskDuration::Short,
        ),
        move |_| {
            let saved = ImportPresets::edit(&project_root, |presets| {
                edit(presets.formats.entry(ext).or_default())
            })
            .map_err(|error| format!("{error:#}"));
            if let Err(error) = &saved {
                let _ = tx.send_blocking(error.clone());
            }
            saved
        },
    );
    cx.spawn(async move |cx| {
        if let Ok(error) = rx.recv().await {
            let text = t!("FileManager.Import.PresetsNotSaved", error = error).to_string();
            let _ = host.update(cx, |_, window, cx| {
                window.push_notification(Notification::error(text), cx);
            });
        }
    })
    .detach();
}

impl Format {
    /// The settings that show, to keep them.
    pub fn settings(&self) -> ImportSettings {
        let values = self.fields.iter();
        ImportSettings {
            options: values
                .map(|field| (field.key.clone(), self.value(field)))
                .collect(),
            companions: self.enabled_companions(),
        }
    }

    /// Take over the settings `kept`.
    pub fn apply(&mut self, kept: &ImportSettings) {
        let options = kept.complete(&self.fields);
        let changed = self.fields.iter().filter_map(|field| {
            let value = options.get(&field.key)?;
            (*value != field.default).then(|| (field.key.clone(), value.clone()))
        });
        self.changed = changed.collect();
        for (offer, enabled) in &mut self.companions {
            *enabled = kept.companions.contains(&offer.companion_id);
        }
    }

    /// Whether [`Self::apply`] of `kept` would change nothing.
    pub fn shows(&self, kept: &ImportSettings) -> bool {
        let companions = self.companions.iter();
        kept.complete(&self.fields) == self.settings().options
            && companions
                .map(|(offer, enabled)| (kept.companions.contains(&offer.companion_id), *enabled))
                .all(|(kept, enabled)| kept == enabled)
    }

    /// The name of the preset whose settings show.
    pub fn shown_preset(&self) -> Option<&str> {
        let mut named = self.presets.named.iter();
        Some(named.find(|(_, kept)| self.shows(kept))?.0.as_str())
    }
}

impl ImportConfigurator {
    /// Change the presets of the format `ext`, here and on the disk.
    fn edit_presets(
        &mut self,
        ext: &str,
        edit: impl Fn(&mut FormatPresets) + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(format) = self.format_mut(ext) {
            edit(&mut format.presets);
        }
        save_presets(
            self.project_root.clone(),
            ext.to_owned(),
            edit,
            self.host,
            cx,
        );
        cx.notify();
    }

    /// Give the format `ext` the settings `kept`.
    pub(super) fn apply(&mut self, ext: &str, kept: &ImportSettings, cx: &mut Context<Self>) {
        if let Some(format) = self.format_mut(ext) {
            format.apply(kept);
        }
        // The text boxes come back with the new values as they are drawn.
        self.inputs.retain(|(shown, _), _| shown != ext);
        cx.notify();
    }

    /// Give every format the settings of its last import.
    pub(super) fn apply_last(&mut self, cx: &mut Context<Self>) {
        let last: Vec<_> = self
            .formats
            .iter()
            .filter_map(|format| Some((format.ext.clone(), format.presets.last.clone()?)))
            .collect();
        for (ext, settings) in last {
            self.apply(&ext, &settings, cx);
        }
    }

    /// Remember the settings of the formats that are imported now.
    pub(super) fn remember_last(&mut self, cx: &mut Context<Self>) {
        let used: Vec<_> = self
            .formats
            .iter()
            .filter(|format| format.checked().next().is_some())
            .map(|format| (format.ext.clone(), format.settings()))
            .filter(|(ext, settings)| {
                let shown = self.formats.iter().find(|format| format.ext == *ext);
                shown.is_some_and(|format| format.presets.last.as_ref() != Some(settings))
            })
            .collect();
        for (ext, settings) in used {
            self.edit_presets(&ext, move |p| p.last = Some(settings.clone()), cx);
        }
    }

    /// Ask for the name of a new preset, which holds the settings that show.
    fn name_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(format) = self.formats.get(self.selected) else {
            return;
        };
        let ext = format.ext.clone();
        let hint = t!("FileManager.Import.PresetName").to_string();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let subscription = cx.subscribe_in(&name, window, |this, _, event, window, cx| {
            match event {
                InputEvent::PressEnter { .. } => this.save_named(window, cx),
                // The Save button works once there is a name.
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });
        name.focus_handle(cx).focus(window, cx);
        self.new_preset = Some(NewPreset {
            ext,
            name,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Save the preset that was given a name. One of that name is replaced.
    fn save_named(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = &self.new_preset else {
            return;
        };
        let name = preset_name(&new.name.read(cx).value());
        let ext = new.ext.clone();
        let format = self.formats.iter().find(|format| format.ext == ext);
        let (Some(name), Some(settings)) = (name, format.map(Format::settings)) else {
            return;
        };
        self.edit_presets(
            &ext,
            move |presets| {
                presets.named.insert(name.clone(), settings.clone());
            },
            cx,
        );
        self.stop_naming(window, cx);
    }

    /// Close the box for the name. Returns whether it was open.
    pub(super) fn stop_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let open = self.new_preset.take().is_some();
        if open {
            // What had the focus is gone, and the window's shortcuts need it.
            self.focus_handle.focus(window, cx);
            cx.notify();
        }
        open
    }

    /// The heading over the settings of the shown format.
    pub(super) fn render_heading(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let format = self.formats.get(self.selected);
        let naming = self
            .new_preset
            .as_ref()
            .filter(|new| format.is_some_and(|format| format.ext == new.ext));
        let row = h_flex().flex_none().items_center().gap_2().px_4().pt_4();
        let row = match (format, naming) {
            (_, Some(new)) => {
                let nameless = preset_name(&new.name.read(cx).value()).is_none();
                row.child(div().flex_1().child(TextInput::new(&new.name).small()))
                    .child(
                        Button::new("import-preset-save")
                            .label(t!("FileManager.Import.SaveName").to_string())
                            .primary()
                            .small()
                            .disabled(nameless)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_named(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("import-preset-cancel")
                            .label(t!("FileManager.Import.Cancel").to_string())
                            .outline()
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.stop_naming(window, cx);
                            })),
                    )
            }
            (Some(format), None) => {
                let title = t!("FileManager.Import.SettingsFor", format = format.name());
                row.child(
                    div()
                        .flex_1()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_string()),
                )
                .child(self.render_menu(format, cx))
                .child(
                    Button::new("import-reset")
                        .label(t!("FileManager.Import.Reset").to_string())
                        .tooltip(t!("FileManager.Import.ResetHelp").to_string())
                        .outline()
                        .small()
                        .disabled(!format.is_changed())
                        .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
                )
            }
            (None, None) => row,
        };
        let automatic = format.filter(|format| format.presets.automatic.is_some());
        let note = automatic.map(|format| {
            let text = t!("FileManager.Import.NotAsked", format = format.name()).to_string();
            help_text(text, cx).px_4().pt_1()
        });
        v_flex().flex_none().child(row).children(note)
    }

    /// The presets of `format`. The button is named after the one that shows.
    fn render_menu(&self, format: &Format, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = format.shown_preset().map(str::to_owned);
        let label = shown.clone();
        let label = label.unwrap_or_else(|| t!("FileManager.Import.Presets").to_string());
        let (ext, name) = (format.ext.clone(), format.name());
        let (settings, presets) = (format.settings(), format.presets.clone());
        let is_last = presets.last.as_ref().is_some_and(|last| format.shows(last));
        let automatic = presets.automatic.as_ref();
        let is_automatic = automatic.is_some_and(|kept| format.shows(kept));
        let view = cx.entity();
        Button::new("import-presets")
            .label(label)
            .dropdown_caret(true)
            .outline()
            .small()
            .dropdown_menu_with_anchor(Corner::TopRight, move |mut menu, _, _| {
                let apply = |label: String, chosen: bool, kept: &ImportSettings| {
                    let (ext, kept) = (ext.clone(), kept.clone());
                    item(&view, label, move |this, _, cx| this.apply(&ext, &kept, cx))
                        .checked(chosen)
                };
                for (name, kept) in &presets.named {
                    let chosen = shown.as_ref() == Some(name);
                    menu = menu.item(apply(name.clone(), chosen, kept));
                }
                if let Some(last) = &presets.last {
                    let label = t!("FileManager.Import.LastUsed").to_string();
                    menu = menu.item(apply(label, is_last && shown.is_none(), last));
                }
                if !presets.named.is_empty() || presets.last.is_some() {
                    menu = menu.separator();
                }
                menu = menu.item(item(
                    &view,
                    t!("FileManager.Import.SavePreset").to_string(),
                    ImportConfigurator::name_preset,
                ));
                if let Some(shown) = shown.clone() {
                    let (ext, gone) = (ext.clone(), shown.clone());
                    menu = menu.item(item(
                        &view,
                        t!("FileManager.Import.DeletePreset", name = shown).to_string(),
                        move |this, _, cx| {
                            let gone = gone.clone();
                            let delete = move |presets: &mut FormatPresets| {
                                presets.named.remove(&gone);
                            };
                            this.edit_presets(&ext, delete, cx);
                        },
                    ));
                }
                menu = menu.separator();
                if !is_automatic {
                    let (ext, settings) = (ext.clone(), settings.clone());
                    menu = menu.item(item(
                        &view,
                        t!("FileManager.Import.NeverAsk", format = name).to_string(),
                        move |this, _, cx| {
                            let settings = settings.clone();
                            this.edit_presets(
                                &ext,
                                move |presets| presets.automatic = Some(settings.clone()),
                                cx,
                            );
                        },
                    ));
                }
                if presets.automatic.is_some() {
                    let ext = ext.clone();
                    menu = menu.item(item(
                        &view,
                        t!("FileManager.Import.AskAgain", format = name).to_string(),
                        move |this, _, cx| {
                            this.edit_presets(&ext, |presets| presets.automatic = None, cx)
                        },
                    ));
                }
                menu
            })
    }
}

/// A menu item that does something with the import window.
fn item(
    view: &Entity<ImportConfigurator>,
    label: String,
    act: impl Fn(&mut ImportConfigurator, &mut Window, &mut Context<ImportConfigurator>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label)
        .on_click(move |_, window, cx| view.update(cx, |this, cx| act(this, window, cx)))
}

/// What was typed, as a name; `None` when nothing is left of it.
fn preset_name(typed: &str) -> Option<String> {
    let name: String = typed.trim().chars().take(NAME_LENGTH).collect();
    let name = name.trim_end();
    (!name.is_empty()).then(|| name.to_owned())
}
