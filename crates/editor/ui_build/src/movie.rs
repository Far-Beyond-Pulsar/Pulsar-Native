//! Movies rendered from an editor: each becomes a job file in its output
//! folder and a render process (this program again, `--render-movie`, so that
//! nothing is compiled), watched by one editor task that shows its progress
//! and can stop it. A render can be run again by hand from its job file.
//!
//! What a movie shows is its maker's: the Sequencer renders sequences, the
//! widget editor animations. Each has its own [`Renders`].

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use editor_task_queue::{
    TaskContext, TaskDescription, TaskDuration, ThreadRole, ThreadSpec, spawn_named,
};
use parking_lot::Mutex;
use pulsar_movie::{MovieJob, Progress};

/// How often a cancel is looked for while the process is silent.
const POLL: Duration = Duration::from_millis(200);
/// Lines of the process's output kept to say why it failed.
const KEPT_LINES: usize = 40;

/// What the render in progress, or the last one, is doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub running: bool,
    /// The entry being rendered, from 1, and how many there are.
    pub entry: usize,
    pub entries: usize,
    /// All of them, 0 to 1.
    pub progress: f32,
    /// The step, in words.
    pub line: String,
    /// The folders finished.
    pub finished: Vec<String>,
    pub error: Option<String>,
    pub cancelled: bool,
}

/// One movie to render.
pub struct Render {
    /// What the task calls it.
    pub name: String,
    /// Where its files go; the job file is written there too, so the job's
    /// own `output` is relative to it.
    pub folder: PathBuf,
    /// Makes the job, off the UI thread.
    pub job: Box<dyn FnOnce() -> Result<MovieJob, String> + Send>,
    /// Runs when the render has ended, told whether it finished: puts the
    /// files where they belong, or cleans up after a cancelled one. `None`
    /// leaves them, for a later run to go on with.
    pub end: Option<End>,
}

pub type End = Box<dyn FnOnce(bool) -> Result<(), String> + Send>;

/// The renders of one editor, which run one after the other.
pub struct Renders {
    /// Whose task it is.
    owner: &'static str,
    status: Mutex<Option<Status>>,
    revision: AtomicU64,
    cancel: AtomicBool,
}

impl Renders {
    pub const fn new(owner: &'static str) -> Self {
        Self {
            owner,
            status: Mutex::new(None),
            revision: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
        }
    }

    pub fn status(&self) -> Status {
        self.status.lock().clone().unwrap_or_default()
    }

    /// Changes whenever [`status`](Self::status) does.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    fn update(&self, change: impl FnOnce(&mut Status)) {
        change(self.status.lock().get_or_insert_with(Status::default));
        self.revision.fetch_add(1, Ordering::AcqRel);
    }

    /// Ask the running render to stop; the task kills the process.
    pub fn cancel(&self) -> bool {
        let running = self.status().running;
        if running {
            self.cancel.store(true, Ordering::Release);
        }
        running
    }

    /// Render `renders`, one after the other, in an editor task.
    pub fn start(&'static self, project: PathBuf, renders: Vec<Render>) -> Result<usize, String> {
        let count = renders.len();
        if count == 0 {
            return Err("there is nothing to render".into());
        }
        {
            let mut status = self.status.lock();
            if status.as_ref().is_some_and(|s| s.running) {
                return Err("a render is already running".into());
            }
            *status = Some(Status {
                running: true,
                entries: count,
                line: "Waiting to start".into(),
                ..Status::default()
            });
        }
        self.cancel.store(false, Ordering::Release);
        self.revision.fetch_add(1, Ordering::AcqRel);
        let title = format!("Render {count} movie{}", if count == 1 { "" } else { "s" });
        editor_task_queue::global().submit(
            TaskDescription::new(title, self.owner, TaskDuration::Long),
            move |ctx| {
                let result = self.run(&ctx, &project, renders);
                let cancelled = self.stopping(&ctx);
                if cancelled {
                    ctx.mark_cancelled();
                }
                self.update(|status| {
                    status.running = false;
                    status.cancelled = cancelled;
                    status.error = result.clone().err().filter(|_| !cancelled);
                    status.line = match (&status.error, cancelled) {
                        (_, true) => "Cancelled".into(),
                        (Some(_), _) => "Failed".into(),
                        (None, _) => "Finished".into(),
                    };
                });
                result
            },
        );
        Ok(count)
    }

    fn stopping(&self, ctx: &TaskContext) -> bool {
        self.cancel.load(Ordering::Acquire) || ctx.is_cancelled()
    }

    /// Say where the renders are.
    fn report(&self, ctx: &TaskContext, index: usize, count: usize, within: f32, line: String) {
        let progress = (index as f32 + within.clamp(0.0, 1.0)) / count as f32;
        ctx.report_progress(progress, line.clone());
        self.update(|status| {
            status.entry = index + 1;
            status.progress = progress;
            status.line = line;
        });
    }

    fn run(&self, ctx: &TaskContext, project: &Path, renders: Vec<Render>) -> Result<(), String> {
        let count = renders.len();
        for (index, render) in renders.into_iter().enumerate() {
            if self.stopping(ctx) {
                break;
            }
            let Render {
                name,
                folder,
                job,
                end,
            } = render;
            ctx.set_phase(format!("Rendering {name}"));
            self.report(ctx, index, count, 0.0, format!("{name}: starting"));
            let rendered = job()
                .and_then(|job| write_job(&folder, &job))
                .and_then(|job| self.render(ctx, project, &job, (index, count), &name));
            let finished = rendered.is_ok() && !self.stopping(ctx);
            let ended = end.map_or(Ok(()), |end| end(finished));
            // Why it failed says more than what could not be cleaned up.
            rendered.and(ended)?;
            if finished {
                let folder = folder.display().to_string();
                self.update(|status| status.finished.push(folder));
            }
        }
        Ok(())
    }

    fn render(
        &self,
        ctx: &TaskContext,
        project: &Path,
        job: &Path,
        (index, count): (usize, usize),
        name: &str,
    ) -> Result<(), String> {
        let mut child: Child = command(project, job)?
            .spawn()
            .map_err(|e| format!("cannot start the render process: {e}"))?;
        let (send, lines) = channel();
        if let Some(out) = child.stdout.take() {
            read_lines("movie-render-out", out, send.clone());
        }
        if let Some(err) = child.stderr.take() {
            read_lines("movie-render-err", err, send.clone());
        }
        drop(send);
        let mut kept: VecDeque<String> = VecDeque::new();
        let mut failed = None;
        let mut finished = false;
        loop {
            if self.stopping(ctx) {
                crate::runner::process_tree::kill_tree(&mut child);
                let _ = child.wait();
                return Ok(());
            }
            let line = match lines.recv_timeout(POLL) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let say = |within: f32, what: String| {
                self.report(ctx, index, count, within, format!("{name}: {what}"));
            };
            match Progress::parse(&line) {
                Some(Progress::Phase { name: phase }) => say(0.0, phase),
                Some(Progress::Started { total, skipped, .. }) => {
                    ctx.info(format!("{name}: {total} frames, {skipped} already done"));
                }
                Some(Progress::Frame { done, total, .. }) => say(
                    done as f32 / total.max(1) as f32,
                    format!("frame {done} of {total}"),
                ),
                Some(Progress::Finished {
                    written, output, ..
                }) => {
                    finished = true;
                    say(1.0, format!("{written} frames written"));
                    ctx.info(format!("{name}: {output}"));
                }
                Some(Progress::Failed { message }) => failed = Some(message),
                None => {
                    if kept.len() == KEPT_LINES {
                        kept.pop_front();
                    }
                    kept.push_back(line);
                }
            }
        }
        let exit = child.wait().map_err(|e| e.to_string())?;
        if let Some(message) = failed {
            return Err(format!("{name}: {message}"));
        }
        if exit.success() && finished {
            return Ok(());
        }
        for line in &kept {
            ctx.error(line);
        }
        Err(format!(
            "{name}: the render process ended ({exit}) without finishing; see the task's log"
        ))
    }
}

/// Write the file of `job` into `folder`; its path.
fn write_job(folder: &Path, job: &MovieJob) -> Result<PathBuf, String> {
    engine_fs::virtual_fs::create_dir_all(folder)
        .map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
    let path = folder.join(format!("{}.job.json", job.name));
    let bytes = serde_json::to_vec_pretty(job).map_err(|e| e.to_string())?;
    engine_fs::virtual_fs::write_file_atomically(&path, &bytes)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// The command that runs this program as a render process over the project.
/// The editor has every plugin and the script VM in it already, so there is
/// nothing to build.
fn command(project: &Path, job: &Path) -> Result<Command, String> {
    let program = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let mut command = Command::new(program);
    command
        .arg("--render-movie")
        .arg(job)
        .current_dir(project)
        .env("RUST_BACKTRACE", "1")
        .env(pulsar_content::PROJECT_ROOT_ENV, project)
        // As Build & Run does: the game reads the project's loose content.
        .env(pulsar_content::EDITOR_RUN_ENV, "1")
        .env(
            "PULSAR_PIPELINE_CACHE",
            project
                .join(".pulsar")
                .join("cache")
                .join("pipeline_cache.bin"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(command)
}

/// Send each line of `pipe` to `lines`, from a thread of its own.
fn read_lines(name: &str, pipe: impl Read + Send + 'static, lines: Sender<String>) {
    spawn_named(
        ThreadSpec::new(name, ThreadRole::Io).owner("ui_build"),
        move || {
            let mut reader = BufReader::new(pipe);
            let mut line = Vec::new();
            // Bytes, so that a line that is not UTF-8 does not end the reading
            // and leave the process blocked on a full pipe.
            while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                if lines.send(text).is_err() {
                    break;
                }
                line.clear();
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_to_render_starts_nothing() {
        static RENDERS: Renders = Renders::new("test");
        assert!(RENDERS.start(PathBuf::from("."), Vec::new()).is_err());
        assert!(!RENDERS.status().running);
        assert!(!RENDERS.cancel());
    }
}
