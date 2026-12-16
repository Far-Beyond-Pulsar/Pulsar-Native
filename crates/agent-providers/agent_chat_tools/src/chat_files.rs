use std::{
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use agent_chat_core::ChatImage;
use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use engine_fs::{
    project_temp,
    providers::{FsProvider as _, LocalFsProvider},
};
use serde_json::{json, Value};

use crate::{ChatTool, ToolContext, ToolRegistry};

const KEY: &str = "agent_chat_files";
const MAX_FOLDER_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 512;
const MAX_TEXT_READ: usize = 128 * 1024;

#[derive(Clone)]
pub struct ChatFiles {
    pub project: PathBuf,
    pub chat: String,
    pub show_image: Arc<dyn Fn(ChatImage) -> std::result::Result<(), String> + Send + Sync>,
}

impl ChatFiles {
    pub fn attach(self, context: &mut ToolContext) {
        context.insert_extra(KEY, self);
    }
}

pub(crate) fn register(registry: &mut ToolRegistry) {
    for tool in [
        FileTool::List,
        FileTool::Read,
        FileTool::Write,
        FileTool::Show,
    ] {
        registry.register(Arc::new(tool));
    }
}

#[derive(Clone, Copy)]
enum FileTool {
    List,
    Read,
    Write,
    Show,
}

impl ChatTool for FileTool {
    fn name(&self) -> &str {
        match self {
            Self::List => "list_chat_files",
            Self::Read => "read_chat_file",
            Self::Write => "write_chat_file",
            Self::Show => "show_chat_image",
        }
    }

    fn description(&self) -> &str {
        match self {
            Self::List => "List this chat's scratch files or reusable AI memories for this project.",
            Self::Read => "Read a UTF-8 document from this chat's scratch folder or project AI memories.",
            Self::Write => "Create or replace a document in this chat's private scratch folder. Use area memory for durable project notes. For binary scratch files pass content as base64.",
            Self::Show => "Send an image from this chat's scratch folder to the user as an inline preview. Supported formats are PNG, JPEG, GIF, WebP and SVG.",
        }
    }

    fn parameters_schema(&self) -> Value {
        let name = json!({"type": "string", "description": "Plain file name with extension, without a directory."});
        let area = json!({"type": "string", "enum": ["scratch", "memory"], "default": "scratch"});
        let (properties, required) = match self {
            Self::List => (json!({"area": area}), json!([])),
            Self::Read => (json!({"area": area, "name": name}), json!(["name"])),
            Self::Write => (
                json!({
                    "area": area, "name": name, "content": {"type": "string"},
                    "encoding": {"type": "string", "enum": ["utf8", "base64"], "default": "utf8"}
                }),
                json!(["name", "content"]),
            ),
            Self::Show => (json!({"name": name}), json!(["name"])),
        };
        json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
    }

    fn execute(&self, args: Value, context: &ToolContext) -> Result<Value> {
        let files = context
            .get_extra::<ChatFiles>(KEY)
            .ok_or_else(|| anyhow!("Chat files are available from a project chat."))?;
        let argument = |key: &str| args[key].as_str().ok_or_else(|| anyhow!("Missing {key}."));
        let chat = match (self, args["area"].as_str().unwrap_or("scratch")) {
            (Self::Show, _) | (_, "scratch") => Some(files.chat.as_str()),
            (_, "memory") => None,
            _ => anyhow::bail!("Unknown chat file area."),
        };
        let guard = project_temp::lock();
        let folder =
            match project_temp::ai_directory(&files.project, chat, matches!(self, Self::Write)) {
                Ok(folder) => folder,
                Err(error) if project_temp::is_missing(&error) && matches!(self, Self::List) => {
                    return Ok(json!([]))
                }
                Err(error) => return Err(error.into()),
            };
        let local = LocalFsProvider::with_root(folder.clone())?;
        if matches!(self, Self::List) {
            let mut files = Vec::new();
            for entry in local.list_dir(&folder)? {
                if let Ok(metadata) = project_temp::regular_file(&folder.join(&entry.name)) {
                    files.push((entry.name, metadata.size));
                }
            }
            files.sort_unstable();
            return Ok(json!(files
                .into_iter()
                .take(MAX_FILES)
                .map(|(name, bytes)| json!({"name": name, "bytes": bytes}))
                .collect::<Vec<_>>()));
        }

        let name = project_temp::file_name(argument("name")?)?;
        let path = folder.join(name);
        match self {
            Self::List => unreachable!(),
            Self::Read => {
                let content = String::from_utf8(read_bounded(&local, &path, MAX_TEXT_READ)?)?;
                Ok(json!({"name": name, "content": content}))
            }
            Self::Write => {
                let content = argument("content")?;
                let data = match args["encoding"].as_str().unwrap_or("utf8") {
                    "utf8" => content.as_bytes().to_vec(),
                    "base64" if content.len() <= ChatImage::MAX_BYTES.div_ceil(3) * 4 => {
                        STANDARD.decode(content)?
                    }
                    _ => anyhow::bail!("Invalid encoding or file exceeds 5 MB."),
                };
                ensure!(
                    data.len() <= ChatImage::MAX_BYTES,
                    "Files are limited to 5 MB."
                );
                check_quota(&local, &folder, &path, data.len() as u64)?;
                local.write_file_atomically(&path, &data)?;
                Ok(json!({"name": name, "bytes": data.len()}))
            }
            Self::Show => {
                let bytes = read_bounded(&local, &path, ChatImage::MAX_BYTES)?;
                let mime = if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
                {
                    "image/svg+xml"
                } else {
                    let format = image::guess_format(&bytes)?;
                    let (width, height) =
                        image::ImageReader::with_format(std::io::Cursor::new(&bytes), format)
                            .into_dimensions()?;
                    ensure!(
                        u64::from(width) * u64::from(height) <= 24_000_000,
                        "Image exceeds 24 megapixels."
                    );
                    match format {
                        image::ImageFormat::Png => "image/png",
                        image::ImageFormat::Jpeg => "image/jpeg",
                        image::ImageFormat::Gif => "image/gif",
                        image::ImageFormat::WebP => "image/webp",
                        _ => anyhow::bail!("Unsupported image format."),
                    }
                };
                drop(guard);
                (files.show_image)(ChatImage::new(name.to_string(), mime, &bytes))
                    .map_err(|error| anyhow!(error))?;
                Ok(json!({"shown": name}))
            }
        }
    }
}

fn read_bounded(local: &LocalFsProvider, path: &Path, cap: usize) -> Result<Vec<u8>> {
    let metadata = project_temp::regular_file(path)?;
    ensure!(metadata.size <= cap as u64, "File exceeds the read limit.");
    let mut data = Vec::new();
    local
        .open_read(path)?
        .take(cap as u64 + 1)
        .read_to_end(&mut data)?;

    ensure!(data.len() <= cap, "File exceeds the read limit.");
    Ok(data)
}

fn check_quota(
    local: &LocalFsProvider,
    folder: &Path,
    destination: &Path,
    size: u64,
) -> Result<()> {
    match project_temp::regular_file(destination) {
        Ok(_) => {}
        Err(error) if project_temp::is_missing(&error) => {}
        Err(error) => return Err(error.into()),
    }
    let mut total = size;
    let mut count = 1;
    for entry in local.list_dir(folder)? {
        let path = folder.join(entry.name);
        if path != destination {
            if let Ok(metadata) = project_temp::regular_file(&path) {
                total = total.saturating_add(metadata.size);
                count += 1;
            }
        }
    }
    ensure!(
        total <= MAX_FOLDER_BYTES && count <= MAX_FILES,
        "The chat file folder is full."
    );
    Ok(())
}
