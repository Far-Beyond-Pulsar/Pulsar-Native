//! One shared tick for periodic UI refreshes.
//!
//! A view that polls something on its own timer redraws the window whenever its
//! timer happens to fire, so a handful of such views redraw it many times a
//! second, each time for one small change. Views subscribed here are instead
//! run from one timer: every subscriber due on a tick runs inside the same
//! `App` update, so their notifications cause one redraw.
//!
//! ```ignore
//! self._tick = ui_common::ui_tick::every(Duration::from_millis(100), cx, |this, cx| {
//!     if this.sample() {
//!         cx.notify(); // only when what is shown changed
//!     }
//! });
//! ```
//!
//! Periods are whole multiples of [`TICK`] (rounded up), counted from the same
//! tick number, so a 200 ms subscriber always runs together with the 100 ms
//! ones. Drop the returned [`UiTick`] to stop; the timer itself stops once
//! nothing is subscribed.
//!
//! For work that must not wait for a redraw boundary and never notifies (for
//! example sampling counters), use a timer of your own.

use std::rc::{Rc, Weak};
use std::time::Duration;

use gpui::{App, AsyncApp, Context, Global};

/// The shortest period, and the step every period is a multiple of.
pub const TICK: Duration = Duration::from_millis(100);

/// Keeps a subscription alive; dropping it unsubscribes.
#[must_use = "dropping it stops the refresh"]
pub struct UiTick(#[expect(dead_code)] Rc<()>);

struct Subscriber {
    /// Runs every this many ticks.
    every: u64,
    handle: Weak<()>,
    /// Returns whether to keep the subscription.
    run: Box<dyn FnMut(&mut App) -> bool>,
}

#[derive(Default)]
struct Ticker {
    subscribers: Vec<Subscriber>,
    ticks: u64,
    running: bool,
}

impl Global for Ticker {}

/// Run `tick` on the view every `period` (rounded up to a multiple of
/// [`TICK`]), together with every other subscriber due then, until the view is
/// dropped or the returned [`UiTick`] is.
pub fn every<V: 'static>(
    period: Duration,
    cx: &mut Context<V>,
    mut tick: impl FnMut(&mut V, &mut Context<V>) + 'static,
) -> UiTick {
    let view = cx.weak_entity();
    let handle = Rc::new(());
    let subscriber = Subscriber {
        every: ticks_in(period),
        handle: Rc::downgrade(&handle),
        run: Box::new(move |cx: &mut App| view.update(cx, |view, cx| tick(view, cx)).is_ok()),
    };
    let app: &mut App = cx;
    let ticker = app.default_global::<Ticker>();
    ticker.subscribers.push(subscriber);
    if !std::mem::replace(&mut ticker.running, true) {
        app.spawn(async move |cx: &mut AsyncApp| loop {
            cx.background_executor().timer(TICK).await;
            if !cx.update(run_due) {
                break;
            }
        })
        .detach();
    }
    UiTick(handle)
}

fn ticks_in(period: Duration) -> u64 {
    (period.as_nanos().div_ceil(TICK.as_nanos()) as u64).max(1)
}

/// Run the subscribers due on the next tick. Returns whether any are left.
fn run_due(cx: &mut App) -> bool {
    let ticker = cx.default_global::<Ticker>();
    ticker.ticks += 1;
    let now = ticker.ticks;
    // Taken out while they run: a subscriber may subscribe another.
    let mut subscribers = std::mem::take(&mut ticker.subscribers);
    subscribers.retain_mut(|subscriber| {
        if subscriber.handle.upgrade().is_none() {
            return false;
        }
        !now.is_multiple_of(subscriber.every) || (subscriber.run)(cx)
    });
    let ticker = cx.default_global::<Ticker>();
    subscribers.append(&mut ticker.subscribers);
    ticker.subscribers = subscribers;
    ticker.running = !ticker.subscribers.is_empty();
    ticker.running
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};

    #[derive(Default)]
    struct Counter {
        runs: u32,
        tick: Option<UiTick>,
    }

    fn counter(cx: &mut TestAppContext, period: Duration) -> gpui::Entity<Counter> {
        cx.update(|cx| {
            cx.new(|cx| {
                let mut counter = Counter::default();
                counter.tick = Some(every(period, cx, |counter: &mut Counter, _| {
                    counter.runs += 1
                }));
                counter
            })
        })
    }

    fn advance(cx: &mut TestAppContext) {
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
    }

    #[test]
    fn periods_round_up_to_whole_ticks() {
        assert_eq!(ticks_in(Duration::from_millis(1)), 1);
        assert_eq!(ticks_in(TICK), 1);
        assert_eq!(ticks_in(Duration::from_millis(250)), 3);
        assert_eq!(ticks_in(Duration::from_millis(500)), 5);
    }

    #[gpui::test]
    fn subscribers_share_the_tick_and_stop_when_dropped(cx: &mut TestAppContext) {
        let fast = counter(cx, TICK);
        let slow = counter(cx, TICK * 2);
        cx.run_until_parked();
        let runs = |cx: &mut TestAppContext| cx.read(|cx| (fast.read(cx).runs, slow.read(cx).runs));
        advance(cx);
        assert_eq!(runs(cx), (1, 0));
        advance(cx);
        assert_eq!(runs(cx), (2, 1), "both ran on the second tick");

        fast.update(cx, |fast, _| fast.tick = None);
        advance(cx);
        advance(cx);
        assert_eq!(runs(cx), (2, 2));

        // With nothing subscribed the timer stops; a new one starts it again.
        slow.update(cx, |slow, _| slow.tick = None);
        advance(cx);
        advance(cx);
        assert!(!cx.read(|cx| cx.global::<Ticker>().running));
        let again = counter(cx, TICK);
        cx.run_until_parked();
        advance(cx);
        assert_eq!(cx.read(|cx| again.read(cx).runs), 1);
    }
}
