//! URI Scheme Registration
//!
//! Registers the pulsar:// URI scheme with the operating system

use anyhow::{Context, Result};
#[cfg(any(windows, target_os = "linux"))]
use engine_fs::virtual_fs;
use std::env;
use sysuri::{is_registered, register, UriScheme};

const SCHEME_NAME: &str = "pulsar";
const SCHEME_DESCRIPTION: &str = "Pulsar Engine Project Protocol";

/// Ensure the pulsar:// URI scheme is registered with the OS
///
/// An existing registration is left alone, except on Linux and Windows when the program it points
/// at is gone (the engine that registered it was removed or moved): the running engine then takes
/// it over.
///
/// # Errors
/// Returns error if:
/// - Cannot get current executable path
/// - Registration fails
///
/// # Platform Support
/// - Windows: Registers in HKEY_CURRENT_USER (no admin required)
/// - macOS: Creates .app bundle in ~/Applications
/// - Linux: Creates .desktop file in ~/.local/share/applications/
pub fn ensure_uri_scheme_registered() -> Result<()> {
    tracing::debug!("Checking URI scheme registration...");

    // Check if already registered
    match is_registered(SCHEME_NAME) {
        Ok(true) if !handler_program_is_gone() => {
            tracing::info!("✅ pulsar:// URI scheme already registered");
            return Ok(());
        }
        Ok(true) => {
            tracing::info!("ℹ️  The registered pulsar:// handler is gone, registering this engine");
        }
        Ok(false) => {
            tracing::info!("ℹ️  URI scheme not registered, registering now...");
        }
        Err(e) => {
            tracing::warn!(
                "⚠️  Failed to check registration status: {}, attempting registration",
                e
            );
        }
    }

    // Get current executable path
    let exe_path = env::current_exe().context("Failed to get executable path")?;

    tracing::debug!("Executable path: {:?}", exe_path);

    // Create URI scheme
    let scheme = UriScheme::new(SCHEME_NAME, SCHEME_DESCRIPTION, exe_path);

    // Register with OS
    register(&scheme).context("Failed to register URI scheme")?;

    tracing::debug!("✓ Successfully registered pulsar:// URI scheme");

    Ok(())
}

/// Whether the handler this engine writes points at a program that no longer exists. A handler
/// another application registered is not looked at.
#[cfg(target_os = "linux")]
fn handler_program_is_gone() -> bool {
    let Some(home) = env::var_os("HOME") else {
        return false;
    };
    let file = std::path::PathBuf::from(home)
        .join(".local/share/applications")
        .join(format!("{SCHEME_NAME}-handler.desktop"));
    virtual_fs::read_to_string(&file).is_ok_and(|desktop| {
        desktop
            .lines()
            .find_map(|line| line.strip_prefix("Exec=")?.strip_suffix(" %u"))
            .is_some_and(program_is_gone)
    })
}

/// Only the user's own registration is read: it is the one this engine writes, and it wins over a
/// machine-wide one.
#[cfg(windows)]
fn handler_program_is_gone() -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(format!(
            "Software\\Classes\\{SCHEME_NAME}\\shell\\open\\command"
        ))
        .and_then(|key| key.get_value::<String, _>(""))
        .is_ok_and(|command| windows_handler_program(&command).is_some_and(program_is_gone))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn handler_program_is_gone() -> bool {
    false
}

/// The program of a Windows handler command in the form this engine writes, `"<program>" "%1"`.
#[cfg(any(windows, test))]
fn windows_handler_program(command: &str) -> Option<&str> {
    let program = command.strip_prefix('"')?.strip_suffix(r#"" "%1""#)?;
    (!program.contains('"')).then_some(program)
}

/// Whether `program` is certainly not there: a disk that cannot be asked leaves the handler alone.
#[cfg(any(windows, target_os = "linux"))]
fn program_is_gone(program: &str) -> bool {
    matches!(virtual_fs::exists(std::path::Path::new(program)), Ok(false))
}

#[cfg(test)]
mod command_tests {
    use super::windows_handler_program;

    #[test]
    fn only_a_command_in_the_form_the_engine_writes_names_a_program() {
        let program = r"C:\Program Files\Pulsar\pulsar_engine.exe";
        assert_eq!(
            windows_handler_program(&format!(r#""{program}" "%1""#)),
            Some(program)
        );
        for other in [
            r#"C:\other.exe %1"#,
            r#""C:\other.exe" --open "%1""#,
            r#""C:\other.exe""#,
            "",
        ] {
            assert_eq!(windows_handler_program(other), None, "{other}");
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;

    const CHILD: &str = "PULSAR_TEST_REGISTER_URI";

    /// Run the registration in a child process whose home is `home`, with a stand-in `xdg-mime`
    /// that remembers the default handler there.
    fn register_in(home: &Path) {
        let status = Command::new(env::current_exe().unwrap())
            .args(["--exact", "uri::registration::tests::registration_child"])
            .env(CHILD, "1")
            .env("HOME", home)
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn registration_child() {
        if env::var_os(CHILD).is_some() {
            ensure_uri_scheme_registered().unwrap();
        }
    }

    #[test]
    fn a_link_handler_is_written_and_replaced_only_once_its_program_is_gone() {
        let home = tempfile::tempdir().unwrap();
        let xdg_mime = home.path().join("xdg-mime");
        virtual_fs::write_file(
            &xdg_mime,
            b"#!/bin/sh\nif [ \"$1\" = default ]; then echo \"$2\" > \"$HOME/default\"; \
              else cat \"$HOME/default\" 2>/dev/null; fi\n",
        )
        .unwrap();
        let chmod = Command::new("chmod").arg("+x").arg(&xdg_mime).status();
        assert!(chmod.unwrap().success());
        let desktop = home
            .path()
            .join(".local/share/applications/pulsar-handler.desktop");
        let this_program = format!("Exec={} %u", env::current_exe().unwrap().display());

        register_in(home.path());
        let written = virtual_fs::read_to_string(&desktop).unwrap();
        assert!(written.contains(&this_program), "{written}");
        assert!(written.contains("MimeType=x-scheme-handler/pulsar;"));

        // Another engine that is still installed keeps the links.
        let other = written.replace(&this_program, "Exec=/bin/sh %u");
        virtual_fs::write_file(&desktop, other.as_bytes()).unwrap();
        register_in(home.path());
        assert_eq!(virtual_fs::read_to_string(&desktop).unwrap(), other);

        // A removed engine does not.
        let gone = written.replace(&this_program, "Exec=/removed/engine/pulsar %u");
        virtual_fs::write_file(&desktop, gone.as_bytes()).unwrap();
        register_in(home.path());
        assert!(virtual_fs::read_to_string(&desktop)
            .unwrap()
            .contains(&this_program));
    }
}
