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
    }

    #[test]
    fn a_stack_that_is_full_takes_no_more() {
        let mut stack = Stack::default();
        while stack.push(1) {}
        assert!(!stack.push(2));
        assert_eq!(stack.addresses(), [1; MAX_FRAMES]);
    }
}
