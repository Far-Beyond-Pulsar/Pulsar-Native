use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use crate::ChatMessage;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatImage {
    pub name: String,
    pub mime: String,
    pub id: u64,
    pub data: Arc<String>,
}

impl ChatImage {
    pub const MAX_BYTES: usize = 5 * 1024 * 1024;
    pub const MAX_PER_MESSAGE: usize = 4;

    pub fn new(name: String, mime: &str, bytes: &[u8]) -> Self {
        let mut hash = DefaultHasher::new();
        bytes.hash(&mut hash);
        Self {
            name,
            mime: mime.into(),
            id: hash.finish(),
            data: Arc::new(STANDARD.encode(bytes)),
        }
    }

    pub fn bytes(&self) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(
            self.data.len() <= Self::MAX_BYTES.div_ceil(3) * 4,
            "Image is too large."
        );
        let bytes = STANDARD.decode(self.data.as_bytes())?;
        anyhow::ensure!(bytes.len() <= Self::MAX_BYTES, "Image is too large.");
        Ok(bytes)
    }
}

impl ChatMessage {
    pub fn openai_content(&self) -> Value {
        if self.images.is_empty() {
            return json!(self.content);
        }
        let mut parts = Vec::with_capacity(self.images.len() + 1);
        if !self.content.is_empty() {
            parts.push(json!({"type": "text", "text": self.content}));
        }
        parts.extend(self.images.iter().map(|image| {
            json!({
                "type": "image_url",
                "image_url": {"url": format!("data:{};base64,{}", image.mime, image.data)},
            })
        }));
        Value::Array(parts)
    }

    pub fn anthropic_content(&self) -> Value {
        if self.images.is_empty() {
            return json!(self.content);
        }
        let mut parts = Vec::with_capacity(self.images.len() + 1);
        if !self.content.is_empty() {
            parts.push(json!({"type": "text", "text": self.content}));
        }
        parts.extend(self.images.iter().map(|image| json!({
            "type": "image", "source": {"type": "base64", "media_type": image.mime, "data": image.data},
        })));
        Value::Array(parts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChatRole;

    #[test]
    fn image_only_messages_have_binary_parts_for_each_provider_format() {
        let image = ChatImage::new("test.png".into(), "image/png", b"abc");
        let message = ChatMessage {
            role: ChatRole::User,
            content: String::new(),
            images: vec![image.clone()],
            tool_call_id: None,
            tool_calls: Vec::new(),
        };
        assert_eq!(
            message.openai_content()[0]["image_url"]["url"],
            "data:image/png;base64,YWJj"
        );
        assert_eq!(message.anthropic_content()[0]["source"]["data"], "YWJj");
        let restored: ChatImage = serde_json::from_value(json!(image)).unwrap();
        assert_eq!(restored.bytes().unwrap(), b"abc");
    }
}
