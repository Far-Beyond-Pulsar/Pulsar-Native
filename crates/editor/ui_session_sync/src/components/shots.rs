//! PNGs of every state of the join screen at two window sizes, with real fonts
//! and icons, when `PULSAR_SYNC_SHOTS` names a folder and a GPU adapter is
//! available.

use std::path::PathBuf;

use engine_fs::sync_plan::Choice;
use gpui::headless::HeadlessWindow;

use super::*;
use crate::utils::backend::{SessionIdentity, SyncProgress};

const SIZES: [(f32, f32); 2] = [(1100., 760.), (760., 560.)];

struct Shots {
    cx: TestAppContext,
    dir: PathBuf,
}

impl Shots {
    /// Open the screen at `size`, wait for `until`, adjust, and save it.
    fn take(
        &mut self,
        name: &str,
        fake: FakeJoinBackend,
        until: impl Fn(&JoinScreen) -> bool,
        adjust: impl Fn(&mut JoinScreen, &mut gpui::Context<JoinScreen>),
    ) {
        let fake = Arc::new(fake);
        for (w, h) in SIZES {
            eprintln!("shot {name} {w}x{h}");
            let screen = open_at(&mut self.cx, fake.clone(), w, h);
            let headless =
                HeadlessWindow::attach(screen.handle, &mut self.cx).expect("a GPU adapter");
            wait(&mut self.cx, &screen, &until);
            screen.screen.update(&mut self.cx, |s, cx| {
                adjust(s, cx);
                cx.notify();
            });
            // A selection made by `adjust` reads its diff on a task.
            wait(&mut self.cx, &screen, |s| {
                s.phase != Phase::Review || review(s)
            });
            for _ in 0..3 {
                headless.draw(&mut self.cx, true);
            }
            let _ = headless.settle(&mut self.cx);
            let (width, height) = headless.size();
            std::fs::create_dir_all(&self.dir).unwrap();
            image::RgbaImage::from_raw(width, height, headless.presented())
                .expect("frame size")
                .save(
                    self.dir
                        .join(format!("{name}-{}x{}.png", w as u32, h as u32)),
                )
                .unwrap();
        }
    }
}

fn sample() -> FakeJoinBackend {
    FakeJoinBackend::sample(format::now_ms())
}

fn first_connect(fake: FakeJoinBackend) -> FakeJoinBackend {
    *fake.mode.lock() = None;
    fake
}

fn long_paths() -> FakeJoinBackend {
    let now = format::now_ms();
    let deep = "assets/environment/biomes/temperate_forest/vegetation/trees/european_beech/\
                impostor_atlases/very_old_specimen_with_a_very_long_descriptive_name_v27_final.png";
    let fake = FakeJoinBackend::new().file(
        deep,
        Some(b"a"),
        Some((b"host", now - 60_000)),
        Some((b"mine", now - 120_000)),
    );
    *fake.identity.lock() = SessionIdentity {
        project: "A project with an unreasonably long name that goes on and on and on".into(),
        host: "Maximiliana Konstantinopoulou-Vandenberghe of the Art Department".into(),
        you: "Bartholomew Featherstonehaugh-Wriothesley".into(),
        you_color: 0xe5484d,
    };
    fake
}

fn many() -> FakeJoinBackend {
    let now = format::now_ms();
    (0..10_000).fold(FakeJoinBackend::new(), |fake, i| {
        fake.file(
            &format!("assets/foliage/cell_{:02}/instance_{i:05}.bin", i % 64),
            Some(b"a"),
            Some((b"host", now - 60_000)),
            Some((b"mine", now - 120_000)),
        )
    })
}

fn choose_mode(s: &JoinScreen) -> bool {
    s.phase == Phase::ChooseMode
}

fn review(s: &JoinScreen) -> bool {
    s.phase == Phase::Review && (s.selected.is_none() || !matches!(s.detail, Detail::Loading))
}

#[test]
fn join_screen_screenshots() {
    let Some(dir) = std::env::var_os("PULSAR_SYNC_SHOTS").map(PathBuf::from) else {
        return;
    };
    let cx = TestAppContext::with_real_text_system().with_assets(ui::assets::Assets);
    let mut shots = Shots { cx, dir };
    let keep = |_: &mut JoinScreen, _: &mut gpui::Context<JoinScreen>| {};
    let phase = |to: Phase| {
        move |s: &mut JoinScreen, _: &mut gpui::Context<JoinScreen>| s.phase = to.clone()
    };

    shots.take("first-connect", first_connect(sample()), choose_mode, keep);
    shots.take(
        "first-connect-merge",
        first_connect(sample()),
        choose_mode,
        |s, _| s.picked = SyncMode::Merge,
    );
    shots.take(
        "first-connect-empty",
        first_connect(FakeJoinBackend::new()),
        choose_mode,
        keep,
    );
    shots.take(
        "first-connect-10k",
        first_connect(many()),
        choose_mode,
        keep,
    );
    shots.take(
        "first-connect-long",
        first_connect(long_paths()),
        choose_mode,
        keep,
    );
    shots.take("conflicts", sample(), review, |s, cx| {
        let model = s.model().unwrap();
        let index = (0..model.len())
            .find(|&i| model.step(i).path == "src/game.rs")
            .unwrap();
        s.select(index, cx);
    });
    shots.take("conflicts-binary", sample(), review, keep);
    shots.take("everything-resolved", sample(), review, |s, cx| {
        s.choose_all(Some(Choice::Newer), cx);
        s.show_tab(Tab::Everything, cx);
    });
    shots.take("review-long", long_paths(), review, keep);
    shots.take("review-10k", many(), review, |s, cx| {
        s.show_tab(Tab::Everything, cx)
    });
    shots.take("matching", FakeJoinBackend::new(), review, keep);
    shots.take("comparing", sample(), review, phase(Phase::Comparing));
    shots.take(
        "syncing",
        sample(),
        review,
        phase(Phase::Applying(SyncProgress {
            files_done: 1_204,
            files_total: 3_480,
            bytes_done: 812_000_000,
            bytes_total: 2_400_000_000,
            current: "assets/environment/biomes/temperate_forest/vegetation/beech_bark_4k.png"
                .into(),
        })),
    );
    shots.take(
        "failed",
        sample(),
        review,
        phase(Phase::Failed(
            "The host went away: connection reset by peer".into(),
        )),
    );
    shots.take("done", sample(), review, phase(Phase::Done));
    shots.take("left", sample(), review, phase(Phase::Left));
}
