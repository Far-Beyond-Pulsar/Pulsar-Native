//! Language codes (`de`, `pt-BR`, `zh-Hans`), as far as choosing among a
//! game's languages needs them.

/// The parts of a code that tell languages apart.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Parts {
    language: String,
    script: Option<String>,
    region: Option<String>,
}

fn parts(code: &str) -> Parts {
    // A system may say `de_DE.UTF-8@euro`.
    let code = code.split(['.', '@']).next().unwrap_or_default();
    let mut subtags = code.split(['-', '_']);
    let language = subtags.next().unwrap_or_default().to_ascii_lowercase();
    let language = match language.as_str() {
        // Older codes that systems still report.
        "iw" => "he".to_owned(),
        "in" => "id".to_owned(),
        "ji" => "yi".to_owned(),
        "no" => "nb".to_owned(),
        _ => language,
    };
    let (mut script, mut region) = (None, None);
    for subtag in subtags {
        let letters = subtag.bytes().all(|b| b.is_ascii_alphabetic());
        let digits = subtag.bytes().all(|b| b.is_ascii_digit());
        match subtag.len() {
            4 if letters && script.is_none() => script = Some(subtag.to_ascii_lowercase()),
            2 if letters && region.is_none() => region = Some(subtag.to_ascii_uppercase()),
            3 if digits && region.is_none() => region = Some(subtag.to_owned()),
            _ => {}
        }
    }
    Parts {
        language,
        script,
        region,
    }
}

impl Parts {
    /// The script, also where the code leaves it to the region. Only languages
    /// whose readers of one script do not read the other need an entry.
    fn script(&self) -> Option<&str> {
        self.script
            .as_deref()
            .or(match (self.language.as_str(), self.region.as_deref()) {
                ("zh", Some("TW" | "HK" | "MO")) => Some("hant"),
                ("zh", _) => Some("hans"),
                ("sr", _) => Some("cyrl"),
                _ => None,
            })
    }
}

/// Whether two codes are the same, however they are written.
pub fn same(a: &str, b: &str) -> bool {
    parts(a) == parts(b)
}

/// The language part of `code` alone (`pt` of `pt-BR`).
pub fn primary(code: &str) -> String {
    parts(code).language
}

/// Whether a reader of `wanted` reads `other`: the same language in the same
/// script.
pub fn reads(wanted: &str, other: &str) -> bool {
    let (wanted, other) = (parts(wanted), parts(other));
    !wanted.language.is_empty()
        && wanted.language == other.language
        && wanted.script() == other.script()
}

/// The one of `available` that suits a reader of `wanted` best: the same code,
/// else the language without a region, else another region's. `None` when none
/// is in a language and script they read.
pub fn best<'a>(wanted: &str, available: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let region = parts(wanted).region;
    available
        .into_iter()
        .filter(|code| reads(wanted, code))
        .min_by_key(|code| {
            let theirs = parts(code).region;
            match theirs {
                theirs if theirs == region => 0,
                None => 1,
                Some(_) => 2,
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_language_is_chosen() {
        let has = ["en", "es-ES", "pt", "pt-BR", "zh-Hans", "zh-Hant"];
        let best = |wanted| best(wanted, has);
        assert_eq!(best("en"), Some("en"));
        assert_eq!(best("en_GB.UTF-8"), Some("en"));
        assert_eq!(best("es-MX"), Some("es-ES"), "another region's Spanish");
        assert_eq!(best("pt-BR"), Some("pt-BR"));
        assert_eq!(best("pt-PT"), Some("pt"), "no region before a wrong one");
        assert_eq!(best("ZH-tw"), Some("zh-Hant"), "the region says the script");
        assert_eq!(best("zh"), Some("zh-Hans"));
        assert_eq!(best("zh-Hant-HK"), Some("zh-Hant"));
        assert_eq!(best("fr"), None);
        assert_eq!(best("C"), None);
        assert_eq!(best(""), None);
    }

    #[test]
    fn a_script_someone_cannot_read_is_not_chosen() {
        assert_eq!(best("sr-Latn", ["sr"]), None);
        assert_eq!(best("zh-TW", ["zh-CN"]), None);
    }

    #[test]
    fn old_and_new_codes_are_one_language() {
        assert_eq!(best("iw-IL", ["he"]), Some("he"));
        assert!(same("no", "nb") && same("pt_br", "pt-BR") && !same("pt", "pt-BR"));
    }
}
