use super::*;
use agent_chat_core::ChatImage;
use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::providers::{FsProvider as _, LocalFsProvider};
use gpui::{ClipboardEntry, Image, ImageFormat, ObjectFit, StyledImage as _};
use std::io::Read as _;
use ui::input::Paste;
use ui_common::in_task::InTask as _;

pub(super) const TRANSCRIPT_IMAGE_HEIGHT: Pixels = px(208.);

enum ImageInput {
    File(PathBuf),
    Clipboard(Image),
}

impl AgentChatPanel {
    pub(super) fn draft_images(&self) -> &[ChatImage] {
        self.image_drafts
            .get(&self.current_chat_id)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(super) fn pick_chat_images(&mut self, cx: &mut Context<Self>) {
        let chat = self.current_chat_id.clone();
        let project = engine_state::get_project_path();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach images".into()),
        });
        cx.spawn(async move |panel, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = panel.update(cx, |this, cx| {
                if this.current_chat_id == chat && engine_state::get_project_path() == project {
                    this.add_chat_images(paths.into_iter().map(ImageInput::File).collect(), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn paste_chat_images(
        &mut self,
        _: &Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .prompt_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let inputs: Vec<_> = item
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(ImageInput::Clipboard(image.clone())),
                _ => None,
            })
            .collect();
        if !inputs.is_empty() {
            cx.stop_propagation();
            self.add_chat_images(inputs, cx);
        }
    }

    fn add_chat_images(&mut self, mut inputs: Vec<ImageInput>, cx: &mut Context<Self>) {
        if self.current_chat_id.is_empty() {
            self.start_new_chat(cx);
        }
        let remaining = ChatImage::MAX_PER_MESSAGE.saturating_sub(self.draft_images().len());
        if remaining == 0 {
            self.image_status = Some("A message can contain up to four images.".into());
            cx.notify();
            return;
        }
        let omitted = inputs.len() > remaining;
        inputs.truncate(remaining);
        let chat = self.current_chat_id.clone();
        let project = engine_state::get_project_path();
        self.image_batches += 1;
        self.image_status = Some("Reading images…".into());
        cx.in_task(
            TaskDescription::new("Attach chat images", "AI chat", TaskDuration::Short),
            move |task| {
                task.set_phase("Reading and validating images");
                inputs.into_iter().map(load_image).collect::<Vec<_>>()
            },
            move |panel, images, cx| {
                panel.image_batches -= 1;
                if engine_state::get_project_path() != project {
                    cx.notify();
                    return;
                }
                let active = panel.current_chat_id == chat;
                let draft = panel.image_drafts.entry(chat).or_default();
                let mut status = omitted.then(|| "A message can contain up to four images.".into());
                for image in images {
                    match image {
                        Ok(image) if draft.len() < ChatImage::MAX_PER_MESSAGE => draft.push(image),
                        Ok(_) => status = Some("A message can contain up to four images.".into()),
                        Err(error) => status = Some(error.to_string()),
                    }
                }
                if active {
                    panel.image_status = status;
                }
                cx.notify();
            },
        )
        .detach();
        cx.notify();
    }

    pub(super) fn render_chat_image(&self, image: &ChatImage, draft: bool, cx: &App) -> AnyElement {
        let mut previews = self.image_previews.borrow_mut();
        let preview = previews.get(&image.id).cloned().or_else(|| {
            let format = match image.mime.as_str() {
                "image/png" => ImageFormat::Png,
                "image/jpeg" => ImageFormat::Jpeg,
                "image/gif" => ImageFormat::Gif,
                "image/webp" => ImageFormat::Webp,
                "image/svg+xml" => ImageFormat::Svg,
                _ => return None,
            };
            let preview = Arc::new(Image::from_bytes(format, image.bytes().ok()?));
            if previews.len() >= 64 {
                previews.clear();
            }
            previews.insert(image.id, preview.clone());
            Some(preview)
        });
        let height = if draft {
            px(54.)
        } else {
            TRANSCRIPT_IMAGE_HEIGHT - px(24.)
        };
        // A transcript image opens in the pop-out viewer when clicked.
        let popout_preview = preview.clone();
        let popout_name = image.name.clone();
        v_flex()
            .w_full()
            .min_w_0()
            .h(height + if draft { px(0.) } else { px(24.) })
            .justify_center()
            .child(
                gpui::img(preview.unwrap_or_else(|| Arc::new(Image::empty())))
                    .w_full()
                    .h(height)
                    .rounded(px(5.))
                    .object_fit(if draft {
                        ObjectFit::Cover
                    } else {
                        ObjectFit::Contain
                    })
                    .with_fallback(|| div().child("Image unavailable").into_any_element())
                    .when(!draft && popout_preview.is_some(), |el| {
                        el.cursor_pointer().on_click(move |_, _, cx| {
                            if let Some(preview) = popout_preview.clone() {
                                super::image_viewer::open_image_viewer(
                                    preview,
                                    popout_name.clone(),
                                    cx,
                                );
                            }
                        })
                    }),
            )
            .when(!draft, |el| {
                el.child(
                    div()
                        .text_xs()
                        .truncate()
                        .text_color(cx.theme().muted_foreground)
                        .child(image.name.clone()),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_image_drafts(&self, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .px_2()
            .pt_2()
            .children(
                self.draft_images()
                    .iter()
                    .enumerate()
                    .map(|(index, image)| {
                        div()
                            .relative()
                            .w(px(62.))
                            .h(px(54.))
                            .child(self.render_chat_image(image, true, cx))
                            .child(
                                Button::new(("remove-chat-image", index))
                                    .absolute()
                                    .top(px(2.))
                                    .right(px(2.))
                                    .with_size(px(18.))
                                    .px_0()
                                    .label("×")
                                    .tooltip(format!("Remove {}", image.name))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(draft) =
                                            this.image_drafts.get_mut(&this.current_chat_id)
                                        {
                                            if index < draft.len() {
                                                draft.remove(index);
                                            }
                                        }
                                        this.image_status = None;
                                        cx.notify();
                                    })),
                            )
                    }),
            )
            .into_any_element()
    }
}

fn load_image(input: ImageInput) -> anyhow::Result<ChatImage> {
    let (name, bytes) = match input {
        ImageInput::Clipboard(image) => ("Pasted image".to_string(), image.bytes),
        ImageInput::File(path) => {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            anyhow::ensure!(
                LocalFsProvider::new().metadata(&path)?.size <= ChatImage::MAX_BYTES as u64,
                "{name} exceeds 5 MB."
            );
            let mut data = Vec::new();
            LocalFsProvider::new()
                .open_read(&path)?
                .take(ChatImage::MAX_BYTES as u64 + 1)
                .read_to_end(&mut data)?;
            (name, data)
        }
    };
    anyhow::ensure!(bytes.len() <= ChatImage::MAX_BYTES, "{name} exceeds 5 MB.");
    let format = image::guess_format(&bytes)?;
    let mime = match format {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::WebP => "image/webp",
        image::ImageFormat::Gif => "image/gif",
        _ => anyhow::bail!("Attach a PNG, JPEG, WebP, or GIF image."),
    };
    let (width, height) =
        image::ImageReader::with_format(std::io::Cursor::new(&bytes), format).into_dimensions()?;
    anyhow::ensure!(
        u64::from(width) * u64::from(height) <= 24_000_000,
        "{name} exceeds 24 megapixels."
    );
    Ok(ChatImage::new(name, mime, &bytes))
}
