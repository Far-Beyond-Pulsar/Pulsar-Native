//! A pick split from the world it was asked of: what the ray may hit, gathered
//! under the scene lock, and the ray tests, which may read geometry from the
//! disk and so run on a thread that may wait ([`crate::scene::pick::RayTest`]).

use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::Duration;

use crate::scene::pick::DeferredRayTest;
use pulsar_solids::Leg;

/// An object the ray may hit.
pub(super) struct Candidate {
    pub id: String,
    /// Loses a tie with an object at the same distance (a duplicate starts on
    /// its source, and the selected one stays picked).
    pub yields: bool,
    /// Distance to its bounds: nothing of it is nearer.
    pub bounds: f32,
    /// The nearest hit already known.
    pub hit: Option<f32>,
    /// The nearest hit of a coarse structure only ([`crate::scene::pick::RayTest::Coarse`]): it
    /// counts when no object has a surface hit.
    pub coarse: Option<f32>,
    /// What is still to test, on a thread that may wait.
    pub tests: Vec<DeferredRayTest>,
}

impl Candidate {
    /// What a ray that is `leg` there hits of it, by the distance along the
    /// whole ray: `None` when the leg ends before the object.
    pub fn on(self, leg: &Leg) -> Option<Self> {
        let leg = *leg;
        Some(Self {
            bounds: leg.along(self.bounds)?,
            hit: self.hit.and_then(|at| leg.along(at)),
            coarse: self.coarse.and_then(|at| leg.along(at)),
            tests: self
                .tests
                .into_iter()
                .map(|test| -> DeferredRayTest {
                    Box::new(move || test().and_then(|at| leg.along(at)))
                })
                .collect(),
            ..self
        })
    }
}

/// The first object a ray hits.
#[derive(Clone, Debug, PartialEq)]
pub struct PickedObject {
    pub id: String,
    /// World distance along the ray.
    pub distance: f32,
}

/// The objects a ray may hit (`SceneInteraction::pick_query`).
#[derive(Default)]
pub struct PickQuery {
    pub(super) candidates: Vec<Candidate>,
}

impl PickQuery {
    /// Whether [`Self::resolve`] may read from the disk.
    pub fn may_wait(&self) -> bool {
        self.candidates.iter().any(|c| !c.tests.is_empty())
    }

    /// The nearest object hit; of several at one distance, the one that does
    /// not yield, then the lowest id. An object met only by its coarse
    /// structure is the answer only when no surface is met.
    pub fn resolve(mut self) -> Option<PickedObject> {
        // Nearest bounds first: geometry behind a hit is never read.
        self.candidates
            .sort_by(|a, b| a.bounds.total_cmp(&b.bounds));
        // (coarse, distance, yields, id): a surface hit sorts before any coarse one.
        let mut best: Option<(bool, f32, bool, String)> = None;
        for candidate in self.candidates {
            if best
                .as_ref()
                .is_some_and(|(coarse, at, ..)| !coarse && candidate.bounds > *at)
            {
                break;
            }
            let valid = |at: &f32| at.is_finite() && *at >= 0.0;
            let surface = candidate
                .tests
                .into_iter()
                .filter_map(|test| test())
                .chain(candidate.hit)
                .filter(valid)
                .min_by(f32::total_cmp);
            let found = match (surface, candidate.coarse.filter(valid)) {
                (Some(at), _) => (false, at, candidate.yields, candidate.id),
                (None, Some(at)) => (true, at, candidate.yields, candidate.id),
                (None, None) => continue,
            };
            let nearer = best.as_ref().is_none_or(|best| {
                found
                    .0
                    .cmp(&best.0)
                    .then_with(|| found.1.total_cmp(&best.1))
                    .then_with(|| found.2.cmp(&best.2))
                    .then_with(|| found.3.cmp(&best.3))
                    .is_lt()
            });
            if nearer {
                best = Some(found);
            }
        }
        best.map(|(_, distance, _, id)| PickedObject { id, distance })
    }

    /// Answers without keeping the calling thread from its frame: at once when
    /// nothing has to be read, else from the pick thread, waited for just long
    /// enough for geometry that is in memory. `Err` is the answer still to come.
    pub fn resolve_soon(self) -> Result<Option<PickedObject>, PendingPick> {
        if !self.may_wait() {
            return Ok(self.resolve());
        }
        let (answer, pending) = mpsc::channel();
        let job: Job = Box::new(move || {
            let _ = answer.send(self.resolve());
        });
        if let Err(mpsc::SendError(job)) = pick_thread().send(job) {
            // The thread could not be started: better late than no answer.
            job();
        }
        let pending = PendingPick(pending);
        match pending.0.recv_timeout(Duration::from_millis(1)) {
            Ok(answer) => Ok(answer),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(pending),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
        }
    }
}

/// A pick whose geometry is being read.
pub struct PendingPick(mpsc::Receiver<Option<PickedObject>>);

impl PendingPick {
    /// The answer, once there is one.
    pub fn poll(&self) -> Option<Option<PickedObject>> {
        match self.0.try_recv() {
            Ok(answer) => Some(answer),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(None),
        }
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// The thread ray tests wait for the disk on, started by the first.
fn pick_thread() -> &'static mpsc::Sender<Job> {
    static THREAD: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    THREAD.get_or_init(|| {
        let (jobs, queue) = mpsc::channel::<Job>();
        let spec = editor_task_queue::ThreadSpec::new(
            "Viewport picking",
            editor_task_queue::ThreadRole::Service,
        )
        .owner("engine_backend");
        let started = editor_task_queue::spawn_thread(spec, move || {
            for job in queue {
                job();
            }
        });
        if let Err(error) = started {
            tracing::error!("the picking thread did not start: {error}");
        }
        jobs
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn candidate(id: &str, bounds: f32, hit: Option<f32>) -> Candidate {
        Candidate {
            id: id.into(),
            yields: true,
            bounds,
            hit,
            coarse: None,
            tests: Vec::new(),
        }
    }

    #[test]
    fn the_nearest_hit_wins_and_geometry_behind_it_is_not_read() {
        let read = Arc::new(AtomicUsize::new(0));
        let test = |at: Option<f32>| -> Vec<DeferredRayTest> {
            let read = read.clone();
            vec![Box::new(move || {
                read.fetch_add(1, Ordering::Relaxed);
                at
            })]
        };
        let query = PickQuery {
            candidates: vec![
                Candidate {
                    tests: test(Some(30.0)),
                    ..candidate("behind", 20.0, None)
                },
                Candidate {
                    tests: test(Some(5.0)),
                    ..candidate("near", 1.0, None)
                },
                Candidate {
                    tests: test(None),
                    ..candidate("missed", 0.5, None)
                },
            ],
        };
        assert!(query.may_wait());
        let picked = query.resolve().unwrap();
        assert_eq!((picked.id.as_str(), picked.distance), ("near", 5.0));
        assert_eq!(read.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_tie_goes_to_the_one_that_does_not_yield_then_to_the_lowest_id() {
        let tied = |ids: [(&str, bool); 2]| {
            let candidates = ids
                .map(|(id, yields)| Candidate {
                    yields,
                    ..candidate(id, 1.0, Some(2.0))
                })
                .into();
            PickQuery { candidates }.resolve().unwrap().id
        };
        assert_eq!(tied([("a", true), ("b", false)]), "b");
        assert_eq!(tied([("b", true), ("a", true)]), "a");
    }

    #[test]
    fn a_surface_wins_over_a_coarse_hit_however_near_and_coarse_alone_is_taken() {
        let coarse = |id: &str, at: f32| Candidate {
            coarse: Some(at),
            ..candidate(id, at, None)
        };
        let query = PickQuery {
            candidates: vec![coarse("forest", 0.0), candidate("house", 40.0, Some(45.0))],
        };
        assert_eq!(query.resolve().unwrap().id, "house");
        let query = PickQuery {
            candidates: vec![coarse("far", 9.0), coarse("near", 2.0)],
        };
        assert_eq!(query.resolve().unwrap().id, "near");
    }

    #[test]
    fn a_slow_read_does_not_hold_the_caller_and_its_answer_arrives() {
        let (release, held) = mpsc::channel::<()>();
        let test: DeferredRayTest = Box::new(move || {
            let _ = held.recv();
            Some(3.0)
        });
        let query = PickQuery {
            candidates: vec![Candidate {
                tests: vec![test],
                ..candidate("slow", 1.0, None)
            }],
        };
        let Err(pending) = query.resolve_soon() else {
            panic!("the read has not finished");
        };
        assert!(pending.poll().is_none());
        release.send(()).unwrap();
        let answer = loop {
            if let Some(answer) = pending.poll() {
                break answer;
            }
            std::thread::yield_now();
        };
        assert_eq!(answer.unwrap().distance, 3.0);
    }
}
