//! Running a case: its executable from the build (however the plugins were
//! linked: the run only needs the build's library folders and the
//! toolchain's on its library path), in a folder of its own, through the
//! machine's GPU lock when one is given, killed past its time limit.

use crate::manifest::Found;
use crate::Result;
use engine_fs::virtual_fs;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Where and how cases run.
pub struct Context {
    pub repo: PathBuf,
    /// `<target>/<profile>`: the executables and the shared libraries.
    pub build: PathBuf,
    /// Executables from here instead (a kept baseline's folder).
    pub exe_dir: Option<PathBuf>,
    /// The toolchain's runtime libraries (`std` is linked dynamically).
    pub toolchain_lib: Option<PathBuf>,
    /// A GPU lock script (`<script> <who> <command...>`) and the shell that
    /// runs it.
    pub lock: Option<(PathBuf, PathBuf, String)>,
    /// `KEY=VALUE` set on every case after its own environment.
    pub extra_env: Vec<(String, String)>,
    /// Persistent working folders, a case each (bake and pipeline caches).
    pub cache: PathBuf,
}

/// How a run ended.
pub struct Ran {
    /// The exit code; `None` when it was killed or did not start.
    pub code: Option<i32>,
    /// From its first output (not the lock's waiting lines) to its exit.
    pub seconds: f64,
    pub log: String,
}

impl Context {
    pub fn exe(&self, found: &Found) -> PathBuf {
        let name = format!("{}{}", found.case.exe, std::env::consts::EXE_SUFFIX);
        match &self.exe_dir {
            Some(dir) => dir.join(name),
            None if found.case.example => self.build.join("examples").join(name),
            None => self.build.join(name),
        }
    }

    /// The library path a built executable needs outside cargo.
    fn library_path(&self) -> std::ffi::OsString {
        let var = library_path_var();
        let mut dirs: Vec<PathBuf> = Vec::new();
        dirs.extend(self.exe_dir.clone());
        dirs.push(self.build.join("deps"));
        dirs.push(self.build.clone());
        dirs.extend(self.toolchain_lib.clone());
        if let Some(existing) = std::env::var_os(var) {
            dirs.extend(std::env::split_paths(&existing));
        }
        std::env::join_paths(dirs).unwrap_or_default()
    }

    /// `{out}`, `{cache}`, `{repo}` and `{plugin}` in `text`.
    fn expand(&self, text: &str, out: &Path, cache: &Path, found: &Found) -> String {
        text.replace("{out}", &slash(out))
            .replace("{cache}", &slash(cache))
            .replace("{repo}", &slash(&self.repo))
            .replace("{plugin}", &slash(&found.plugin))
    }

    /// Runs `found` once with its output in `out` (emptied first).
    pub fn run(&self, found: &Found, out: &Path) -> Result<Ran> {
        let case = &found.case;
        if virtual_fs::exists(out)? {
            virtual_fs::delete_path(out)?;
        }
        virtual_fs::create_dir_all(out)?;
        let cache = self.cache.join(&case.name);
        virtual_fs::create_dir_all(&cache)?;
        for [from, to] in &case.fresh {
            let (from, to) = (
                PathBuf::from(self.expand(from, out, &cache, found)),
                PathBuf::from(self.expand(to, out, &cache, found)),
            );
            copy_tree(&from, &to)?;
        }
        let exe = self.exe(found);
        if !virtual_fs::is_file(&exe) {
            return Err(format!(
                "{} is not built (`render_regress exes` prints the build)",
                exe.display()
            )
            .into());
        }
        let args: Vec<String> = case
            .args
            .iter()
            .map(|a| self.expand(a, out, &cache, found))
            .collect();
        let mut command = match &self.lock {
            Some((shell, script, who)) => {
                let mut c = Command::new(shell);
                c.arg(script)
                    .arg(who)
                    .arg("timeout")
                    .arg(case.timeout_s.to_string())
                    .arg(slash(&exe))
                    .args(&args);
                c
            }
            None => {
                let mut c = Command::new(&exe);
                c.args(&args);
                c
            }
        };
        command
            .current_dir(&cache)
            .env(library_path_var(), self.library_path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in &case.env {
            command.env(key, self.expand(value, out, &cache, found));
        }
        for (key, value) in &self.extra_env {
            command.env(key, value);
        }
        // A run limit of its own when no lock script wraps it in `timeout`.
        let limit = self
            .lock
            .is_none()
            .then(|| Duration::from_secs(case.timeout_s));
        let ran = wait(command, limit)?;
        virtual_fs::write_file(&out.join("log.txt"), ran.log.as_bytes())?;
        Ok(ran)
    }
}

fn library_path_var() -> &'static str {
    if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    }
}

/// A path with forward slashes (a shell and every Windows API take them).
pub fn slash(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn wait(mut command: Command, limit: Option<Duration>) -> Result<Ran> {
    let started = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start {:?}: {e}", command.get_program()))?;
    // Each pipe's bytes, and when its first line that is not the lock's own
    // came: a run's time starts there, not while it waited for the GPU.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let mut first = None;
            if let Some(pipe) = pipe {
                let mut reader = std::io::BufReader::new(pipe);
                let mut line = Vec::new();
                while reader.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                    if first.is_none() && !line.starts_with(b"[gpu]") {
                        first = Some(Instant::now());
                    }
                    bytes.append(&mut line);
                }
            }
            (bytes, first)
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break status.code();
        }
        if limit.is_some_and(|limit| started.elapsed() > limit) {
            // What the case started holds its pipes open: the lock script's renderer outlives the
            // script, and reading to the end would then wait for it.
            kill_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let ended = Instant::now();
    let (out, out_first) = stdout.join().unwrap_or_default();
    let (err, err_first) = stderr.join().unwrap_or_default();
    let began = [out_first, err_first]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(started);
    let mut log = String::from_utf8_lossy(&out).into_owned();
    log.push_str(&String::from_utf8_lossy(&err));
    Ok(Ran {
        code,
        seconds: (ended - began).as_secs_f64(),
        log,
    })
}

/// Ends every process started by `root`, and by those, before `root` itself is killed. They stay in
/// this process's group, so Ctrl-C still reaches them.
#[cfg(unix)]
fn kill_tree(root: u32) {
    let Ok(listed) = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output() else {
        return;
    };
    let pairs: Vec<(u32, u32)> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace().map(|word| word.parse().ok());
            Some((words.next()??, words.next()??))
        })
        .collect();
    let mut found = vec![root];
    let mut next = 0;
    while next < found.len() {
        let parent = found[next];
        next += 1;
        found.extend(pairs.iter().filter(|(_, p)| *p == parent).map(|(c, _)| *c));
    }
    if found.len() > 1 {
        let _ = Command::new("kill")
            .arg("-KILL")
            .args(found[1..].iter().map(u32::to_string))
            .status();
    }
}

#[cfg(windows)]
fn kill_tree(root: u32) {
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &root.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Copies the folder `from` to `to` (replacing it).
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    if virtual_fs::exists(to)? {
        virtual_fs::delete_path(to)?;
    }
    virtual_fs::create_dir_all(to)?;
    for entry in virtual_fs::list_dir(from)? {
        let (source, target) = (from.join(&entry.name), to.join(&entry.name));
        if entry.is_dir {
            copy_tree(&source, &target)?;
        } else {
            virtual_fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

/// The toolchain's runtime library folder (`<sysroot>/lib/rustlib/<host>/lib`),
/// as the checkout's toolchain reports it.
pub fn toolchain_lib(repo: &Path) -> Option<PathBuf> {
    let output = |args: &[&str]| {
        Command::new("rustc")
            .args(args)
            .current_dir(repo)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let sysroot = output(&["--print", "sysroot"])?;
    let host = output(&["-vV"])?
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_owned))?;
    Some(
        PathBuf::from(sysroot)
            .join("lib")
            .join("rustlib")
            .join(host)
            .join("lib"),
    )
}

/// The shell that runs a lock script: Git for Windows' bash on Windows (a
/// bare `bash` there may be WSL's), `bash` elsewhere.
pub fn lock_shell() -> PathBuf {
    if cfg!(windows) {
        let exec_path = Command::new("git")
            .arg("--exec-path")
            .output()
            .ok()
            .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()));
        // <git>/mingw64/libexec/git-core -> <git>/bin/bash.exe
        if let Some(bash) = exec_path
            .as_deref()
            .and_then(|p| p.ancestors().nth(3))
            .map(|git| git.join("bin").join("bash.exe"))
            .filter(|b| virtual_fs::is_file(b))
        {
            return bash;
        }
    }
    PathBuf::from("bash")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_timed_out_run_ends_what_it_started_too() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 30 & echo $!; wait"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Instant::now();
        let ran = wait(command, Some(Duration::from_secs(1))).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "waited for the grandchild"
        );
        assert_eq!(ran.code, None);
        let grandchild = ran.log.trim();
        // Gone, or dead and not yet collected by the process that adopted it.
        let state = Command::new("ps")
            .args(["-o", "stat=", "-p", grandchild])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
        assert!(
            state.is_empty() || state.starts_with('Z'),
            "still running: {state}"
        );
    }
}
