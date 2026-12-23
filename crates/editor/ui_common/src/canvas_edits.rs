//! The names of the node graph canvas's undo steps, in the current language.
//!
//! The canvas and the graph editors name an edit with fixed English text
//! (`GraphCanvas::apply`), which their undo entries keep. The name is
//! translated when it is shown, so a language switch applies to steps that
//! are already in the history.

/// `(name the canvas gives the edit, its translation key)`.
const EDITS: &[(&str, &str)] = &[
    ("Add node", "CanvasEdit.AddNode"),
    ("Add comment", "CanvasEdit.AddComment"),
    ("Edit comment", "CanvasEdit.EditComment"),
    ("Edit property", "CanvasEdit.EditProperty"),
    ("AI edit", "CanvasEdit.AiEdit"),
    ("Auto layout", "CanvasEdit.AutoLayout"),
    ("Break pin links", "CanvasEdit.BreakPinLinks"),
    ("Insert reroute", "CanvasEdit.InsertReroute"),
    ("Move", "CanvasEdit.Move"),
    ("Move comment", "CanvasEdit.MoveComment"),
    ("Resize comment", "CanvasEdit.ResizeComment"),
    ("Zip tie wires", "CanvasEdit.ZipTieWires"),
    ("Move zip tie", "CanvasEdit.MoveZipTie"),
    ("Edit zip tie straight section", "CanvasEdit.EditZipTie"),
    ("Connect", "CanvasEdit.Connect"),
    ("Disconnect", "CanvasEdit.Disconnect"),
    ("Delete", "CanvasEdit.Delete"),
    ("Delete connection", "CanvasEdit.DeleteConnection"),
    ("Cut", "CanvasEdit.Cut"),
    ("Paste", "CanvasEdit.Paste"),
    ("Duplicate", "CanvasEdit.Duplicate"),
    ("Straighten", "CanvasEdit.Straighten"),
    ("Nudge", "CanvasEdit.Nudge"),
    ("Update pins", "CanvasEdit.UpdatePins"),
];

/// What the edit named `name` is called now; a name this table does not know
/// is shown as it is.
pub fn canvas_edit_label(name: &str) -> String {
    match EDITS.iter().find(|(edit, _)| *edit == name) {
        Some((_, key)) => rust_i18n::t!(*key).into_owned(),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_edit_name_has_its_own_translation() {
        for (name, key) in EDITS {
            assert_eq!(rust_i18n::t!(*key, locale = "en"), *name, "{key}");
            assert_ne!(rust_i18n::t!(*key, locale = "ja"), *name, "{key}");
        }
    }

    #[test]
    fn a_name_is_translated_when_it_is_shown_and_an_unknown_one_is_kept() {
        assert_eq!(canvas_edit_label("Move"), rust_i18n::t!("CanvasEdit.Move"));
        assert_eq!(canvas_edit_label("Frobnicate"), "Frobnicate");
    }
}
