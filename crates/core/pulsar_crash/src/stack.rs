//! The code a thread was in, as addresses.

use std::fmt;

/// The most calls a [`Stack`] holds, from the innermost out.
pub const MAX_FRAMES: usize = 64;

/// The code a thread was in: the innermost call first. Fixed in size, so that
/// a thread that crashed can fill one in without allocating.
#[derive(Clone, Copy, Debug)]
pub struct Stack {
    addresses: [usize; MAX_FRAMES],
    length: usize,
}

impl Default for Stack {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Stack {
    pub(crate) const EMPTY: Self = Self {
        addresses: [0; MAX_FRAMES],
        length: 0,
    };

    /// The calls that led here.
    #[must_use]
    pub fn here() -> Self {
        crate::system::capture()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// The modules its calls are in, each once.
    #[must_use]
    pub fn modules(&self) -> Vec<crate::Module> {
        let mut modules = Vec::new();
        for address in self.addresses() {
            let Some((name, offset)) = crate::system::module_of(*address) else {
                continue;
            };
            if modules
                .iter()
                .any(|known: &crate::Module| known.name == name)
            {
                continue;
            }
            let build = crate::system::build_at(address - offset);
            modules.push(crate::Module { name, build });
        }
        modules
    }

    /// The part of a report that says where in the code it was: the calls, and
    /// the build of each module they are in. Empty for an empty stack.
    #[must_use]
    pub fn report(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut text = format!("Where in the code\n\n{self}\nThe builds these are from\n\n");
        for module in self.modules() {
            text.push_str(&format!("{}: {}\n", module.name, module.build_name()));
        }
        text
    }

    /// Add the next call out; `false` once it is full, or at the thread's end.
    #[cfg_attr(
        not(any(windows, target_os = "linux", target_os = "macos")),
        expect(dead_code, reason = "nothing is caught there")
    )]
    pub(crate) fn push(&mut self, address: usize) -> bool {
        if address == 0 {
            return false;
        }
        if let Some(next) = self.addresses.get_mut(self.length) {
            *next = address;
            self.length += 1;
        }
        self.length < MAX_FRAMES
    }

    pub(crate) fn addresses(&self) -> &[usize] {
        &self.addresses[..self.length]
    }
}

/// One line for each call: its number, then the module's file name and the
/// offset in it. The offset is from where the module is loaded, which is what
/// tools that read debug symbols call a relative address.
impl fmt::Display for Stack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (number, address) in self.addresses().iter().enumerate() {
            match crate::system::module_of(*address) {
                Some((module, offset)) => writeln!(f, "{number:3}: {module}+{offset:#x}")?,
                None => writeln!(f, "{number:3}: {address:#x}")?,
            }
        }
        Ok(())
    }
}

#[cfg(all(test, any(windows, target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn a_stack_names_modules_without_their_folders() {
        let stack = Stack::here();
        assert!(!stack.is_empty());
        let text = stack.to_string();
        let program = std::env::current_exe().unwrap();
        let program = program.file_name().unwrap().to_string_lossy().into_owned();
        assert!(text.contains(&format!("{program}+0x")), "{text}");
        assert!(!text.contains(['/', '\\']), "{text}");
        let report = stack.report();
        assert!(report.contains(&text), "{report}");
        let build = crate::program().unwrap();
        let build = format!("{program}: {}\n", build.build_name());
        assert!(report.contains(&build), "{report}");
        assert_eq!(Stack::default().report(), "");
    }

    /// The id is read from memory, and is the one the file has.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "a file outside any project")]
    fn a_stack_says_which_build_its_modules_are() {
        let program = crate::program().unwrap();
        let build = program.build.clone().expect("this test has a build id");
        assert!(Stack::here().modules().contains(&program));
        // A Windows id is not written like this in the file.
        if cfg!(windows) {
            return;
        }
        let digits: Vec<u8> = build.bytes().filter(|digit| *digit != b'-').collect();
        let id: Vec<u8> = digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        assert!(id.len() >= 8, "{build}");
        let file = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        assert!(file.windows(id.len()).any(|part| part == id), "{build}");
    }

    /// The end of a thread's calls, which is not one of them.
    #[test]
    fn a_stack_takes_no_address_of_zero() {
        let mut stack = Stack::default();
        assert!(!stack.push(0));
        assert!(stack.is_empty());
        assert!(stack.push(1));
        assert!(!stack.push(0));
        assert_eq!(stack.addresses(), [1]);
    }

    #[test]
    fn a_stack_that_is_full_takes_no_more() {
        let mut stack = Stack::default();
        while stack.push(1) {}
        assert!(!stack.push(2));
        assert_eq!(stack.addresses(), [1; MAX_FRAMES]);
    }
}
