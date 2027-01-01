//! Taking the person's name out of text that they may send to somebody: a
//! released game's log and crash report (`pulsar_game`), and the files of the
//! editor's reports ([`crate::crash_reports`]).
//!
//! A path below the player's own folder names them (`C:\Users\Ann Smith\...`).

use std::borrow::Cow;
use std::path::Path;

/// Shorter folders (`/`, `/root`'s parent) name nobody, and are part of others.
const SHORTEST: usize = 4;

/// The texts that say who the person is, each with what is written instead.
#[derive(Clone, Debug, Default)]
pub struct Private(Vec<(Vec<u8>, &'static str)>);

impl Private {
    pub fn of<'a>(folders: impl IntoIterator<Item = (&'a str, &'static str)>) -> Self {
        let mut found = Vec::new();
        for (folder, instead) in folders {
            let folder = folder.trim_end_matches(['/', '\\']);
            if folder.len() < SHORTEST {
                continue;
            }
            // As it is, as `{:?}` writes it, and as a web address would.
            for form in [
                folder.to_owned(),
                folder.replace('\\', r"\\"),
                folder.replace('\\', "/"),
            ] {
                let form = form.into_bytes();
                if !found.iter().any(|(known, _)| *known == form) {
                    found.push((form, instead));
                }
            }
        }
        // A folder inside another goes first.
        found.sort_by_key(|(form, _)| std::cmp::Reverse(form.len()));
        Self(found)
    }

    /// The person's own folder and the one for temporary files, which is often
    /// inside it and written in a short form (`C:\Users\ANNSMI~1\...`).
    pub fn of_this_user() -> Self {
        let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
        let temporary = std::env::temp_dir();
        let short_home = temporary
            .ancestors()
            .find(|folder| folder.ends_with("AppData"))
            .and_then(Path::parent);
        // `USERPROFILE` or `HOME` can name another folder than the system
        // does, and programs write paths below it all the same.
        let from_environment = std::env::home_dir();
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let folders = [
            from_environment.as_deref().map(|path| (text(path), "~")),
            home.as_deref().map(|path| (text(path), "~")),
            short_home.map(|path| (text(path), "~")),
        ];
        let folders: Vec<_> = folders.into_iter().flatten().collect();
        Self::of(
            folders
                .iter()
                .map(|(path, instead)| (path.as_str(), *instead)),
        )
    }

    /// `text` with none of them in it.
    pub fn without<'a>(&self, text: &'a [u8]) -> Cow<'a, [u8]> {
        let mut out: Option<Vec<u8>> = None;
        let (mut at, mut kept) = (0, 0);
        while at < text.len() {
            let Some((form, instead)) = self.0.iter().find(|(form, _)| starts(&text[at..], form))
            else {
                at += 1;
                continue;
            };
            let out = out.get_or_insert_with(|| Vec::with_capacity(text.len()));
            out.extend_from_slice(&text[kept..at]);
            out.extend_from_slice(instead.as_bytes());
            at += form.len();
            kept = at;
        }
        match out {
            None => Cow::Borrowed(text),
            Some(mut out) => {
                out.extend_from_slice(&text[kept..]);
                Cow::Owned(out)
            }
        }
    }

    pub fn without_in(&self, text: &str) -> String {
        String::from_utf8_lossy(&self.without(text.as_bytes())).into_owned()
    }
}

/// Whether `text` starts with the whole folder `form`: `/home/ann` is not the
/// start of `/home/anna`. Windows does not tell capitals apart.
fn starts(text: &[u8], form: &[u8]) -> bool {
    let Some(start) = text.get(..form.len()) else {
        return false;
    };
    let same = if cfg!(windows) {
        start.eq_ignore_ascii_case(form)
    } else {
        start == form
    };
    let goes_on =
        |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-') || *byte >= 0x80;
    same && !text.get(form.len()).is_some_and(goes_on)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_players_folder_is_taken_out_however_it_is_written() {
        let private = Private::of([(r"C:\Users\Ann Smith", "~"), (r"C:\Users\ANNSMI~1\", "~")]);
        for (text, left) in [
            (r"at C:\Users\Ann Smith\Games\a.pak", r"at ~\Games\a.pak"),
            (r#""C:\\Users\\Ann Smith\\a""#, r#""~\\a""#),
            ("C:/Users/Ann Smith/a, C:/Users/Ann Smith", "~/a, ~"),
            (
                r"C:\Users\ANNSMI~1\AppData\Local\Temp",
                r"~\AppData\Local\Temp",
            ),
            (r"C:\Users\Ann Smithson\a", r"C:\Users\Ann Smithson\a"),
            ("nothing", "nothing"),
        ] {
            assert_eq!(private.without_in(text), left);
        }
    }

    #[test]
    fn a_home_that_is_the_whole_disk_changes_nothing() {
        assert_eq!(Private::of([("/", "~")]).without_in("/usr/lib"), "/usr/lib");
    }
}
