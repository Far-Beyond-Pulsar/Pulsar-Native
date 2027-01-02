# Sprite Editor (`pulsar.sprite_editor`)

Draw and animate 2D sprites inside the editor, and play them in your game. A `.sprite` file holds layers, frames, tags, slices
and palettes, and the `SpriteAnimatorComponent` plays a sprite's tags on the object's `SpriteComponent`.

## Getting started

1. Make or open a `.sprite` file.
2. Draw its frames, and mark each animation with a tag.
3. In a level, give an object a `SpriteComponent` and a `SpriteAnimatorComponent`.

## What you need

[Pulsar-Native](https://github.com/Far-Beyond-Pulsar/Pulsar-Native). The plugin is part of it and is on by default. To turn it
off for a project, add `"pulsar.sprite_editor" = false` under `[plugins]` in the project's `Pulsar.toml`.

## For developers

How it is built is on the
[sprite editor page](../../../docs/public/docs/engine-dev/gameplay/sprite-editor.md) of the engine documentation.
