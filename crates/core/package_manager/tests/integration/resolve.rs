//! Choosing versions, on made-up packages.

use std::collections::BTreeMap;

use package_manager::{
    resolve, Catalog, GitHubRepo, Loaded, Requirement, Result, Source, Version, Want,
};

fn source(repo: &str) -> Source {
    Source {
        repo: GitHubRepo::parse(repo).unwrap(),
        folder: None,
    }
}

fn need(id: &str, version: &str) -> Requirement {
    Requirement {
        id: id.into(),
        source: source(&format!("acme/{id}")),
        want: Want::AtLeast(Version::parse(version).unwrap()),
    }
}

/// `(id, version)` and what that version needs.
#[derive(Default)]
struct Shelf(BTreeMap<(String, String), Vec<Requirement>>);

impl Shelf {
    fn with(mut self, id: &str, version: &str, needs: &[Requirement]) -> Self {
        self.0.insert((id.into(), version.into()), needs.to_vec());
        self
    }

    fn chosen(&mut self, roots: &[Requirement]) -> Result<Vec<(String, String)>> {
        Ok(resolve(roots, self)?
            .into_iter()
            .map(|(id, chosen)| (id, chosen.version.to_string()))
            .collect())
    }
}

impl Catalog for Shelf {
    fn load(&mut self, id: &str, _: &Source, want: &Want) -> Result<Loaded> {
        let Want::AtLeast(version) = want else {
            unreachable!("no commits on this shelf")
        };
        Ok(Loaded {
            version: version.clone(),
            commit: "0".repeat(40),
            dependencies: self.0[&(id.to_owned(), version.to_string())].clone(),
        })
    }
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn the_highest_asked_counts_also_from_a_replaced_version() {
    let mut shelf = Shelf::default()
        .with("a", "1.0.0", &[need("shared", "1.0.0")])
        .with("b", "1.0.0", &[need("a", "1.1.0")])
        // a 1.0.0 is replaced by 1.1.0, which needs less of `shared`; what
        // 1.0.0 asked for still counts, and `gone` is dropped with it.
        .with("a", "1.1.0", &[])
        .with("shared", "1.0.0", &[])
        .with("shared", "1.3.0", &[])
        .with("c", "1.0.0", &[need("shared", "1.3.0")]);
    let chosen = shelf
        .chosen(&[need("a", "1.0.0"), need("b", "1.0.0")])
        .unwrap();
    assert_eq!(chosen, pairs(&[("a", "1.1.0"), ("b", "1.0.0")]));
    let roots = [need("a", "1.0.0"), need("c", "1.0.0")];
    let reversed = [need("c", "1.0.0"), need("a", "1.0.0")];
    let expected = pairs(&[("a", "1.0.0"), ("c", "1.0.0"), ("shared", "1.3.0")]);
    assert_eq!(shelf.chosen(&roots).unwrap(), expected);
    assert_eq!(shelf.chosen(&reversed).unwrap(), expected);
}

#[test]
fn two_major_versions_or_two_sources_are_refused() {
    let mut shelf = Shelf::default()
        .with("a", "1.0.0", &[need("shared", "1.0.0")])
        .with("b", "1.0.0", &[need("shared", "2.0.0")])
        .with("z", "1.0.0", &[need("shared", "0.2.0")])
        .with("shared", "0.2.0", &[])
        .with("shared", "1.0.0", &[])
        .with("shared", "2.0.0", &[]);
    for other in ["b", "z"] {
        let error = shelf
            .chosen(&[need("a", "1.0.0"), need(other, "1.0.0")])
            .unwrap_err()
            .to_string();
        assert!(error.contains("shared"), "{error}");
    }
    let mut elsewhere = need("shared", "1.0.0");
    elsewhere.source = source("other/shared");
    let mut shelf = shelf.with("c", "1.0.0", &[elsewhere]);
    assert!(shelf
        .chosen(&[need("a", "1.0.0"), need("c", "1.0.0")])
        .is_err());
}
