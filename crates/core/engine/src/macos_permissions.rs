//! The Accessibility permission of macOS, which the viewport needs to read the held keys and to lock the pointer.

#[cfg(target_os = "macos")]
use std::{fs, path::PathBuf};

#[cfg(target_os = "macos")]
#[link(name = "ApplicationServices", kind = "framework")]
// SAFETY: the declarations match `AXIsProcessTrusted` and `AXIsProcessTrustedWithOptions`, which the framework
// exports; the latter takes a `CFDictionaryRef` or null and returns a `Boolean` that is 0 or 1.
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const core::ffi::c_void) -> bool;
}

/// Has macOS show its question for the permission. It opens beside the editor and does not wait for the answer.
#[cfg(target_os = "macos")]
fn show_system_prompt() {
    use core_foundation_sys::base::{kCFAllocatorDefault, CFRelease};
    use core_foundation_sys::dictionary::{
        kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks, CFDictionaryCreate,
    };
    use core_foundation_sys::number::kCFBooleanTrue;
    use core_foundation_sys::string::{kCFStringEncodingUTF8, CFStringCreateWithCString};

    // SAFETY: the name is a NUL-terminated literal, and `keys` and `values` are live arrays of the length passed (1).
    // The boolean and the callbacks are statics of CoreFoundation. `key` and `options` follow the Create rule: each
    // is checked for null, used only before its release and released once.
    unsafe {
        let key = CFStringCreateWithCString(
            kCFAllocatorDefault,
            c"AXTrustedCheckOptionPrompt".as_ptr(),
            kCFStringEncodingUTF8,
        );
        if key.is_null() {
            return;
        }
        let keys = [key.cast()];
        let values = [kCFBooleanTrue.cast()];
        let options = CFDictionaryCreate(
            kCFAllocatorDefault,
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        if !options.is_null() {
            AXIsProcessTrustedWithOptions(options.cast());
            CFRelease(options.cast());
        }
        CFRelease(key.cast());
    }
}

#[cfg(target_os = "macos")]
fn prompt_state_file() -> Option<PathBuf> {
    let project_dirs = directories::ProjectDirs::from("dev", "Pulsar", "Pulsar")?;
    Some(
        project_dirs
            .data_local_dir()
            .join("permissions")
            .join("accessibility_prompt_last_unix_s"),
    )
}

#[cfg(target_os = "macos")]
fn now_unix_seconds() -> Option<u64> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some(dur.as_secs())
}

// std::fs allowed: the engine's own prompt-state file in the user dir, outside any project
#[allow(clippy::disallowed_methods)]
#[cfg(target_os = "macos")]
fn prompt_cooldown_active(cooldown_secs: u64) -> bool {
    let Some(path) = prompt_state_file() else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(last_prompt_s) = raw.trim().parse::<u64>() else {
        return false;
    };
    let Some(now_s) = now_unix_seconds() else {
        return false;
    };

    now_s.saturating_sub(last_prompt_s) < cooldown_secs
}

// std::fs allowed: the engine's own prompt-state file in the user dir, outside any project
#[allow(clippy::disallowed_methods)]
#[cfg(target_os = "macos")]
fn mark_prompted_now() {
    let Some(path) = prompt_state_file() else {
        return;
    };
    let Some(now_s) = now_unix_seconds() else {
        return;
    };

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, now_s.to_string());
}

/// Asks for the Accessibility permission when it is missing, at most every 12 hours.
///
/// The start does not wait for the answer: the viewport looks for the permission each time the camera takes the
/// pointer, so one given later works at once. A scripted run with quiet windows asks nobody.
#[cfg(target_os = "macos")]
pub fn ask_for_accessibility() {
    const PROMPT_COOLDOWN_SECS: u64 = 60 * 60 * 12;

    // SAFETY: `AXIsProcessTrusted` takes nothing and only reads this process's permission.
    if unsafe { AXIsProcessTrusted() } {
        return;
    }
    tracing::warn!(
        "[PERMISSIONS] The Accessibility permission is missing, so the viewport's camera takes no mouse and keyboard \
         input. Allow it under System Settings > Privacy & Security > Accessibility, for this program or for the \
         terminal that started it."
    );
    let quiet = ["PULSAR_BACKGROUND_WINDOWS", "PULSAR_OFFSCREEN_WINDOWS"]
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|value| value == "1"));
    if !quiet && !prompt_cooldown_active(PROMPT_COOLDOWN_SECS) {
        show_system_prompt();
        mark_prompted_now();
    }
}

#[cfg(not(target_os = "macos"))]
pub fn ask_for_accessibility() {}
