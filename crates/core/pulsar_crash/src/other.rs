//! Systems where nothing is caught.

use crate::{Crash, Stack};

pub(crate) fn install() -> bool {
    false
}

pub(crate) fn wait() -> Crash {
    loop {
        std::thread::park();
    }
}

pub(crate) fn let_it_end() {}

pub(crate) fn name() -> String {
    std::env::consts::OS.to_owned()
}

pub(crate) fn ask(_title: &str, _question: &str) -> Option<bool> {
    None
}

pub(crate) fn show_message(_title: &str, _text: &str) -> bool {
    false
}

pub(crate) fn capture() -> Stack {
    Stack::default()
}

pub(crate) fn module_of(_address: usize) -> Option<(String, usize)> {
    None
}
