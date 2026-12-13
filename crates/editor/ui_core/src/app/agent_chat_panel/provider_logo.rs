// Brand artwork from Lobe Icons and Simple Icons.
// https://github.com/lobehub/lobe-icons
// https://github.com/simple-icons/simple-icons

use std::sync::Arc;

use gpui::{Image, ImageFormat};

pub(super) fn image(id: &str, plugin_logo: Option<&'static [u8]>) -> Option<Arc<Image>> {
    let bytes = plugin_logo.or_else(|| bundled(id))?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        bytes.to_vec(),
    )))
}

fn bundled(id: &str) -> Option<&'static [u8]> {
    Some(match id {
        "demo_random" => include_bytes!("provider_logos/demo.svg"),
        "docker_model_runner" => include_bytes!("provider_logos/docker.svg"),
        "anthropic" => include_bytes!("provider_logos/anthropic.svg"),
        "azure_openai" => include_bytes!("provider_logos/azure.svg"),
        "cohere" => include_bytes!("provider_logos/cohere.svg"),
        "deepseek" => include_bytes!("provider_logos/deepseek.svg"),
        "fireworks" => include_bytes!("provider_logos/fireworks.svg"),
        "gemini" => include_bytes!("provider_logos/gemini.svg"),
        "github_copilot" => include_bytes!("provider_logos/copilot.svg"),
        "groq" => include_bytes!("provider_logos/groq.svg"),
        "mistral" => include_bytes!("provider_logos/mistral.svg"),
        "openai" => include_bytes!("provider_logos/openai.svg"),
        "opencode_go" => include_bytes!("provider_logos/opencode.svg"),
        "opencode_zen" => include_bytes!("provider_logos/opencode.svg"),
        "openrouter" => include_bytes!("provider_logos/openrouter.svg"),
        "perplexity" => include_bytes!("provider_logos/perplexity.svg"),
        "together" => include_bytes!("provider_logos/together.svg"),
        "xai" => include_bytes!("provider_logos/grok.svg"),
        "aws_bedrock" => include_bytes!("provider_logos/bedrock.svg"),
        "vertex_ai" => include_bytes!("provider_logos/vertexai.svg"),
        "ollama" => include_bytes!("provider_logos/ollama.svg"),
        "lm_studio" => include_bytes!("provider_logos/lmstudio.svg"),
        "vllm" => include_bytes!("provider_logos/vllm.svg"),
        _ => return None,
    })
}
