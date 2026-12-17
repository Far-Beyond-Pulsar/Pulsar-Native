//! Sharing the open level: the scene session (`ui_level_editor::core::collab`)
//! rides the relay session this window holds, so one window starts, joins and
//! ends everything: chat, file sync and the live level.
//!
//! A host shares with one button; each guest is offered the level and joins
//! with one button (joining replaces the guest's open level, so it is never
//! done unasked). The relay carries the frames opaquely as
//! `ClientMessage::CollabFrame`; an empty frame from the host is the offer
//! ("a level is shared"), a `-` frame withdraws it.

use std::time::Duration;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use collab::Lane;
use futures::StreamExt as _;
use gpui::*;
use ui_level_editor::core::collab as scene;

use crate::net::multiuser::ClientMessage;
use crate::screen::MultiplayerWindow;

/// What this window knows about the scene session besides the editor's own status.
#[derive(Default)]
pub(crate) struct SceneShare {
    /// The relay link of a session shared over the relay (none when direct).
    pub link: Option<scene::relay::RelayLink>,
    /// The host has offered its level (guests).
    pub offered: bool,
    /// The last thing that went wrong.
    pub error: Option<String>,
    /// Repaints while a scene session is open, so its status stays current.
    pub ticker: Option<Task<()>>,
    /// Sends what the session writes; ends with the session.
    pub sender: Option<Task<()>>,
}

impl MultiplayerWindow {
    /// The open level editor's state, or why there is none.
    fn scene_editor() -> Result<std::sync::Arc<parking_lot::RwLock<ui_level_editor::LevelEditorState>>, String> {
        ui_level_editor::ai_sessions::find_editor(None)
    }

    /// The scene session's status, if one is open.
    pub(crate) fn scene_status(&self) -> Option<scene::Status> {
        let state = Self::scene_editor().ok()?;
        let state = state.read();
        scene::status(&state)
    }

    fn start_scene_ticker(&mut self, cx: &mut Context<Self>) {
        if self.scene.ticker.is_some() {
            return;
        }
        self.scene.ticker = Some(cx.spawn(async move |this, cx| {
            let mut shown: Option<scene::Status> = None;
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let keep = cx
                    .update(|cx| {
                        this.update(cx, |this, cx| {
                            let now = this.scene_status();
                            if now != shown {
                                shown = now.clone();
                                cx.notify();
                            }
                            now.is_some() || this.scene.offered
                        })
                        .unwrap_or(false)
                    });
                if !keep {
                    cx.update(|cx| {
                        let _ = this.update(cx, |this, _| this.scene.ticker = None);
                    });
                    break;
                }
            }
        }));
    }

    /// A link whose sends go out through the relay client as `CollabFrame`s.
    fn relay_link(&mut self, cx: &mut Context<Self>) -> Option<scene::relay::RelayLink> {
        let client = self.client.clone()?;
        let session_id = self.active_session.as_ref()?.session_id.clone();
        let peer_id = self.current_peer_id.clone()?;
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ClientMessage>();
        self.scene.sender = Some(cx.spawn(async move |_this, _cx| {
            while let Some(message) = rx.next().await {
                let _ = client.read().await.send(message).await;
            }
        }));
        let send: scene::relay::Send3 = std::sync::Arc::new(move |to, lane, bytes| {
            let _ = tx.unbounded_send(ClientMessage::CollabFrame {
                session_id: session_id.clone(),
                peer_id: peer_id.clone(),
                to_peer_id: to,
                lane: if lane == Lane::Reliable { 0 } else { 1 },
                data: B64.encode(bytes),
            });
        });
        Some(scene::relay::RelayLink::new(send))
    }

    /// Tell `to` (everyone when `None`) whether a level is on offer.
    fn send_offer(&self, to: Option<String>, on: bool, cx: &mut Context<Self>) {
        let (Some(client), Some(session), Some(peer_id)) = (self.client.clone(), self.active_session.as_ref(), self.current_peer_id.clone()) else {
            return;
        };
        let message = ClientMessage::CollabFrame {
            session_id: session.session_id.clone(),
            peer_id,
            to_peer_id: to,
            lane: 0,
            data: if on { String::new() } else { "-".to_string() },
        };
        cx.spawn(async move |_this, _cx| {
            let _ = client.read().await.send(message).await;
        })
        .detach();
    }

    /// Host: share the open level with everyone in the session.
    pub(crate) fn share_open_level(&mut self, cx: &mut Context<Self>) {
        self.scene.error = None;
        let Some(token) = self.active_session.as_ref().map(|s| s.join_token.clone()) else { return };
        let endpoint = self.active_session.as_ref().map(|s| s.session_id.clone()).unwrap_or_default();
        let result = Self::scene_editor().and_then(|state| {
            let link = self.relay_link(cx).ok_or("Not connected to the session")?;
            scene::host_over_relay(&mut state.write(), &link, &endpoint, &token)?;
            self.scene.link = Some(link);
            Ok(())
        });
        match result {
            Ok(()) => {
                self.send_offer(None, true, cx);
                self.start_scene_ticker(cx);
            }
            Err(e) => self.scene.error = Some(e),
        }
        cx.notify();
    }

    /// Guest: join the level the host shares (replaces the open level).
    pub(crate) fn join_shared_level(&mut self, cx: &mut Context<Self>) {
        self.scene.error = None;
        let Some(token) = self.active_session.as_ref().map(|s| s.join_token.clone()) else { return };
        let endpoint = self.active_session.as_ref().map(|s| s.session_id.clone()).unwrap_or_default();
        let name = self.current_peer_identity().and_then(|i| i.display_name).unwrap_or_else(|| "editor".to_string());
        let result = Self::scene_editor().and_then(|state| {
            let link = self.relay_link(cx).ok_or("Not connected to the session")?;
            scene::join_over_relay(&mut state.write(), &link, &endpoint, &name, &token)?;
            self.scene.link = Some(link);
            Ok(())
        });
        if let Err(e) = result {
            self.scene.error = Some(e);
        } else {
            self.start_scene_ticker(cx);
        }
        cx.notify();
    }

    /// Host or guest over a direct connection (LAN), without a relay.
    pub(crate) fn host_direct(&mut self, cx: &mut Context<Self>) {
        self.scene.error = None;
        let port = self.server_address_input.read(cx).text().to_string().trim().rsplit(':').next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(7777);
        let token = self.session_password_input.read(cx).text().to_string();
        match Self::scene_editor().and_then(|state| scene::host(&mut state.write(), port, Some(token))) {
            Ok(_) => self.start_scene_ticker(cx),
            Err(e) => self.scene.error = Some(e),
        }
        cx.notify();
    }

    pub(crate) fn join_direct(&mut self, cx: &mut Context<Self>) {
        self.scene.error = None;
        let address = self.server_address_input.read(cx).text().to_string();
        let token = self.session_password_input.read(cx).text().to_string();
        let name = self.current_peer_identity().and_then(|i| i.display_name).unwrap_or_else(|| "editor".to_string());
        match Self::scene_editor().and_then(|state| scene::join(&mut state.write(), &address, &token, &name)) {
            Ok(()) => self.start_scene_ticker(cx),
            Err(e) => self.scene.error = Some(e),
        }
        cx.notify();
    }

    /// Stop sharing / leave the shared level (the relay session stays).
    pub(crate) fn stop_scene(&mut self, cx: &mut Context<Self>) {
        let was_host = self.scene_status().is_some_and(|s| s.host);
        if let Ok(state) = Self::scene_editor() {
            scene::leave(&mut state.write());
        }
        if let Some(link) = self.scene.link.take() {
            link.close();
        }
        self.scene.sender = None;
        if was_host && self.active_session.is_some() {
            self.send_offer(None, false, cx);
        }
        cx.notify();
    }

    /// The session ended (disconnected, kicked): the scene session goes too.
    pub(crate) fn end_scene_with_session(&mut self) {
        if let Some(link) = self.scene.link.take() {
            link.close();
            if let Ok(state) = Self::scene_editor() {
                scene::leave(&mut state.write());
            }
        }
        self.scene.sender = None;
        self.scene.offered = false;
    }

    /// A `CollabFrame` arrived.
    pub(crate) fn scene_frame(&mut self, from: &str, data: &str, cx: &mut Context<Self>) {
        if data.is_empty() || data == "-" {
            // The host's offer, or its withdrawal.
            self.scene.offered = data.is_empty();
            if self.scene.offered {
                self.start_scene_ticker(cx);
            }
            cx.notify();
            return;
        }
        let Some(link) = &self.scene.link else { return };
        match B64.decode(data) {
            Ok(bytes) => link.push_frame(from, bytes),
            Err(e) => tracing::debug!("a shared-editing frame did not decode: {e}"),
        }
    }

    /// A peer left the relay session.
    pub(crate) fn scene_peer_left(&mut self, peer: &str) {
        if let Some(link) = &self.scene.link {
            link.peer_left(peer);
        }
    }

    /// A peer joined: if we share a level, offer it to them.
    pub(crate) fn scene_peer_joined(&mut self, peer: &str, cx: &mut Context<Self>) {
        if self.scene_status().is_some_and(|s| s.host) && self.scene.link.is_some() {
            self.send_offer(Some(peer.to_string()), true, cx);
        }
    }
}
