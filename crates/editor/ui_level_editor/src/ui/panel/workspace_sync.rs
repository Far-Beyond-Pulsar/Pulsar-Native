use super::*;

impl LevelEditorPanel {
    pub(super) fn initialize_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.is_some() {
            return;
        }

        let workspace = cx.new(|cx| {
            Workspace::new_with_channel(
                "level-editor-workspace",
                ui::dock::DockChannel(3),
                window,
                cx,
            )
        });

        let shared_state = self.shared_state.clone();
        let gpu = self.gpu_engine.clone();
        let viewport = self.viewport.clone();
        let viewport_input_state = self.viewport_input_state.clone();
        let toolbar = self.toolbar.clone();
        let mailbox = self.helio_mailbox.clone();

        let viewport_panel =
            workspace.update(cx, |workspace, cx| {
                let dock_area = workspace.dock_area().downgrade();

                // Create viewport in center
                let viewport_panel_inner = ViewportPanel::new(
                    viewport.clone(),
                    viewport_input_state.clone(),
                    toolbar.clone(),
                    gpu.clone(),
                    shared_state.clone(),
                    false,
                    window,
                    cx,
                );
                let viewport_panel = cx.new(|cx| {
                    use crate::ViewportPanelWrapper;
                    ViewportPanelWrapper::new(
                        viewport_panel_inner,
                        shared_state.clone(),
                        gpu.clone(),
                        cx,
                    )
                });

                // Create right dock panels
                let hierarchy_panel = cx.new(|cx| {
                    use crate::HierarchyPanelWrapper;
                    HierarchyPanelWrapper::new(shared_state.clone(), mailbox.clone(), window, cx)
                });
                let properties_panel = cx.new(|cx| {
                    use crate::PropertiesPanelWrapper;
                    PropertiesPanelWrapper::new(shared_state.clone(), window, cx)
                });
                let world_settings_panel = cx.new(|cx| {
                    use crate::WorldSettingsPanel;
                    WorldSettingsPanel::new(shared_state.clone(), window, cx)
                });

                let regions_panel =
                    cx.new(|cx| crate::workspace::RegionsPanel::new(shared_state.clone(), cx));

                // NOTE: Panels are self-invalidating — each owns a frame pump
                // that watches the state it renders (`frame_pump`, signatures in
                // `workspace::panels` / `toolbar::view`).
                // There is deliberately no observe/notify wiring between panels
                // or from this panel to them; forwarding notifications here used
                // to turn every scene edit into a whole-tree invalidation.

                // Bottom right: tabs for Properties and World Settings
                let bottom_tabs = DockItem::tabs(
                    vec![
                        std::sync::Arc::new(properties_panel)
                            as std::sync::Arc<dyn ui::dock::PanelView>,
                        std::sync::Arc::new(world_settings_panel)
                            as std::sync::Arc<dyn ui::dock::PanelView>,
                        std::sync::Arc::new(regions_panel)
                            as std::sync::Arc<dyn ui::dock::PanelView>,
                    ],
                    Some(0),
                    &dock_area,
                    window,
                    cx,
                );

                // Top right: hierarchy panel (as a single-tab TabPanel)
                let top_hierarchy = DockItem::tabs(
                    vec![std::sync::Arc::new(hierarchy_panel)
                        as std::sync::Arc<dyn ui::dock::PanelView>],
                    Some(0),
                    &dock_area,
                    window,
                    cx,
                );

                // Compose right dock as a vertical split: top = hierarchy (25%), bottom = tabs (75%)
                // Hierarchy gets smaller fixed size, Properties/World gets larger
                let right = ui::dock::DockItem::split_with_sizes(
                    gpui::Axis::Vertical,
                    vec![top_hierarchy, bottom_tabs],
                    vec![Some(px(150.0)), Some(px(550.0))], // 150px hierarchy, 550px for Properties/World
                    &dock_area,
                    window,
                    cx,
                );

                // Set center and right dock only (no left dock, matching DAW approach).
                // The Game tab (Play In Editor) is added dynamically
                // when the game starts and removed on stop — see `sync_game_tab`.
                let viewport_handle = viewport_panel.downgrade();
                let center_tabs = DockItem::tabs(
                    vec![std::sync::Arc::new(viewport_panel)
                        as std::sync::Arc<dyn ui::dock::PanelView>],
                    Some(0),
                    &dock_area,
                    window,
                    cx,
                );
                let _ = dock_area.update(cx, |dock_area, cx| {
                    dock_area.set_center(center_tabs, window, cx);
                    dock_area.set_right_dock(right, Some(px(400.0)), true, window, cx);
                });
                viewport_handle
            });

        self.viewport_panel = Some(viewport_panel);
        self.workspace = Some(workspace);
    }

    /// Open the Play-In-Editor Game tab when the game starts (build finished /
    /// running) — `add_panel` auto-activates it, so it autofocuses — and remove
    /// it on stop. Also surfaces build errors, since the tab may not exist when a
    /// build fails.
    ///
    /// Called from `render`, but guarded: this panel is invalidated several
    /// times a second (every viewport publish dirties the ancestor chain), and
    /// without the check each of those renders would take a write lock on the
    /// shared state for nothing. The lock below is now taken once per actual
    /// PiE state transition.
    pub(super) fn sync_game_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::ui::viewport::game_viewport::GameViewport;

        // Cheap read-only guard first: no PiE transition since we last acted.
        let current = self.pie_signature();
        if Some(current) == self.applied_pie_signature {
            return;
        }

        let (should_open, error) = {
            let mut st = self.shared_state.write();
            // Open once the build hands off a game to run (or it is already
            // running); close when neither is true.
            let should_open = st.play.pie.active || st.play.pie.pending_start.is_some();
            let error = st.play.pie.take_error();
            (should_open, error)
        };

        if let Some((err, draw_failed)) = error {
            let title = if draw_failed {
                t!("Notification.Title.PlayInEditorDrawFailed")
            } else {
                t!("Notification.Title.PlayInEditorBuildFailed")
            };
            window.push_notification(Notification::error(title.to_string()).message(err), cx);
        }

        let Some(workspace) = self.workspace.clone() else {
            return;
        };

        if should_open && self.game_panel.is_none() {
            let shared = self.shared_state.clone();
            let game_panel = cx.new(|cx| GameViewport::new(shared, cx));
            self.game_panel = Some(game_panel.clone());
            let panel_view: std::sync::Arc<dyn ui::dock::PanelView> =
                std::sync::Arc::new(game_panel);
            workspace.update(cx, |ws, cx| {
                let dock_area = ws.dock_area().clone();
                dock_area.update(cx, |da, cx| {
                    da.add_panel_to_center(panel_view, window, cx);
                });
            });
        } else if !should_open {
            if let Some(game_panel) = self.game_panel.take() {
                let panel_view: std::sync::Arc<dyn ui::dock::PanelView> =
                    std::sync::Arc::new(game_panel);
                workspace.update(cx, |ws, cx| {
                    let dock_area = ws.dock_area().clone();
                    dock_area.update(cx, |da, cx| {
                        da.items().remove_panel(panel_view, window, cx);
                    });
                });
            }
        }

        // Record AFTER acting: `last_error` was taken above, so the fresh
        // tuple differs from the pre-act snapshot whenever an error was
        // consumed, and storing the pre-take value would loop.
        self.applied_pie_signature = Some(self.pie_signature());
    }

    /// Reconcile the dock area against the active tool mode's [`ModeLayout`].
    ///
    /// Same shape as [`Self::sync_game_tab`]: a cheap signature guard first
    /// (render runs several times a second), then act only on a real change
    /// — i.e. an actual mode switch, a rare, deliberate user action.
    ///
    /// A mode without panels of its own leaves the left dock to the open
    /// level's kind ([`crate::extend::LevelKindRegistration::build_panels`]).
    pub(super) fn sync_mode_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use ui::dock::{DockItem, DockPlacement};

        let (mode_id, level_kind) = {
            let state = self.shared_state.read();
            (
                state.editor.tool_mode_registry.selected_id(),
                state
                    .scene
                    .current_scene
                    .as_deref()
                    .and_then(crate::extend::level_kind_for_path),
            )
        };
        let current = (mode_id, level_kind.map(|kind| kind.id));
        if Some(current) == self.applied_mode_layout {
            return;
        }

        let (layout, mode) = {
            let state = self.shared_state.read();
            let layout = state.editor.tool_mode_registry.selected().layout();
            let mode = state.editor.tool_mode_registry.selected().clone_box();
            (layout, mode)
        };

        let mut layout_panels = if let Some(panels) = self.mode_panels.get(&mode_id) {
            panels.clone()
        } else {
            let mut panel_context = crate::tool_modes::ModePanelContext {
                state: self.shared_state.clone(),
                owner: cx.entity().downgrade(),
                window,
                cx,
            };
            let panels = mode.build_panels(&mut panel_context);
            drop(panel_context);
            self.mode_panels.insert(mode_id, panels.clone());
            panels
        };

        if let (true, Some(kind)) = (layout_panels.is_empty(), level_kind) {
            layout_panels = if let Some(panels) = self.level_panels.get(kind.id) {
                panels.clone()
            } else {
                let mut panel_context = crate::tool_modes::ModePanelContext {
                    state: self.shared_state.clone(),
                    owner: cx.entity().downgrade(),
                    window,
                    cx,
                };
                let panels = (kind.build_panels)(&mut panel_context);
                self.level_panels.insert(kind.id, panels.clone());
                panels
            };
        }

        let Some(workspace) = self.workspace.clone() else {
            return;
        };

        let width = px(layout.dock_width.unwrap_or(320.0));

        workspace.update(cx, |ws, cx| {
            let dock_area = ws.dock_area().clone();
            let dock_area_weak = dock_area.downgrade();

            let right_open = dock_area.read(cx).is_dock_open(DockPlacement::Right, cx);
            if right_open != layout.show_right_dock {
                dock_area.update(cx, |da, cx| {
                    da.toggle_dock(DockPlacement::Right, window, cx);
                });
            }

            // The layout owns the left dock's panel set.
            if !layout_panels.is_empty() {
                let item = DockItem::tabs(layout_panels, Some(0), &dock_area_weak, window, cx);
                dock_area.update(cx, |da, cx| {
                    // Give dense tool layouts a generous starting width.
                    da.set_left_dock(item, Some(width), true, window, cx);
                });
            } else {
                let left_open = dock_area.read(cx).is_dock_open(DockPlacement::Left, cx);
                if left_open {
                    dock_area.update(cx, |da, cx| {
                        da.toggle_dock(DockPlacement::Left, window, cx);
                    });
                }
            }
        });

        self.applied_mode_layout = Some(current);
    }
}
