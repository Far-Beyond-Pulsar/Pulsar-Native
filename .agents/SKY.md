# Sky texture layer

The `AtmosphereComponent` (`plugins/vendor/sky`) draws the atmosphere, clouds,
procedural stars, shooting stars and the directional-light emitter disks (the
moon). The **sky texture** is one more layer in that stack: an
equirectangular panorama drawn *behind* all of them.

```
panorama (additive, × air transmittance × darkness)
  + atmosphere sky-view LUT           (already in the radiance)
  + directional-light disks / emitter disks (moon)
  + procedural stars + shooting stars (only when night_sky_enabled)
  → clouds composite over the result
```

Enabling the texture never disables a procedural layer and vice versa: they are
separate switches on the component (`sky_texture_enabled`, `night_sky_enabled`,
`shooting_stars_enabled`, `clouds_enabled`). The panorama is appearance only;
scene lighting (including moonlight) comes from `LightComponent`s.

## Controls (Sky Texture category)

| Property | Meaning |
|---|---|
| `sky_texture_enabled` | Off by default; saved levels load unchanged |
| `sky_texture_file` | A project texture asset (`TextureSrc`, picked with the asset picker, stored as its asset id; `.hdr/.exr/.png/.jpg`). Levels saved with a project-relative path still load. None chosen: procedural sky only |
| `sky_texture_intensity` | Radiance multiplier (default 10; the CC0 layers are physically faint) |
| `sky_texture_opacity` | 0..1 share added over the atmosphere |
| `sky_texture_{yaw,pitch,roll}_deg` | The panorama's orientation in the sky (yaw about Y, then pitch about X, then roll about Z) |
| `sky_{yaw,pitch,roll}_deg` (Night Sky category) | Turns the whole sky, in the same order: the stars, the shooting stars and the panorama together. The sun and the moon are lights and stay. Turning it rebuilds nothing, so it can be animated |

The panorama, stars and shooting stars fade by the directional lights'
brightness, not a horizon test: the sky's resolve kernel (`resolve` in
`atmosphere_luts.wgsl`) sums each light's luminance weighted by its elevation
(`daylight`) and maps it to a darkness 0..1 (`sky_darkness_of`: full dark below
~0.05, full day above ~0.6; the default sun is ~2, the default moon 0.025),
once a frame, into `SkyLayersFrame::night.x`; the composite and the clouds read
that one value. A dim moon light being up does not end the night. The panorama
is not a daytime backdrop. `helio_pass_sky::night` is the CPU twin of the
constants and the formulas (`tests/night.rs` holds them to the WGSL).

A light's elevation is taken over the camera's own horizon on a planet
(`PlanetAtOwner`: up is away from the centre), so a round planet has a night
side and sunrises. A ground level (`GroundAtOrigin`) is flat: up is world +Y
wherever the camera is. Above the air the stars and panorama come out whatever
the sun does (from 15% to 45% of the way up).

## Clouds at night

The moon is not the sky's: it is a directional `LightComponent` with an emitter
disk, and the clouds sum every directional light with its own direction and
radiance (`cloud_directional_radiance`), the air's irradiance (`sky_table_eval`,
also per light) as their ambient. At the engine's exposure the authored moon
(0.025 against the sun's 2) scatters about 0.002 towards the eye, and the
airglow and starlight that light a real night are in no light, so the clouds
rendered as black blobs. Two sky settings (Night Sky category of the
`AtmosphereComponent`, so in World Settings and the inspector) add what the sum
lacks; both multiply by the darkness, so a lit day is bit-identical:

| Property | Meaning |
|---|---|
| `night_cloud_light` | Linear radiance of the airglow and starlight that fills the clouds (the sky table's unit, irradiance over pi), cool-tinted (`CLOUD_NIGHT_TINT`); an ambient reaching what the moon does not: thin parts, the sides turned from it, the cores. Default 0.02 |
| `cloud_moon_boost` | Stops (EV) by which a celestial body, a light whose emitter disk is enabled (`sky_is_celestial`), lights the clouds brighter in the dark than it is authored (the clouds seen by an eye adapted to the night). 0 as authored. Default 5 |

The moon's phase is its light's authored intensity (the disk already shades by
the other lights' direction); its elevation and the air in front of it come
through the transmittance table, as for the sun, so a low moon is dimmer and
warmer. Stars behind thin cloud show through its transmittance (the composite
multiplies the sky by `1 - opacity`). Zeroed rows (a host that sets neither)
leave the clouds as they were.

## Atmosphere defaults

A new `AtmosphereComponent` is `AtmosphereRow::earth()` (Hillaire 2020's
reference values) on flat ground; per-kilometre coefficients, heights in km:

| Value | Default |
|---|---|
| planet radius / air thickness | 6360 / 100 km |
| Rayleigh scattering, scale height | (5.802, 13.558, 33.1) e-3, 8 km |
| Mie scattering, absorption, scale height, g | 3.996e-3, 0.404e-3 (extinction 4.4e-3), 1.2 km, 0.8 |
| ozone absorption, peak height, width | (0.65, 1.881, 0.085) e-3, 25 km, 30 km |
| ground albedo, sun angular radius | 0.3, 0.004675 rad |
| aerial perspective density, start | 1, 100 m |
| clouds | off (cumulus shape when turned on) |

A level may author hazier air (the foliage bench level uses
`mie_scattering` 0.004 and `mie_scale_height_km` 6); that is that level's
choice, not the default.

## Aerial perspective

The air between the eye and a surface or a cloud: a 32^3 froxel volume
(`aerial_kernel`), its slices quadratic in distance out to the horizon and the
shell past it; from space, a march per pixel. Earth's authored coefficients are
clear air (a few percent over kilometres), so distant land keeps its contrast.
`aerial_perspective_density` (Atmosphere category, default 1) scales the
scattering and absorption of this air only (`sky_aerial_air`): the sky, the
sun's colour and the ambient light keep the authored air, at no added cost.
Large values make distant land differ from the sky at the horizon. The row
stores it less one, so a zeroed row is unchanged.
`aerial_haze_start_m` (default 100 m, `AERIAL_START_KM`) is where the
haze begins: the volume is sunlit air and knows no shadow but the clouds', so
the air in a room or a shaded street is left clear instead of glowing with a
sun that does not reach it. Levels saved while the setting was called
`aerial_perspective_start_m` (default 0) take the default.

## Stars and shooting stars

Both live in `atmosphere_composite.wgsl` (`night_radiance`) and share one look:
`point_light` (a core plus a faint halo, never drawn thinner than about a pixel,
its light spread to match so sub-pixel sources don't blink), `star_color` (the
blue-white to orange palette) and `star_brightness`.

A shooting star (`meteor_radiance`) is a head crossing a short great-circle
path (5 to 25 degrees, 0.35 to 1.1 s at speed 1), starting 8 to 80 degrees up
and heading mostly downward. `shooting_star_style` picks how it is drawn; the
schedule and paths are the same for both.

- **Meteor** (the default): its brightness follows a light curve that peaks
  late and burns out fast; most are as bright as a bright star, a few (a power
  law) far brighter. The train behind it glows as the head did when it passed
  and decays (to e^-2.5 at `shooting_star_length` behind the head), outliving
  the head briefly.
- **Star**: the head is one of the night's stars (same size, colour and
  brightness rules), with four extras, each off at 0: `shooting_star_flare`
  (3), `shooting_star_trail` (0.6), `shooting_star_afterglow` (0.4 s) and
  `shooting_star_heat` (0.5, white tint). They do nothing in the Meteor style.

Arrivals are a Poisson process at `shooting_star_rate` per
minute: time slots of fixed candidates, each present by chance, so several can
share the sky at irregular times and each pixel tests a bounded few.

## Constellation lines

`constellation_lines` (Night Sky, off by default) joins every pair of
procedural stars with a hairline whose light is the product of their
brightnesses (to the power `constellation_selectivity`, 1.5) times a Gaussian
of their separation (`constellation_reach`, 1 star spacing);
`constellation_brightness` (0.06) is relative to `star_brightness`. The lines
turn with the night sky.

Cost: off, one branch. On, every visible night-sky pixel gathers the stars in a
bounded window (at most 11 x 21 cells, 28 stars) and tests their pairs (at most
378). This is a large per-pixel cost that has not been timed on a GPU; it is for
skies where the figures are wanted.

## Several planets

A level has one sky over its ground (`AtmospherePlacement::GroundAtOrigin`,
the level rule `ONE_GROUND_SKY`) and as many planets with air
(`PlanetAtOwner`) as it likes. Each frame `resolve` takes the atmosphere the
camera is in, or from space the one that looks largest, as the frame's sky:
the tables, the clouds, the aerial volume, and what fog, GI, water and
materials read. The next four largest are shells (`SkyAir` in
`sky_layers.wgsl`): the composite marches each over the pixels it covers
(`vs_shell`, `fs_shell`), farthest first, with a transmittance and a multiple
scattering table of its own, behind or in front of the frame's sky as the ray
meets them. From space the frame's sky is marched the same way, so nothing
shows when two change places; its clouds fade as another comes to look as
large, because a shell has none. A level with one atmosphere draws no pixel
more. The stars and the panorama are the level's: the first row that has
either brings them. Tables are rebuilt when a medium changes, not when its
planet moves. Clouds turn with the world's axes, not with a spinning planet.

## Data flow

- The row carries `sky_texture_source` (`helio_pass_sky::sky_texture::source`:
  none, or `FILE | index` into a table of resolved paths), `intensity`, `opacity`, `yaw/pitch/roll`,
  the sky's own three angles (the row's last words, left out of the hash that rebuilds its tables),
  plus `sun_light` (`u32`: `0` = brightest directional fallback, `row + 1` = light-list row id,
  replacing the legacy `lights[0]` assumption in `atmosphere_luts.wgsl`), for a 384-byte (96-word)
  `AtmosphereRow`. `AtmosphereRow`, `host_rows` and the sky's own layers (`SkyLayers` in the sky
  plugin's `sky_layers.wgsl`) name them identically.
- The row is the frame's medium (`SkyMedium`, `frame_sky.wgsl` in
  `helio-frame-api`) then the sky's own layers (clouds, weather, night sky,
  panorama). The resolve kernel writes the frame's `sky_frame` (what other
  kinds read: the medium, the suns, the irradiance) and the sky's
  `sky_layers` (`helio_pass_sky::SKY_LAYERS`, read only by the sky's passes).
- The CPU needs the source to keep the right texture resident, but the row is
  resolved on the GPU, so the component's SceneDB dispatch publishes it with
  `sky_texture::set_requested`, by row; `sky_texture::requested()`, which the
  composite pass reads, is the first row's that brings a night sky, the row
  `resolve` takes it from.
- The component resolves `sky_texture_file` to a path (`sky_texture_path`):
  the asset id through the project file index (`path_for_asset_id_kind("texture", id)`,
  as every texture reference does), a legacy path under the project folder.
  An id the index does not know logs a warning and draws the procedural sky.
- `SkyTextureCache` decodes, caps (4096 wide) and mips on a worker thread, then
  uploads one `Rgba16Float` texture (bindings 11/12 of the composite). While it
  loads, a 1×1 black texture is bound; the layer is additive so nothing flashes.
  Turning the layer off frees the texture. Files reload when modified.
- Color space: `.hdr/.exr` are scene-linear; 8/16-bit formats are sRGB and are
  linearised on load.
- Mapping: image centre looks along -Z, top is +Y, u wraps around the horizon
  (`direction_to_uv` is the CPU twin of the WGSL, tested against it by text).

## CC0 presets (project assets, not in binaries)

No panorama is embedded and no build downloads anything: the sky feature has
no `build.rs`, so a binary linking the sky carries none of the ~25 MB the
presets used to add, and builds work offline.

The presets are **Deep-Space Skybox by Toolbench**, CC0 1.0
(https://toolbenchdev.com/gamedev/cc0-game-assets/deep-space-skybox/), galaxy
and nebula layers, starless. They are offered at editor time as **starter content** (`ui_level_editor::extend::StarterContent`,
registered by `sky_plugin`'s `editor.rs`; Tools menu, "Starter Content",
"Sky Panoramas (CC0 Deep-Space)"). The shell downloads the pinned archive on a
worker thread with progress and cancel and checks its SHA-256 against the
registration; `plugins/vendor/sky/editor/src/panoramas.rs` (`install`) then
writes into the project's `assets/sky/deep-space/`, through
`engine_fs::virtual_fs`: the two layers unchanged,
`deep_space_galaxy_nebula_4k.hdr` (galaxy plus nebula x6, the former default
look), and `CREDITS.md` / `LICENSE-CC0-1.0.txt`. The file index lists them as
texture assets; pick one in Sky Texture. A game carries only the file it uses.
The menu shows the licence, checksum and destination before install; the
outcome (done, failed with the reason, cancelled) is a notification and the
menu's last-attempt line. See "Starter content" in `PLUGIN_SYSTEM.md`.

## Known limits

- The installer needs the network and a local project. Not yet exercised in a
  real editor session: the menu, notifications and picker (the flow below them
  is covered headlessly by `plugins/vendor/sky/tests/starter_content.rs`).
- The sky pass keeps its own single resident panorama; it is not part of the
  SceneDB texture-asset/streaming system.
- The panorama does not rotate with the sun; orient it by hand.
- No image-based lighting or ambient contribution from the panorama.
