//! GitHub avatar downloader.
//!
//! Derives a GitHub username from a commit email and the address of its
//! picture, which `ui_avatar` fetches.

/// Derive a GitHub username from a git commit email, if possible.
///
/// Handles both noreply formats:
/// - `username@users.noreply.github.com`
/// - `12345+username@users.noreply.github.com`
pub fn github_username_from_email(email: &str) -> Option<String> {
    let lower = email.to_lowercase();
    if let Some(local) = lower.strip_suffix("@users.noreply.github.com") {
        // Strip leading numeric id prefix: "12345+username" → "username"
        let username = if let Some(pos) = local.find('+') {
            &local[pos + 1..]
        } else {
            local
        };
        if !username.is_empty() {
            return Some(username.to_string());
        }
    }
    None
}

/// Build the avatar URL for a GitHub username.
pub fn avatar_url(username: &str) -> String {
    format!("https://github.com/{}.png?size=64", username)
}
