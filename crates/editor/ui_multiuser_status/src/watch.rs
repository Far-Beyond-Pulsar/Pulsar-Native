//! Following the session record: how every status bar and window that shows the
//! session learns that it changed.

use engine_state::{MultiuserContext, ResourceHandle};
use gpui::{Context, Task};

/// Call `changed` on this view now and after every change of `session`, until
/// the view or the task is dropped. Nothing polls: the task sleeps between
/// changes.
pub fn watch_session<V: 'static>(
    session: ResourceHandle<Option<MultiuserContext>>,
    cx: &mut Context<V>,
    changed: impl Fn(&mut V, &mut Context<V>) + 'static,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            // Listen before looking, so a change made meanwhile is not lost.
            let next = session.changed();
            if this.update(cx, |view, cx| changed(view, cx)).is_err() {
                break;
            }
            next.await;
        }
    })
}

#[cfg(test)]
mod tests {
    use engine_state::{MultiuserParticipant, MultiuserStatus};
    use gpui::{IntoElement, Render, TestAppContext, Window, WindowHandle, div};

    use super::*;
    use crate::{SessionSummary, Tone, session_summary};

    type Session = ResourceHandle<Option<MultiuserContext>>;

    /// A window's status bar: what it showed when it last drew.
    struct Bar {
        session: Session,
        shown: Option<SessionSummary>,
        _watch: Task<()>,
    }

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.shown = Some(session_summary(self.session.read().as_ref()));
            div()
        }
    }

    fn bar(cx: &mut TestAppContext, session: &Session) -> WindowHandle<Bar> {
        let session = session.clone();
        cx.add_window(|_, cx| Bar {
            _watch: watch_session(session.clone(), cx, |_, cx| cx.notify()),
            session,
            shown: None,
        })
    }

    fn shown(cx: &mut TestAppContext, window: &WindowHandle<Bar>) -> SessionSummary {
        cx.run_until_parked();
        window
            .read_with(cx, |bar, _| bar.shown.clone())
            .unwrap()
            .expect("the bar drew")
    }

    fn session_of(names: &[&str]) -> MultiuserContext {
        let members = names
            .iter()
            .enumerate()
            .map(|(id, name)| MultiuserParticipant {
                peer_id: id.to_string(),
                display_name: Some(name.to_string()),
                ..Default::default()
            })
            .collect();
        MultiuserContext::new("port 7777", "", "0", "0")
            .with_status(MultiuserStatus::Connected { relay_mode: None })
            .with_participant_profiles(members)
    }

    #[gpui::test]
    fn two_windows_show_one_session_the_same(cx: &mut TestAppContext) {
        let session = Session::new(None);
        let first = bar(cx, &session);
        assert_eq!(shown(cx, &first).tone, Tone::Off);

        session.set(Some(session_of(&["Ann"])));
        // A window opened during the session starts from what is there.
        let second = bar(cx, &session);
        assert_eq!(shown(cx, &first), shown(cx, &second));
        assert_eq!(shown(cx, &second).members.len(), 1);

        session.set(Some(session_of(&["Ann", "Bob"])));
        let now = shown(cx, &first);
        assert_eq!(now, shown(cx, &second));
        assert_eq!(now.members.len(), 2);
        assert!(now.detail.contains("2 members"), "{}", now.detail);

        session.set(None);
        assert_eq!(shown(cx, &first).tone, Tone::Off);
        assert_eq!(shown(cx, &second).tone, Tone::Off);
    }
}
