# agent-providers

What the editor's built-in agent chat is made of. The providers it connects to are not here: they are the
`pulsar.ai` plugin (`plugins/vendor/ai`, repository `Plugin_AI`).

| Crate | What |
|---|---|
| `agent_chat_core` | The provider contract: `ProviderCrate`, `ChatProvider`, `AgentProviderRegistration`, saved connections |
| `agent_chat_tools` | Centralized tool execution |

To add a provider, add it to the plugin. Any plugin can offer one by adding an `AgentProviderRegistration` in its
root's `build`.
