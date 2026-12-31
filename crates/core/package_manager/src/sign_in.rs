//! Private repositories: the sign-in that git itself has for github.com.
//!
//! Nothing is kept or asked for here. `git credential` answers from what the
//! person set up for git (Git Credential Manager, the macOS keychain, `gh auth
//! setup-git`, a helper of a build machine), and that may ask them in a window
//! of its own. It is only asked once GitHub refused to answer without, and the
//! answer is only ever sent to github.com.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use git2::{Cred, CredentialType};

use crate::id::GitHubRepo;

const SERVER: &str = "https://github.com";

/// A name and a password or token. Never shown: it has no `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Login {
    pub username: String,
    pub password: String,
}

/// A login that a repository was opened with.
struct Used {
    login: Login,
    /// git knows that it works.
    approved: bool,
}

/// The sign-ins used so far, by repository.
pub(crate) struct SignIn {
    /// Where a login may go: a scheme and a host.
    server: String,
    /// Where git runs: no project's own configuration takes part.
    folder: PathBuf,
    /// Put before the command (`-c name=value`): tests.
    options: Vec<String>,
    used: Mutex<BTreeMap<String, Used>>,
}

impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignIn")
            .field("server", &self.server)
            .finish_non_exhaustive()
    }
}

impl SignIn {
    pub(crate) fn github(folder: &Path) -> Self {
        Self {
            server: SERVER.to_owned(),
            folder: folder.to_owned(),
            options: Vec::new(),
            used: Mutex::default(),
        }
    }

    fn used(&self) -> MutexGuard<'_, BTreeMap<String, Used>> {
        self.used.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The login `repo` was opened with; `None` while it needed none.
    pub(crate) fn of(&self, repo: &GitHubRepo) -> Option<Login> {
        self.used().get(&key(repo)).map(|used| used.login.clone())
    }

    /// git's login for `repo`, which GitHub did not show without one. Blocks
    /// for as long as a person takes to sign in.
    pub(crate) fn ask(&self, repo: &GitHubRepo) -> Result<Login, String> {
        if let Some(login) = self.of(repo) {
            return Ok(login);
        }
        let answer = self.git("fill", &self.request(repo, None)).map_err(|why| {
            format!(
                "GitHub does not show it: it does not exist, or it is private and git has no \
                 sign-in for {} ({why}). Sign in to git, for example by cloning it once",
                self.server
            )
        })?;
        let value = |name: &str| {
            answer
                .lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                .map(str::to_owned)
        };
        let (Some(username), Some(password)) = (value("username"), value("password")) else {
            return Err("git gave no name and password for it".to_owned());
        };
        let login = Login { username, password };
        self.used().insert(
            key(repo),
            Used {
                login: login.clone(),
                approved: false,
            },
        );
        Ok(login)
    }

    /// `repo` was opened: a login that was used works, so git may keep it.
    pub(crate) fn worked(&self, repo: &GitHubRepo) {
        let login = match self.used().get_mut(&key(repo)) {
            Some(used) if !used.approved => {
                used.approved = true;
                used.login.clone()
            }
            _ => return,
        };
        self.tell("approve", repo, &login);
    }

    /// GitHub refused the login that was used: git forgets it, or it would
    /// give the same one for ever.
    pub(crate) fn refused(&self, repo: &GitHubRepo) -> String {
        let used = self.used().remove(&key(repo));
        if let Some(used) = used {
            self.tell("reject", repo, &used.login);
        }
        format!(
            "{} did not accept the sign-in that git had for it. Try again to sign in",
            self.server
        )
    }

    /// What libgit2 asks when `repo` does not open without a login. `asking`
    /// hears when git starts and stops being asked.
    pub(crate) fn callback<'a>(
        &'a self,
        repo: &'a GitHubRepo,
        asking: impl Fn(bool) + 'a,
    ) -> impl FnMut(&str, Option<&str>, CredentialType) -> Result<Cred, git2::Error> + 'a {
        let mut offered = false;
        move |url, _, allowed| {
            let here = url
                .strip_prefix(self.server.as_str())
                .is_some_and(|rest| rest.starts_with('/'));
            if !here || !allowed.contains(CredentialType::USER_PASS_PLAINTEXT) {
                return Err(git2::Error::from_str("it asks for a sign-in"));
            }
            if offered {
                return Err(git2::Error::from_str(&self.refused(repo)));
            }
            offered = true;
            asking(true);
            let login = self.ask(repo);
            asking(false);
            let login = login.map_err(|why| git2::Error::from_str(&why))?;
            Cred::userpass_plaintext(&login.username, &login.password)
        }
    }

    fn tell(&self, action: &str, repo: &GitHubRepo, login: &Login) {
        if let Err(why) = self.git(action, &self.request(repo, Some(login))) {
            tracing::warn!("git credential {action} for {repo}: {why}");
        }
    }

    /// What `git credential` reads: a line for each thing.
    fn request(&self, repo: &GitHubRepo, login: Option<&Login>) -> String {
        let (scheme, host) = self.server.split_once("://").unwrap_or(("https", ""));
        let mut text = format!(
            "protocol={scheme}\nhost={host}\npath={}/{}.git\n",
            repo.owner, repo.name
        );
        if let Some(login) = login {
            text += &format!("username={}\npassword={}\n", login.username, login.password);
        }
        text + "\n"
    }

    fn git(&self, action: &str, request: &str) -> Result<String, String> {
        let mut command = Command::new("git");
        command
            .args(&self.options)
            .args(["credential", action])
            .current_dir(&self.folder)
            // No question in a terminal, which a build machine cannot answer.
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => "git is not installed".to_owned(),
            _ => error.to_string(),
        })?;
        let sent = child
            .stdin
            .take()
            .map_or(Ok(()), |mut stdin| stdin.write_all(request.as_bytes()));
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err("it gave none".to_owned());
        }
        sent.map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

fn key(repo: &GitHubRepo) -> String {
    repo.to_string().to_ascii_lowercase()
}

#[cfg(test)]
impl SignIn {
    /// For a server of this machine, with git's `helper` as the only one.
    pub(crate) fn of_test(server: &str, folder: &Path, helper: &str) -> Self {
        Self {
            server: server.to_owned(),
            options: [
                "-c",
                "credential.helper=",
                "-c",
                &format!("credential.helper={helper}"),
            ]
            .map(str::to_owned)
            .to_vec(),
            ..Self::github(folder)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;

    use engine_fs::virtual_fs;

    use super::*;
    use crate::{Context, Error, Remotes};

    const TAG: &str = "0123456789012345678901234567890123456789";
    /// `me:right`, as a request says it.
    const RIGHT: &str = "Authorization: Basic bWU6cmlnaHQ=";

    /// A git server that shows its one tag only to the login [`RIGHT`].
    fn private_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut request = Vec::new();
                let mut part = [0; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut part) {
                        Ok(read) if read > 0 => request.extend_from_slice(&part[..read]),
                        _ => break,
                    }
                }
                let packet = |text: String| format!("{:04x}{text}", text.len() + 4);
                let answer = if String::from_utf8_lossy(&request).contains(RIGHT) {
                    let body = packet("# service=git-upload-pack\n".to_owned())
                        + "0000"
                        + &packet(format!("{TAG} refs/tags/v1.0.0\0agent=test\n"))
                        + "0000";
                    format!(
                        "HTTP/1.1 200 OK\r\n\
                         Content-Type: application/x-git-upload-pack-advertisement\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"test\"\r\n\
                     Content-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_owned()
                };
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        server
    }

    /// A helper of git that gives `me` and `password`, and writes down what it
    /// was asked to do.
    fn helper(folder: &Path, password: &str) -> String {
        let log = folder.join("asked").to_string_lossy().replace('\\', "/");
        format!(
            "!f() {{ echo \"$1\" >> '{log}'; \
             if [ \"$1\" = get ]; then echo username=me; echo password={password}; fi; }}; f"
        )
    }

    fn asked(folder: &Path) -> Vec<String> {
        let log = virtual_fs::read_to_string(&folder.join("asked")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_private_repository_opens_with_the_sign_in_of_git() {
        let temp = tempfile::tempdir().unwrap();
        let repo = GitHubRepo::parse("acme/pack").unwrap();
        let server = private_server();
        let remotes = |helper: &str| {
            let sign_in = SignIn::of_test(&server, temp.path(), helper);
            Remotes::of_server(temp.path(), &server, sign_in)
        };
        let tags = |remotes: &Remotes| remotes.tags(&AtomicBool::new(false), &repo);

        let signed_in = remotes(&helper(temp.path(), "right"));
        let found = tags(&signed_in).unwrap();
        assert_eq!(found[0].0, "v1.0.0");
        assert_eq!(found[0].1.to_string(), TAG);
        // Git is asked once, and hears that its answer was right.
        assert!(tags(&signed_in).is_ok());
        assert_eq!(asked(temp.path()), ["get", "store"]);

        // A fresh start knows that it is private once it has asked.
        let cancel = AtomicBool::new(false);
        let context = |remotes: Remotes| Context {
            remotes,
            engine: crate::Version::new(0, 3, 3),
            limits: crate::Limits::default(),
            cancel: &cancel,
            progress: &|_| {},
        };
        let again = context(remotes(&helper(temp.path(), "right")));
        assert!(again.remotes.is_private(&again, &repo).unwrap());
        // One that opens without a login is not.
        let local = temp.path().join("github");
        git2::Repository::init_bare(local.join("acme/pack")).unwrap();
        let open = context(Remotes::folder(temp.path().join("other"), &local));
        assert!(!open.remotes.is_private(&open, &repo).unwrap());

        // A login that is refused is given back, not tried for ever.
        let why = tags(&remotes(&helper(temp.path(), "wrong"))).unwrap_err();
        assert!(
            matches!(&why, Error::Fetch(why) if why.contains("did not accept")),
            "{why}"
        );
        assert_eq!(asked(temp.path())[4..], ["get", "erase"]);

        // No helper has one.
        let why = tags(&remotes("!f() { :; }; f")).unwrap_err();
        assert!(
            matches!(&why, Error::Fetch(why) if why.contains("no sign-in")),
            "{why}"
        );
    }

    #[test]
    fn a_login_goes_to_github_only() {
        let temp = tempfile::tempdir().unwrap();
        let repo = GitHubRepo::parse("acme/pack").unwrap();
        let sign_in = SignIn {
            options: SignIn::of_test("", temp.path(), &helper(temp.path(), "right")).options,
            ..SignIn::github(temp.path())
        };
        let answer = |url: &str| {
            sign_in.callback(&repo, |_| {})(url, None, CredentialType::USER_PASS_PLAINTEXT).is_ok()
        };
        for other in [
            "http://github.com/acme/pack.git",
            "https://github.com.evil.example/acme/pack.git",
            "https://github.com@evil.example/acme/pack.git",
            "https://example.com/acme/pack.git",
        ] {
            assert!(!answer(other), "{other}");
        }
        assert!(asked(temp.path()).is_empty());
        assert!(answer("https://github.com/acme/pack.git"));
    }
}
