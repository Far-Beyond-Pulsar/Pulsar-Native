//! Display names, in the interface language, of the format crate's values. Their
//! own `label`s stay English; the undo history's step names are matched here when
//! they are drawn.

use rust_i18n::t;
use sprite_format::document::{InkKind, Tool};
use sprite_format::{BlendMode, Direction, SliceKind};

pub(crate) fn tool(tool: Tool) -> String {
    match tool {
        Tool::Pencil => t!("Sprite.Tool.Pencil").to_string(),
        Tool::Eraser => t!("Sprite.Tool.Eraser").to_string(),
        Tool::Line => t!("Sprite.Tool.Line").to_string(),
        Tool::Rect => t!("Sprite.Tool.Rect").to_string(),
        Tool::Ellipse => t!("Sprite.Tool.Ellipse").to_string(),
        Tool::Fill => t!("Sprite.Tool.Fill").to_string(),
        Tool::Eyedropper => t!("Sprite.Tool.Eyedropper").to_string(),
        Tool::SelectRect => t!("Sprite.Tool.SelectRect").to_string(),
        Tool::SelectEllipse => t!("Sprite.Tool.SelectEllipse").to_string(),
        Tool::Lasso => t!("Sprite.Tool.Lasso").to_string(),
        Tool::Wand => t!("Sprite.Tool.Wand").to_string(),
        Tool::Move => t!("Sprite.Tool.Move").to_string(),
        Tool::Slice => t!("Sprite.Tool.Slice").to_string(),
        Tool::Pivot => t!("Sprite.Tool.Pivot").to_string(),
        Tool::Pan => t!("Sprite.Tool.Pan").to_string(),
    }
}

pub(crate) fn ink(ink: InkKind) -> String {
    match ink {
        InkKind::Normal => t!("Sprite.Ink.Normal").to_string(),
        InkKind::LockAlpha => t!("Sprite.Ink.LockAlpha").to_string(),
        InkKind::Lighten => t!("Sprite.Ink.Lighten").to_string(),
        InkKind::Darken => t!("Sprite.Ink.Darken").to_string(),
        InkKind::Dither => t!("Sprite.Ink.Dither").to_string(),
    }
}

pub(crate) fn direction(direction: Direction) -> String {
    match direction {
        Direction::Forward => t!("Sprite.Direction.Forward").to_string(),
        Direction::Reverse => t!("Sprite.Direction.Reverse").to_string(),
        Direction::PingPong => t!("Sprite.Direction.PingPong").to_string(),
        Direction::PingPongReverse => t!("Sprite.Direction.PingPongReverse").to_string(),
    }
}

pub(crate) fn slice_kind(kind: SliceKind) -> String {
    match kind {
        SliceKind::Region => t!("Sprite.SliceKind.Region").to_string(),
        SliceKind::Hitbox => t!("Sprite.SliceKind.Hitbox").to_string(),
        SliceKind::Hurtbox => t!("Sprite.SliceKind.Hurtbox").to_string(),
        SliceKind::Socket => t!("Sprite.SliceKind.Socket").to_string(),
    }
}

pub(crate) fn blend(mode: BlendMode) -> String {
    match mode {
        BlendMode::Normal => t!("Sprite.Blend.Normal").to_string(),
        BlendMode::Multiply => t!("Sprite.Blend.Multiply").to_string(),
        BlendMode::Screen => t!("Sprite.Blend.Screen").to_string(),
        BlendMode::Overlay => t!("Sprite.Blend.Overlay").to_string(),
        BlendMode::Darken => t!("Sprite.Blend.Darken").to_string(),
        BlendMode::Lighten => t!("Sprite.Blend.Lighten").to_string(),
        BlendMode::Add => t!("Sprite.Blend.Add").to_string(),
        BlendMode::Subtract => t!("Sprite.Blend.Subtract").to_string(),
        BlendMode::Difference => t!("Sprite.Blend.Difference").to_string(),
    }
}

/// The name of an undo step, as the host's Edit menu shows it.
pub(crate) fn history(name: &str) -> String {
    match name {
        "Set pivot" => t!("Sprite.History.SetPivot").to_string(),
        "Add slice" => t!("Sprite.History.AddSlice").to_string(),
        "Draw" => t!("Sprite.History.Draw").to_string(),
        "Erase" => t!("Sprite.History.Erase").to_string(),
        "Line" => t!("Sprite.History.Line").to_string(),
        "Rectangle" => t!("Sprite.History.Rectangle").to_string(),
        "Ellipse" => t!("Sprite.History.Ellipse").to_string(),
        "Fill" => t!("Sprite.History.Fill").to_string(),
        "Move" => t!("Sprite.History.Move").to_string(),
        "Edit" => t!("Sprite.History.Edit").to_string(),
        "Flip horizontal" => t!("Sprite.History.FlipHorizontal").to_string(),
        "Flip vertical" => t!("Sprite.History.FlipVertical").to_string(),
        "Adjust colors" => t!("Sprite.History.AdjustColors").to_string(),
        "Replace color" => t!("Sprite.History.ReplaceColor").to_string(),
        "Outline" => t!("Sprite.History.Outline").to_string(),
        "Delete" => t!("Sprite.History.Delete").to_string(),
        "Fill selection" => t!("Sprite.History.FillSelection").to_string(),
        "Paste" => t!("Sprite.History.Paste").to_string(),
        "Trim" => t!("Sprite.History.Trim").to_string(),
        "Crop" => t!("Sprite.History.Crop").to_string(),
        "Rotate" => t!("Sprite.History.Rotate").to_string(),
        "Flip" => t!("Sprite.History.Flip").to_string(),
        "New layer" => t!("Sprite.History.NewLayer").to_string(),
        "Duplicate layer" => t!("Sprite.History.DuplicateLayer").to_string(),
        "Delete layer" => t!("Sprite.History.DeleteLayer").to_string(),
        "Merge down" => t!("Sprite.History.MergeDown").to_string(),
        "New frame" => t!("Sprite.History.NewFrame").to_string(),
        "Duplicate frame" => t!("Sprite.History.DuplicateFrame").to_string(),
        "Delete frame" => t!("Sprite.History.DeleteFrame").to_string(),
        "Reverse frames" => t!("Sprite.History.ReverseFrames").to_string(),
        "Import" => t!("Sprite.History.Import").to_string(),
        "Replace sprite" => t!("Sprite.History.Replace").to_string(),
        "Rename layer" => t!("Sprite.History.RenameLayer").to_string(),
        "Frame duration" => t!("Sprite.History.FrameDuration").to_string(),
        "Rename tag" => t!("Sprite.History.RenameTag").to_string(),
        "Rename slice" => t!("Sprite.History.RenameSlice").to_string(),
        "Grid size" => t!("Sprite.History.GridSize").to_string(),
        "Remove color" => t!("Sprite.History.RemoveColor").to_string(),
        "Add color" => t!("Sprite.History.AddColor").to_string(),
        "Palette from sprite" => t!("Sprite.History.PaletteFromSprite").to_string(),
        "Color ramp" => t!("Sprite.History.ColorRamp").to_string(),
        "Load palette" => t!("Sprite.History.LoadPalette").to_string(),
        "Layer visibility" => t!("Sprite.History.LayerVisibility").to_string(),
        "Layer lock" => t!("Sprite.History.LayerLock").to_string(),
        "Move layer" => t!("Sprite.History.MoveLayer").to_string(),
        "Layer opacity" => t!("Sprite.History.LayerOpacity").to_string(),
        "Blend mode" => t!("Sprite.History.BlendMode").to_string(),
        "Reference layer" => t!("Sprite.History.ReferenceLayer").to_string(),
        "Add tag" => t!("Sprite.History.AddTag").to_string(),
        "Delete tag" => t!("Sprite.History.DeleteTag").to_string(),
        "Edit tag" => t!("Sprite.History.EditTag").to_string(),
        "Frame durations" => t!("Sprite.History.FrameDurations").to_string(),
        "Delete slice" => t!("Sprite.History.DeleteSlice").to_string(),
        "Edit slice" => t!("Sprite.History.EditSlice").to_string(),
        "Nine-slice" => t!("Sprite.History.NineSlice").to_string(),
        "Nine-slice border" => t!("Sprite.History.NineSliceBorder").to_string(),
        "Resize canvas" => t!("Sprite.History.ResizeCanvas").to_string(),
        "Scale sprite" => t!("Sprite.History.ScaleSprite").to_string(),
        "Pixels per unit" => t!("Sprite.History.PixelsPerUnit").to_string(),
        "Background" => t!("Sprite.History.Background").to_string(),
        "Toggle visibility" => t!("Sprite.History.ToggleVisibility").to_string(),
        "Toggle lock" => t!("Sprite.History.ToggleLock").to_string(),
        other => other.to_string(),
    }
}
