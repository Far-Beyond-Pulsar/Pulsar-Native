//! What a crash report says.

use std::fmt::Write as _;
use std::time::Duration;

use engine_fs::crash_reports::Gpu;
use pulsar_crash::{Module, Stack};

use super::panics::Panicked;

/// What ended the game.
pub(super) struct Ending {
    /// One line, in English.
    pub what: String,
    pub thread: Option<String>,
    pub stack: Stack,
}

impl Ending {
    pub(super) fn of_panic(panicked: &Panicked) -> Self {
        let place = match panicked.place.as_str() {
            "" => String::new(),
            place => format!(" (at {place})"),
        };
        Self {
            what: format!("{}{place}", panicked.message),
            thread: panicked.thread.clone(),
            stack: panicked.stack,
        }
    }

    /// The game itself found that it cannot go on.
    pub(super) fn of_error(message: &str) -> Self {
        Self {
            what: message.to_owned(),
            thread: None,
            stack: Stack::default(),
        }
    }
}

impl From<&pulsar_crash::Crash> for Ending {
    fn from(crash: &pulsar_crash::Crash) -> Self {
        Self {
            what: crash.what.clone(),
            thread: crash.thread.clone(),
            stack: crash.stack,
        }
    }
}

/// The run a report is about.
pub(super) struct About<'a> {
    pub name: &'a str,
    pub version: Option<&'a str>,
    /// The engine the game was built with.
    pub engine: Option<&'a str>,
    pub program: Option<&'a Module>,
    /// When it ended, in the player's time.
    pub when: &'a str,
    pub ran_for: Duration,
    pub send_to: &'a str,
    /// What the game drew with, when it got that far.
    pub gpu: Option<&'a Gpu>,
}

/// The report's file. `log` is the start of the run's log, when the end does
/// not have all of it, and its end.
pub(super) fn report(about: &About<'_>, ending: &Ending, log: &(String, String)) -> String {
    let mut text = String::new();
    // Writing to a text does not fail.
    let _ = head(&mut text, about, ending);
    let (start, end) = log;
    if !start.is_empty() {
        let _ = write!(text, "\nThe start of the log\n\n{start}");
    }
    if !end.is_empty() {
        let _ = write!(text, "\nThe end of the log\n\n{end}");
    }
    text
}

fn head(text: &mut String, about: &About<'_>, ending: &Ending) -> std::fmt::Result {
    writeln!(text, "{} crash report\n", about.name)?;
    let send = match about.send_to {
        "" => String::new(),
        to => format!(" To help fix the problem, send this file to {to}."),
    };
    writeln!(
        text,
        "This file is on your computer only: nothing was sent.{send} You can read all of it here first.\n"
    )?;
    writeln!(text, "What happened: {}", ending.what)?;
    if let Some(thread) = &ending.thread {
        writeln!(text, "Thread: {thread}")?;
    }
    writeln!(text, "Game version: {}", about.version.unwrap_or("unknown"))?;
    writeln!(
        text,
        "Game build: {}",
        about.program.map_or("unknown", build_of)
    )?;
    writeln!(text, "Engine: {}", about.engine.unwrap_or("unknown"))?;
    writeln!(text, "When: {}", about.when)?;
    writeln!(text, "After: {} s", about.ran_for.as_secs())?;
    writeln!(
        text,
        "System: {} ({})",
        pulsar_crash::system_name(),
        std::env::consts::ARCH
    )?;
    if let Some(gpu) = about.gpu {
        writeln!(text, "Graphics card: {}", gpu.name)?;
        writeln!(text, "Graphics backend: {}", gpu.backend)?;
        writeln!(text, "Graphics driver: {}", gpu.driver)?;
    }
    if !ending.stack.is_empty() {
        write!(text, "\nWhere in the code\n\n{}", ending.stack)?;
        writeln!(text, "\nThe builds these are from\n")?;
        for module in ending.stack.modules() {
            writeln!(text, "{}: {}", module.name, build_of(&module))?;
        }
    }
    Ok(())
}

/// The id that the module's debug symbols have too.
pub(super) fn build_of(module: &Module) -> &str {
    module.build.as_deref().unwrap_or("unknown")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_names_the_graphics_card_and_its_driver() {
        let gpu = Gpu::new("GeForce", "Vulkan", "NVIDIA", "560.94");
        let mut about = About {
            name: "Game",
            version: None,
            engine: None,
            program: None,
            when: "now",
            ran_for: Duration::from_secs(3),
            send_to: "",
            gpu: Some(&gpu),
        };
        let ending = Ending::of_error("it stopped");
        let text = report(&about, &ending, &Default::default());
        assert!(
            text.contains(
                "Graphics card: GeForce\nGraphics backend: Vulkan\nGraphics driver: NVIDIA 560.94\n"
            ),
            "{text}"
        );
        about.gpu = None;
        let text = report(&about, &ending, &Default::default());
        assert!(!text.contains("Graphics"), "{text}");
    }
}
