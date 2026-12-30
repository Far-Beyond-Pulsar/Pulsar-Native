//! The `language::` natives every script has: choosing the language the game
//! is shown in, and looking a text up in it.
//!
//! They work on the world's `pulsar_localization::Localization` at once: a
//! text translated right after Set Language is in the new language. The tick
//! loop keeps the choice and raises `LanguageChanged` after the script phase.

use pulsar_localization::{fill, of};
use pulsar_script_vm::{Host, NativeFn, NativeRegistration};

/// Called by `scripting::new_runtime` so the linker keeps this module's
/// registrations in every host that builds the engine's runtime.
pub(crate) fn keep_linked() {}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("language::set")
                .doc(
                    "Show the game in a language it has a translation file for (`de`, `pt-BR`), \
                     or in the source language. The nearest one is taken: `es-MX` finds a game's \
                     `es`. The choice is kept for the next time the game starts, and the event \
                     `LanguageChanged` follows. Widgets change by themselves. A language the game \
                     does not have changes nothing.",
                )
                .attr("category", "Language")
                .attr("display_name", "Set Language")
                .params(["language"])
                .build(|host: &mut Host<'_>, language: String| {
                    if let Err(error) = of(host.world()).set(&language) {
                        tracing::warn!("language::set: {error}");
                    }
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("language::current")
                .doc(
                    "The code of the language the game is shown in (`de`).",
                )
                .side_effect_free()
                .attr("category", "Language")
                .attr("display_name", "Get Language")
                .build(|host: &mut Host<'_>| of(host.world()).language().code().to_owned())
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("language::available")
                .doc(
                    "The codes of the languages the game can be shown in, the source language \
                     included: what an options menu lists.",
                )
                .side_effect_free()
                .attr("category", "Language")
                .attr("display_name", "Get Languages")
                .build(|host: &mut Host<'_>| -> Vec<String> { of(host.world()).available() })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("language::name_of")
                .doc(
                    "What a language calls itself (`Deutsch` for `de`): the `$name` of its \
                     translation file. The code itself when the file has none.",
                )
                .side_effect_free()
                .attr("category", "Language")
                .attr("display_name", "Get Language Name")
                .params(["language"])
                .build(|host: &mut Host<'_>, language: String| of(host.world()).name_of(&language))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("language::translate")
                .doc(
                    "A text in the language the game is shown in, or the text itself when no \
                     translation file has it. A text that a widget shows as it is needs no \
                     Translate.",
                )
                .side_effect_free()
                .attr("category", "Language")
                .attr("display_name", "Translate")
                .params(["text"])
                .build(|host: &mut Host<'_>, text: String| {
                    of(host.world()).language().translate(&text).to_owned()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("language::translate_count")
                .doc(
                    "A text that comes with a number, in the language the game is shown in and \
                     the form the number needs (`1 coin`, `5 coins`). `%{count}` in the text \
                     becomes the number.",
                )
                .side_effect_free()
                .attr("category", "Language")
                .attr("display_name", "Translate Count")
                .params(["text", "count"])
                .build(|host: &mut Host<'_>, text: String, count: i64| {
                    of(host.world()).language().translate_count(&text, count)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("language::fill")
                .doc(
                    "Replace `%{name}` in a text by a value: translate `Welcome, %{player}!` \
                     first, then fill in the player, so that each language can put the name where \
                     it belongs.",
                )
                .side_effect_free()
                .attr("category", "Language")
                .attr("display_name", "Fill In Text")
                .params(["text", "name", "value"])
                .build(|text: String, name: String, value: String| fill(&text, &name, &value))
        },
    }
}
