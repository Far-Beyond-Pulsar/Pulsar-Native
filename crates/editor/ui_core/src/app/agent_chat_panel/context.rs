use gpui::*;

use super::panel::AgentChatPanel;
use super::types::*;

impl AgentChatPanel {
    pub(super) const COMPACTION_SUMMARY_CHAR_BUDGET: usize = 2_400;

    pub(super) fn active_context_chars(&self) -> usize {
        let tokens = self
            .active_model()
            .and_then(|m| {
                if m.context_tokens > 0 {
                    Some(m.context_tokens as usize)
                } else {
                    Self::infer_context_tokens(m.id)
                }
            })
            .unwrap_or(6_000);
        tokens * 7 / 2
    }

    pub(super) fn infer_context_tokens(id: &str) -> Option<usize> {
        let id = id.to_ascii_lowercase();
        if id.contains("gpt-4.1") {
            return Some(1_047_576);
        }
        if id.contains("gpt-4o") {
            return Some(128_000);
        }
        if id.contains("o4-mini") || id == "o4-mini" {
            return Some(200_000);
        }
        if id == "o3" {
            return Some(200_000);
        }
        if id.contains("gpt-5") {
            return Some(200_000);
        }
        if id.contains("claude") {
            return Some(200_000);
        }
        if id.contains("gemini-2") {
            return Some(1_048_576);
        }
        if id.contains("gemini") {
            return Some(1_048_576);
        }
        if id.contains("codestral") {
            return Some(256_000);
        }
        if id.contains("mistral") || id.contains("ministral") {
            return Some(128_000);
        }
        if id.contains("mixtral") {
            return Some(32_768);
        }
        if id.contains("llama") {
            return Some(131_072);
        }
        if id.contains("qwen") {
            return Some(131_072);
        }
        if id.contains("deepseek-reasoner") {
            return Some(131_072);
        }
        if id.contains("deepseek") {
            return Some(65_536);
        }
        if id.contains("grok") {
            return Some(131_072);
        }
        if id.contains("command-a") {
            return Some(256_000);
        }
        if id.contains("command-r") {
            return Some(128_000);
        }
        if id.contains("sonar") {
            return Some(200_000);
        }
        if id.contains("phi-4") {
            return Some(16_384);
        }
        if id.contains("gemma") {
            return Some(32_768);
        }
        None
    }

    pub(super) fn format_tool_result_preview(tool_name: &str, raw: &str) -> String {
        if tool_name == "web_search" {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(raw) {
                if let Some(results) = json.get("results").and_then(|r| r.as_array()) {
                    let lines: Vec<String> = results
                        .iter()
                        .take(5)
                        .enumerate()
                        .map(|(i, r)| {
                            let title = r.get("title").and_then(|v| v.as_str()).unwrap_or("—");
                            let url = r.get("url").and_then(|v| v.as_str()).unwrap_or("");
                            let summary = r
                                .get("summary")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .chars()
                                .take(120)
                                .collect::<String>();
                            format!("[{}] {}\n    {}\n    {}", i + 1, title, summary, url)
                        })
                        .collect();
                    return lines.join("\n\n");
                }
            }
        }

        if tool_name == "fetch_url" {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(raw) {
                if let Some(content) = json.get("content").and_then(|v| v.as_str()) {
                    let preview: String = content.chars().take(400).collect();
                    return format!("{}…", preview);
                }
            }
        }

        if raw.len() > 300 {
            format!(
                "{}…",
                &raw[..raw
                    .char_indices()
                    .nth(300)
                    .map(|(i, _)| i)
                    .unwrap_or(raw.len())]
            )
        } else {
            raw.to_string()
        }
    }

    /// Expand `@path` references in a prompt into fenced file contents.
    ///
    /// Supports `@file.rs`, line ranges (`@file.rs:10-40`) and directories (a
    /// bounded listing instead of a dump). Each file is capped at
    /// [`ai::FILE_REFERENCE_MAX_CHARS`] with a truncation notice, so one large
    /// attachment cannot crowd out the conversation. Reads stay inside the
    /// workspace root; anything outside is reported rather than silently read.
    pub(super) fn expand_file_references(text: &str, workspace_root: &std::path::Path) -> String {
        use engine_fs::virtual_fs as fs;
        use pulsar_settings::editor::ai::FILE_REFERENCE_MAX_CHARS;

        let mut injections = Vec::new();
        for word in text.split_whitespace() {
            if !word.starts_with('@') {
                continue;
            }
            let reference = &word[1..];
            if reference.is_empty() {
                continue;
            }
            // Split an optional `:start-end` line range off the path.
            let (path_str, range) = match reference.rsplit_once(':') {
                Some((path, range)) if is_line_range(range) => (path, Some(range)),
                _ => (reference, None),
            };
            if path_str.is_empty() {
                continue;
            }

            let candidates = [
                std::path::PathBuf::from(path_str),
                workspace_root.join(path_str),
            ];
            // An unreadable path simply does not match; the "no such file" note
            // below covers both missing and inaccessible.
            let candidate = candidates.iter().find(|c| fs::exists(c).unwrap_or(false));
            let Some(candidate) = candidate else {
                injections.push(format!("@{reference}: no such file or directory."));
                continue;
            };
            if !within_workspace(candidate, workspace_root) {
                injections.push(format!(
                    "@{reference}: outside the project root, so it was not read."
                ));
                continue;
            }

            if fs::is_dir(candidate) {
                match list_directory(candidate, workspace_root) {
                    Ok(listing) => {
                        injections.push(format!("// Directory {}\n{listing}", candidate.display()))
                    }
                    Err(note) => injections.push(format!("@{reference}: {note}")),
                }
                continue;
            }

            let Ok(content) = fs::read_to_string(candidate) else {
                injections.push(format!("@{reference}: could not be read as text."));
                continue;
            };
            let ext = candidate.extension().and_then(|e| e.to_str()).unwrap_or("");
            let display = relative_display(candidate, workspace_root);
            let body = match apply_line_range(&content, range) {
                Some(body) => truncate_chars(&body, FILE_REFERENCE_MAX_CHARS),
                None => format!("(could not apply line range `{}`)", range.unwrap_or("")),
            };
            injections.push(format!("```{ext}\n// {display}\n{body}\n```"));
        }

        if injections.is_empty() {
            return text.to_string();
        }
        format!("{}\n\n{}", injections.join("\n\n"), text)
    }
}

/// Whether a trailing `:…` segment looks like a line range (`10`, `10-40`).
pub(super) fn is_line_range(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .split('-')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

/// Whether `path` resolves inside `root`. Shared with the project-instructions
/// reader so both refuse to follow paths out of the tree.
///
/// Containment is decided on the **canonical** path, not the string handed in: a
/// lexical check can be walked around with `..` segments (or a drive prefix on
/// Windows), which would validate one path while the filesystem reads another. A
/// path that cannot be canonicalised — missing, or a cloud/virtual path with no
/// local identity — is treated as outside, so the check fails closed.
pub(super) fn within_workspace(path: &std::path::Path, root: &std::path::Path) -> bool {
    let (Ok(canonical_path), Ok(canonical_root)) = (
        engine_fs::virtual_fs::canonicalize(path),
        engine_fs::virtual_fs::canonicalize(root),
    ) else {
        return false;
    };
    let normalise = |p: &std::path::Path| {
        p.components()
            .filter_map(|component| match component {
                std::path::Component::Normal(part) => Some(part.to_string_lossy().to_lowercase()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/")
    };
    let path_key = normalise(&canonical_path);
    let root_key = normalise(&canonical_root);
    !root_key.is_empty() && (path_key == root_key || path_key.starts_with(&format!("{root_key}/")))
}

/// A project-relative display path when possible, else the full path.
fn relative_display(path: &std::path::Path, root: &std::path::Path) -> String {
    path.strip_prefix(root)
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.display().to_string())
}

/// Keep `text` within `max_chars`, appending a notice when it had to be cut.
pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut kept = String::new();
    for ch in text.chars().take(max_chars) {
        kept.push(ch);
    }
    format!("{kept}\n… [truncated at {max_chars} characters; read more with code_editor_read]")
}

/// Apply a `start-end` (or single `start`) 1-based inclusive line range.
pub(super) fn apply_line_range(content: &str, range: Option<&str>) -> Option<String> {
    let Some(range) = range else {
        return Some(content.to_string());
    };
    let lines: Vec<&str> = content.lines().collect();
    let (start, end) = match range.split_once('-') {
        Some((start, end)) => (start.parse::<usize>().ok()?, end.parse::<usize>().ok()?),
        None => {
            let only = range.parse::<usize>().ok()?;
            (only, only)
        }
    };
    if start == 0 || start > end || start > lines.len() {
        return None;
    }
    let end = end.min(lines.len());
    Some(lines[start - 1..end].join("\n"))
}

/// A bounded listing of a directory referenced by `@dir`, so the AI sees what is
/// there without pulling every file's contents into context.
fn list_directory(dir: &std::path::Path, root: &std::path::Path) -> Result<String, String> {
    use engine_fs::virtual_fs as fs;
    const MAX_ENTRIES: usize = 200;

    let entries = fs::list_dir(dir).map_err(|_| "could not be listed".to_string())?;
    let mut lines = Vec::new();
    let mut truncated = false;
    for entry in &entries {
        if lines.len() >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        let kind = if entry.is_dir { "/" } else { "" };
        lines.push(format!("  {}{kind}", entry.name));
    }
    if entries.is_empty() {
        return Ok("  (empty)".to_string());
    }
    if truncated {
        lines.push(format!(
            "  … [{} of {} entries shown]",
            MAX_ENTRIES,
            entries.len()
        ));
    }
    let _ = root;
    Ok(lines.join("\n"))
}

impl AgentChatPanel {
    pub(super) fn jump_to_bottom(&self) {
        self.messages_scroll_handle.scroll_to_bottom();
    }

    pub(super) fn format_elapsed(started_ms: u64, finished_ms: Option<u64>, now_ms: u64) -> String {
        if started_ms == 0 {
            return String::new();
        }
        let end = finished_ms.unwrap_or(now_ms);
        let elapsed_ms = end.saturating_sub(started_ms);
        if elapsed_ms < 1_000 {
            format!("{}ms", elapsed_ms)
        } else {
            format!("{:.1}s", elapsed_ms as f32 / 1_000.0)
        }
    }

    pub(super) fn display_item_height(item: &DisplayItem) -> Pixels {
        fn line_height(content: &str, per_line_px: f32, overhead_px: f32) -> Pixels {
            let visual_lines: usize = content
                .lines()
                .map(|line| line.chars().count().max(1).div_ceil(64))
                .sum::<usize>()
                .max(1);
            px(overhead_px + visual_lines as f32 * per_line_px)
        }

        match item {
            DisplayItem::UserMessage { content, .. }
            | DisplayItem::AssistantMessage { content, .. } => line_height(content, 18.0, 44.0),
            DisplayItem::ToolCallGroup {
                calls, is_expanded, ..
            } => {
                if *is_expanded {
                    px(56.0 + calls.len() as f32 * 80.0)
                } else {
                    px(40.0)
                }
            }
            DisplayItem::ToolApproval { .. } => px(150.0),
            DisplayItem::AssistantImage { .. } => super::images::TRANSCRIPT_IMAGE_HEIGHT,
            DisplayItem::CompactionSummary {
                summary,
                is_expanded,
                ..
            } => {
                if *is_expanded {
                    line_height(summary, 15.0, 48.0)
                } else {
                    px(36.0)
                }
            }
            DisplayItem::SystemPrompt {
                content,
                is_expanded,
                ..
            } => {
                if *is_expanded {
                    line_height(content, 16.0, 56.0)
                } else {
                    px(40.0)
                }
            }
            DisplayItem::ThinkingBlock {
                content,
                is_expanded,
                ..
            } => {
                if *is_expanded {
                    line_height(content, 16.0, 56.0)
                } else {
                    px(40.0)
                }
            }
            DisplayItem::SubagentInvocation {
                steps, is_expanded, ..
            } => {
                if *is_expanded {
                    px(52.0 + steps.len() as f32 * 75.0)
                } else {
                    px(40.0)
                }
            }
        }
    }
}
