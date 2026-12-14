//! Editor entry point for the EngineFS path picker.

pub use engine_fs::picker::{Options, Scope, Selection};
use gpui::{App, Global};
use std::{future::Future, path::PathBuf};

pub type Completion = Box<dyn FnOnce(Option<Vec<PathBuf>>)>;
pub type Open = fn(&str, Options, Completion, &mut App) -> anyhow::Result<()>;

struct Picker(Open);
impl Global for Picker {}

pub fn install(open: Open, cx: &mut App) {
    cx.set_global(Picker(open));
}

/// Open a picker and await the chosen paths. Closing or cancelling the window
/// resolves to `None`.
pub fn pick(
    title: &str,
    options: Options,
    cx: &mut App,
) -> impl Future<Output = Option<Vec<PathBuf>>> + use<> {
    let (send, receive) = smol::channel::bounded(1);
    let completion = Box::new(move |paths| {
        let _ = send.try_send(paths);
    });
    let result = cx
        .try_global::<Picker>()
        .map(|picker| picker.0)
        .ok_or_else(|| anyhow::anyhow!("EngineFS picker was not installed"))
        .and_then(|open| open(title, options, completion, cx));
    if let Err(error) = result {
        tracing::warn!(%error, "Could not open the file picker");
    }
    async move { receive.recv().await.ok().flatten() }
}
