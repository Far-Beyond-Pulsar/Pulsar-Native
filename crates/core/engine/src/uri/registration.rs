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
/// it over. On Linux it also takes over an entry that names a path which must be quoted and is
/// not, as no desktop can start that.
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
        Ok(true) if !handler_is_broken() => {
            tracing::info!("✅ pulsar:// URI scheme already registered");
            return Ok(());
        }
        Ok(true) => {
            tracing::info!(
                "ℹ️  The registered pulsar:// handler cannot start, registering this engine"
            );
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
    #[cfg(target_os = "linux")]
    quote_desktop_program(&scheme.executable).context("Failed to quote the handler's program")?;

    tracing::debug!("✓ Successfully registered pulsar:// URI scheme");

    Ok(())
}

/// Whether the handler this engine writes can no longer start its program. A handler another
/// application registered is not looked at.
#[cfg(target_os = "linux")]
fn handler_is_broken() -> bool {
    let Some(file) = desktop_file() else {
        return false;
    };
    virtual_fs::read_to_string(&file).is_ok_and(|desktop| {
        let Some(exec) = desktop
            .lines()
            .find_map(|line| line.strip_prefix("Exec=")?.strip_suffix(" %u"))
        else {
            return false;
        };
        match desktop_program(exec) {
            Some(program) => program_is_gone(&program),
            None => true,
        }
    })
}

#[cfg(target_os = "linux")]
fn desktop_file() -> Option<std::path::PathBuf> {
    let home = env::var_os("HOME")?;
    Some(
        std::path::PathBuf::from(home)
            .join(".local/share/applications")
            .join(format!("{SCHEME_NAME}-handler.desktop")),
    )
}

/// Characters that make a desktop entry's `Exec` argument need quotes.
#[cfg(any(target_os = "linux", test))]
const EXEC_RESERVED: &[char] = &[
    ' ', '\t', '\n', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')',
    '`',
];

/// `program` as the program of a desktop entry's `Exec` key (Desktop Entry Specification, "The
/// Exec key"): quoted when it holds a reserved character, with the backslashes doubled once more
/// because the value is a string too, and `%` doubled so that it is not read as a field code.
#[cfg(any(target_os = "linux", test))]
fn desktop_exec(program: &str) -> String {
    let percent = program.replace('%', "%%");
    if !percent.contains(EXEC_RESERVED) {
        return percent;
    }
    let mut quoted = String::from("\"");
    for c in percent.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str(r"\\\\"),
            '\n' => quoted.push_str(r"\n"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The program named by the `Exec` argument `exec`, or `None` when no desktop can read it: a
/// reserved character outside quotes, as entries written before the quoting have.
#[cfg(any(target_os = "linux", test))]
fn desktop_program(exec: &str) -> Option<String> {
    let Some(quoted) = exec.strip_prefix('"').and_then(|e| e.strip_suffix('"')) else {
        return (!exec.contains(EXEC_RESERVED)).then(|| exec.replace("%%", "%"));
    };
    // First the escapes of a string value, then those inside quotes.
    let mut string = String::new();
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                'n' => string.push('\n'),
                other => string.push(other),
            },
            _ => string.push(c),
        }
    }
    let mut program = String::new();
    let mut chars = string.chars();
    while let Some(c) = chars.next() {
        program.push(if c == '\\' { chars.next()? } else { c });
    }
    Some(program.replace("%%", "%"))
}

/// `sysuri` writes the path into `Exec` as it is, which breaks on a space.
#[cfg(target_os = "linux")]
fn quote_desktop_program(program: &std::path::Path) -> Result<()> {
    let (Some(file), Some(program)) = (desktop_file(), program.to_str()) else {
        return Ok(());
    };
    let exec = desktop_exec(program);
    if exec != program {
        let desktop = virtual_fs::read_to_string(&file)?;
        let quoted = desktop.replace(&format!("Exec={program} %u"), &format!("Exec={exec} %u"));
        virtual_fs::write_file(&file, quoted.as_bytes())?;
    }
    Ok(())
}

/// Only the user's own registration is read: it is the one this engine writes, and it wins over a
/// machine-wide one.
#[cfg(windows)]
fn handler_is_broken() -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(format!(
            "Software\\Classes\\{SCHEME_NAME}\\shell\\open\\command"
        ))
        .and_then(|key| key.get_value::<String, _>(""))
        .is_ok_and(|command| windows_handler_program(&command).is_some_and(program_is_gone))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn handler_is_broken() -> bool {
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
    use super::{desktop_exec, desktop_program, windows_handler_program};

    #[test]
    fn a_program_is_quoted_for_a_desktop_entry_only_when_it_must_be() {
        let plain = "/opt/pulsar/pulsar_engine";
        assert_eq!(desktop_exec(plain), plain);
        assert_eq!(
            desktop_exec("/home/me/My Engines/pulsar"),
            r#""/home/me/My Engines/pulsar""#
        );
        assert_eq!(desktop_exec("/a$b/100%/pulsar"), r#""/a\\$b/100%%/pulsar""#);
        assert_eq!(desktop_exec(r"/a\b/pulsar"), r#""/a\\\\b/pulsar""#);
        for program in [
            plain,
            "/home/me/My Engines/pulsar",
            r#"/q"uo`te/$x/(1)/50%/back\slash"#,
        ] {
            assert_eq!(
                desktop_program(&desktop_exec(program)).as_deref(),
                Some(program)
            );
        }
        assert_eq!(desktop_program("/home/me/My Engines/pulsar"), None);
    }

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
        let this_program = format!(
            "Exec={} %u",
            desktop_exec(env::current_exe().unwrap().to_str().unwrap())
        );

        register_in(home.path());
        let written = virtual_fs::read_to_string(&desktop).unwrap();
        assert!(written.contains(&this_program), "{written}");
        assert!(written.contains("MimeType=x-scheme-handler/pulsar;"));

        // Another engine that is still installed keeps the links.
        let other = written.replace(&this_program, "Exec=/bin/sh %u");
        virtual_fs::write_file(&desktop, other.as_bytes()).unwrap();
        register_in(home.path());
        assert_eq!(virtual_fs::read_to_string(&desktop).unwrap(), other);

        // Nor does an entry no desktop can read: a path with a space and no quotes.
        let unquoted = written.replace(&this_program, "Exec=/My Engines/pulsar %u");
        virtual_fs::write_file(&desktop, unquoted.as_bytes()).unwrap();
        register_in(home.path());
        assert!(virtual_fs::read_to_string(&desktop)
            .unwrap()
            .contains(&this_program));

        // A removed engine does not.
        let gone = written.replace(&this_program, "Exec=/removed/engine/pulsar %u");
        virtual_fs::write_file(&desktop, gone.as_bytes()).unwrap();
        register_in(home.path());
        assert!(virtual_fs::read_to_string(&desktop)
            .unwrap()
            .contains(&this_program));
    }
}
