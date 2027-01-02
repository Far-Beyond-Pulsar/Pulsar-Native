//! Texture groups and quality presets: what size, floor, bias and first-load
//! size a texture gets, decided by the group it belongs to.
//!
//! A **group** is a named set of values ([`GroupValues`]). Three are
//! built in and keyed by how a texture is sampled ([`TextureUse`]): `color`,
//! `normal` and `data`. A plugin that owns images registers its own with a
//! [`TextureGroupRegistration`] from its root crate (like a
//! `TextureBindingRegistration`), and its components claim it with
//! [`crate::texture_assets::needed_texture_in_group`].
//!
//! A **preset** (`low`, `medium`, `high`, `ultra`) gives every group a set of
//! values; `custom` reads the values the project wrote for each group, and
//! `auto` picks the preset that suits the device ([`PlatformTier`]: the tier
//! only chooses a preset, it changes no value itself). The project's choice is
//! the `texture_quality` project settings owner (the Project Settings window's
//! *Texture Quality* page); its group keys are editable only while the preset
//! is `custom`.
//!
//! # What each value does
//!
//! | Value | Effect | In the cook key |
//! |---|---|---|
//! | `max_size` | largest side, in texels, the texture is cooked and held at (0: no limit) | yes: the only one |
//! | `min_resident_mip_size` | the demand never holds a texture below the mip whose longest side is this ([`crate::texture_demand`]'s floor) | no |
//! | `mip_bias` | levels dropped for this group on top of the video memory budget's bias | no |
//! | `coarse_size` | largest side of the first, small version a texture streams in as (0: load in one step) | no (the small version is its own cook of that size) |
//! | `normal_format` | `bc7` (default) or `bc5`: the compressed format the group's normal maps are cooked in ([`NormalFormat`]); applies under every preset | the cook's format is in the key, so BC7 and BC5 cooks of one source coexist |
//!
//! `streaming.max_texture_size` caps `max_size` under every preset: the
//! effective size is the smaller of the preset's and the cap, and a preset that
//! asks for no limit (`ultra`) gets the cap. `0` there disables the cap. Under
//! `custom` it is instead the fallback for the built-in groups' `-1` keys, and
//! an explicit group key wins over it.
//!
//! # Which values a texture gets
//!
//! In order: the texture's own entry in `.pulsar/texture_groups.json`, the
//! first rule of that file whose glob matches its project-relative path, then
//! the group default for how it is sampled. A rule or entry names a `group`
//! and/or any of the four values; a value an entry gives beats the rule's,
//! which beats the group's. A texture two components want in different groups
//! (and nothing in the file says) is one texture: the largest `max_size`
//! wins (0, no limit, is the largest), and the other values take the one that
//! keeps more detail. An explicit entry or rule always wins over that.
//!
//! ```json
//! {
//!   "rules": [
//!     { "glob": "Content/Textures/UI/**", "max_size": 512 },
//!     { "glob": "**/*_n.png", "group": "normal", "mip_bias": 1 }
//!   ],
//!   "textures": {
//!     "Content/Textures/Hero.png": { "max_size": 4096, "min_resident_mip_size": 256 }
//!   }
//! }
//! ```
//!
//! # Old projects
//!
//! A project with no `texture_quality` file behaves as before: the preset is
//! `custom` and every built-in group's keys are `-1`, "from Streaming", which
//! reads `streaming.max_texture_size` (size) and `streaming.coarse_texture_size`
//! (floor and first-load size). Nothing is written over the project. Saved
//! components keep [`crate::texture_options::TextureOptions::default`].
//!
//! # Reading
//!
//! The settings are read through a cache that a settings change refreshes
//! (no file or lock-heavy work on the frame thread). The per-texture file is
//! read at most once a second from a thread that is not the UI thread (the
//! loaders), checked by size and modified time, and the last good copy is kept
//! when the file is unreadable or invalid (the Problems panel says so). The
//! project's file watcher reads it again as soon as it changes on disk, and the
//! editor changes one texture's entry with [`save_override_entry`]. A group change applies to a
//! texture's floor and bias at once; a changed `max_size` applies when the
//! texture is next loaded, and only textures whose `max_size` changed have a
//! different cook key, so only they are cooked again.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use engine_state::settings::{
    ConfigManager, ConfigValue, FieldType, NS_PROJECT, NamespaceSchema, SchemaEntry, Validator,
};
use pulsar_findings::{Action, Category, Finding, FindingSource, Location, Severity};
use serde::{Deserialize, Serialize};

use crate::cooked_texture::{CookFormat, NormalFormat, TextureUse};

/// The project settings owner of the Texture Quality page.
pub const OWNER: &str = pulsar_settings::project::residency::OWNER;

/// The per-texture overrides, relative to the project.
pub const OVERRIDES_FILE: &str = ".pulsar/texture_groups.json";

/// The value of a group key that means "the Streaming setting" (built-in
/// groups) or "the medium preset" (a plugin's group).
pub const INHERIT: i64 = -1;

const LARGEST_SIZE: i64 = 16_384;
const LARGEST_BIAS: i64 = 8;
/// The most a group's anisotropy can ask for (a sampler's own limit).
const MAX_ANISOTROPY: i64 = 16;

/// How a group's textures are held in video memory (`<group>_residency`).
///
/// `Whole` is the path every texture takes unless a project says otherwise: a texture is one
/// GPU texture holding the mip levels from the finest the demand wants down. `Tiled` holds
/// only the 128 by 128 texel tiles the views touch, in one shared page pool
/// ([`crate::texture_tiles`]): less video memory for a large texture seen from afar or at an
/// angle, a longer sampling path, and an anisotropy limit set by the page border. On a device
/// without binding arrays every texture that can be tiled is, whatever the key says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Residency {
    #[default]
    Whole,
    Tiled,
}

impl Residency {
    pub const ALL: [Residency; 2] = [Residency::Whole, Residency::Tiled];

    /// The value stored in the settings database.
    pub fn label(self) -> &'static str {
        match self {
            Residency::Whole => pulsar_settings::project::residency::WHOLE,
            Residency::Tiled => pulsar_settings::project::residency::TILED,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|residency| residency.label() == text)
    }
}

/// The four values of a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GroupValues {
    /// Largest side, in texels, a texture is cooked and held at; 0 for no
    /// limit. The cook key.
    pub max_size: u32,
    /// The finest mip a demand may hold a texture *coarser* than: the level
    /// whose longest side is this stays resident. 0: all but the last level.
    pub min_resident_mip_size: u32,
    /// Levels dropped for the group beyond the video memory budget's.
    pub mip_bias: u32,
    /// Largest side of the first version of a texture that loads coarse
    /// first; 0 loads in one step.
    pub coarse_size: u32,
    /// The compressed format this group's normal maps are cooked in where the
    /// device can sample it ([`CookFormat::best_for_use`]). BC7 unless the
    /// project opts the group in to BC5. Applies under every preset: it is a
    /// choice of format, not a quality level. In the cook key through the
    /// format the cook is made in, not as a value.
    pub normal_format: NormalFormat,
}

impl GroupValues {
    /// What `streaming.max_texture_size` and `streaming.coarse_texture_size`
    /// say: the values every texture had before groups.
    pub fn legacy(max_size: u32, coarse_size: u32) -> Self {
        Self {
            max_size,
            min_resident_mip_size: coarse_size,
            mip_bias: 0,
            coarse_size,
            normal_format: NormalFormat::Bc7,
        }
    }

    /// Whichever of two sets of values keeps more detail, for one texture two
    /// groups claim: the larger `max_size` (no limit is the largest), the
    /// larger floor and first-load size, the smaller bias.
    pub fn finest(self, other: Self) -> Self {
        let max_size = if self.max_size == 0 || other.max_size == 0 {
            0
        } else {
            self.max_size.max(other.max_size)
        };
        Self {
            max_size,
            min_resident_mip_size: self.min_resident_mip_size.max(other.min_resident_mip_size),
            mip_bias: self.mip_bias.min(other.mip_bias),
            coarse_size: self.coarse_size.max(other.coarse_size),
            // BC5 has no alpha: one texture two groups claim keeps BC7 unless both opt in.
            normal_format: if self.normal_format == other.normal_format {
                self.normal_format
            } else {
                NormalFormat::Bc7
            },
        }
    }
}

/// `size` under the `streaming.max_texture_size` cap: `cap` 0 is no cap; `size`
/// 0 is no limit, so the cap applies.
fn capped_max_size(size: u32, cap: u32) -> u32 {
    if cap == 0 {
        size
    } else if size == 0 || size > cap {
        cap
    } else {
        size
    }
}

/// A named set of values for the textures of one kind of use.
pub struct TextureGroupRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`, or
    /// `engine_origin!()` for the built-in ones): skipped while that plugin is
    /// disabled.
    pub origin: &'static str,
    /// The group's id: what a rule names, a component claims, and the group's
    /// settings keys start with (`"sprites"` gives `sprites_max_size`).
    /// Lower-case letters, digits and underscores.
    pub id: &'static str,
    /// The page title in the Texture Quality settings.
    pub label: &'static str,
    /// The ways of sampling a texture whose group this is when nothing says
    /// otherwise: `color`, `normal` and `data` list theirs; a plugin's group is
    /// usually claimed by its components and lists none.
    pub default_for: &'static [TextureUse],
    /// The values of the `low`, `medium`, `high` and `ultra` presets, in that
    /// order.
    pub presets: [GroupValues; 4],
}

impl pulsar_plugins::Contribution for TextureGroupRegistration {
    const CATEGORY: &'static str = "asset.texture_group";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn label(&self) -> String {
        self.label.to_string()
    }
}

pulsar_plugins::registration!(TextureGroupRegistration);

const fn values(max_size: u32, min_resident: u32, mip_bias: u32, coarse: u32) -> GroupValues {
    GroupValues {
        max_size,
        min_resident_mip_size: min_resident,
        mip_bias,
        coarse_size: coarse,
        normal_format: NormalFormat::Bc7,
    }
}

// The built-in groups. `medium` is what every project had before groups
// (2048 texels, a 128 texel floor and first version). `ultra` has no size
// limit: nothing here caps what an artist authored.
inventory::submit! {
    TextureGroupRegistration {
        origin: pulsar_plugins::engine_origin!(),
        id: "color",
        label: "Color",
        default_for: &[TextureUse::Color],
        presets: [
            values(1024, 32, 1, 64),
            values(2048, 128, 0, 128),
            values(4096, 128, 0, 128),
            values(0, 256, 0, 256),
        ],
    }
}

inventory::submit! {
    TextureGroupRegistration {
        origin: pulsar_plugins::engine_origin!(),
        id: "normal",
        label: "Normal",
        default_for: &[TextureUse::Normal],
        presets: [
            values(1024, 32, 0, 64),
            values(2048, 128, 0, 128),
            values(4096, 128, 0, 128),
            values(0, 256, 0, 256),
        ],
    }
}

inventory::submit! {
    TextureGroupRegistration {
        origin: pulsar_plugins::engine_origin!(),
        id: "data",
        label: "Data",
        default_for: &[TextureUse::Data],
        presets: [
            values(512, 16, 1, 64),
            values(1024, 64, 0, 128),
            values(2048, 128, 0, 128),
            values(0, 256, 0, 256),
        ],
    }
}

// ---------------------------------------------------------------------------
// Presets and the platform tier
// ---------------------------------------------------------------------------

/// A set of values for every group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Preset {
    Low,
    Medium,
    High,
    Ultra,
    /// The values the project wrote for each group.
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 5] = [
        Preset::Low,
        Preset::Medium,
        Preset::High,
        Preset::Ultra,
        Preset::Custom,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Preset::Low => "low",
            Preset::Medium => "medium",
            Preset::High => "high",
            Preset::Ultra => "ultra",
            Preset::Custom => "custom",
        }
    }

    /// The index into [`TextureGroupRegistration::presets`], for a preset that
    /// has one.
    fn index(self) -> Option<usize> {
        match self {
            Preset::Low => Some(0),
            Preset::Medium => Some(1),
            Preset::High => Some(2),
            Preset::Ultra => Some(3),
            Preset::Custom => None,
        }
    }
}

/// What the project's `preset` setting says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetChoice {
    /// The preset the device's [`PlatformTier`] suggests.
    Auto,
    Fixed(Preset),
}

impl PresetChoice {
    pub fn parse(text: &str) -> Option<Self> {
        if text == "auto" {
            return Some(Self::Auto);
        }
        Preset::ALL
            .into_iter()
            .find(|preset| preset.as_str() == text)
            .map(Self::Fixed)
    }
}

/// How much a device is expected to hold, judged from what the texture path
/// can see of it. The tier chooses a default preset and nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PlatformTier {
    /// No bindless texture table, or small textures only.
    Low = 0,
    Mid = 1,
    /// A bindless table and 16K textures.
    High = 2,
}

impl PlatformTier {
    pub fn of(features: wgpu::Features, limits: &wgpu::Limits) -> Self {
        if !helio_core::texture_table_uses_binding_arrays(features)
            || limits.max_texture_dimension_2d < 8192
        {
            Self::Low
        } else if limits.max_texture_dimension_2d >= 16_384 {
            Self::High
        } else {
            Self::Mid
        }
    }

    /// The tier the project's `auto_tier` setting names, or `None` for "detect".
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "low" => Some(Self::Low),
            "mid" => Some(Self::Mid),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    /// The preset that suits the tier.
    pub fn default_preset(self) -> Preset {
        match self {
            Self::Low => Preset::Low,
            Self::Mid => Preset::Medium,
            Self::High => Preset::High,
        }
    }
}

/// The lowest tier of any device a scene has bound a texture on (Mid until
/// one has): a project that runs on two devices is held to the smaller.
static TIER: AtomicU8 = AtomicU8::new(u8::MAX);

pub(crate) fn note_device(features: wgpu::Features, limits: &wgpu::Limits) {
    let tier = PlatformTier::of(features, limits) as u8;
    let before = TIER.fetch_min(tier, Ordering::Relaxed);
    if tier < before {
        // The preset `auto` picks may have changed.
        GENERATION.fetch_add(1, Ordering::Release);
        crate::texture_detail::bump_generation();
    }
}

/// The tier of the devices seen so far, [`PlatformTier::Mid`] before any.
pub fn platform_tier() -> PlatformTier {
    match TIER.load(Ordering::Relaxed) {
        0 => PlatformTier::Low,
        2 => PlatformTier::High,
        _ => PlatformTier::Mid,
    }
}

// ---------------------------------------------------------------------------
// The project's choice
// ---------------------------------------------------------------------------

/// One group as the settings and the resolution know it.
#[derive(Clone, Debug, PartialEq)]
struct Group {
    id: &'static str,
    label: &'static str,
    default_for: &'static [TextureUse],
    presets: [GroupValues; 4],
}

fn registered_groups() -> Vec<Group> {
    let mut groups: Vec<Group> = pulsar_plugins::registered::<TextureGroupRegistration>()
        .map(|registration| Group {
            id: registration.id,
            label: registration.label,
            default_for: registration.default_for,
            presets: registration.presets,
        })
        .collect();
    groups.sort_by_key(|group| group.id);
    groups.dedup_by_key(|group| group.id);
    groups
}

/// Group keys the project wrote, `None` where it says "inherit" (`-1`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct CustomKeys {
    max_size: Option<u32>,
    min_resident_mip_size: Option<u32>,
    mip_bias: Option<u32>,
    coarse_size: Option<u32>,
    normal_format: Option<NormalFormat>,
    /// The anisotropy (1 to 16) the project wrote for the group; `None` where it says inherit.
    anisotropy: Option<u32>,
    /// The residency the project wrote for the group; `None` where the key is absent or invalid.
    residency: Option<Residency>,
}

/// The settings, read once and kept until a setting changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Quality {
    choice: PresetChoice,
    /// The tier `auto` goes by: the project's `auto_tier` when it names one,
    /// else the one detected.
    tier: PlatformTier,
    /// Whether `tier` is the detected one.
    tier_from_device: bool,
    /// The tier of the devices seen when this was read ([`platform_tier`]).
    detected: PlatformTier,
    legacy: GroupValues,
    groups: Vec<Group>,
    custom: HashMap<&'static str, CustomKeys>,
}

impl Quality {
    /// The settings in `cfg`; what is not registered or not valid is the
    /// default (a project with no `texture_quality` is `custom` over the
    /// Streaming values: what it did before).
    pub fn read(cfg: &ConfigManager) -> Self {
        let int = |owner: &str, key: &str| match cfg.get(NS_PROJECT, owner, key) {
            Ok(ConfigValue::Int(value)) => Some(value),
            _ => None,
        };
        let legacy_max = match int("streaming", "max_texture_size") {
            Some(0) => 0,
            Some(size) => size.clamp(64, LARGEST_SIZE) as u32,
            None => crate::texture_assets::DEFAULT_MAX_TEXTURE_SIZE,
        };
        let legacy_coarse = match int("streaming", "coarse_texture_size") {
            Some(size) => size.clamp(0, 4096) as u32,
            None => crate::texture_assets::DEFAULT_COARSE_TEXTURE_SIZE,
        };
        let choice = match cfg.get(NS_PROJECT, OWNER, "preset") {
            Ok(ConfigValue::String(text)) => {
                PresetChoice::parse(&text).unwrap_or(PresetChoice::Fixed(Preset::Custom))
            }
            _ => PresetChoice::Fixed(Preset::Custom),
        };
        let groups = registered_groups();
        let mut custom = HashMap::new();
        for group in &groups {
            let key = |name: &str, largest: i64| {
                int(OWNER, &format!("{}_{name}", group.id))
                    .filter(|value| (0..=largest).contains(value))
                    .map(|value| value as u32)
            };
            custom.insert(
                group.id,
                CustomKeys {
                    max_size: key("max_size", LARGEST_SIZE),
                    min_resident_mip_size: key("min_resident_mip_size", 4096),
                    mip_bias: key("mip_bias", LARGEST_BIAS),
                    coarse_size: key("coarse_size", 4096),
                    normal_format: match cfg.get(
                        NS_PROJECT,
                        OWNER,
                        &format!("{}_normal_format", group.id),
                    ) {
                        Ok(ConfigValue::String(text)) => NormalFormat::parse(&text),
                        _ => None,
                    },
                    anisotropy: int(OWNER, &format!("{}_anisotropy", group.id))
                        .filter(|value| (1..=MAX_ANISOTROPY).contains(value))
                        .map(|value| value as u32),
                    residency: match cfg.get(
                        NS_PROJECT,
                        OWNER,
                        &pulsar_settings::project::residency::key(group.id),
                    ) {
                        Ok(ConfigValue::String(text)) => Residency::parse(&text),
                        _ => None,
                    },
                },
            );
        }
        let named_tier = match cfg.get(NS_PROJECT, OWNER, "auto_tier") {
            Ok(ConfigValue::String(text)) => PlatformTier::parse(&text),
            _ => None,
        };
        Self {
            choice,
            tier: named_tier.unwrap_or_else(platform_tier),
            tier_from_device: named_tier.is_none(),
            detected: platform_tier(),
            legacy: GroupValues::legacy(legacy_max, legacy_coarse),
            groups,
            custom,
        }
    }

    /// The preset in effect: what `auto` picked, or what the project chose.
    pub fn preset(&self) -> Preset {
        match self.choice {
            PresetChoice::Auto => self.tier.default_preset(),
            PresetChoice::Fixed(preset) => preset,
        }
    }

    fn group(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|group| group.id == id)
    }

    /// The values of group `id` under the project's preset. An unknown group
    /// is the `color` group's.
    pub fn values(&self, id: &str) -> GroupValues {
        let Some(group) = self.group(id).or_else(|| self.group("color")) else {
            return self.legacy;
        };
        let keys = self.custom.get(group.id).copied().unwrap_or_default();
        let preset = self.preset();
        let mut values = match preset.index() {
            Some(index) => group.presets[index],
            None => {
                // Custom: the project's keys, `-1` falling back to what the
                // group was before presets.
                let fallback = if group.default_for.is_empty() {
                    group.presets[1]
                } else {
                    self.legacy
                };
                GroupValues {
                    max_size: keys.max_size.unwrap_or(fallback.max_size),
                    min_resident_mip_size: keys
                        .min_resident_mip_size
                        .unwrap_or(fallback.min_resident_mip_size),
                    mip_bias: keys.mip_bias.unwrap_or(fallback.mip_bias),
                    coarse_size: keys.coarse_size.unwrap_or(fallback.coarse_size),
                    normal_format: fallback.normal_format,
                }
            }
        };
        // The format is the project's choice under every preset.
        if let Some(format) = keys.normal_format {
            values.normal_format = format;
        }
        // `streaming.max_texture_size` caps every preset, not only the legacy
        // fallback of Custom: the smaller of the preset's size and the cap
        // wins, and a preset with no limit (0, ultra) gets the cap. A cap of 0
        // is no cap. Custom keeps its own keys: its `-1` fallback already is
        // the cap for built-in groups, and an explicit key wins over it.
        if preset != Preset::Custom {
            values.max_size = capped_max_size(values.max_size, self.legacy.max_size);
        }
        values
    }

    /// The sampler class (SceneDB `texture_entry`: 0 the project's own, 1 to 5 anisotropy 1, 2,
    /// 4, 8, 16) group `id` asks for: the project's `<id>_anisotropy` rounded down to a class, 0
    /// where it says inherit (`-1`). Under every preset: it is a sampling choice, not a
    /// quality level; and only read by the sampler where `texture_sampling.anisotropy_method`
    /// is not `global`.
    pub fn sampler_class(&self, id: &str) -> u32 {
        let group = self.group(id).or_else(|| self.group("color"));
        group
            .and_then(|group| self.custom.get(group.id))
            .and_then(|keys| keys.anisotropy)
            .map_or(
                0,
                pulsar_scenedb::gpu::texture_entry::sampler_class_for_anisotropy,
            )
    }

    /// Whether group `id`'s textures are held tiled (`<id>_residency`): `Whole` where the key is
    /// absent, under every preset (a residency is a choice of how, not a quality level).
    pub fn residency(&self, id: &str) -> Residency {
        self.group(id)
            .or_else(|| self.group("color"))
            .and_then(|group| self.custom.get(group.id))
            .and_then(|keys| keys.residency)
            .unwrap_or_default()
    }

    /// The group a texture sampled as `usage` belongs to when nothing says
    /// otherwise: the one that lists it, else `color`.
    fn default_group_for(&self, usage: TextureUse) -> &str {
        self.groups
            .iter()
            .find(|group| group.default_for.contains(&usage))
            .map_or("color", |group| group.id)
    }
}

/// The largest sides, in texels (0: no limit), at which a game of this project
/// can cook a texture sampled as `usage`, each with the format of its normal
/// maps: the size and the first version's, for every preset the project's
/// choice can mean on a player's device. `overrides` is the game's file
/// ([`Overrides::for_game`]) and `path` the texture's in the game.
pub(crate) fn sizes_in_games(
    usage: TextureUse,
    overrides: &Overrides,
    path: &str,
) -> Vec<(u32, NormalFormat)> {
    let quality = quality();
    let by_device = quality.choice == PresetChoice::Auto && quality.tier_from_device;
    let tiers = if by_device {
        vec![PlatformTier::Low, PlatformTier::Mid, PlatformTier::High]
    } else {
        vec![quality.tier]
    };
    let mut sizes = Vec::new();
    for tier in tiers {
        let quality = Quality {
            tier,
            ..(*quality).clone()
        };
        let values = resolve(&quality, overrides, path, &[usage], &[]);
        sizes.push((values.max_size, values.normal_format));
        if values.coarse_size > 0 {
            sizes.push((values.coarse_size, values.normal_format));
        }
    }
    sizes
}

struct Cache {
    quality: Arc<Quality>,
    quality_watch: pulsar_settings::project::Watch,
    streaming_watch: pulsar_settings::project::Watch,
    /// The watches report their start once; the values were just read then.
    primed: bool,
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// How many times the texture quality settings (or the overrides file) have
/// changed.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// The settings now. A change since the last call is read here (cheap: a few
/// integers from the settings database, no file), and moves the detail
/// generation so bound textures look at their floor and bias again.
pub fn quality() -> Arc<Quality> {
    // Static: asked from loader threads and component derives, which have no
    // engine context.
    static CACHE: std::sync::OnceLock<Mutex<Cache>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        let config = engine_state::settings::global_config();
        Mutex::new(Cache {
            quality: Arc::new(Quality::read(config)),
            quality_watch: pulsar_settings::project::Watch::new(config, OWNER),
            streaming_watch: pulsar_settings::project::Watch::new(config, "streaming"),
            primed: false,
        })
    });
    let Ok(mut cache) = cache.lock() else {
        return Arc::new(Quality::read(engine_state::settings::global_config()));
    };
    // A device noted since the last read changes what `auto` means with no settings change.
    let changed = cache.quality_watch.take()
        | cache.streaming_watch.take()
        | (cache.quality.detected != platform_tier());
    if changed && cache.primed {
        // Only a change of what the settings say moves the generation: another
        // streaming key (an upload budget) is not one.
        let next = Quality::read(engine_state::settings::global_config());
        if next != *cache.quality {
            cache.quality = Arc::new(next);
            GENERATION.fetch_add(1, Ordering::Release);
            crate::texture_detail::bump_generation();
        }
    }
    cache.primed = true;
    Arc::clone(&cache.quality)
}

// ---------------------------------------------------------------------------
// Per-texture overrides
// ---------------------------------------------------------------------------

/// What a rule or an entry of `.pulsar/texture_groups.json` says.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Override {
    /// The group the texture is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_resident_mip_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mip_bias: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coarse_size: Option<u32>,
}

impl Override {
    /// Keep the values in the ranges the settings allow.
    fn clamp(&mut self) {
        let limit = |value: &mut Option<u32>, largest: i64| {
            *value = value.map(|v| v.min(largest as u32));
        };
        limit(&mut self.max_size, LARGEST_SIZE);
        limit(&mut self.min_resident_mip_size, 4096);
        limit(&mut self.mip_bias, LARGEST_BIAS);
        limit(&mut self.coarse_size, 4096);
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
struct Rule {
    glob: String,
    #[serde(flatten)]
    values: Override,
}

/// The overrides file format this engine reads and writes. A file without a
/// `version` is version 1.
const OVERRIDES_VERSION: u32 = 1;

/// The parsed overrides file.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Overrides {
    rules: Vec<Rule>,
    textures: BTreeMap<String, Override>,
}

/// A project-relative path as the file spells it: forward slashes, no
/// leading `./`, and case ignored on Windows.
fn normal(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.trim_start_matches("./");
    if cfg!(windows) {
        path.to_ascii_lowercase()
    } else {
        path.to_string()
    }
}

impl Overrides {
    pub fn parse(text: &str) -> Result<Self, String> {
        // Before the parse, which a newer shape may fail with no reason why.
        engine_fs::format_version::check_json(
            Path::new(OVERRIDES_FILE),
            text.as_bytes(),
            "version",
            OVERRIDES_VERSION.into(),
        )
        .map_err(|error| error.to_string())?;
        let mut parsed: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        parsed.textures = std::mem::take(&mut parsed.textures)
            .into_iter()
            .map(|(path, entry)| (normal(&path), entry))
            .collect();
        for rule in &mut parsed.rules {
            rule.glob = normal(&rule.glob);
            rule.values.clamp();
        }
        for entry in parsed.textures.values_mut() {
            entry.clamp();
        }
        Ok(parsed)
    }

    /// The entry for the texture at project-relative `path`, and the first rule
    /// whose glob matches it.
    pub fn find(&self, path: &str) -> (Option<&Override>, Option<&Override>) {
        let path = normal(path);
        let rule = self
            .rules
            .iter()
            .find(|rule| glob_match(&rule.glob, &path))
            .map(|rule| &rule.values);
        (self.textures.get(&path), rule)
    }

    /// The file for a game that ships `textures`, each given as its path in
    /// the project and its path in the game: what this one says of each, under
    /// the game's path. Rules become entries, because a glob of project paths
    /// matches nothing there. `None` when it says nothing of any.
    pub fn for_game<'a>(
        &self,
        textures: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Option<String> {
        let mut said = BTreeMap::new();
        for (in_project, in_game) in textures {
            let (entry, rule) = self.find(in_project);
            if entry.is_none() && rule.is_none() {
                continue;
            }
            let entry = entry.cloned().unwrap_or_default();
            let rule = rule.cloned().unwrap_or_default();
            let both = Override {
                group: entry.group.or(rule.group),
                max_size: entry.max_size.or(rule.max_size),
                min_resident_mip_size: entry.min_resident_mip_size.or(rule.min_resident_mip_size),
                mip_bias: entry.mip_bias.or(rule.mip_bias),
                coarse_size: entry.coarse_size.or(rule.coarse_size),
            };
            said.insert(in_game, both);
        }
        (!said.is_empty()).then(|| serde_json::json!({ "textures": said }).to_string())
    }

    /// Group ids the file names that are not registered, for a warning.
    fn unknown_groups(&self, known: &[Group]) -> Vec<String> {
        let mut unknown: Vec<String> = self
            .rules
            .iter()
            .map(|rule| &rule.values)
            .chain(self.textures.values())
            .filter_map(|entry| entry.group.clone())
            .filter(|group| !known.iter().any(|known| known.id == group))
            .collect();
        unknown.sort();
        unknown.dedup();
        unknown
    }
}

/// `*` matches within one path segment, `**` any number of segments (`**/`
/// also none), `?` one character that is not `/`. A pattern longer than 256
/// bytes matches nothing.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    use std::collections::HashSet;

    /// Whether `p[pi..]` matches `t[ti..]`. A state that failed is remembered,
    /// so no pair is tried twice: the work is bounded by the pattern times the
    /// square of the text, whatever the stars (no exponential backtracking).
    fn go(p: &[u8], pi: usize, t: &[u8], ti: usize, failed: &mut HashSet<(usize, usize)>) -> bool {
        if failed.contains(&(pi, ti)) {
            return false;
        }
        let (rest_p, rest_t) = (&p[pi..], &t[ti..]);
        let matched = match rest_p {
            [] => rest_t.is_empty(),
            // `**/`: no segment, or one whole segment and then `**/` again.
            [b'*', b'*', b'/', ..] => {
                go(p, pi + 3, t, ti, failed)
                    || rest_t
                        .iter()
                        .position(|&c| c == b'/')
                        .is_some_and(|slash| go(p, pi, t, ti + slash + 1, failed))
            }
            // `**` to the end or before more pattern: any run of characters.
            [b'*', b'*', ..] => (0..=rest_t.len()).any(|skip| go(p, pi + 2, t, ti + skip, failed)),
            [b'*', ..] => {
                let segment = rest_t
                    .iter()
                    .position(|&c| c == b'/')
                    .unwrap_or(rest_t.len());
                (0..=segment).any(|skip| go(p, pi + 1, t, ti + skip, failed))
            }
            [b'?', ..] => {
                !rest_t.is_empty() && rest_t[0] != b'/' && go(p, pi + 1, t, ti + 1, failed)
            }
            [c, ..] => rest_t.first() == Some(c) && go(p, pi + 1, t, ti + 1, failed),
        };
        if !matched {
            failed.insert((pi, ti));
        }
        matched
    }

    pattern.len() <= MAX_GLOB
        && text.len() <= MAX_GLOB_TEXT
        && go(
            pattern.as_bytes(),
            0,
            text.as_bytes(),
            0,
            &mut HashSet::new(),
        )
}

/// Longest glob, and longest path it is matched against, in bytes; beyond them
/// nothing matches.
const MAX_GLOB: usize = 256;
const MAX_GLOB_TEXT: usize = 1024;

impl OverridesCache {
    /// The size limit is now `max_bytes`: when it changed, the file is looked at
    /// again at once (a file once refused as too big may fit now, and the other
    /// way round), whatever its stamp says.
    fn note_limit(&mut self, max_bytes: u64) {
        if self.limit != max_bytes {
            self.limit = max_bytes;
            self.stamp = None;
            self.checked = None;
        }
    }
}

struct OverridesCache {
    /// The project the copy is of.
    project: Option<PathBuf>,
    /// Size and modified time (ns) of the file the copy was parsed from;
    /// `None`: no file.
    stamp: Option<(u64, u128)>,
    checked: Option<crate::clock::Instant>,
    /// A thread is reading the file now.
    reading: bool,
    /// The size limit (bytes) the stamp was judged under: a changed limit makes
    /// a file that was too big, or now is, be looked at again.
    limit: u64,
    /// Why the file on disk is not the copy in use; `None` when it is.
    error: Option<String>,
    value: Arc<Overrides>,
}

/// The largest overrides file read, in bytes, when the project sets no other
/// limit (`streaming.texture_overrides_max_kb`, declared beside the file in
/// `engine_fs::disk_budget`): a bigger one is ignored with a warning and the last
/// good copy stays. It bounds a read, not a write: nothing here writes the file.
pub const MAX_OVERRIDES_BYTES: u64 =
    pulsar_settings::project::streaming::defaults::OVERRIDES_MAX_KB * 1024;

/// The project's overrides. Reads the file at most once every
/// `streaming.texture_overrides_check_ms` (1 s), from one
/// thread at a time and never the UI thread (which is handed the last copy);
/// no lock is held while the file is read, so a slow file system stalls only
/// the reader.
pub fn overrides() -> Arc<Overrides> {
    watch_overrides();
    let cache = overrides_cache();
    let project = engine_state::get_project_path().map(PathBuf::from);
    let policy = crate::texture_policy::current();
    let check = std::time::Duration::from_millis(policy.overrides_check_ms);
    let max_bytes = policy.overrides_max_kb * 1024;
    let (job, value) = {
        let Ok(mut guard) = cache.lock() else {
            return Arc::default();
        };
        let held = &mut *guard;
        if project != held.project {
            held.project = project;
            held.stamp = None;
            held.checked = None;
            held.value = Arc::default();
            held.error = None;
            GENERATION.fetch_add(1, Ordering::Release);
        }
        held.note_limit(max_bytes);
        let due = held.checked.is_none_or(|at| at.elapsed() >= check);
        let job = if due && !held.reading && !editor_task_queue::threads::on_ui_thread() {
            held.checked = Some(crate::clock::Instant::now());
            held.project.clone().map(|root| {
                held.reading = true;
                (root, held.stamp)
            })
        } else {
            None
        };
        (job, Arc::clone(&held.value))
    };
    let Some((root, stamp)) = job else {
        return value;
    };
    let outcome = read_overrides(&root.join(OVERRIDES_FILE), &root, stamp, max_bytes);
    let Ok(mut guard) = cache.lock() else {
        return value;
    };
    guard.reading = false;
    // The project may have changed while the file was read.
    if guard.project.as_ref() == Some(&root) {
        apply(&mut guard, outcome);
    }
    Arc::clone(&guard.value)
}

fn overrides_cache() -> &'static Mutex<OverridesCache> {
    // Static: asked from loader threads, which have no engine context.
    static CACHE: std::sync::OnceLock<Mutex<OverridesCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(OverridesCache {
            project: None,
            stamp: None,
            checked: None,
            reading: false,
            limit: MAX_OVERRIDES_BYTES,
            value: Arc::default(),
            error: None,
        })
    })
}

/// The kind of asset update a change of the overrides file is.
const CHANGE_KIND: &str = "pulsar.texture_overrides";

/// Whether `path` is a project's overrides file, for the project watcher.
fn overrides_change(path: &Path) -> Option<ui_types_common::AssetKind> {
    path.ends_with(OVERRIDES_FILE)
        .then(|| ui_types_common::AssetKind::Custom(CHANGE_KIND.to_string()))
}

inventory::submit! {
    engine_fs::AssetChangeKind {
        origin: pulsar_plugins::engine_origin!(),
        id: "texture_overrides",
        kind_of: overrides_change,
    }
}

/// Read the file again when the watcher says it changed. Subscribed once, by
/// the first reader, and kept for the life of the process.
fn watch_overrides() {
    static WATCH: std::sync::Once = std::sync::Once::new();
    WATCH.call_once(|| {
        let kind = ui_types_common::AssetKind::Custom(CHANGE_KIND.to_string());
        // Forgotten: dropping the subscription would unsubscribe.
        std::mem::forget(pulsar_events::subscribe_asset_updates(Some(kind), |_| {
            reload_overrides()
        }));
    });
}

/// Look at the file now rather than at the next check. Not from the UI thread
/// (there it only makes the next check due).
pub fn reload_overrides() {
    if let Ok(mut held) = overrides_cache().lock() {
        held.checked = None;
    }
    let _ = overrides();
}

/// What looking at the file found.
enum Read {
    /// The same file as before.
    Unchanged,
    /// No file.
    Absent,
    /// A new file.
    Loaded((u64, u128), Overrides),
    /// A file that cannot be used (too big, unreadable, invalid) and why: the
    /// last good copy stays; the file is not looked at again until it changes.
    Unusable((u64, u128), String),
}

/// Look at `file` (no lock held): the stamp says whether it changed.
fn read_overrides(file: &Path, root: &Path, previous: Option<(u64, u128)>, max_bytes: u64) -> Read {
    let Some(meta) = engine_fs::virtual_fs::metadata(file)
        .ok()
        .filter(|meta| !meta.is_dir)
    else {
        return if previous.is_some() {
            Read::Absent
        } else {
            Read::Unchanged
        };
    };
    let stamp = (
        meta.size,
        meta.modified_ns
            .unwrap_or(u128::from(meta.modified.unwrap_or(0))),
    );
    if previous == Some(stamp) {
        return Read::Unchanged;
    }
    if meta.size > max_bytes {
        let reason = format!(
            "it is {} bytes, over the {max_bytes} byte limit (Streaming: Texture Overrides File Limit)",
            meta.size
        );
        tracing::warn!("{}: {reason}; keeping the last good copy", file.display());
        return Read::Unusable(stamp, reason);
    }
    match engine_fs::virtual_fs::read_to_string(file)
        .map_err(|error| error.to_string())
        .and_then(|text| Overrides::parse(&text))
    {
        Ok(parsed) => {
            warn_unmatched(file, root, &parsed);
            Read::Loaded(stamp, parsed)
        }
        Err(error) => {
            tracing::warn!("{}: {error}; keeping the last good copy", file.display());
            Read::Unusable(stamp, error)
        }
    }
}

/// Warn, once per version of the file, about what it names that cannot match:
/// groups nobody registered, texture entries whose file is not in the project,
/// and rules whose literal directory prefix is not there. (A rule that starts
/// with a wildcard cannot be judged without listing the project.)
fn warn_unmatched(file: &Path, root: &Path, overrides: &Overrides) {
    let mut problems: Vec<String> = Vec::new();
    let unknown = overrides.unknown_groups(&registered_groups());
    if !unknown.is_empty() {
        problems.push(format!(
            "groups that are not registered: {}",
            unknown.join(", ")
        ));
    }
    let missing_entries: Vec<&String> = overrides
        .textures
        .keys()
        .filter(|path| !engine_fs::virtual_fs::exists(&root.join(path)).unwrap_or(true))
        .take(8)
        .collect();
    if !missing_entries.is_empty() {
        problems.push(format!(
            "textures that are not in the project: {missing_entries:?}"
        ));
    }
    let empty_rules: Vec<&str> = overrides
        .rules
        .iter()
        .filter_map(|rule| {
            let prefix: Vec<&str> = rule
                .glob
                .split('/')
                .take_while(|segment| !segment.contains(['*', '?']))
                .collect();
            // The last literal segment of a pattern without wildcards is a file.
            let wildcard = rule.glob.contains(['*', '?']);
            let directory = if wildcard {
                prefix.join("/")
            } else {
                rule.glob.clone()
            };
            (!directory.is_empty()
                && !engine_fs::virtual_fs::exists(&root.join(&directory)).unwrap_or(true))
            .then_some(rule.glob.as_str())
        })
        .take(8)
        .collect();
    if !empty_rules.is_empty() {
        problems.push(format!(
            "rules that match nothing (no such folder or file): {empty_rules:?}"
        ));
    }
    if !problems.is_empty() {
        tracing::warn!("{} names {}", file.display(), problems.join("; "));
    }
}

fn apply(cache: &mut OverridesCache, read: Read) {
    match read {
        Read::Unchanged => return,
        Read::Absent => {
            cache.stamp = None;
            cache.value = Arc::default();
            cache.error = None;
        }
        Read::Unusable(stamp, reason) => {
            cache.stamp = Some(stamp);
            cache.error = Some(reason);
            OVERRIDES_CHANGED.announce();
            return;
        }
        Read::Loaded(stamp, parsed) => {
            cache.stamp = Some(stamp);
            cache.value = Arc::new(parsed);
            cache.error = None;
        }
    }
    GENERATION.fetch_add(1, Ordering::Release);
    crate::texture_detail::bump_generation();
    OVERRIDES_CHANGED.announce();
}

/// Announced when the overrides file is read anew, or can no longer be used.
/// The lock of the cache is held, so a listener only sends into a channel.
static OVERRIDES_CHANGED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

// ---------------------------------------------------------------------------
// The finding for a file that is not used
// ---------------------------------------------------------------------------

fn unused_file_finding(file: PathBuf, reason: &str) -> Finding {
    Finding::new(
        "texture-overrides",
        Category::Project,
        Severity::Warning,
        "The texture settings file is not used",
    )
    .detail(format!(
        "{OVERRIDES_FILE}: {reason}. The values last read from it stay in effect; fix the file \
         to apply it."
    ))
    .subject(OVERRIDES_FILE)
    .location(Location::File {
        path: file.clone(),
        line: 0,
        column: 0,
    })
    .action(
        "Open file",
        Action::OpenFile {
            path: file,
            line: 1,
            column: 1,
        },
    )
}

/// Run by the editor's collector (a worker) when the file is read anew, and
/// after a change to the project's files, which also notices a deleted file.
fn override_findings() -> Vec<Finding> {
    // Read now: this runs once for a change, so the read's own once-a-second
    // limit must not put it off.
    reload_overrides();
    let Ok(held) = overrides_cache().lock() else {
        return Vec::new();
    };
    match (&held.project, &held.error) {
        (Some(project), Some(reason)) => {
            vec![unused_file_finding(project.join(OVERRIDES_FILE), reason)]
        }
        _ => Vec::new(),
    }
}

inventory::submit! {
    FindingSource {
        origin: pulsar_plugins::engine_origin!(),
        id: "texture_overrides",
        label: "Texture settings",
        collect: override_findings,
        changes: &OVERRIDES_CHANGED,
        recheck: || None,
    }
}

// ---------------------------------------------------------------------------
// Editing one texture's entry
// ---------------------------------------------------------------------------

/// The key of the texture at `source` in the overrides file: its path below the
/// open project. `None` without a project, and for a texture outside it (a
/// path of one machine does not belong in a project file).
pub fn override_key(source: &str) -> Option<String> {
    engine_state::get_project_path()?;
    let relative = relative_to_project(source);
    (!Path::new(&relative).is_absolute()).then_some(relative)
}

/// The ids of the registered texture groups, what an entry's `group` can name.
pub fn group_ids() -> Vec<&'static str> {
    quality().groups.iter().map(|group| group.id).collect()
}

/// One texture's own entry, and whether a rule of the file matches it too.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverrideEntry {
    pub values: Override,
    pub rule_matches: bool,
}

fn entry_in(text: Option<&str>, key: &str) -> Result<OverrideEntry, String> {
    let parsed = match text {
        Some(text) => Overrides::parse(text)?,
        None => Overrides::default(),
    };
    let (entry, rule) = parsed.find(key);
    Ok(OverrideEntry {
        values: entry.cloned().unwrap_or_default(),
        rule_matches: rule.is_some(),
    })
}

/// The file's text with the entry of `key` set to `entry`; a field that is
/// `None` is removed, and an entry with nothing left is removed. Rules, other
/// entries and keys this module does not know are kept. A file that does not
/// parse is not rewritten.
fn with_entry(text: Option<&str>, key: &str, entry: &Override) -> Result<String, String> {
    use serde_json::{Map, Value};

    let mut root = match text {
        Some(text) => {
            Overrides::parse(text)?;
            serde_json::from_str::<Value>(text).map_err(|error| error.to_string())?
        }
        None => Value::Object(Map::new()),
    };
    let root_object = root
        .as_object_mut()
        .ok_or("the file is not a JSON object")?;
    let textures = root_object
        .entry("textures")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("\"textures\" is not an object")?;
    // The file may spell the path another way (case on Windows, backslashes).
    let wanted = normal(key);
    let spelled: Vec<String> = textures
        .keys()
        .filter(|existing| normal(existing) == wanted)
        .cloned()
        .collect();
    let mut name = key.to_string();
    let mut fields = Map::new();
    // The last spelling is the one `parse` kept.
    for existing in spelled {
        if let Some(Value::Object(old)) = textures.remove(&existing) {
            fields = old;
            name = existing;
        }
    }
    let mut entry = entry.clone();
    entry.clamp();
    let mut set = |field: &str, value: Option<Value>| match value {
        Some(value) => {
            fields.insert(field.to_string(), value);
        }
        None => {
            fields.remove(field);
        }
    };
    set("group", entry.group.map(Value::from));
    set("max_size", entry.max_size.map(Value::from));
    set(
        "min_resident_mip_size",
        entry.min_resident_mip_size.map(Value::from),
    );
    set("mip_bias", entry.mip_bias.map(Value::from));
    set("coarse_size", entry.coarse_size.map(Value::from));
    if !fields.is_empty() {
        textures.insert(name, Value::Object(fields));
    }
    let mut out = serde_json::to_string_pretty(&root).map_err(|error| error.to_string())?;
    out.push('\n');
    Ok(out)
}

/// The file's text, `None` when there is no file. An unreadable file is an
/// error, never "no file": a save must not replace what it could not read.
fn overrides_text(file: &Path) -> Result<Option<String>, String> {
    if !engine_fs::virtual_fs::exists(file).map_err(|error| error.to_string())? {
        return Ok(None);
    }
    engine_fs::virtual_fs::read_to_string(file)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// The overrides of the project at `root`, which need not be the open one;
/// `None` when it has no such file. Blocks on the file system.
pub fn read_overrides_of(root: &Path) -> Result<Option<Overrides>, String> {
    let text = overrides_text(&root.join(OVERRIDES_FILE))?;
    text.map(|text| Overrides::parse(&text)).transpose()
}

/// The entry of `key` in the overrides file of the project at `root`. Blocks on
/// the file system: call it from a task.
pub fn read_override_entry(root: &Path, key: &str) -> Result<OverrideEntry, String> {
    let text = overrides_text(&root.join(OVERRIDES_FILE))?;
    entry_in(text.as_deref(), key)
}

/// Write `entry` as the entry of `key` in the overrides file of the project at
/// `root` and apply it. Refused when the file is invalid or the result would be
/// over the size limit. Blocks on the file system: call it from a task, one save
/// at a time.
pub fn save_override_entry(root: &Path, key: &str, entry: &Override) -> Result<(), String> {
    let file = root.join(OVERRIDES_FILE);
    let text = overrides_text(&file)?;
    let next = with_entry(text.as_deref(), key, entry)?;
    let limit = crate::texture_policy::current().overrides_max_kb * 1024;
    if next.len() as u64 > limit {
        return Err(format!(
            "the file would be over the {limit} byte limit (Streaming: Texture Overrides File Limit)"
        ));
    }
    engine_fs::virtual_fs::write_file_atomically(&file, next.as_bytes())
        .map_err(|error| error.to_string())?;
    reload_overrides();
    Ok(())
}

/// `refresh` under another size limit.
#[cfg(test)]
fn refresh_with(cache: &mut OverridesCache, file: &Path, max_bytes: u64) {
    let root = file.parent().unwrap_or(file).to_path_buf();
    let read = read_overrides(file, &root, cache.stamp, max_bytes);
    apply(cache, read);
}

/// `refresh` for a test: look at `file` (the project is its folder) and apply.
#[cfg(test)]
fn refresh(cache: &mut OverridesCache, file: &Path) {
    let root = file.parent().unwrap_or(file).to_path_buf();
    let read = read_overrides(file, &root, cache.stamp, MAX_OVERRIDES_BYTES);
    apply(cache, read);
}

// ---------------------------------------------------------------------------
// Claims and sources whose size would change
// ---------------------------------------------------------------------------

/// A component claimed a group for a texture ([`crate::texture_assets::needed_texture_in_group`]):
/// bound textures read their values again.
pub(crate) fn note_claims_changed() {
    GENERATION.fetch_add(1, Ordering::Release);
    crate::texture_detail::bump_generation();
}

fn stale_log() -> &'static Mutex<StaleLog> {
    // Static: noted from the frame thread's registry, read by every world's pump.
    static STALE: std::sync::OnceLock<Mutex<StaleLog>> = std::sync::OnceLock::new();
    STALE.get_or_init(Default::default)
}

/// The sources whose loaded size no longer matches, in the order they were
/// noted, for every reader that registered a [`StaleCursor`].
#[derive(Default)]
struct StaleLog {
    /// The epoch of the newest entry.
    epoch: u64,
    /// source -> epoch it was last noted at.
    by_source: HashMap<String, u64>,
    /// epoch -> source.
    by_epoch: BTreeMap<u64, String>,
    /// reader id -> the epoch it has read up to.
    cursors: HashMap<u64, u64>,
    next_cursor: u64,
}

impl StaleLog {
    /// Forget what every reader has passed.
    fn prune(&mut self) {
        let Some(&floor) = self.cursors.values().min() else {
            self.by_source.clear();
            self.by_epoch.clear();
            return;
        };
        let keep = self.by_epoch.split_off(&(floor + 1));
        for (_, source) in std::mem::replace(&mut self.by_epoch, keep) {
            self.by_source.remove(&source);
        }
    }
}

/// How many times a texture has been noted stale: a reader whose cursor is
/// at this number has nothing to read (one atomic load).
static STALE_EPOCH: AtomicU64 = AtomicU64::new(0);

/// A bound texture was loaded at a size that is no longer the one its groups
/// ask for (a second component claimed a larger group, a claim was retracted,
/// or the overrides file or the preset changed): its source needs loading
/// again. Kept only while a reader ([`StaleCursor`]) has not passed it; with no
/// reader (a process with no world) nothing is kept.
pub fn note_stale_source(source: &str) {
    let Ok(mut log) = stale_log().lock() else {
        return;
    };
    if log.cursors.is_empty() {
        return;
    }
    log.epoch += 1;
    let epoch = log.epoch;
    if let Some(old) = log.by_source.insert(source.to_string(), epoch) {
        log.by_epoch.remove(&old);
    }
    log.by_epoch.insert(epoch, source.to_string());
    STALE_EPOCH.store(epoch, Ordering::Release);
}

/// One world's place in the list of sources whose texture is loaded at a size
/// its groups no longer ask for. The size is part of the cook, so such a
/// texture upgrades (or shrinks) when it is loaded again: the host that owns
/// the world calls `World::asset_source_changed(source)` for each source it
/// reads here (the files did not change, so nothing else does). Floor, bias
/// and first-version size apply to bound textures with no reload.
///
/// Every world has its own cursor, so every world that shows the texture
/// reloads it, and a world that reads late still gets what it missed. Dropping
/// the cursor stops the log keeping entries for it.
pub struct StaleCursor {
    id: u64,
}

impl StaleCursor {
    /// A reader that starts now: what a world loads from here on already uses
    /// the sizes in force, so only later changes concern it.
    pub fn new() -> Self {
        let mut log = stale_log().lock().unwrap_or_else(|p| p.into_inner());
        let id = log.next_cursor;
        log.next_cursor += 1;
        let now = log.epoch;
        log.cursors.insert(id, now);
        Self { id }
    }

    /// Whether anything was noted that this reader has not read: one atomic
    /// load and a short lock, so a frame loop may ask every frame.
    pub fn has_unread(&self) -> bool {
        let epoch = STALE_EPOCH.load(Ordering::Acquire);
        epoch != 0
            && stale_log()
                .lock()
                .map(|log| log.cursors.get(&self.id).is_some_and(|&seen| seen < epoch))
                .unwrap_or(false)
    }

    /// The next at most `limit` sources not yet read, oldest first; the rest
    /// stay for the next call, so a long list is spread over frames.
    pub fn read(&self, limit: usize) -> Vec<String> {
        let Ok(mut log) = stale_log().lock() else {
            return Vec::new();
        };
        let Some(&seen) = log.cursors.get(&self.id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut last = seen;
        for (&epoch, source) in log.by_epoch.range(seen + 1..) {
            if out.len() >= limit {
                break;
            }
            out.push(source.clone());
            last = epoch;
        }
        if out.len() < limit {
            // Everything was read, including epochs that were replaced by a
            // newer note of the same source.
            last = log.epoch;
        }
        log.cursors.insert(self.id, last);
        log.prune();
        out
    }
}

impl Default for StaleCursor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for StaleCursor {
    fn drop(&mut self) {
        if let Ok(mut log) = stale_log().lock() {
            log.cursors.remove(&self.id);
            log.prune();
        }
    }
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

/// The project-relative spelling of the texture at `source` (an absolute,
/// normalised path), or the path itself when it is outside the project.
fn relative_to_project(source: &str) -> String {
    let root = engine_state::get_project_path();
    let source = source.replace('\\', "/");
    if let Some(root) = root {
        let root = root.replace('\\', "/");
        let root = root.trim_end_matches('/');
        let starts = if cfg!(windows) {
            source.len() > root.len() && source[..root.len()].eq_ignore_ascii_case(root)
        } else {
            source.starts_with(root)
        };
        if starts && source.as_bytes().get(root.len()) == Some(&b'/') {
            return source[root.len() + 1..].to_string();
        }
    }
    source
}

/// The values for a texture: pure, over a `quality` and the `overrides`.
/// `relative` is the project-relative path, `uses` how the texture is sampled
/// (empty: as a colour) and `claimed` the groups components asked for.
pub fn resolve(
    quality: &Quality,
    overrides: &Overrides,
    relative: &str,
    uses: &[TextureUse],
    claimed: &[String],
) -> GroupValues {
    resolve_full(quality, overrides, relative, uses, claimed).values
}

/// What a texture's groups say: the cook and residency values, and the sampler class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub values: GroupValues,
    /// The sampler class the texture's entry takes (0 the project's own, 1 to 5 anisotropy 1,
    /// 2, 4, 8, 16; [`Quality::sampler_class`]). A texture two groups claim: 0 if either
    /// inherits (the project's value is not known here to compare), else the larger.
    pub sampler_class: u32,
    /// Whether every group the texture belongs to holds its textures tiled
    /// ([`Quality::residency`]): a texture one group wants whole stays whole. The project's choice
    /// only: a device without binding arrays tiles every texture that can be
    /// ([`crate::texture_tiles::takes_tiled_path`]), and a texture too small or not a power of two
    /// stays whole whatever this says.
    pub tiled: bool,
}

/// [`resolve`] and the sampler class, from the one selection of groups.
pub fn resolve_full(
    quality: &Quality,
    overrides: &Overrides,
    relative: &str,
    uses: &[TextureUse],
    claimed: &[String],
) -> Resolved {
    let (entry, rule) = overrides.find(relative);
    let named = entry
        .and_then(|entry| entry.group.as_deref())
        .or_else(|| rule.and_then(|rule| rule.group.as_deref()))
        .filter(|group| quality.group(group).is_some());
    let class_of = |groups: &mut dyn Iterator<Item = &str>| {
        groups
            .map(|group| quality.sampler_class(group))
            .reduce(|a, b| if a == 0 || b == 0 { 0 } else { a.max(b) })
            .unwrap_or(0)
    };
    let (mut resolved, sampler_class, tiled) = match named {
        Some(group) => (
            quality.values(group),
            class_of(&mut std::iter::once(group)),
            quality.residency(group) == Residency::Tiled,
        ),
        None => {
            // No explicit group: every group a component claimed and the
            // default one for each way the texture is sampled; one texture,
            // the finest of them.
            let defaults: Vec<&str> = if uses.is_empty() {
                vec![quality.default_group_for(TextureUse::Color)]
            } else {
                uses.iter()
                    .map(|&usage| quality.default_group_for(usage))
                    .collect()
            };
            let claimed = claimed
                .iter()
                .map(String::as_str)
                .filter(|group| quality.group(group).is_some());
            let groups: Vec<&str> = defaults.into_iter().chain(claimed).collect();
            let class = class_of(&mut groups.iter().copied());
            let tiled = !groups.is_empty()
                && groups
                    .iter()
                    .all(|group| quality.residency(group) == Residency::Tiled);
            let values = groups
                .iter()
                .map(|group| quality.values(group))
                .reduce(GroupValues::finest)
                .unwrap_or(quality.legacy);
            (values, class, tiled)
        }
    };
    // A value an entry gives beats the rule's, which beats the group's.
    for source in [rule, entry].into_iter().flatten() {
        resolved.max_size = source.max_size.unwrap_or(resolved.max_size);
        resolved.min_resident_mip_size = source
            .min_resident_mip_size
            .unwrap_or(resolved.min_resident_mip_size);
        resolved.mip_bias = source.mip_bias.unwrap_or(resolved.mip_bias);
        resolved.coarse_size = source.coarse_size.unwrap_or(resolved.coarse_size);
    }
    Resolved {
        values: resolved,
        sampler_class,
        tiled,
    }
}

/// The values of the texture at `source` (the absolute path
/// [`crate::texture_assets::texture_source`] gives) as the project's settings
/// and overrides file say now.
pub fn values_for(source: &str, uses: &[TextureUse], claimed: &[String]) -> GroupValues {
    let quality = quality();
    let overrides = overrides();
    resolve(
        &quality,
        &overrides,
        &relative_to_project(source),
        uses,
        claimed,
    )
}

/// [`values_for`] with the sampler class.
pub fn resolved_for(source: &str, uses: &[TextureUse], claimed: &[String]) -> Resolved {
    let quality = quality();
    let overrides = overrides();
    resolve_full(
        &quality,
        &overrides,
        &relative_to_project(source),
        uses,
        claimed,
    )
}

/// The values of group `id` under the project's settings now.
pub fn group_values(id: &str) -> GroupValues {
    quality().values(id)
}

/// The cook key of a texture: what its derived-data entry is filed under,
/// besides the file and the cook version. Only `max_size` is in it (as the
/// `cap`): the floor, the bias and the first-load size are decided when the
/// texture is uploaded, so changing them cooks nothing again.
pub fn cook_settings(max_size: u32, format: CookFormat, usage: TextureUse) -> String {
    format!(
        "cap={max_size};format={};use={}",
        format.label(),
        usage.label()
    )
}

// ---------------------------------------------------------------------------
// The Texture Quality settings
// ---------------------------------------------------------------------------

/// The tag a group key carries so the settings window shows it as text unless
/// the preset is `custom` (`pulsar_settings::project::ENABLED_WHEN_PREFIX`).
fn enabled_when_custom() -> String {
    format!(
        "{}preset=custom",
        pulsar_settings::project::ENABLED_WHEN_PREFIX
    )
}

fn describe_presets(groups: &[Group]) -> String {
    let mut text = String::from(
        "How much detail textures keep. Auto picks the preset that suits this device (low, \
         medium or high); Custom reads the values below. Values are: largest side / smallest \
         mip kept / mip bias / first version. Streaming's Max Texture Size caps every preset's \
         largest side (0 there disables the cap; Custom's -1 keys inherit it). ",
    );
    for (index, name) in ["Low", "Medium", "High", "Ultra"].into_iter().enumerate() {
        let _ = write!(text, "{name}: ");
        let parts: Vec<String> = groups
            .iter()
            .map(|group| {
                let v = group.presets[index];
                let size = if v.max_size == 0 {
                    "no limit".to_string()
                } else {
                    v.max_size.to_string()
                };
                format!(
                    "{} {size} / {} / {} / {}",
                    group.label.to_lowercase(),
                    v.min_resident_mip_size,
                    v.mip_bias,
                    v.coarse_size
                )
            })
            .collect();
        text.push_str(&parts.join("; "));
        text.push_str(". ");
    }
    text.trim_end().to_string()
}

/// Register the Texture Quality settings: the preset, and four keys for every
/// registered group.
pub fn register_settings(cfg: &'static ConfigManager) {
    let groups = registered_groups();
    let mut schema = NamespaceSchema::new(
        "Texture Quality",
        "How much detail textures keep, by group, and the presets that set it",
    )
    .setting(
        "preset",
        SchemaEntry::new(describe_presets(&groups), "custom")
            .label("Preset")
            .page("Preset")
            .field_type(FieldType::Dropdown {
                options: [
                    ("Auto (by device)", "auto"),
                    ("Low", "low"),
                    ("Medium", "medium"),
                    ("High", "high"),
                    ("Ultra", "ultra"),
                    ("Custom", "custom"),
                ]
                .into_iter()
                .map(|(label, value)| engine_state::settings::DropdownOption::new(label, value))
                .collect(),
            })
            .validator(Validator::string_one_of([
                "auto", "low", "medium", "high", "ultra", "custom",
            ])),
    )
    .setting(
        "auto_tier",
        SchemaEntry::new(
            "The device tier the Auto preset goes by. Detect judges it from the graphics device (a bindless texture table and the largest texture it supports: low, mid or high); the others force a tier, for a build that ships to weaker or stronger hardware than this one. Only used while the preset is Auto. A project that runs on two devices is held to the lower detected tier",
            "detect",
        )
        .label("Device Tier for Auto")
        .page("Preset")
        .field_type(FieldType::Dropdown {
            options: [
                ("Detect from the device", "detect"),
                ("Low", "low"),
                ("Mid", "mid"),
                ("High", "high"),
            ]
            .into_iter()
            .map(|(label, value)| engine_state::settings::DropdownOption::new(label, value))
            .collect(),
        })
        .validator(Validator::string_one_of(["detect", "low", "mid", "high"]))
        .tag(format!(
            "{}preset=auto",
            pulsar_settings::project::ENABLED_WHEN_PREFIX
        )),
    );
    for group in &groups {
        let from = if group.default_for.is_empty() {
            "the Medium preset"
        } else {
            "the Streaming settings"
        };
        let mut entries: Vec<(String, SchemaEntry)> = Vec::new();
        let mut key = |name: &str, label: &str, text: &str, step: f64, largest: i64| {
            entries.push((
                format!("{}_{name}", group.id),
                SchemaEntry::new(
                    format!(
                        "{text} Only used while the preset is Custom; -1 takes the value from {from}."
                    ),
                    INHERIT,
                )
                .label(format!("{} {label}", group.label))
                .page(group.label)
                .field_type(FieldType::NumberInput {
                    min: Some(-1.0),
                    max: Some(largest as f64),
                    step: Some(step),
                })
                .validator(Validator::int_range(-1, largest))
                .tag(enabled_when_custom()),
            ));
        };
        key(
            "max_size",
            "Max Size",
            "The largest side, in texels, these textures are cooked and held at; larger images are scaled down as they load (0 = no limit). Changing it cooks the affected textures again.",
            256.0,
            LARGEST_SIZE,
        );
        key(
            "min_resident_mip_size",
            "Smallest Mip Kept",
            "The mip whose longest side is this, in texels, always stays in video memory: a texture far from the camera is never held below it.",
            16.0,
            4096,
        );
        key(
            "mip_bias",
            "Mip Bias",
            "Largest mip levels dropped from these textures on top of what the video memory budget drops (each level is a quarter of the memory).",
            1.0,
            LARGEST_BIAS,
        );
        key(
            "coarse_size",
            "First Version Size",
            "The largest side, in texels, of the small version these textures stream in as before the full one (0 = load in one step).",
            64.0,
            4096,
        );
        entries.push((
            format!("{}_anisotropy", group.id),
            SchemaEntry::new(
                "The anisotropic filtering limit for this group's textures (1, 2, 4, 8 or 16; other values round down to one of those; -1 uses the project's Anisotropy of Texture Sampling). Applies only while Texture Sampling's Anisotropy Method is not Global (it is Global by default, and then this is ignored). A texture two groups claim takes the larger of the two unless either inherits. Changes within a frame; textures are not loaded again.",
                INHERIT,
            )
            .label(format!("{} Anisotropy", group.label))
            .page(group.label)
            .field_type(FieldType::NumberInput {
                min: Some(-1.0),
                max: Some(MAX_ANISOTROPY as f64),
                step: Some(1.0),
            })
            .validator(Validator::int_range(-1, MAX_ANISOTROPY)),
        ));
        entries.push((
            format!("{}_normal_format", group.id),
            SchemaEntry::new(
                "The compressed format normal maps of this group are cooked in on a device that can sample it. BC7 keeps the mean-normal length in alpha (specular anti-aliasing) and is the default; BC5 stores two channels with their own endpoints, rebuilds the third in the shader, has no alpha, and is the same size as BC7. Applies under every preset; textures already loaded are loaded again.",
                NormalFormat::default().label(),
            )
            .label(format!("{} Normal Map Format", group.label))
            .page(group.label)
            .field_type(FieldType::Dropdown {
                options: [("BC7 (default)", "bc7"), ("BC5 (two channels)", "bc5")]
                    .into_iter()
                    .map(|(label, value)| engine_state::settings::DropdownOption::new(label, value))
                    .collect(),
            })
            .validator(Validator::string_one_of(NormalFormat::ALL.map(NormalFormat::label))),
        ));
        entries.push((
            pulsar_settings::project::residency::key(group.id),
            SchemaEntry::new(
                "How this group's textures are held in video memory. Whole (default) holds each texture as one GPU texture from the finest level its views need down. Tiled holds only the 128 by 128 texel tiles the views touch in one shared page pool (Streaming's Tiled Page Pool): far less memory for large textures seen from afar, a slightly longer read, and anisotropic filtering limited to 4x by the 4 texel page border. A texture smaller than Streaming's Tiled Minimum Texture Size or whose sides are not powers of two stays whole; on a device without binding arrays every texture that can be tiled is, whatever this says. Applies when a texture is next loaded.",
                Residency::default().label(),
            )
            .label(format!("{} Residency", group.label))
            .page(group.label)
            .field_type(FieldType::Dropdown {
                options: [("Whole (default)", Residency::Whole.label()), ("Tiled (page pool)", Residency::Tiled.label())]
                    .into_iter()
                    .map(|(label, value)| engine_state::settings::DropdownOption::new(label, value))
                    .collect(),
            })
            .validator(Validator::string_one_of(Residency::ALL.map(Residency::label))),
        ));
        for (name, entry) in entries {
            schema = schema.setting(name, entry);
        }
    }
    let _ = cfg.register(NS_PROJECT, OWNER, schema);
}

inventory::submit! {
    pulsar_settings::project::ProjectSettingsRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "texture_quality",
        register: register_settings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A settings database with the engine's streaming settings and the
    /// Texture Quality ones, as the editor registers them; `set` writes
    /// `(owner, key, value)` before anything is read.
    fn config(set: &[(&str, &str, ConfigValue)]) -> &'static ConfigManager {
        let cfg: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        pulsar_settings::project::streaming::register(cfg);
        register_settings(cfg);
        for (owner, key, value) in set {
            cfg.owner_handle(NS_PROJECT, owner)
                .expect("registered")
                .set(key, value.clone())
                .unwrap_or_else(|error| panic!("{owner}.{key}: {error}"));
        }
        cfg
    }

    fn int(value: i64) -> ConfigValue {
        ConfigValue::Int(value)
    }

    fn text(value: &str) -> ConfigValue {
        ConfigValue::String(value.to_string())
    }

    fn quality(set: &[(&str, &str, ConfigValue)]) -> Quality {
        Quality::read(config(set))
    }

    fn preset_values(group: &str, preset: usize) -> GroupValues {
        registered_groups()
            .into_iter()
            .find(|candidate| candidate.id == group)
            .expect("built in")
            .presets[preset]
    }

    fn resolve_plain(quality: &Quality, relative: &str, usage: TextureUse) -> GroupValues {
        resolve(quality, &Overrides::default(), relative, &[usage], &[])
    }

    /// `<group>_anisotropy`: no key is the project's own sampler (class 0) under every preset, a
    /// value rounds down to a class, and a texture two groups claim takes the larger unless one
    /// inherits.
    #[test]
    fn a_groups_anisotropy_is_a_sampler_class_inherit_by_default() {
        for preset in [
            None,
            Some("low"),
            Some("medium"),
            Some("high"),
            Some("ultra"),
        ] {
            let set: Vec<_> = preset
                .map(|p| (OWNER, "preset", text(p)))
                .into_iter()
                .collect();
            let quality = quality(&set);
            for group in ["color", "normal", "data"] {
                assert_eq!(quality.sampler_class(group), 0, "{group} {preset:?}");
            }
            assert_eq!(
                resolve_full(&quality, &Overrides::default(), "a.png", &[], &[]).sampler_class,
                0
            );
        }
        // Values round down to a class (1, 2, 4, 8, 16 -> 1 to 5); 0 and -1 inherit (above 16 the validator refuses).
        for (value, class) in [
            (1, 1),
            (2, 2),
            (3, 2),
            (4, 3),
            (7, 3),
            (8, 4),
            (15, 4),
            (16, 5),
            (0, 0),
            (-1, 0),
        ] {
            let quality = quality(&[
                (OWNER, "preset", text("high")),
                (OWNER, "normal_anisotropy", int(value)),
            ]);
            assert_eq!(quality.sampler_class("normal"), class, "value {value}");
            assert_eq!(
                quality.sampler_class("color"),
                0,
                "another group is not touched"
            );
            assert_eq!(
                resolve_full(
                    &quality,
                    &Overrides::default(),
                    "a_n.png",
                    &[TextureUse::Normal],
                    &[]
                )
                .sampler_class,
                class
            );
        }
        // One texture, two groups: the larger; inherit wins (the project's own value is not known here).
        let both = quality(&[
            (OWNER, "color_anisotropy", int(2)),
            (OWNER, "normal_anisotropy", int(8)),
        ]);
        let uses = [TextureUse::Color, TextureUse::Normal];
        assert_eq!(
            resolve_full(&both, &Overrides::default(), "a.png", &uses, &[]).sampler_class,
            4
        );
        let inherit = quality(&[(OWNER, "normal_anisotropy", int(8))]);
        assert_eq!(
            resolve_full(&inherit, &Overrides::default(), "a.png", &uses, &[]).sampler_class,
            0
        );
        // The values every other reader gets are what they were.
        assert_eq!(
            resolve_full(&both, &Overrides::default(), "a.png", &uses, &[]).values,
            resolve(&both, &Overrides::default(), "a.png", &uses, &[])
        );
    }

    /// The schema: every group has the key, default inherit (the typed reader's), a range the
    /// reader accepts.
    #[test]
    fn the_anisotropy_key_is_in_every_groups_schema_with_the_readers_default() {
        let cfg = config(&[]);
        let info = cfg.list_settings(NS_PROJECT, OWNER).expect("registered");
        let handle = cfg.owner_handle(NS_PROJECT, OWNER).unwrap();
        for group in registered_groups() {
            let key = format!("{}_anisotropy", group.id);
            let setting = info
                .iter()
                .find(|setting| setting.key == key)
                .unwrap_or_else(|| panic!("{key}"));
            assert_eq!(setting.default_value, int(INHERIT), "{key}");
            assert_eq!(
                Quality::read(cfg).sampler_class(group.id),
                0,
                "{key}: the default reads as inherit"
            );
            assert!(
                handle.set(&key, int(17)).is_err(),
                "{key}: above 16 is refused"
            );
            assert!(
                handle.set(&key, int(-2)).is_err(),
                "{key}: below inherit is refused"
            );
            assert!(handle.set(&key, int(4)).is_ok());
            assert_eq!(
                Quality::read(cfg).sampler_class(group.id),
                3,
                "{key}: the key reaches the reader"
            );
            assert!(handle.set(&key, int(INHERIT)).is_ok());
        }
    }

    /// `<group>_residency`: whole under every preset with no key (a project with no new keys is
    /// exactly what it was), tiled only where the project says so, and a texture two groups claim is
    /// tiled only if both say so.
    #[test]
    fn residency_is_whole_by_default_and_the_project_can_opt_a_group_in() {
        for preset in ["low", "medium", "high", "ultra", "custom"] {
            let quality = quality(&[(OWNER, "preset", text(preset))]);
            for group in ["color", "normal", "data"] {
                assert_eq!(
                    quality.residency(group),
                    Residency::Whole,
                    "{preset} {group}"
                );
            }
            let resolved = resolve_full(
                &quality,
                &Overrides::default(),
                "a.png",
                &[TextureUse::Color, TextureUse::Normal],
                &[],
            );
            assert!(!resolved.tiled, "{preset}: no key, no tiling");
        }
        let one = quality(&[(OWNER, "color_residency", text("tiled"))]);
        assert_eq!(one.residency("color"), Residency::Tiled);
        assert_eq!(one.residency("normal"), Residency::Whole);
        let resolve_uses = |quality: &Quality, uses: &[TextureUse]| {
            resolve_full(quality, &Overrides::default(), "a.png", uses, &[]).tiled
        };
        assert!(resolve_uses(&one, &[TextureUse::Color]));
        assert!(!resolve_uses(&one, &[TextureUse::Normal]));
        assert!(
            !resolve_uses(&one, &[TextureUse::Color, TextureUse::Normal]),
            "a texture one group wants whole stays whole"
        );
        let both = quality(&[
            (OWNER, "color_residency", text("tiled")),
            (OWNER, "normal_residency", text("tiled")),
        ]);
        assert!(resolve_uses(
            &both,
            &[TextureUse::Color, TextureUse::Normal]
        ));
        // The key is a choice of how, so a preset does not change it.
        let high = quality(&[
            (OWNER, "preset", text("high")),
            (OWNER, "color_residency", text("tiled")),
        ]);
        assert_eq!(high.residency("color"), Residency::Tiled);
        // An invalid value is refused by the schema, and one written by hand reads as whole.
        let handle = config(&[])
            .owner_handle(NS_PROJECT, OWNER)
            .expect("registered");
        assert!(handle.set("color_residency", text("sparse")).is_err());
        assert!(handle.set("color_residency", text("tiled")).is_ok());
    }

    #[test]
    fn the_residency_key_is_in_every_groups_schema_with_the_readers_default() {
        let cfg = config(&[]);
        for group in registered_groups() {
            let key = pulsar_settings::project::residency::key(group.id);
            assert_eq!(
                cfg.get(NS_PROJECT, OWNER, &key).ok(),
                Some(ConfigValue::String(
                    Residency::default().label().to_string()
                )),
                "{key}"
            );
            assert_eq!(
                Residency::parse(Residency::default().label()),
                Some(Residency::Whole)
            );
        }
    }

    #[test]
    fn normal_format_is_bc7_by_default_under_every_preset_and_the_project_can_opt_a_group_in() {
        for index in 0..4 {
            for group in ["color", "normal", "data"] {
                assert_eq!(preset_values(group, index).normal_format, NormalFormat::Bc7);
            }
        }
        // No key written: BC7, in custom and under a preset.
        for preset in [None, Some("medium")] {
            let set: Vec<_> = preset
                .map(|p| (OWNER, "preset", text(p)))
                .into_iter()
                .collect();
            let quality = quality(&set);
            for group in ["color", "normal", "data"] {
                assert_eq!(
                    quality.values(group).normal_format,
                    NormalFormat::Bc7,
                    "{group}"
                );
            }
        }
        // A group opts in; the others do not, and a preset does not undo it.
        let quality = quality(&[
            (OWNER, "preset", text("high")),
            (OWNER, "normal_normal_format", text("bc5")),
        ]);
        assert_eq!(quality.values("normal").normal_format, NormalFormat::Bc5);
        assert_eq!(quality.values("color").normal_format, NormalFormat::Bc7);
        assert_eq!(
            resolve_plain(&quality, "a_n.png", TextureUse::Normal).normal_format,
            NormalFormat::Bc5
        );
        assert_eq!(
            resolve_plain(&quality, "a.png", TextureUse::Color).normal_format,
            NormalFormat::Bc7
        );
        // Two groups claiming one texture keep BC7 (it has alpha) unless both opt in.
        let (bc5, bc7) = (
            GroupValues {
                normal_format: NormalFormat::Bc5,
                ..GroupValues::legacy(1, 1)
            },
            GroupValues::legacy(1, 1),
        );
        assert_eq!(bc5.finest(bc7).normal_format, NormalFormat::Bc7);
        assert_eq!(bc5.finest(bc5).normal_format, NormalFormat::Bc5);
        // A value that is not a format is refused by the setting.
        let cfg = config(&[]);
        let handle = cfg.owner_handle(NS_PROJECT, OWNER).expect("registered");
        assert!(handle.set("normal_normal_format", text("bc6")).is_err());
        assert!(handle.set("normal_normal_format", text("bc5")).is_ok());
    }

    #[test]
    fn bc7_and_bc5_cooks_of_one_source_have_their_own_cache_keys() {
        let normal = TextureUse::Normal;
        let (bc7, bc5, rgba) = (
            cook_settings(2048, CookFormat::Bc7, normal),
            cook_settings(2048, CookFormat::Bc5, normal),
            cook_settings(2048, CookFormat::Rgba8, normal),
        );
        assert_ne!(bc7, bc5);
        assert_ne!(rgba, bc5);
        assert_eq!(
            bc7, "cap=2048;format=bc7;use=normal",
            "the BC7 key is what it was"
        );
    }

    #[test]
    fn a_project_without_texture_quality_behaves_as_it_did_and_nothing_is_written() {
        // No texture_quality values at all; the old keys are what the project had.
        let quality = quality(&[
            ("streaming", "max_texture_size", int(1024)),
            ("streaming", "coarse_texture_size", int(64)),
        ]);
        assert_eq!(quality.preset(), Preset::Custom);
        let was = GroupValues {
            max_size: 1024,
            min_resident_mip_size: 64,
            mip_bias: 0,
            coarse_size: 64,
            normal_format: NormalFormat::Bc7,
        };
        for usage in [TextureUse::Color, TextureUse::Normal, TextureUse::Data] {
            assert_eq!(resolve_plain(&quality, "a.png", usage), was, "{usage:?}");
        }
        // With the shipped defaults it is the old defaults.
        let shipped = self::quality(&[]);
        let color = resolve_plain(&shipped, "a.png", TextureUse::Color);
        assert_eq!(
            (
                color.max_size,
                color.coarse_size,
                color.min_resident_mip_size
            ),
            (2048, 128, 128)
        );
        // The settings database holds the schema defaults and no saved value.
        let cfg = config(&[]);
        let info = cfg.list_settings(NS_PROJECT, OWNER).expect("registered");
        assert!(
            info.iter()
                .all(|setting| setting.current_value == setting.default_value)
        );
    }

    /// `streaming.max_texture_size` caps every preset, auto included: the
    /// smaller of the preset's size and the cap wins, and a preset with no
    /// limit (ultra) gets the cap. 0 there disables the cap. Custom keeps its
    /// keys: `-1` inherits the cap and an explicit group key wins over it.
    #[test]
    fn the_streaming_size_cap_clamps_every_preset_and_custom_inherits_it() {
        let groups = [
            ("color", TextureUse::Color),
            ("normal", TextureUse::Normal),
            ("data", TextureUse::Data),
        ];
        // Every fixed preset at caps below, between and above its sizes.
        for cap in [256_i64, 1024, 4096] {
            for (name, index) in [("low", 0), ("medium", 1), ("high", 2), ("ultra", 3)] {
                let quality = quality(&[
                    ("streaming", "max_texture_size", int(cap)),
                    (OWNER, "preset", text(name)),
                ]);
                for (group, usage) in groups {
                    let raw = preset_values(group, index);
                    let mut expected = raw;
                    expected.max_size = capped_max_size(raw.max_size, cap as u32);
                    assert_eq!(
                        resolve_plain(&quality, "a.png", usage),
                        expected,
                        "{name} {group}, cap {cap}"
                    );
                }
            }
        }
        // Auto goes through the preset its tier picks, and the cap clamps that.
        let mut auto = quality(&[
            ("streaming", "max_texture_size", int(1024)),
            (OWNER, "preset", text("auto")),
        ]);
        for (tier, index) in [
            (PlatformTier::Low, 0),
            (PlatformTier::Mid, 1),
            (PlatformTier::High, 2),
        ] {
            auto.tier = tier;
            for (group, usage) in groups {
                let raw = preset_values(group, index);
                let mut expected = raw;
                expected.max_size = capped_max_size(raw.max_size, 1024);
                assert_eq!(
                    resolve_plain(&auto, "a.png", usage),
                    expected,
                    "{tier:?} {group}"
                );
            }
        }
        // A cap of 0 is no cap: the preset's own size stands, including ultra's
        // no limit.
        let no_cap = quality(&[
            ("streaming", "max_texture_size", int(0)),
            (OWNER, "preset", text("high")),
        ]);
        assert_eq!(
            resolve_plain(&no_cap, "a.png", TextureUse::Color).max_size,
            4096
        );
        let ultra = quality(&[
            ("streaming", "max_texture_size", int(0)),
            (OWNER, "preset", text("ultra")),
        ]);
        for (_, usage) in groups {
            assert_eq!(resolve_plain(&ultra, "a.png", usage).max_size, 0);
        }
        // The shipped default (2048) clamps High and Ultra.
        let shipped = quality(&[(OWNER, "preset", text("high"))]);
        assert_eq!(
            resolve_plain(&shipped, "a.png", TextureUse::Color).max_size,
            2048,
            "the default cap of 2048 clamps High's 4096"
        );
        // Custom: -1 inherits the cap for the built-in groups; an explicit key
        // wins over it.
        let inherited = quality(&[
            ("streaming", "max_texture_size", int(1024)),
            (OWNER, "preset", text("custom")),
        ]);
        assert_eq!(
            resolve_plain(&inherited, "a.png", TextureUse::Color).max_size,
            1024,
            "custom inherits the cap where the group says -1"
        );
        let explicit = quality(&[
            ("streaming", "max_texture_size", int(1024)),
            (OWNER, "preset", text("custom")),
            (OWNER, "color_max_size", int(4096)),
        ]);
        assert_eq!(
            resolve_plain(&explicit, "a.png", TextureUse::Color).max_size,
            4096,
            "an explicit custom size wins over the cap"
        );
    }

    #[test]
    fn presets_give_every_group_their_values_and_ultra_has_no_size_limit() {
        // With no streaming cap (0), a preset's raw values are what a texture gets.
        for (name, index) in [("low", 0), ("medium", 1), ("high", 2), ("ultra", 3)] {
            let quality = quality(&[
                ("streaming", "max_texture_size", int(0)),
                (OWNER, "preset", text(name)),
            ]);
            for (group, usage) in [
                ("color", TextureUse::Color),
                ("normal", TextureUse::Normal),
                ("data", TextureUse::Data),
            ] {
                assert_eq!(
                    resolve_plain(&quality, "a.png", usage),
                    preset_values(group, index),
                    "{name} {group}"
                );
            }
        }
        for group in ["color", "normal", "data"] {
            assert_eq!(
                preset_values(group, 3).max_size,
                0,
                "{group}: ultra has no cap"
            );
        }
        // Medium is what a project had before presets.
        assert_eq!(
            preset_values("color", 1),
            GroupValues::legacy(2048, 128),
            "medium color is the old default"
        );
        // A preset ignores the custom keys (they are not even editable then).
        let quality = quality(&[
            ("streaming", "max_texture_size", int(0)),
            (OWNER, "preset", text("high")),
            (OWNER, "color_max_size", int(100)),
        ]);
        assert_eq!(
            resolve_plain(&quality, "a.png", TextureUse::Color).max_size,
            4096
        );
    }

    #[test]
    fn the_tier_only_picks_which_preset_auto_means() {
        let mut quality = quality(&[
            ("streaming", "max_texture_size", int(0)),
            (OWNER, "preset", text("auto")),
        ]);
        for (tier, preset, index) in [
            (PlatformTier::Low, Preset::Low, 0),
            (PlatformTier::Mid, Preset::Medium, 1),
            (PlatformTier::High, Preset::High, 2),
        ] {
            quality.tier = tier;
            assert_eq!(quality.preset(), preset);
            assert_eq!(
                resolve_plain(&quality, "a.png", TextureUse::Color),
                preset_values("color", index)
            );
        }
        // A fixed preset does not look at the tier.
        let mut fixed = self::quality(&[(OWNER, "preset", text("ultra"))]);
        fixed.tier = PlatformTier::Low;
        assert_eq!(fixed.preset(), Preset::Ultra);
        assert_eq!(
            PlatformTier::of(wgpu::Features::empty(), &wgpu::Limits::default()),
            PlatformTier::Low
        );
    }

    #[test]
    fn the_auto_tier_setting_names_the_tier_auto_goes_by_and_detect_is_the_default() {
        let auto = |tier: Option<&str>| {
            let mut set = vec![(OWNER, "preset", text("auto"))];
            if let Some(tier) = tier {
                set.push((OWNER, "auto_tier", text(tier)));
            }
            quality(&set)
        };
        // No key: the detected tier, as before the setting existed.
        let detected = auto(None);
        assert_eq!(detected.tier, platform_tier());
        assert_eq!(detected.preset(), platform_tier().default_preset());
        assert_eq!(auto(Some("detect")), detected);
        for (name, preset) in [
            ("low", Preset::Low),
            ("mid", Preset::Medium),
            ("high", Preset::High),
        ] {
            let forced = auto(Some(name));
            assert_eq!(forced.preset(), preset, "{name}");
            assert_eq!(
                forced.detected,
                platform_tier(),
                "the detected tier is still known"
            );
        }
        // A fixed preset ignores it, and so does the setting's dependency tag say.
        let fixed = quality(&[
            (OWNER, "preset", text("ultra")),
            (OWNER, "auto_tier", text("low")),
        ]);
        assert_eq!(fixed.preset(), Preset::Ultra);
        let cfg = config(&[]);
        let info = cfg.list_settings(NS_PROJECT, OWNER).unwrap();
        let tier = info
            .iter()
            .find(|setting| setting.key == "auto_tier")
            .expect("registered");
        assert!(!pulsar_settings::project::enabled_by_siblings(
            &tier.tags,
            |_| Some("custom".into())
        ));
        assert!(pulsar_settings::project::enabled_by_siblings(
            &tier.tags,
            |_| Some("auto".into())
        ));
        let handle = cfg.owner_handle(NS_PROJECT, OWNER).unwrap();
        assert!(handle.set("auto_tier", "ultra").is_err());
    }

    #[test]
    fn custom_keys_are_per_group_and_minus_one_falls_back() {
        let quality = quality(&[
            ("streaming", "max_texture_size", int(4096)),
            (OWNER, "color_max_size", int(512)),
            (OWNER, "normal_mip_bias", int(2)),
            (OWNER, "data_coarse_size", int(0)),
        ]);
        let color = resolve_plain(&quality, "a.png", TextureUse::Color);
        assert_eq!((color.max_size, color.mip_bias), (512, 0));
        let normal = resolve_plain(&quality, "n.png", TextureUse::Normal);
        assert_eq!(
            (normal.max_size, normal.mip_bias),
            (4096, 2),
            "inherits the streaming size"
        );
        let data = resolve_plain(&quality, "d.png", TextureUse::Data);
        assert_eq!(
            (data.max_size, data.coarse_size),
            (4096, 0),
            "0 is a value, not an inherit"
        );
    }

    #[test]
    fn a_game_gets_each_textures_entry_and_rule_under_its_own_path() {
        let project = Overrides::parse(
            r#"{"rules":[{"glob":"ui/**","max_size":512,"mip_bias":1}],
                "textures":{"ui/a.png":{"max_size":64,"group":"data"}}}"#,
        )
        .unwrap();
        let shipped = [
            ("ui/a.png", "assets/ui/a.png"),
            ("ui/b.png", "assets/ui/b.png"),
            ("other.png", "assets/other.png"),
        ];
        let game = Overrides::parse(&project.for_game(shipped).unwrap()).unwrap();
        let a = Override {
            group: Some("data".into()),
            max_size: Some(64),
            mip_bias: Some(1),
            ..Override::default()
        };
        assert_eq!(game.find("assets/ui/a.png"), (Some(&a), None));
        let b = Override {
            max_size: Some(512),
            mip_bias: Some(1),
            ..Override::default()
        };
        assert_eq!(game.find("assets/ui/b.png"), (Some(&b), None));
        assert_eq!(game.find("assets/other.png"), (None, None));
        assert_eq!(project.for_game([("other.png", "assets/other.png")]), None);
    }

    #[test]
    fn a_texture_entry_beats_a_matching_rule_beats_the_group_default() {
        let overrides = Overrides::parse(
            r#"{
                "rules": [
                    { "glob": "Content/Textures/UI/**", "max_size": 256, "mip_bias": 1 },
                    { "glob": "**/*_n.png", "group": "normal", "max_size": 999 }
                ],
                "textures": {
                    "Content\\Textures\\UI\\logo.png": { "max_size": 1024, "group": "data" }
                }
            }"#,
        )
        .unwrap();
        let quality = quality(&[(OWNER, "preset", text("medium"))]);
        let at = |path: &str, usage| resolve(&quality, &overrides, path, &[usage], &[]);

        // The entry: its group (data) with its own size over the rule's.
        let logo = at("Content/Textures/UI/logo.png", TextureUse::Color);
        assert_eq!(
            (logo.max_size, logo.mip_bias),
            (1024, 1),
            "entry size, rule bias, data group"
        );
        assert_eq!(
            logo.min_resident_mip_size,
            preset_values("data", 1).min_resident_mip_size
        );

        // The rule alone: the use's group (color) with the rule's values.
        let button = at("Content/Textures/UI/button.png", TextureUse::Color);
        assert_eq!((button.max_size, button.mip_bias), (256, 1));
        assert_eq!(button.coarse_size, preset_values("color", 1).coarse_size);

        // The first matching rule wins; a rule can name the group.
        let rock = at("Content/Rock_n.png", TextureUse::Color);
        assert_eq!(rock.max_size, 999);
        assert_eq!(
            rock.min_resident_mip_size,
            preset_values("normal", 1).min_resident_mip_size
        );

        // No entry, no rule: the group default of how it is sampled.
        assert_eq!(
            at("Content/Plain.png", TextureUse::Data),
            preset_values("data", 1)
        );
        assert_eq!(
            at("Content/Plain.png", TextureUse::Normal),
            preset_values("normal", 1)
        );
        // A group nobody registered is ignored, the values on the entry still apply.
        let unknown =
            Overrides::parse(r#"{"textures":{"a.png":{"group":"nope","max_size":64}}}"#).unwrap();
        let resolved = resolve(&quality, &unknown, "a.png", &[TextureUse::Color], &[]);
        assert_eq!(resolved.max_size, 64);
        assert_eq!(resolved.coarse_size, preset_values("color", 1).coarse_size);
    }

    #[test]
    fn a_texture_two_groups_want_is_one_texture_with_the_larger_size_unless_overridden() {
        let quality = quality(&[(OWNER, "preset", text("medium"))]);
        let color = preset_values("color", 1);
        let data = preset_values("data", 1);
        assert!(color.max_size > data.max_size);
        let claimed = ["data".to_string()];
        let both = resolve(
            &quality,
            &Overrides::default(),
            "a.png",
            &[TextureUse::Color],
            &claimed,
        );
        assert_eq!(both, color.finest(data));
        assert_eq!(both.max_size, color.max_size, "the larger size wins");
        assert_eq!(both.mip_bias, 0);

        // No limit is the largest.
        let ultra = self::quality(&[
            ("streaming", "max_texture_size", int(0)),
            (OWNER, "preset", text("ultra")),
        ]);
        let any = resolve(
            &ultra,
            &Overrides::default(),
            "a.png",
            &[TextureUse::Data],
            &["color".to_string()],
        );
        assert_eq!(any.max_size, 0);

        // An explicit entry wins over whatever the components claim.
        let overrides = Overrides::parse(r#"{"textures":{"a.png":{"max_size":128}}}"#).unwrap();
        let pinned = resolve(
            &quality,
            &overrides,
            "a.png",
            &[TextureUse::Color],
            &claimed,
        );
        assert_eq!(pinned.max_size, 128);
    }

    #[test]
    fn only_the_largest_side_is_in_the_cook_key_and_a_group_change_recooks_only_its_textures() {
        let sources = [
            ("a/albedo.png", TextureUse::Color),
            ("a/rock_n.png", TextureUse::Normal),
            ("a/rough.png", TextureUse::Data),
        ];
        let keys = |quality: &Quality| -> Vec<String> {
            sources
                .iter()
                .map(|(path, usage)| {
                    let values = resolve_plain(quality, path, *usage);
                    cook_settings(values.max_size, CookFormat::Bc7, *usage)
                })
                .collect()
        };
        let before = keys(&quality(&[]));

        // The floor, the bias and the first version of every group: no recook.
        let tuned = quality(&[
            (OWNER, "color_min_resident_mip_size", int(512)),
            (OWNER, "normal_min_resident_mip_size", int(512)),
            (OWNER, "data_min_resident_mip_size", int(512)),
            (OWNER, "color_mip_bias", int(3)),
            (OWNER, "normal_mip_bias", int(3)),
            (OWNER, "data_mip_bias", int(3)),
            (OWNER, "color_coarse_size", int(256)),
            (OWNER, "normal_coarse_size", int(256)),
            (OWNER, "data_coarse_size", int(256)),
        ]);
        assert_eq!(keys(&tuned), before, "only max_size is in the cook key");

        // One group's size: exactly its textures get another key.
        let smaller = quality(&[(OWNER, "normal_max_size", int(512))]);
        let after = keys(&smaller);
        let changed: Vec<usize> = (0..sources.len())
            .filter(|&i| after[i] != before[i])
            .collect();
        assert_eq!(changed, [1], "the normal texture only: {after:?}");

        // A per-texture override recooks that texture alone.
        let overrides =
            Overrides::parse(r#"{"textures":{"a/rough.png":{"max_size":256}}}"#).unwrap();
        let base = quality(&[]);
        let rough = resolve(&base, &overrides, "a/rough.png", &[TextureUse::Data], &[]);
        assert_ne!(
            cook_settings(rough.max_size, CookFormat::Bc7, TextureUse::Data),
            before[2]
        );
    }

    #[test]
    fn the_settings_register_validate_and_name_a_page_per_group() {
        let cfg = config(&[]);
        let info = cfg.list_settings(NS_PROJECT, OWNER).expect("registered");
        let find = |key: &str| info.iter().find(|setting| setting.key == key);
        assert_eq!(
            find("preset").expect("preset").current_value,
            text("custom")
        );
        for group in ["color", "normal", "data"] {
            for key in [
                "max_size",
                "min_resident_mip_size",
                "mip_bias",
                "coarse_size",
            ] {
                let setting =
                    find(&format!("{group}_{key}")).unwrap_or_else(|| panic!("{group}_{key}"));
                assert_eq!(setting.current_value, int(INHERIT));
                assert!(
                    setting.tags.contains(&enabled_when_custom()),
                    "{group}_{key} is editable only for the custom preset"
                );
                assert!(setting.page.is_some());
            }
        }
        assert!(
            find("preset").unwrap().tags.is_empty(),
            "the preset is always editable"
        );
        let handle = cfg.owner_handle(NS_PROJECT, OWNER).unwrap();
        assert!(handle.set("preset", "nonsense").is_err());
        assert!(handle.set("preset", "auto").is_ok());
        assert!(handle.set("color_max_size", int(-2)).is_err());
        assert!(handle.set("color_max_size", int(16_385)).is_err());
        assert!(handle.set("color_max_size", int(0)).is_ok());
        assert!(handle.set("color_mip_bias", int(9)).is_err());
        // The engine registers it with the rest, as its own (top-level) page.
        let all: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        pulsar_settings::project::register_all(all);
        assert!(all.list_settings(NS_PROJECT, OWNER).is_some());
        assert_eq!(pulsar_settings::project::owner_origin(OWNER), None);
    }

    // A group a plugin would register from its root.
    inventory::submit! {
        TextureGroupRegistration {
            origin: pulsar_plugins::engine_origin!(),
            id: "tests_icons",
            label: "Test Icons",
            default_for: &[],
            presets: [values(64, 8, 0, 0), values(128, 8, 0, 0), values(256, 8, 0, 0), values(0, 8, 0, 0)],
        }
    }

    #[test]
    fn a_plugins_group_gets_its_own_keys_presets_and_claims() {
        let cfg = config(&[(OWNER, "tests_icons_max_size", int(32))]);
        let info = cfg.list_settings(NS_PROJECT, OWNER).unwrap();
        assert!(
            info.iter()
                .any(|setting| setting.key == "tests_icons_mip_bias")
        );
        // Custom: its own key; the rest from its medium preset (it was not a
        // global setting before, so there is nothing older to inherit).
        let custom = Quality::read(cfg);
        let icons = custom.values("tests_icons");
        assert_eq!((icons.max_size, icons.coarse_size), (32, 0));
        assert_eq!(icons.min_resident_mip_size, 8);
        let medium = self::quality(&[(OWNER, "preset", text("medium"))]);
        assert_eq!(medium.values("tests_icons").max_size, 128);
        // A component's claim puts the texture in that group (finest of the
        // claims): a colour claimed by icons at medium keeps the colour size.
        let claimed = resolve(
            &medium,
            &Overrides::default(),
            "i.png",
            &[TextureUse::Color],
            &["tests_icons".into()],
        );
        assert_eq!(claimed.max_size, 2048);
        // A rule can put a path in it outright.
        let overrides =
            Overrides::parse(r#"{"rules":[{"glob":"icons/**","group":"tests_icons"}]}"#).unwrap();
        let ruled = resolve(
            &medium,
            &overrides,
            "icons/a/b.png",
            &[TextureUse::Color],
            &[],
        );
        assert_eq!(ruled.max_size, 128);
        // Group ids are unique and keys cannot clash between groups.
        let ids: Vec<&str> = registered_groups().iter().map(|group| group.id).collect();
        let mut sorted = ids.clone();
        sorted.dedup();
        assert_eq!(ids, sorted);
    }

    #[test]
    fn globs_match_by_segment() {
        for (pattern, text, expected) in [
            ("a/b.png", "a/b.png", true),
            ("a/*.png", "a/b.png", true),
            ("a/*.png", "a/x/b.png", false),
            ("a/**", "a/x/y/b.png", true),
            ("a/**/b.png", "a/b.png", true),
            ("a/**/b.png", "a/x/y/b.png", true),
            ("a/**/b.png", "a/xb.png", false),
            ("**/*_n.png", "rock_n.png", true),
            ("**/*_n.png", "x/y/rock_n.png", true),
            ("**/*_n.png", "x/y/rock.png", false),
            ("a/?.png", "a/b.png", true),
            ("a/?.png", "a/bb.png", false),
            ("a/?.png", "a//.png", false),
            ("", "", true),
            ("a", "", false),
        ] {
            assert_eq!(glob_match(pattern, text), expected, "{pattern} on {text}");
        }
        assert!(
            !glob_match(&"*".repeat(300), "a"),
            "an absurd pattern matches nothing"
        );
    }

    #[test]
    fn the_overrides_file_is_cached_kept_when_broken_and_followed_when_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("texture_groups.json");
        let mut cache = OverridesCache {
            project: None,
            stamp: None,
            checked: None,
            reading: false,
            limit: MAX_OVERRIDES_BYTES,
            value: Arc::default(),
            error: None,
        };
        let write = |text: &str| engine_fs::virtual_fs::write_file(&file, text.as_bytes()).unwrap();

        refresh(&mut cache, &file);
        assert_eq!(
            *cache.value,
            Overrides::default(),
            "no file is no overrides"
        );

        write(r#"{"textures":{"a.png":{"max_size":256}}}"#);
        let before = generation();
        refresh(&mut cache, &file);
        assert_eq!(
            cache.value.find("a.png").0.and_then(|e| e.max_size),
            Some(256)
        );
        assert!(generation() > before, "a change moves the generation");

        // The same file again: nothing is read or changed.
        let settled = generation();
        refresh(&mut cache, &file);
        assert_eq!(generation(), settled);

        // A broken file keeps the last good copy, and says why it is not used.
        write(r#"{"textures": [oops"#);
        refresh(&mut cache, &file);
        assert_eq!(
            cache.value.find("a.png").0.and_then(|e| e.max_size),
            Some(256)
        );
        let reason = cache.error.clone().expect("the invalid file is reported");
        let finding = unused_file_finding(file.clone(), &reason);
        assert!(finding.detail.contains(&reason), "{}", finding.detail);
        assert_eq!(finding.category, Category::Project);

        // A good one replaces it, and removing the file clears it.
        write(r#"{"textures":{"a.png":{"max_size":512,"mip_bias":2}}}"#);
        refresh(&mut cache, &file);
        let entry = cache.value.find("a.png").0.cloned().unwrap();
        assert_eq!((entry.max_size, entry.mip_bias), (Some(512), Some(2)));
        assert_eq!(cache.error, None, "a good file clears the report");
        engine_fs::virtual_fs::delete_path(&file).unwrap();
        refresh(&mut cache, &file);
        assert_eq!(*cache.value, Overrides::default());
    }

    #[test]
    fn only_a_projects_overrides_file_is_a_watched_change() {
        let kind = Some(ui_types_common::AssetKind::Custom(CHANGE_KIND.to_string()));
        assert_eq!(
            overrides_change(Path::new("/p/.pulsar/texture_groups.json")),
            kind
        );
        assert_eq!(
            overrides_change(Path::new("/p/Content/texture_groups.json")),
            None
        );
        assert_eq!(
            overrides_change(Path::new("/p/.pulsar/keybindings.json")),
            None
        );
    }

    #[test]
    fn saving_one_entry_keeps_the_rest_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join(OVERRIDES_FILE);
        let entry = |max_size, mip_bias| Override {
            max_size,
            mip_bias,
            ..Override::default()
        };

        // No file yet: it is made.
        save_override_entry(root, "Content/A.png", &entry(Some(512), None)).unwrap();
        assert_eq!(
            read_override_entry(root, "Content/A.png").unwrap().values,
            entry(Some(512), None)
        );

        engine_fs::virtual_fs::write_file(
            &file,
            br#"{"note":"kept","rules":[{"glob":"Content/**","mip_bias":1}],
                "textures":{"Content/A.png":{"max_size":512,"extra":7},"Content/B.png":{"max_size":64}}}"#,
        )
        .unwrap();
        save_override_entry(root, "Content/A.png", &entry(None, Some(2))).unwrap();
        let text = engine_fs::virtual_fs::read_to_string(&file).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["note"], "kept");
        assert_eq!(json["rules"][0]["mip_bias"], 1);
        assert_eq!(json["textures"]["Content/B.png"]["max_size"], 64);
        assert_eq!(
            json["textures"]["Content/A.png"],
            serde_json::json!({"mip_bias": 2, "extra": 7})
        );
        let read = read_override_entry(root, "Content/A.png").unwrap();
        assert!(read.rule_matches);

        // Nothing left in an entry removes it.
        save_override_entry(root, "Content/B.png", &Override::default()).unwrap();
        let text = engine_fs::virtual_fs::read_to_string(&file).unwrap();
        assert!(!text.contains("B.png"), "{text}");
    }

    #[test]
    fn an_invalid_file_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(OVERRIDES_FILE);
        let broken = br#"{"textures": [oops"#;
        engine_fs::virtual_fs::write_file(&file, broken).unwrap();
        let entry = Override {
            max_size: Some(64),
            ..Override::default()
        };
        assert!(save_override_entry(dir.path(), "a.png", &entry).is_err());
        assert_eq!(engine_fs::virtual_fs::read_file(&file).unwrap(), broken);
    }

    #[test]
    fn a_hostile_glob_does_not_backtrack_and_values_are_clamped() {
        let hostile = format!("**/{}b", "*a".repeat(60));
        let text = format!("{}/{}", "a".repeat(200), "a".repeat(300));
        let started = crate::clock::Instant::now();
        assert!(!glob_match(&hostile, &text));
        assert!(
            glob_match(&format!("**/{}", "*a".repeat(60)), &text),
            "and a pattern that does match still does"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "took {:?}",
            started.elapsed()
        );
        let overrides = Overrides::parse(
            r#"{"textures":{"a.png":{"max_size":999999,"mip_bias":99,"coarse_size":99999,"min_resident_mip_size":99999}}}"#,
        )
        .unwrap();
        let entry = overrides.find("a.png").0.cloned().unwrap();
        assert_eq!(
            (
                entry.max_size,
                entry.mip_bias,
                entry.coarse_size,
                entry.min_resident_mip_size
            ),
            (Some(16_384), Some(8), Some(4096), Some(4096))
        );
    }

    #[test]
    fn a_file_over_the_limit_is_ignored_and_the_last_good_copy_stays() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("texture_groups.json");
        let mut cache = OverridesCache {
            project: None,
            stamp: None,
            checked: None,
            reading: false,
            limit: MAX_OVERRIDES_BYTES,
            value: Arc::default(),
            error: None,
        };
        engine_fs::virtual_fs::write_file(&file, br#"{"textures":{"a.png":{"max_size":64}}}"#)
            .unwrap();
        refresh(&mut cache, &file);
        let padding = " ".repeat(MAX_OVERRIDES_BYTES as usize);
        engine_fs::virtual_fs::write_file(
            &file,
            format!(r#"{{"textures":{{"a.png":{{"max_size":128}}}}}}{padding}"#).as_bytes(),
        )
        .unwrap();
        refresh(&mut cache, &file);
        assert_eq!(
            cache.value.find("a.png").0.and_then(|e| e.max_size),
            Some(64)
        );
    }

    #[test]
    fn a_file_read_anew_or_refused_is_announced() {
        static TOLD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let _subscription = OVERRIDES_CHANGED.subscribe(|| {
            TOLD.fetch_add(1, Ordering::Relaxed);
        });
        let mut cache = OverridesCache {
            project: None,
            stamp: None,
            checked: None,
            reading: false,
            limit: MAX_OVERRIDES_BYTES,
            value: Arc::default(),
            error: None,
        };
        let told = || TOLD.load(Ordering::Relaxed);
        let before = told();
        apply(&mut cache, Read::Unusable((1, 1), "broken".into()));
        let refused = told();
        assert!(refused > before);
        apply(&mut cache, Read::Absent);
        assert!(told() > refused);
    }

    #[test]
    fn the_size_limit_and_the_check_period_are_the_projects_and_a_new_limit_reads_the_file_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("texture_groups.json");
        let text = br#"{"textures":{"a.png":{"max_size":64}}}"#;
        engine_fs::virtual_fs::write_file(&file, text).unwrap();
        let root = dir.path();
        // 1024 KB is the default of `texture_overrides_max_kb`.
        assert_eq!(MAX_OVERRIDES_BYTES, 1024 * 1024);
        let small = text.len() as u64 - 1;
        let refused = read_overrides(&file, root, None, small);
        let Read::Unusable(stamp, _) = refused else {
            panic!("a file over the limit is refused");
        };
        assert!(matches!(
            read_overrides(&file, root, None, small + 1),
            Read::Loaded(..)
        ));
        // Judged under the small limit, the same file is not read again by its
        // stamp: the cache forgets the stamp when the limit changes.
        assert!(matches!(
            read_overrides(&file, root, Some(stamp), small + 1),
            Read::Unchanged
        ));
        let mut cache = OverridesCache {
            project: None,
            stamp: Some(stamp),
            checked: Some(crate::clock::Instant::now()),
            reading: false,
            limit: small,
            value: Arc::default(),
            error: None,
        };
        cache.note_limit(small);
        assert!(cache.stamp.is_some(), "the same limit leaves it");
        cache.note_limit(small + 1);
        assert!(
            cache.stamp.is_none() && cache.checked.is_none(),
            "a new limit looks again"
        );
        refresh_with(&mut cache, &file, small + 1);
        assert_eq!(
            cache.value.find("a.png").0.and_then(|e| e.max_size),
            Some(64)
        );
    }

    #[test]
    fn saving_project_settings_writes_the_inherit_marks_and_never_freezes_the_old_values() {
        let dir = tempfile::tempdir().unwrap();
        let before = config(&[
            ("streaming", "max_texture_size", int(1024)),
            ("streaming", "coarse_texture_size", int(64)),
        ]);
        let store = engine_state::settings::ConfigStore::with_dir(
            before.clone(),
            dir.path().join(".pulsar"),
        )
        .unwrap();
        store.save_namespace(NS_PROJECT).unwrap();
        let file = dir
            .path()
            .join(".pulsar")
            .join("project")
            .join("texture_quality.toml");
        let text = engine_fs::virtual_fs::read_to_string(&file).unwrap();
        // Saving writes the owner (every save does), but with the marks that mean
        // "from Streaming": not the values the project happened to have.
        assert!(text.contains("preset = \"custom\""), "{text}");
        assert!(text.contains("color_max_size = -1"), "{text}");
        assert!(!text.contains("1024") && !text.contains("2048"), "{text}");

        // A project loaded from that file still follows its Streaming settings.
        let after = config(&[]);
        let reloaded = engine_state::settings::ConfigStore::with_dir(
            after.clone(),
            dir.path().join(".pulsar"),
        )
        .unwrap();
        for owner in ["streaming", OWNER] {
            let handle = after.owner_handle(NS_PROJECT, owner).unwrap();
            reloaded.load(&handle).unwrap();
        }
        let color = |cfg| resolve_plain(&Quality::read(cfg), "a.png", TextureUse::Color);
        assert_eq!(color(after).max_size, 1024);
        after
            .owner_handle(NS_PROJECT, "streaming")
            .unwrap()
            .set("max_texture_size", int(512))
            .unwrap();
        assert_eq!(
            color(after).max_size,
            512,
            "still from Streaming, not frozen"
        );
    }

    // --- Sources whose size changed -----------------------------------------

    #[test]
    fn every_reader_gets_every_stale_source_once_oldest_first_and_a_limit_spreads_them() {
        let _lock = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let editor = StaleCursor::new();
        let preview = StaleCursor::new();
        for name in ["a", "b", "c", "a"] {
            note_stale_source(&format!("stale_test/{name}"));
        }
        // Two worlds, two readings: neither takes the other's.
        assert!(editor.has_unread());
        assert_eq!(editor.read(2), ["stale_test/b", "stale_test/c"]);
        assert_eq!(
            editor.read(8),
            ["stale_test/a"],
            "a again: the later note wins"
        );
        assert!(editor.read(8).is_empty());
        assert_eq!(
            preview.read(usize::MAX),
            ["stale_test/b", "stale_test/c", "stale_test/a"]
        );
        assert!(!preview.has_unread());
        // A reader that starts later starts at now: it sees only what follows.
        let late = StaleCursor::new();
        assert!(late.read(8).is_empty());
        note_stale_source("stale_test/d");
        assert_eq!(late.read(8), ["stale_test/d"]);
        assert_eq!(editor.read(8), ["stale_test/d"]);
    }

    #[test]
    fn the_log_keeps_nothing_once_every_reader_passed_it_or_none_exists() {
        let _lock = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        {
            let reader = StaleCursor::new();
            note_stale_source("stale_test/kept");
            drop(reader);
        }
        let log = stale_log().lock().unwrap();
        assert!(log.cursors.is_empty() && log.by_source.is_empty() && log.by_epoch.is_empty());
        drop(log);
        // With no reader, a note is not stored (nobody could take it).
        note_stale_source("stale_test/nobody");
        assert!(stale_log().lock().unwrap().by_source.is_empty());
        let reader = StaleCursor::new();
        note_stale_source("stale_test/x");
        assert_eq!(reader.read(8), ["stale_test/x"]);
        let log = stale_log().lock().unwrap();
        assert!(
            log.by_source.is_empty() && log.by_epoch.is_empty(),
            "read entries are forgotten"
        );
    }

    #[test]
    fn an_overrides_file_from_a_newer_engine_is_refused() {
        assert!(Overrides::parse(r#"{"version":1,"textures":{}}"#).is_ok());
        let error = Overrides::parse(r#"{"version":2}"#).unwrap_err();
        assert!(error.contains("newer"), "{error}");
        assert!(with_entry(Some(r#"{"version":2}"#), "a.png", &Override::default()).is_err());
    }
}
