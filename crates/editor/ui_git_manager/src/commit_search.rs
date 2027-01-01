//! The commit filter: every word of it has to be in a commit's summary,
//! author, email, hash or ref names, whatever the case.

use std::sync::Arc;

use crate::models::GraphCommit;

/// The text of `commit` that the filter searches.
pub(crate) fn text(commit: &GraphCommit) -> Arc<str> {
    let refs: Vec<_> = commit.refs.iter().map(|r| r.name.as_str()).collect();
    format!(
        "{} {} {} {} {}",
        commit.summary,
        commit.author,
        commit.email,
        commit.hash,
        refs.join(" ")
    )
    .to_lowercase()
    .into()
}

/// The words of `filter`, as [`matches`] wants them.
pub(crate) fn words(filter: &str) -> Vec<String> {
    filter.split_whitespace().map(str::to_lowercase).collect()
}

/// The indices of the `texts` that hold every one of `words`.
pub(crate) fn matches(texts: &[Arc<str>], words: &[String]) -> Vec<usize> {
    let holds_all = |text: &Arc<str>| words.iter().all(|word| text.contains(word.as_str()));
    (0..texts.len())
        .filter(|&at| holds_all(&texts[at]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_has_to_be_there() {
        let texts: Vec<Arc<str>> = ["fix the sky ada", "fix water bo", "sky colours bo"]
            .map(Arc::from)
            .to_vec();
        assert_eq!(matches(&texts, &words("  Sky BO ")), [2]);
        assert_eq!(matches(&texts, &words("fix")), [0, 1]);
        assert!(words("  ").is_empty());
    }
}
