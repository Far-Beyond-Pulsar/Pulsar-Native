use super::*;
use editor_task_queue::{TaskDescription, TaskDuration};
use ui_common::tokens;

impl AgentChatPanel {
    pub(super) fn watch_chat_avatar(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = engine_state::EngineContext::global() else {
            return;
        };
        let profile = engine
            .store
            .get_or_init::<Option<engine_state::AuthProfile>>();
        self.avatar_watch = Some(cx.spawn(async move |panel, cx| loop {
            let changed = profile.changed();
            if cx
                .update(|cx| panel.update(cx, |this, cx| this.sync_chat_avatar(cx)))
                .is_err()
            {
                break;
            }
            changed.await;
        }));
    }

    pub(super) fn sync_chat_avatar(&mut self, cx: &mut Context<Self>) {
        let engine = engine_state::EngineContext::global();
        let url = engine
            .and_then(|engine| engine.auth_profile())
            .and_then(|profile| profile.avatar_url);
        if url == self.avatar_url {
            return;
        }
        self.avatar_image = None;
        self.avatar_url = url;
        cx.notify();
        let Some(url) = self.avatar_url.clone() else {
            return;
        };
        let Some(engine) = engine else { return };
        let cache = engine
            .store
            .get_or_init::<ui_multiuser_status::AvatarCache>();
        if let Some(image) = cache
            .read()
            .get(&url)
            .filter(|image| image.frame_count() > 0)
        {
            self.avatar_image = Some(image);
            return;
        }
        let (tx, rx) = smol::channel::bounded(1);
        let fetch_url = url.clone();
        editor_task_queue::global().submit(
            TaskDescription::new("Load GitHub chat avatar", "AI chat", TaskDuration::Short),
            move |_| {
                let image = ui_multiuser_status::fetch_avatar_image(&fetch_url);
                if let Ok(image) = image.as_ref() {
                    cache.read().insert(fetch_url, image.clone());
                }
                let _ = tx.try_send(image.as_ref().ok().cloned());
                image.map(|_| ()).map_err(|error| error.to_string())
            },
        );
        cx.spawn(async move |panel, cx| {
            if let Ok(image) = rx.recv().await {
                let _ = cx.update(|cx| {
                    panel.update(cx, |this, cx| {
                        if this.avatar_url.as_deref() == Some(url.as_str()) {
                            this.avatar_image = image;
                            cx.notify();
                        }
                    })
                });
            }
        })
        .detach();
    }

    pub(super) fn render_chat_avatar(&self, is_user: bool, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .size(px(32.))
            .debug_selector(move || {
                if is_user {
                    "agent-chat-user-avatar".into()
                } else {
                    "agent-chat-bot-avatar".into()
                }
            })
            .flex_none()
            .justify_center()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .overflow_hidden()
            .child(match (is_user, self.avatar_image.as_ref()) {
                (true, Some(image)) => img(ImageSource::Render(image.clone()))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                _ => Icon::new(if is_user {
                    IconName::User
                } else {
                    IconName::Bot
                })
                .size(tokens::ICON_BAR)
                .into_any_element(),
            })
    }
}
