//! How a kind of level is viewed when it is played: a 2D world is looked at
//! straight on through an orthographic camera, not flown through in
//! perspective. The kernel names no kind: the plugin that brings a level kind
//! (a file extension) registers its [`LevelView`], and a game host asks
//! [`level_view_for`] for the level it loaded.

/// The default view of the levels with one file extension.
pub struct LevelView {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// The level files it applies to, without the dot (`"level2d"`).
    pub extension: &'static str,
    /// Half the visible height in metres, as the orthographic view starts.
    pub orthographic_half_height: f32,
}

impl pulsar_plugins::Contribution for LevelView {
    const CATEGORY: &'static str = "scene.level_view";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.extension.to_owned()
    }

    fn label(&self) -> String {
        format!("Default view of `.{}` levels", self.extension)
    }
}

pulsar_plugins::registration!(LevelView);

/// Half the visible height of the orthographic view the level at `path` is
/// played through, or `None` for a level played in perspective (the default).
pub fn level_view_for(path: &str) -> Option<f32> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    pulsar_plugins::registered::<LevelView>()
        .find(|view| {
            name.len() > view.extension.len() + 1
                && name.ends_with(view.extension)
                && name[..name.len() - view.extension.len()].ends_with('.')
        })
        .map(|view| view.orthographic_half_height)
}
