//! What a new source file of a language starts with.

/// The text of a new file of a language, in place of the empty comment the
/// file manager writes: working code a person changes. It is used for files
/// made in a `src/` folder, where a project's code is.
///
/// The text names one class [`StarterSource::CLASS`]; the new file gets the
/// class named after itself, so that two new files do not declare one name
/// twice. It is therefore ordinary code, and can be compiled as it is.
#[derive(Clone, Copy)]
pub struct StarterSource {
    pub origin: &'static str,
    /// Without the dot, lower case.
    pub extension: &'static str,
    pub text: &'static str,
}

impl StarterSource {
    /// The name [`Self::text`] gives its class.
    pub const CLASS: &'static str = "StarterClass";

    /// [`Self::text`] for the file named `stem`: `spin_box` declares `SpinBox`.
    pub fn for_file(&self, stem: &str) -> String {
        self.text.replace(Self::CLASS, &class_name(stem))
    }
}

/// `stem` as the name of a type.
fn class_name(stem: &str) -> String {
    let name: String = stem
        .split(|c: char| !c.is_alphanumeric())
        .flat_map(|word| {
            let mut letters = word.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters))
                .into_iter()
                .flatten()
        })
        .collect();
    match name.chars().next() {
        Some(first) if first.is_alphabetic() => name,
        _ => format!("Class{name}"),
    }
}

impl pulsar_plugins::Contribution for StarterSource {
    const CATEGORY: &'static str = "language.starter";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.extension.to_string()
    }

    fn label(&self) -> String {
        self.extension.to_string()
    }
}

pulsar_plugins::registration!(StarterSource);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_declares_a_class_of_its_own_name() {
        let starter = StarterSource {
            origin: pulsar_plugins::engine_origin!(),
            extension: "rs",
            text: "pub struct StarterClass;\nimpl StarterClass {}\n",
        };
        assert_eq!(
            starter.for_file("spin_box"),
            "pub struct SpinBox;\nimpl SpinBox {}\n"
        );
        assert_eq!(class_name("NewRust_1"), "NewRust1");
        assert_eq!(class_name("2d-door"), "Class2dDoor");
        assert_eq!(class_name("_"), "Class");
    }
}
