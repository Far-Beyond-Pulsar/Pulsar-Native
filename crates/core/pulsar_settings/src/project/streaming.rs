use pulsar_config::{
    ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
};

pub const NS: &str = "project";
pub const OWNER: &str = "streaming";
/// Whether a new level is split into regions (`level_files`).
pub const SPLIT_NEW_LEVELS: &str = "split_new_levels";

pub fn register(cfg: &'static ConfigManager) {
    let (scenery_distance, scenery_entry) = super::scenery::entry();
    let schema = NamespaceSchema::new("Streaming", "Asset and level streaming configuration")
        // `texture_stream_pool_mb` was removed: it fed SceneDB's tier engine, which
        // accounts pool ranges and column rows the engine never promotes, and no
        // texture. A saved value is skipped on load and not written on the next
        // save (`pulsar-config` `ConfigStore::load` / `save`), so it needs no
        // migration; `texture_vram_budget_mb` is the one texture memory limit.
        .setting(
            "texture_vram_budget_mb",
            SchemaEntry::new(
                "Video memory the scenes' textures may take, in MB. Over it, every texture, including those already on screen, is held with its largest mip levels dropped, a few per frame (0 = no limit)",
                3072_i64,
            )
            .label("Texture VRAM Budget (MB)")
            .page("Textures")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(65536.0),
                step: Some(256.0),
            })
            .validator(Validator::int_range(0, 65536)),
        )
        .setting(
            "shared_memory_budget_percent",
            SchemaEntry::new(
                "Phones only (memory shared by CPU and GPU): the textures and the CPU asset cache together take at most this percent of the device's memory, whatever their own budgets say (0 = no such limit)",
                15_i64,
            )
            .label("Phone Memory Share (%)")
            .page("Textures")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(75.0),
                step: Some(1.0),
            })
            .validator(Validator::int_range(0, 75)),
        )
        .setting(
            "asset_bind_budget_ms",
            SchemaEntry::new(
                "Time a frame may spend applying finished asset loads and binding them to the scene, in ms; the rest waits for the next frame (0 = no time limit)",
                2_i64,
            )
            .label("Asset Bind Budget (ms)")
            .page("Asset Loading")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(50.0),
                step: Some(1.0),
            })
            .validator(Validator::int_range(0, 50)),
        )
        .setting(
            "asset_bind_max_per_frame",
            SchemaEntry::new(
                "Most assets a frame applies and binds, however much time is left (0 = no limit)",
                8_i64,
            )
            .label("Asset Binds per Frame")
            .page("Asset Loading")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(1024.0),
                step: Some(1.0),
            })
            .validator(Validator::int_range(0, 1024)),
        )
        .setting(
            "texture_upload_budget_kb",
            SchemaEntry::new(
                "Most texture data, in KB, a frame copies to the GPU; larger textures upload over several frames, nearest first, and keep showing their earlier quality meanwhile (0 = no limit)",
                4096_i64,
            )
            .label("Texture Upload per Frame (KB)")
            .page("Asset Loading")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(262144.0),
                step: Some(256.0),
            })
            .validator(Validator::int_range(0, 262144)),
        )
        .setting(
            "texture_upload_budget_ms",
            SchemaEntry::new(
                "Time a frame may spend copying textures to the GPU, in ms; the rest waits for the next frame (0 = no time limit)",
                1_i64,
            )
            .label("Texture Upload Budget (ms)")
            .page("Asset Loading")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(50.0),
                step: Some(1.0),
            })
            .validator(Validator::int_range(0, 50)),
        )
        .setting(
            "coarse_texture_size",
            SchemaEntry::new(
                "Largest side, in texels, of the first version of a texture that streams in low resolution first; the full version follows, nearest first (0 = load textures in one step). Texture Quality's Custom preset takes this value (and as the smallest mip kept) for its built-in groups until it sets its own",
                128_i64,
            )
            .label("Coarse Texture Size")
            .page("Textures")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(4096.0),
                step: Some(64.0),
            })
            .validator(Validator::int_range(0, 4096)),
        )
        .setting(
            "max_texture_size",
            SchemaEntry::new(
                "Largest side, in texels, a texture is kept at; larger images are scaled down as they load (0 = no cap). Caps every Texture Quality preset, auto included: the smaller of the preset's size and this wins, and a preset with no limit (Ultra) gets this. Under the Custom preset it is the fallback for the built-in groups' -1 keys until they set their own, and an explicit group key wins over it",
                2048_i64,
            )
            .label("Max Texture Size")
            .page("Textures")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(16384.0),
                step: Some(256.0),
            })
            .validator(Validator::int_range(0, 16384)),
        )
        .setting(
            "cpu_cache_mb",
            SchemaEntry::new("Memory for decoded asset data kept ready to rebuild GPU textures, in MB", 1024_i64)
                .label("CPU Asset Cache (MB)")
                .page("Caches")
                .field_type(FieldType::NumberInput {
                    min: Some(64.0),
                    max: Some(65536.0),
                    step: Some(64.0),
                })
                .validator(Validator::int_range(64, 65536)),
        )
        .setting(
            "load_budget_mb",
            SchemaEntry::new(
                "Most memory, in MB, that large assets take together while they load (reading, decoding, uploading); the rest wait, largest on screen first. A smaller budget loads a level with less memory at its peak and somewhat slower (0 = a sixteenth of the machine's memory, from 256 MB to 4 GB)",
                0_i64,
            )
            .label("Load Budget (MB)")
            .page("Asset Loading")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(65536.0),
                step: Some(256.0),
            })
            .validator(Validator::int_range(0, 65536)),
        )
        .setting(
            "derived_cache_mb",
            SchemaEntry::new("Disk space for cooked assets under .pulsar/cache/derived, in MB: textures, and the converted geometry of meshes saved in an older format", 32768_i64)
                .label("Cooked Asset Cache (MB)")
                .page("Caches")
                .field_type(FieldType::NumberInput {
                    min: Some(0.0),
                    max: Some(1048576.0),
                    step: Some(256.0),
                })
                .validator(Validator::int_range(0, 1048576)),
        )
        .setting(
            SPLIT_NEW_LEVELS,
            SchemaEntry::new(
                "What a new level of this project starts as: one file per object, streaming in regions. Levels that exist stay as they are; the File menu and World Settings convert one",
                false,
            )
            .label("Split New Levels into Regions")
            .page("Levels")
            .field_type(FieldType::Checkbox),
        )
        .setting(scenery_distance, scenery_entry);
    let schema = texture_policy_settings(schema);

    let _ = cfg.register(NS, OWNER, schema);
}

// ---------------------------------------------------------------------------
// The texture streaming policy
// ---------------------------------------------------------------------------

/// Defaults of the texture streaming policy. They are what the code did before
/// each was a setting: `helio_component` takes its own constants from here, so
/// there is one place a number is written.
pub mod defaults {
    pub const TEXTURE_VRAM_BUDGET_MB: u64 = 3072;
    /// Of a phone's memory, for textures and the asset cache together.
    pub const SHARED_MEMORY_BUDGET_PERCENT: u32 = 15;
    pub const ASSET_BIND_BUDGET_MS: u64 = 2;
    pub const ASSET_BIND_MAX_PER_FRAME: u64 = 8;
    pub const TEXTURE_UPLOAD_BUDGET_KB: u64 = 4096;
    pub const TEXTURE_UPLOAD_BUDGET_MS: u64 = 1;
    pub const DEMAND_ENABLED: bool = true;
    /// Levels finer than the measured one a texture is grown to.
    pub const DEMAND_MARGIN_LEVELS: u32 = 1;
    pub const DEMAND_SHRINK_DELAY_MS: u64 = 4_000;
    pub const DEMAND_SCAN_INTERVAL_MS: u64 = 500;
    pub const FEEDBACK_MAX_STEP_MS: u64 = 500;
    pub const BUDGET_RESTORE_PERCENT: u32 = 85;
    pub const BUDGET_MAX_BIAS: u32 = 6;
    pub const EVICT_UNSEEN: bool = true;
    pub const EVICT_BUDGET_PERCENT: u32 = 75;
    /// 15 shrink delays at the default delay.
    pub const EVICT_UNSEEN_SECONDS: u64 = 60;
    pub const SLOTS_WARN_PERCENT: u32 = 90;
    pub const SLOTS_LISTED: usize = 8;
    pub const OVERRIDES_MAX_KB: u64 = 1024;
    pub const OVERRIDES_CHECK_MS: u64 = 1_000;
    pub const LOAD_RETRIES: u32 = 3;
    pub const READ_AHEAD: usize = 8;
    /// Predicted demand is off: a saved project that has none of the keys asks
    /// for exactly what the views measured.
    pub const DEMAND_PREDICTION: super::DemandPrediction = super::DemandPrediction::Off;
    /// How far ahead, in ms of feedback time, the trend of a texture's demanded
    /// level is extrapolated (the horizon); a prediction also lives this long.
    pub const PREDICT_LEAD_MS: u64 = 500;
    /// The most levels finer than measured a prediction asks for.
    pub const PREDICT_MAX_LEVELS: u32 = 2;
    /// The extrapolated finer-ward drop, in hundredths of a level, a trend must
    /// reach before it asks for anything (the hysteresis against noise).
    pub const PREDICT_HYSTERESIS_PCT: u32 = 50;
    /// The pool of the tiled residency path (`<group>_residency` = tiled, and every texture on a
    /// device without binding arrays), in MB of page memory. About 61 MB held the touched tiles of
    /// the measured scene at 1080p, 104 MB at 2160p (`docs/public/docs/engine-dev/memory/texture-streaming.md`).
    pub const TILED_POOL_MB: u64 = 64;
    /// How long a tile page nobody asked for stays resident (the hysteresis against thrash).
    pub const TILED_HOLD_MS: u64 = 4_000;
    /// Smallest side, in texels, a texture needs for a group's tiled opt-in to apply (two tiles).
    pub const TILED_MIN_SIZE: u32 = 256;
}

/// Which predicted demand a project asks for (`streaming.texture_demand_prediction`).
/// A prediction asks for a finer level than the views measured before they need it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DemandPrediction {
    /// Only what the views measured.
    #[default]
    Off,
    /// Extrapolate the trend of each texture's measured level (cheap: no extra
    /// rendering; covers a camera or an object moving, not a turn before it starts).
    MipTrend,
    /// The trend, and the levels an extrapolated feedback view needs (a second,
    /// low-resolution visibility pass in the renderer).
    MipTrendAndView,
    /// Only the levels an extrapolated feedback view needs.
    CameraView,
}

impl DemandPrediction {
    pub const ALL: [Self; 4] = [
        Self::Off,
        Self::MipTrend,
        Self::MipTrendAndView,
        Self::CameraView,
    ];

    /// The value stored in the settings database.
    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::MipTrend => "mip_trend",
            Self::MipTrendAndView => "mip_trend_and_view",
            Self::CameraView => "camera_view",
        }
    }

    /// The mode a stored value names; `None` for text that is none of them.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }

    /// The mode takes an extrapolated feedback view's entries
    /// (`helio_component::texture_demand::submit_predicted`).
    pub fn takes_view(self) -> bool {
        matches!(self, Self::MipTrendAndView | Self::CameraView)
    }
}

/// The keys of the policy, by what they are called in the settings database.
pub mod keys {
    pub const DEMAND_PREDICTION: &str = "texture_demand_prediction";
    pub const PREDICT_LEAD_MS: &str = "texture_demand_predict_lead_ms";
    pub const PREDICT_MAX_LEVELS: &str = "texture_demand_predict_max_levels";
    pub const PREDICT_HYSTERESIS_PCT: &str = "texture_demand_predict_hysteresis_pct";
    pub const TILED_POOL_MB: &str = "texture_tiled_pool_mb";
    pub const TILED_HOLD_MS: &str = "texture_tiled_hold_ms";
    pub const TILED_MIN_SIZE: &str = "texture_tiled_min_size";
    pub const TEXTURE_VRAM_BUDGET_MB: &str = "texture_vram_budget_mb";
    pub const SHARED_MEMORY_BUDGET_PERCENT: &str = "shared_memory_budget_percent";
    pub const ASSET_BIND_BUDGET_MS: &str = "asset_bind_budget_ms";
    pub const ASSET_BIND_MAX_PER_FRAME: &str = "asset_bind_max_per_frame";
    pub const TEXTURE_UPLOAD_BUDGET_KB: &str = "texture_upload_budget_kb";
    pub const TEXTURE_UPLOAD_BUDGET_MS: &str = "texture_upload_budget_ms";
    pub const DEMAND_ENABLED: &str = "texture_demand_enabled";
    pub const DEMAND_MARGIN_LEVELS: &str = "texture_demand_margin_levels";
    pub const DEMAND_SHRINK_DELAY_MS: &str = "texture_demand_shrink_delay_ms";
    pub const DEMAND_SCAN_INTERVAL_MS: &str = "texture_demand_scan_interval_ms";
    pub const FEEDBACK_MAX_STEP_MS: &str = "texture_feedback_max_step_ms";
    pub const BUDGET_RESTORE_PERCENT: &str = "texture_budget_restore_percent";
    pub const BUDGET_MAX_BIAS: &str = "texture_budget_max_bias";
    pub const EVICT_UNSEEN: &str = "texture_evict_unseen";
    pub const EVICT_BUDGET_PERCENT: &str = "texture_evict_budget_percent";
    pub const EVICT_UNSEEN_SECONDS: &str = "texture_evict_unseen_seconds";
    pub const SLOTS_WARN_PERCENT: &str = "texture_slots_warn_percent";
    pub const SLOTS_LISTED: &str = "texture_slots_listed";
    pub const OVERRIDES_MAX_KB: &str = "texture_overrides_max_kb";
    pub const OVERRIDES_CHECK_MS: &str = "texture_overrides_check_ms";
    pub const LOAD_RETRIES: &str = "texture_load_retries";
    pub const READ_AHEAD: &str = "texture_read_ahead";
}

/// The inclusive range a key accepts: the schema validator, and what
/// [`StreamingPolicy::from_config`] clamps a stored value to (a value written by
/// hand into the project's file is not run through the validator).
pub mod ranges {
    pub const TEXTURE_VRAM_BUDGET_MB: (i64, i64) = (0, 65_536);
    pub const SHARED_MEMORY_BUDGET_PERCENT: (i64, i64) = (0, 75);
    pub const ASSET_BIND_BUDGET_MS: (i64, i64) = (0, 50);
    pub const ASSET_BIND_MAX_PER_FRAME: (i64, i64) = (0, 1_024);
    pub const TEXTURE_UPLOAD_BUDGET_KB: (i64, i64) = (0, 262_144);
    pub const TEXTURE_UPLOAD_BUDGET_MS: (i64, i64) = (0, 50);
    pub const DEMAND_MARGIN_LEVELS: (i64, i64) = (0, 8);
    pub const DEMAND_SHRINK_DELAY_MS: (i64, i64) = (0, 3_600_000);
    pub const DEMAND_SCAN_INTERVAL_MS: (i64, i64) = (10, 60_000);
    pub const FEEDBACK_MAX_STEP_MS: (i64, i64) = (1, 60_000);
    pub const BUDGET_RESTORE_PERCENT: (i64, i64) = (1, 100);
    /// A cooked chain of a 16K texture has 15 levels: no budget drops more.
    pub const BUDGET_MAX_BIAS: (i64, i64) = (0, 15);
    pub const EVICT_BUDGET_PERCENT: (i64, i64) = (0, 1_000);
    pub const EVICT_UNSEEN_SECONDS: (i64, i64) = (1, 86_400);
    pub const SLOTS_WARN_PERCENT: (i64, i64) = (1, 100);
    pub const SLOTS_LISTED: (i64, i64) = (1, 10_000);
    pub const OVERRIDES_MAX_KB: (i64, i64) = (1, 1_048_576);
    pub const OVERRIDES_CHECK_MS: (i64, i64) = (100, 3_600_000);
    pub const LOAD_RETRIES: (i64, i64) = (1, 100);
    pub const READ_AHEAD: (i64, i64) = (1, 1_024);
    pub const PREDICT_LEAD_MS: (i64, i64) = (100, 4_000);
    pub const PREDICT_MAX_LEVELS: (i64, i64) = (0, 4);
    pub const PREDICT_HYSTERESIS_PCT: (i64, i64) = (0, 400);
    pub const TILED_POOL_MB: (i64, i64) = (1, 4_096);
    pub const TILED_HOLD_MS: (i64, i64) = (0, 600_000);
    pub const TILED_MIN_SIZE: (i64, i64) = (8, 16_384);
}

/// The values of the texture streaming settings, typed. Read once from the
/// database ([`Self::from_config`]) and held by whoever applies them; nothing on
/// a frame reads the database for them (see `helio_component::texture_policy`,
/// which keeps one and refreshes it when the owner changes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamingPolicy {
    /// Video memory the textures may take before every texture drops levels;
    /// 0 is no limit.
    pub texture_vram_budget_mb: u64,
    /// On a phone, the percent of its memory textures and the asset cache may
    /// take together (0: no share; `helio_component::device_memory`).
    pub shared_memory_budget_percent: u32,
    /// Time a frame may spend binding finished asset loads (0: no limit).
    pub asset_bind_budget_ms: u64,
    /// Assets a frame binds (0: no limit).
    pub asset_bind_max_per_frame: u64,
    /// Texture data a frame copies to the GPU, in KB (0: no limit).
    pub texture_upload_budget_kb: u64,
    /// Time a frame may spend copying textures (0: no limit).
    pub texture_upload_budget_ms: u64,
    /// Per-texture demand streaming. Off: the budget's bias alone decides.
    pub demand_enabled: bool,
    pub demand_margin_levels: u32,
    pub demand_shrink_delay_ms: u64,
    pub demand_scan_interval_ms: u64,
    pub feedback_max_step_ms: u64,
    pub budget_restore_percent: u32,
    pub budget_max_bias: u32,
    pub evict_unseen: bool,
    pub evict_budget_percent: u32,
    pub evict_unseen_seconds: u64,
    pub slots_warn_percent: u32,
    pub slots_listed: usize,
    pub overrides_max_kb: u64,
    pub overrides_check_ms: u64,
    pub load_retries: u32,
    pub read_ahead: usize,
    /// Predicted demand (`streaming.texture_demand_prediction`).
    pub demand_prediction: DemandPrediction,
    pub predict_lead_ms: u64,
    pub predict_max_levels: u32,
    pub predict_hysteresis_pct: u32,
    /// Page memory of the tiled residency pool, in MB (`texture_tiled_pool_mb`).
    pub tiled_pool_mb: u64,
    /// How long an unrequested tile page stays resident, in ms.
    pub tiled_hold_ms: u64,
    /// Smallest side a texture needs for a group's tiled opt-in to apply.
    pub tiled_min_size: u32,
}

impl Default for StreamingPolicy {
    fn default() -> Self {
        use defaults::*;
        Self {
            texture_vram_budget_mb: TEXTURE_VRAM_BUDGET_MB,
            shared_memory_budget_percent: SHARED_MEMORY_BUDGET_PERCENT,
            asset_bind_budget_ms: ASSET_BIND_BUDGET_MS,
            asset_bind_max_per_frame: ASSET_BIND_MAX_PER_FRAME,
            texture_upload_budget_kb: TEXTURE_UPLOAD_BUDGET_KB,
            texture_upload_budget_ms: TEXTURE_UPLOAD_BUDGET_MS,
            demand_enabled: DEMAND_ENABLED,
            demand_margin_levels: DEMAND_MARGIN_LEVELS,
            demand_shrink_delay_ms: DEMAND_SHRINK_DELAY_MS,
            demand_scan_interval_ms: DEMAND_SCAN_INTERVAL_MS,
            feedback_max_step_ms: FEEDBACK_MAX_STEP_MS,
            budget_restore_percent: BUDGET_RESTORE_PERCENT,
            budget_max_bias: BUDGET_MAX_BIAS,
            evict_unseen: EVICT_UNSEEN,
            evict_budget_percent: EVICT_BUDGET_PERCENT,
            evict_unseen_seconds: EVICT_UNSEEN_SECONDS,
            slots_warn_percent: SLOTS_WARN_PERCENT,
            slots_listed: SLOTS_LISTED,
            overrides_max_kb: OVERRIDES_MAX_KB,
            overrides_check_ms: OVERRIDES_CHECK_MS,
            load_retries: LOAD_RETRIES,
            read_ahead: READ_AHEAD,
            demand_prediction: DEMAND_PREDICTION,
            predict_lead_ms: PREDICT_LEAD_MS,
            predict_max_levels: PREDICT_MAX_LEVELS,
            predict_hysteresis_pct: PREDICT_HYSTERESIS_PCT,
            tiled_pool_mb: TILED_POOL_MB,
            tiled_hold_ms: TILED_HOLD_MS,
            tiled_min_size: TILED_MIN_SIZE,
        }
    }
}

impl StreamingPolicy {
    /// The policy `cfg` holds. A key that is not registered, has another type
    /// or lies outside its range is its default or the nearest end of the range:
    /// a project with none of the keys is [`Default::default`].
    pub fn from_config(cfg: &ConfigManager) -> Self {
        use defaults as d;
        use ranges as r;
        let int = |key: &str, default: i64, (min, max): (i64, i64)| match cfg.get(NS, OWNER, key) {
            Ok(pulsar_config::ConfigValue::Int(value)) => value.clamp(min, max),
            _ => default,
        };
        let flag = |key: &str, default: bool| match cfg.get(NS, OWNER, key) {
            Ok(pulsar_config::ConfigValue::Bool(value)) => value,
            _ => default,
        };
        Self {
            texture_vram_budget_mb: int(
                keys::TEXTURE_VRAM_BUDGET_MB,
                d::TEXTURE_VRAM_BUDGET_MB as i64,
                r::TEXTURE_VRAM_BUDGET_MB,
            ) as u64,
            shared_memory_budget_percent: int(
                keys::SHARED_MEMORY_BUDGET_PERCENT,
                i64::from(d::SHARED_MEMORY_BUDGET_PERCENT),
                r::SHARED_MEMORY_BUDGET_PERCENT,
            ) as u32,
            asset_bind_budget_ms: int(
                keys::ASSET_BIND_BUDGET_MS,
                d::ASSET_BIND_BUDGET_MS as i64,
                r::ASSET_BIND_BUDGET_MS,
            ) as u64,
            asset_bind_max_per_frame: int(
                keys::ASSET_BIND_MAX_PER_FRAME,
                d::ASSET_BIND_MAX_PER_FRAME as i64,
                r::ASSET_BIND_MAX_PER_FRAME,
            ) as u64,
            texture_upload_budget_kb: int(
                keys::TEXTURE_UPLOAD_BUDGET_KB,
                d::TEXTURE_UPLOAD_BUDGET_KB as i64,
                r::TEXTURE_UPLOAD_BUDGET_KB,
            ) as u64,
            texture_upload_budget_ms: int(
                keys::TEXTURE_UPLOAD_BUDGET_MS,
                d::TEXTURE_UPLOAD_BUDGET_MS as i64,
                r::TEXTURE_UPLOAD_BUDGET_MS,
            ) as u64,
            demand_enabled: flag(keys::DEMAND_ENABLED, d::DEMAND_ENABLED),
            demand_margin_levels: int(
                keys::DEMAND_MARGIN_LEVELS,
                i64::from(d::DEMAND_MARGIN_LEVELS),
                r::DEMAND_MARGIN_LEVELS,
            ) as u32,
            demand_shrink_delay_ms: int(
                keys::DEMAND_SHRINK_DELAY_MS,
                d::DEMAND_SHRINK_DELAY_MS as i64,
                r::DEMAND_SHRINK_DELAY_MS,
            ) as u64,
            demand_scan_interval_ms: int(
                keys::DEMAND_SCAN_INTERVAL_MS,
                d::DEMAND_SCAN_INTERVAL_MS as i64,
                r::DEMAND_SCAN_INTERVAL_MS,
            ) as u64,
            feedback_max_step_ms: int(
                keys::FEEDBACK_MAX_STEP_MS,
                d::FEEDBACK_MAX_STEP_MS as i64,
                r::FEEDBACK_MAX_STEP_MS,
            ) as u64,
            budget_restore_percent: int(
                keys::BUDGET_RESTORE_PERCENT,
                i64::from(d::BUDGET_RESTORE_PERCENT),
                r::BUDGET_RESTORE_PERCENT,
            ) as u32,
            budget_max_bias: int(
                keys::BUDGET_MAX_BIAS,
                i64::from(d::BUDGET_MAX_BIAS),
                r::BUDGET_MAX_BIAS,
            ) as u32,
            evict_unseen: flag(keys::EVICT_UNSEEN, d::EVICT_UNSEEN),
            evict_budget_percent: int(
                keys::EVICT_BUDGET_PERCENT,
                i64::from(d::EVICT_BUDGET_PERCENT),
                r::EVICT_BUDGET_PERCENT,
            ) as u32,
            evict_unseen_seconds: int(
                keys::EVICT_UNSEEN_SECONDS,
                d::EVICT_UNSEEN_SECONDS as i64,
                r::EVICT_UNSEEN_SECONDS,
            ) as u64,
            slots_warn_percent: int(
                keys::SLOTS_WARN_PERCENT,
                i64::from(d::SLOTS_WARN_PERCENT),
                r::SLOTS_WARN_PERCENT,
            ) as u32,
            slots_listed: int(keys::SLOTS_LISTED, d::SLOTS_LISTED as i64, r::SLOTS_LISTED) as usize,
            overrides_max_kb: int(
                keys::OVERRIDES_MAX_KB,
                d::OVERRIDES_MAX_KB as i64,
                r::OVERRIDES_MAX_KB,
            ) as u64,
            overrides_check_ms: int(
                keys::OVERRIDES_CHECK_MS,
                d::OVERRIDES_CHECK_MS as i64,
                r::OVERRIDES_CHECK_MS,
            ) as u64,
            load_retries: int(
                keys::LOAD_RETRIES,
                i64::from(d::LOAD_RETRIES),
                r::LOAD_RETRIES,
            ) as u32,
            read_ahead: int(keys::READ_AHEAD, d::READ_AHEAD as i64, r::READ_AHEAD) as usize,
            demand_prediction: match cfg.get(NS, OWNER, keys::DEMAND_PREDICTION) {
                Ok(pulsar_config::ConfigValue::String(text)) => {
                    DemandPrediction::from_key(&text).unwrap_or(d::DEMAND_PREDICTION)
                }
                _ => d::DEMAND_PREDICTION,
            },
            predict_lead_ms: int(
                keys::PREDICT_LEAD_MS,
                d::PREDICT_LEAD_MS as i64,
                r::PREDICT_LEAD_MS,
            ) as u64,
            predict_max_levels: int(
                keys::PREDICT_MAX_LEVELS,
                i64::from(d::PREDICT_MAX_LEVELS),
                r::PREDICT_MAX_LEVELS,
            ) as u32,
            predict_hysteresis_pct: int(
                keys::PREDICT_HYSTERESIS_PCT,
                i64::from(d::PREDICT_HYSTERESIS_PCT),
                r::PREDICT_HYSTERESIS_PCT,
            ) as u32,
            tiled_pool_mb: int(
                keys::TILED_POOL_MB,
                d::TILED_POOL_MB as i64,
                r::TILED_POOL_MB,
            ) as u64,
            tiled_hold_ms: int(
                keys::TILED_HOLD_MS,
                d::TILED_HOLD_MS as i64,
                r::TILED_HOLD_MS,
            ) as u64,
            tiled_min_size: int(
                keys::TILED_MIN_SIZE,
                i64::from(d::TILED_MIN_SIZE),
                r::TILED_MIN_SIZE,
            ) as u32,
        }
    }
}

/// The tag that greys a setting while `key` (a switch of this owner) is off.
fn needs(key: &str) -> String {
    format!("{}{key}=true", super::ENABLED_WHEN_PREFIX)
}

/// The tag that greys a setting unless `key` (a dropdown of this owner) has one
/// of `values`.
fn needs_one_of(key: &str, values: &[&str]) -> String {
    format!("{}{key}={}", super::ENABLED_WHEN_PREFIX, values.join("|"))
}

/// A whole-number setting of the texture policy.
fn number(
    description: &str,
    default: i64,
    label: &str,
    page: &str,
    (min, max): (i64, i64),
    step: f64,
) -> SchemaEntry {
    SchemaEntry::new(description, default)
        .label(label)
        .page(page)
        .field_type(FieldType::NumberInput {
            min: Some(min as f64),
            max: Some(max as f64),
            step: Some(step),
        })
        .validator(Validator::int_range(min, max))
}

/// A switch of the texture policy.
fn switch(description: &str, default: bool, label: &str, page: &str) -> SchemaEntry {
    SchemaEntry::new(description, default)
        .label(label)
        .page(page)
        .field_type(FieldType::Checkbox)
}

/// The texture demand, eviction, slot and advanced settings (`helio_component`
/// applies them: `texture_policy`, `texture_demand`, `texture_detail`,
/// `texture_assets`, `texture_slots`, `texture_groups`).
fn texture_policy_settings(schema: NamespaceSchema) -> NamespaceSchema {
    use defaults as d;
    use ranges as r;
    const DEMAND: &str = "Texture Demand";
    const EVICTION: &str = "Texture Eviction";
    const SLOTS: &str = "Texture Slots";
    const ADVANCED: &str = "Texture Advanced";
    const TILED: &str = "Tiled Textures";
    let demand_on = needs(keys::DEMAND_ENABLED);
    let evict_on = needs(keys::EVICT_UNSEEN);
    // The trend knobs are used by every mode but `off` (the two view modes
    // behave as the trend until the renderer provides the view).
    let predicting = needs_one_of(
        keys::DEMAND_PREDICTION,
        &[
            DemandPrediction::MipTrend.key(),
            DemandPrediction::MipTrendAndView.key(),
            DemandPrediction::CameraView.key(),
        ],
    );
    schema
        .setting(
            keys::DEMAND_ENABLED,
            switch(
                "Hold each texture at the mip level the views need, measured on the GPU, instead of one level for every texture. Off: only the video memory budget lowers detail, the same for every texture. Takes effect at once; textures held coarse by demand come back to the budget's level",
                d::DEMAND_ENABLED,
                "Per-Texture Demand Streaming",
                DEMAND,
            ),
        )
        .setting(
            keys::DEMAND_MARGIN_LEVELS,
            number(
                "How many mip levels finer than the measured one a texture is grown to, so a camera move does not catch it short (0 = exactly the measured level; 1 = one level finer, four times the memory of that texture)",
                i64::from(d::DEMAND_MARGIN_LEVELS),
                "Finer-Than-Measured Margin (levels)",
                DEMAND,
                r::DEMAND_MARGIN_LEVELS,
                1.0,
            )
            .tag(demand_on.clone()),
        )
        .setting(
            keys::DEMAND_PREDICTION,
            SchemaEntry::new(
                "Ask for a finer mip level than the views measured, before a view needs it. It costs video memory (up to the levels below finer, four times the memory of that texture per level, for textures that may never get that close) and buys fewer visible pops while the camera or an object moves. Off: exactly the measured level. Mip Trend: extrapolates each texture's measured level (no extra rendering; does not see a camera turn before it starts). Mip Trend and View: also takes the levels an extrapolated low-resolution feedback view needs, a second visibility pass in the renderer. Camera View: only that view. The two view modes behave as Mip Trend until the renderer provides the view. A prediction never raises a texture past the video memory budget, the group's largest size or the floor, and never makes memory drop sooner",
                d::DEMAND_PREDICTION.key(),
            )
            .label("Predicted Demand")
            .page(DEMAND)
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("Off", DemandPrediction::Off.key()),
                    DropdownOption::new("Mip Trend", DemandPrediction::MipTrend.key()),
                    DropdownOption::new(
                        "Mip Trend and Extrapolated View",
                        DemandPrediction::MipTrendAndView.key(),
                    ),
                    DropdownOption::new("Extrapolated Camera View", DemandPrediction::CameraView.key()),
                ],
            })
            .validator(Validator::string_one_of(
                DemandPrediction::ALL.map(DemandPrediction::key),
            ))
            .tag(demand_on.clone()),
        )
        .setting(
            keys::PREDICT_LEAD_MS,
            number(
                "How far ahead, in ms of feedback time, the trend of a texture's measured level is extrapolated; a prediction also lasts this long unless the trend renews it. Used by every mode but Off",
                d::PREDICT_LEAD_MS as i64,
                "Prediction Horizon (ms)",
                DEMAND,
                r::PREDICT_LEAD_MS,
                50.0,
            )
            .tag(demand_on.clone())
            .tag(predicting.clone()),
        )
        .setting(
            keys::PREDICT_MAX_LEVELS,
            number(
                "The most mip levels finer than measured a prediction asks for (0 = no prediction); each level is four times the memory of that texture",
                i64::from(d::PREDICT_MAX_LEVELS),
                "Prediction Largest Boost (levels)",
                DEMAND,
                r::PREDICT_MAX_LEVELS,
                1.0,
            )
            .tag(demand_on.clone())
            .tag(predicting.clone()),
        )
        .setting(
            keys::PREDICT_HYSTERESIS_PCT,
            number(
                "How much finer than now, in hundredths of a level, the extrapolated level must be before anything is asked for, so noise in the measurement predicts nothing (50 = half a level; 0 = any trend)",
                i64::from(d::PREDICT_HYSTERESIS_PCT),
                "Prediction Hysteresis (% of a level)",
                DEMAND,
                r::PREDICT_HYSTERESIS_PCT,
                10.0,
            )
            .tag(demand_on.clone())
            .tag(predicting),
        )
        .setting(
            keys::DEMAND_SHRINK_DELAY_MS,
            number(
                "How long a texture keeps a level no view has asked for before it is trimmed to the level the views ask for, in ms of feedback time (time during which measurements arrive). 0 trims at the next check",
                d::DEMAND_SHRINK_DELAY_MS as i64,
                "Demand Shrink Delay (ms)",
                DEMAND,
                r::DEMAND_SHRINK_DELAY_MS,
                250.0,
            )
            .tag(demand_on.clone()),
        )
        .setting(
            keys::EVICT_UNSEEN,
            switch(
                "Give the video memory of a texture no view has named for a long time back while the textures take much of the video memory budget. The texture keeps its slot and comes back at the level it had when a view names it again. Needs a video memory budget (not 0) and demand streaming",
                d::EVICT_UNSEEN,
                "Evict Unseen Textures",
                EVICTION,
            )
            .tag(demand_on.clone()),
        )
        .setting(
            keys::EVICT_BUDGET_PERCENT,
            number(
                "Unseen textures give their memory back only while the textures would take at least this percentage of the Texture VRAM Budget in full (0 = whenever a budget is set)",
                i64::from(d::EVICT_BUDGET_PERCENT),
                "Evict From Budget Use (%)",
                EVICTION,
                r::EVICT_BUDGET_PERCENT,
                5.0,
            )
            .tag(demand_on.clone())
            .tag(evict_on.clone()),
        )
        .setting(
            keys::EVICT_UNSEEN_SECONDS,
            number(
                "How long, in seconds of feedback time, no view may have named a texture before it counts as unseen",
                d::EVICT_UNSEEN_SECONDS as i64,
                "Unseen After (s)",
                EVICTION,
                r::EVICT_UNSEEN_SECONDS,
                5.0,
            )
            .tag(demand_on.clone())
            .tag(evict_on),
        )
        .setting(
            keys::SLOTS_WARN_PERCENT,
            number(
                "A scene whose texture table is this full (percent of its slots) is reported in the Problems panel as nearly full; any image that got no slot is an error whatever this says",
                i64::from(d::SLOTS_WARN_PERCENT),
                "Texture Slots Warning (%)",
                SLOTS,
                r::SLOTS_WARN_PERCENT,
                5.0,
            ),
        )
        .setting(
            keys::SLOTS_LISTED,
            number(
                "How many of the images that got no slot are named in the Problems panel and the log; the rest are counted in one line. A bigger list costs one entry of memory per image",
                d::SLOTS_LISTED as i64,
                "Images Named Without a Slot",
                SLOTS,
                r::SLOTS_LISTED,
                1.0,
            ),
        )
        .setting(
            keys::BUDGET_RESTORE_PERCENT,
            number(
                "Detail the budget took away comes back only when the textures would fit this percentage of the Texture VRAM Budget, so a total that moves around the budget changes the detail once, not at every crossing (100 = no dead band)",
                i64::from(d::BUDGET_RESTORE_PERCENT),
                "Detail Restore Level (%)",
                ADVANCED,
                r::BUDGET_RESTORE_PERCENT,
                5.0,
            ),
        )
        .setting(
            keys::BUDGET_MAX_BIAS,
            number(
                "Most mip levels the video memory budget may drop from every texture (each level is a quarter of the memory). Lowering it keeps detail and lets the budget be exceeded; 15 is every level a 16K texture has",
                i64::from(d::BUDGET_MAX_BIAS),
                "Largest Budget Detail Drop (levels)",
                ADVANCED,
                r::BUDGET_MAX_BIAS,
                1.0,
            ),
        )
        .setting(
            keys::DEMAND_SCAN_INTERVAL_MS,
            number(
                "How often the demand timers are checked while some texture has a demand, in ms. A shorter interval trims sooner after the delay and costs a registry pass each time",
                d::DEMAND_SCAN_INTERVAL_MS as i64,
                "Demand Timer Check (ms)",
                ADVANCED,
                r::DEMAND_SCAN_INTERVAL_MS,
                50.0,
            )
            .tag(demand_on.clone()),
        )
        .setting(
            keys::FEEDBACK_MAX_STEP_MS,
            number(
                "The most feedback time one delivered measurement adds, in ms. A stream that stopped (a hidden viewport, a stalled readback) then freezes the demand timers instead of making every texture look unrequested; a very slow stream (under 1000 / this a second) runs the timers slow",
                d::FEEDBACK_MAX_STEP_MS as i64,
                "Feedback Clock Step Limit (ms)",
                ADVANCED,
                r::FEEDBACK_MAX_STEP_MS,
                50.0,
            )
            .tag(demand_on),
        )
        .setting(
            keys::LOAD_RETRIES,
            number(
                "How many times a texture whose change of detail failed is tried again before it is left as it is until its component binds it next",
                i64::from(d::LOAD_RETRIES),
                "Detail Change Retries",
                ADVANCED,
                r::LOAD_RETRIES,
                1.0,
            ),
        )
        .setting(
            keys::READ_AHEAD,
            number(
                "Cooked textures read ahead at once when Asset Binds per Frame is 0 (no limit). Each holds its data until it is taken up, so this bounds that memory",
                d::READ_AHEAD as i64,
                "Unlimited Read-Ahead (textures)",
                ADVANCED,
                r::READ_AHEAD,
                1.0,
            ),
        )
        .setting(
            keys::TILED_POOL_MB,
            number(
                "Video memory of the page pool the tiled residency path holds texture tiles in, in MB: 128 by 128 texel BC7 tiles with a 4 texel border (18.5 KB a page), one pool for every tiled texture of the device. The pool is one texture: it holds at most what the device's largest 2D texture holds (about 66 MB on a baseline device, 266 MB on most desktops). A scene whose visible tiles do not fit shows the coarser tiles it has until room is found. Applies when the pool is created (the first tiled texture)",
                d::TILED_POOL_MB as i64,
                "Tiled Page Pool (MB)",
                TILED,
                r::TILED_POOL_MB,
                16.0,
            ),
        )
        .setting(
            keys::TILED_HOLD_MS,
            number(
                "How long a tile page nobody asked for stays in the pool before it may be replaced, in ms (hysteresis against a camera that looks back and forth)",
                d::TILED_HOLD_MS as i64,
                "Tiled Page Hold (ms)",
                TILED,
                r::TILED_HOLD_MS,
                250.0,
            ),
        )
        .setting(
            keys::TILED_MIN_SIZE,
            number(
                "Smallest side, in texels, a texture needs for a texture group's Residency = Tiled to apply (a smaller texture stays whole). Ignored on a device without binding arrays, where every texture a tile can hold is tiled",
                i64::from(d::TILED_MIN_SIZE),
                "Tiled Minimum Texture Size",
                TILED,
                r::TILED_MIN_SIZE,
                64.0,
            ),
        )
        .setting(
            keys::OVERRIDES_MAX_KB,
            number(
                "Largest per-texture overrides file (.pulsar/texture_groups.json) read, in KB; a bigger one is ignored with a warning and the last good copy stays",
                d::OVERRIDES_MAX_KB as i64,
                "Texture Overrides File Limit (KB)",
                ADVANCED,
                r::OVERRIDES_MAX_KB,
                256.0,
            ),
        )
        .setting(
            keys::OVERRIDES_CHECK_MS,
            number(
                "How often the per-texture overrides file is looked at for a change (size and modified time), in ms, from a loader thread",
                d::OVERRIDES_CHECK_MS as i64,
                "Texture Overrides Check (ms)",
                ADVANCED,
                r::OVERRIDES_CHECK_MS,
                100.0,
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registered() -> &'static ConfigManager {
        let manager: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        register(manager);
        manager
    }

    #[test]
    fn every_streaming_setting_has_a_default_and_the_removed_pool_setting_is_gone() {
        let manager = registered();
        let settings = manager
            .list_settings(NS, OWNER)
            .expect("streaming is registered");
        let keys: Vec<&str> = settings.iter().map(|info| info.key.as_str()).collect();
        assert!(
            !keys.contains(&"texture_stream_pool_mb"),
            "a setting that bounded no texture must not come back: {keys:?}"
        );
        assert!(keys.contains(&"texture_vram_budget_mb"));
        assert!(manager.get(NS, OWNER, "texture_stream_pool_mb").is_err());
    }

    use pulsar_config::ConfigValue;

    fn set(manager: &ConfigManager, key: &str, value: impl Into<ConfigValue>) {
        manager
            .owner_handle(NS, OWNER)
            .expect("registered")
            .set(key, value)
            .unwrap_or_else(|error| panic!("{key}: {error}"));
    }

    /// Every key the policy reads: a non-default value and the field it changes.
    /// A new setting of the owner that is read elsewhere is listed in
    /// `READ_ELSEWHERE`; one that is in neither fails the coverage test.
    #[expect(clippy::type_complexity)]
    fn cases() -> Vec<(&'static str, ConfigValue, fn(&StreamingPolicy) -> u64)> {
        vec![
            (keys::TEXTURE_VRAM_BUDGET_MB, 1500_i64.into(), |p| {
                p.texture_vram_budget_mb
            }),
            (keys::SHARED_MEMORY_BUDGET_PERCENT, 30_i64.into(), |p| {
                u64::from(p.shared_memory_budget_percent)
            }),
            (keys::ASSET_BIND_BUDGET_MS, 7_i64.into(), |p| {
                p.asset_bind_budget_ms
            }),
            (keys::ASSET_BIND_MAX_PER_FRAME, 33_i64.into(), |p| {
                p.asset_bind_max_per_frame
            }),
            (keys::TEXTURE_UPLOAD_BUDGET_KB, 999_i64.into(), |p| {
                p.texture_upload_budget_kb
            }),
            (keys::TEXTURE_UPLOAD_BUDGET_MS, 5_i64.into(), |p| {
                p.texture_upload_budget_ms
            }),
            (keys::DEMAND_ENABLED, false.into(), |p| {
                u64::from(p.demand_enabled)
            }),
            (keys::DEMAND_MARGIN_LEVELS, 3_i64.into(), |p| {
                u64::from(p.demand_margin_levels)
            }),
            (keys::DEMAND_SHRINK_DELAY_MS, 9_000_i64.into(), |p| {
                p.demand_shrink_delay_ms
            }),
            (keys::DEMAND_SCAN_INTERVAL_MS, 125_i64.into(), |p| {
                p.demand_scan_interval_ms
            }),
            (keys::FEEDBACK_MAX_STEP_MS, 250_i64.into(), |p| {
                p.feedback_max_step_ms
            }),
            (keys::BUDGET_RESTORE_PERCENT, 70_i64.into(), |p| {
                u64::from(p.budget_restore_percent)
            }),
            (keys::BUDGET_MAX_BIAS, 9_i64.into(), |p| {
                u64::from(p.budget_max_bias)
            }),
            (keys::EVICT_UNSEEN, false.into(), |p| {
                u64::from(p.evict_unseen)
            }),
            (keys::EVICT_BUDGET_PERCENT, 50_i64.into(), |p| {
                u64::from(p.evict_budget_percent)
            }),
            (keys::EVICT_UNSEEN_SECONDS, 300_i64.into(), |p| {
                p.evict_unseen_seconds
            }),
            (keys::SLOTS_WARN_PERCENT, 80_i64.into(), |p| {
                u64::from(p.slots_warn_percent)
            }),
            (keys::SLOTS_LISTED, 40_i64.into(), |p| p.slots_listed as u64),
            (keys::OVERRIDES_MAX_KB, 8192_i64.into(), |p| {
                p.overrides_max_kb
            }),
            (keys::OVERRIDES_CHECK_MS, 2500_i64.into(), |p| {
                p.overrides_check_ms
            }),
            (keys::LOAD_RETRIES, 6_i64.into(), |p| {
                u64::from(p.load_retries)
            }),
            (keys::READ_AHEAD, 32_i64.into(), |p| p.read_ahead as u64),
            (keys::DEMAND_PREDICTION, "mip_trend".into(), |p| {
                p.demand_prediction as u64
            }),
            (keys::PREDICT_LEAD_MS, 1_500_i64.into(), |p| {
                p.predict_lead_ms
            }),
            (keys::PREDICT_MAX_LEVELS, 3_i64.into(), |p| {
                u64::from(p.predict_max_levels)
            }),
            (keys::PREDICT_HYSTERESIS_PCT, 120_i64.into(), |p| {
                u64::from(p.predict_hysteresis_pct)
            }),
            (keys::TILED_POOL_MB, 128_i64.into(), |p| p.tiled_pool_mb),
            (keys::TILED_HOLD_MS, 9_000_i64.into(), |p| p.tiled_hold_ms),
            (keys::TILED_MIN_SIZE, 512_i64.into(), |p| {
                u64::from(p.tiled_min_size)
            }),
        ]
    }

    /// Keys of the owner a reader outside the policy applies: the texture quality
    /// groups' legacy values (`helio_component::texture_groups::Quality`) and the
    /// two caches (SceneDB's residency cache, the derived-data cache), what a new
    /// level starts as, and the scenery distance.
    const READ_ELSEWHERE: [&str; 7] = [
        // Read where a new level is made (`ui_level_editor`, `new_levels_are_split`).
        SPLIT_NEW_LEVELS,
        "coarse_texture_size",
        "max_texture_size",
        "cpu_cache_mb",
        "load_budget_mb",
        "derived_cache_mb",
        super::super::scenery::KEY,
    ];

    #[test]
    fn a_project_with_none_of_the_keys_resolves_to_exactly_the_old_constants() {
        let manager = registered();
        let policy = StreamingPolicy::from_config(manager);
        assert_eq!(policy, StreamingPolicy::default());
        // The numbers the code used before each was a setting.
        assert_eq!(
            (
                policy.texture_vram_budget_mb,
                policy.asset_bind_budget_ms,
                policy.asset_bind_max_per_frame,
                policy.texture_upload_budget_kb,
                policy.texture_upload_budget_ms
            ),
            (3072, 2, 8, 4096, 1)
        );
        assert_eq!(
            (
                policy.demand_enabled,
                policy.demand_margin_levels,
                policy.demand_shrink_delay_ms,
                policy.demand_scan_interval_ms,
                policy.feedback_max_step_ms
            ),
            (true, 1, 4_000, 500, 500)
        );
        assert_eq!(
            (policy.budget_restore_percent, policy.budget_max_bias),
            (85, 6)
        );
        assert_eq!(
            (
                policy.evict_unseen,
                policy.evict_budget_percent,
                policy.evict_unseen_seconds
            ),
            (true, 75, 60),
            "60 s is 15 delays of the default 4 s"
        );
        assert_eq!((policy.slots_warn_percent, policy.slots_listed), (90, 8));
        assert_eq!(
            (policy.overrides_max_kb, policy.overrides_check_ms),
            (1024, 1_000)
        );
        assert_eq!((policy.load_retries, policy.read_ahead), (3, 8));
        assert_eq!(
            (
                policy.demand_prediction,
                policy.predict_lead_ms,
                policy.predict_max_levels,
                policy.predict_hysteresis_pct
            ),
            (DemandPrediction::Off, 500, 2, 50),
            "prediction is off: a project with none of the keys asks for what was measured"
        );
        assert_eq!(
            (
                policy.tiled_pool_mb,
                policy.tiled_hold_ms,
                policy.tiled_min_size
            ),
            (64, 4_000, 256),
            "the tiled path's numbers: the pool is the measured 1080p working set"
        );
        // And a database with nothing registered is the same.
        let bare: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        assert_eq!(
            StreamingPolicy::from_config(bare),
            StreamingPolicy::default()
        );
    }

    #[test]
    fn the_schema_defaults_are_the_typed_defaults() {
        let manager = registered();
        let defaults = StreamingPolicy::default();
        let value = |key: &str| match manager.get(NS, OWNER, key) {
            Ok(ConfigValue::Int(value)) => value,
            Ok(ConfigValue::Bool(value)) => i64::from(value),
            Ok(ConfigValue::String(text)) => {
                DemandPrediction::from_key(&text).unwrap_or_else(|| panic!("{key}: {text}")) as i64
            }
            other => panic!("{key}: {other:?}"),
        };
        for (key, _, field) in cases() {
            assert_eq!(value(key) as u64, field(&defaults), "{key}");
        }
    }

    #[test]
    fn every_key_changes_the_policy_and_only_its_field() {
        for (key, new, field) in cases() {
            let manager = registered();
            let before = StreamingPolicy::from_config(manager);
            set(manager, key, new);
            let after = StreamingPolicy::from_config(manager);
            assert_ne!(field(&before), field(&after), "{key} reads nothing");
            assert_ne!(before, after, "{key}");
            // Every other field is as it was.
            for (other, _, other_field) in cases() {
                if other != key {
                    assert_eq!(
                        other_field(&before),
                        other_field(&after),
                        "{key} moved {other}"
                    );
                }
            }
        }
    }

    #[test]
    fn no_setting_of_the_owner_is_without_a_reader() {
        let manager = registered();
        let covered: Vec<&str> = cases().iter().map(|(key, ..)| *key).collect();
        for info in manager.list_settings(NS, OWNER).expect("registered") {
            let key = info.key.as_str();
            assert!(
                covered.contains(&key) || READ_ELSEWHERE.contains(&key),
                "{key} is registered and read by nothing the tests know"
            );
        }
        for key in covered {
            assert!(
                manager.get(NS, OWNER, key).is_ok(),
                "{key} is not registered"
            );
        }
    }

    #[test]
    fn a_stored_value_outside_its_range_is_clamped_not_trusted() {
        // A value written into the project's file bypasses the validator: the
        // reader holds the range itself. Checked through a manager that has no
        // validator for the key, as a hand-edited file would present it.
        let manager: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        let schema = NamespaceSchema::new("Streaming", "")
            .setting(keys::SLOTS_WARN_PERCENT, SchemaEntry::new("x", 5000_i64))
            .setting(keys::DEMAND_SCAN_INTERVAL_MS, SchemaEntry::new("x", -4_i64))
            .setting(keys::DEMAND_ENABLED, SchemaEntry::new("x", 3_i64));
        manager.register(NS, OWNER, schema).unwrap();
        let policy = StreamingPolicy::from_config(manager);
        assert_eq!(policy.slots_warn_percent, 100);
        assert_eq!(policy.demand_scan_interval_ms, 10);
        assert_eq!(
            policy.demand_enabled,
            defaults::DEMAND_ENABLED,
            "another type is the default"
        );
    }

    #[test]
    fn the_validators_and_the_clamp_use_one_range() {
        let manager = registered();
        let handle = manager.owner_handle(NS, OWNER).unwrap();
        let ranges = [
            (keys::DEMAND_MARGIN_LEVELS, ranges::DEMAND_MARGIN_LEVELS),
            (keys::DEMAND_SHRINK_DELAY_MS, ranges::DEMAND_SHRINK_DELAY_MS),
            (
                keys::DEMAND_SCAN_INTERVAL_MS,
                ranges::DEMAND_SCAN_INTERVAL_MS,
            ),
            (keys::FEEDBACK_MAX_STEP_MS, ranges::FEEDBACK_MAX_STEP_MS),
            (keys::BUDGET_RESTORE_PERCENT, ranges::BUDGET_RESTORE_PERCENT),
            (keys::BUDGET_MAX_BIAS, ranges::BUDGET_MAX_BIAS),
            (keys::EVICT_BUDGET_PERCENT, ranges::EVICT_BUDGET_PERCENT),
            (keys::EVICT_UNSEEN_SECONDS, ranges::EVICT_UNSEEN_SECONDS),
            (keys::SLOTS_WARN_PERCENT, ranges::SLOTS_WARN_PERCENT),
            (keys::SLOTS_LISTED, ranges::SLOTS_LISTED),
            (keys::OVERRIDES_MAX_KB, ranges::OVERRIDES_MAX_KB),
            (keys::OVERRIDES_CHECK_MS, ranges::OVERRIDES_CHECK_MS),
            (keys::LOAD_RETRIES, ranges::LOAD_RETRIES),
            (keys::READ_AHEAD, ranges::READ_AHEAD),
            (keys::PREDICT_LEAD_MS, ranges::PREDICT_LEAD_MS),
            (keys::PREDICT_MAX_LEVELS, ranges::PREDICT_MAX_LEVELS),
            (keys::PREDICT_HYSTERESIS_PCT, ranges::PREDICT_HYSTERESIS_PCT),
            (keys::TILED_POOL_MB, ranges::TILED_POOL_MB),
            (keys::TILED_HOLD_MS, ranges::TILED_HOLD_MS),
            (keys::TILED_MIN_SIZE, ranges::TILED_MIN_SIZE),
            (keys::TEXTURE_VRAM_BUDGET_MB, ranges::TEXTURE_VRAM_BUDGET_MB),
            (keys::ASSET_BIND_BUDGET_MS, ranges::ASSET_BIND_BUDGET_MS),
            (
                keys::ASSET_BIND_MAX_PER_FRAME,
                ranges::ASSET_BIND_MAX_PER_FRAME,
            ),
            (
                keys::TEXTURE_UPLOAD_BUDGET_KB,
                ranges::TEXTURE_UPLOAD_BUDGET_KB,
            ),
            (
                keys::TEXTURE_UPLOAD_BUDGET_MS,
                ranges::TEXTURE_UPLOAD_BUDGET_MS,
            ),
        ];
        for (key, (min, max)) in ranges {
            assert!(handle.set(key, min).is_ok(), "{key} min");
            assert!(handle.set(key, max).is_ok(), "{key} max");
            assert!(handle.set(key, min - 1).is_err(), "{key} below");
            assert!(handle.set(key, max + 1).is_err(), "{key} above");
        }
    }

    #[test]
    fn dependent_keys_are_greyed_by_the_switch_they_need() {
        use crate::project::enabled_by_siblings;
        let manager = registered();
        let tags_of = |key: &str| {
            manager
                .list_settings(NS, OWNER)
                .unwrap()
                .into_iter()
                .find(|info| info.key == key)
                .unwrap_or_else(|| panic!("{key}"))
                .tags
        };
        let read = |demand: bool, evict: bool| {
            move |key: &str| match key {
                keys::DEMAND_ENABLED => Some(demand.to_string()),
                keys::EVICT_UNSEEN => Some(evict.to_string()),
                _ => None,
            }
        };
        let seconds = tags_of(keys::EVICT_UNSEEN_SECONDS);
        assert!(enabled_by_siblings(&seconds, read(true, true)));
        assert!(!enabled_by_siblings(&seconds, read(true, false)));
        assert!(!enabled_by_siblings(&seconds, read(false, true)));
        let margin = tags_of(keys::DEMAND_MARGIN_LEVELS);
        assert!(enabled_by_siblings(&margin, read(true, false)));
        assert!(!enabled_by_siblings(&margin, read(false, false)));
        assert!(
            enabled_by_siblings(&tags_of(keys::SLOTS_WARN_PERCENT), read(false, false)),
            "slot reporting does not depend on demand"
        );
    }

    #[test]
    fn the_prediction_knobs_are_greyed_unless_a_mode_that_uses_them_is_chosen() {
        use crate::project::enabled_by_siblings;
        let manager = registered();
        let tags_of = |key: &str| {
            manager
                .list_settings(NS, OWNER)
                .unwrap()
                .into_iter()
                .find(|info| info.key == key)
                .unwrap_or_else(|| panic!("{key}"))
                .tags
        };
        let read = |mode: &'static str| {
            move |key: &str| match key {
                keys::DEMAND_PREDICTION => Some(mode.to_string()),
                keys::DEMAND_ENABLED => Some("true".to_string()),
                _ => None,
            }
        };
        for key in [
            keys::PREDICT_LEAD_MS,
            keys::PREDICT_MAX_LEVELS,
            keys::PREDICT_HYSTERESIS_PCT,
        ] {
            let tags = tags_of(key);
            assert!(
                !enabled_by_siblings(&tags, read("off")),
                "{key} is greyed while off"
            );
            for mode in ["mip_trend", "mip_trend_and_view", "camera_view"] {
                assert!(enabled_by_siblings(&tags, read(mode)), "{key} in {mode}");
            }
        }
        // The dropdown itself is editable with prediction off (it is how it is turned on).
        assert!(enabled_by_siblings(
            &tags_of(keys::DEMAND_PREDICTION),
            read("off")
        ));
    }

    #[test]
    fn the_prediction_dropdown_defaults_to_off_and_every_mode_is_a_distinct_policy() {
        let manager = registered();
        assert_eq!(
            StreamingPolicy::from_config(manager).demand_prediction,
            DemandPrediction::Off
        );
        let mut seen = vec![DemandPrediction::Off];
        for mode in DemandPrediction::ALL {
            assert_eq!(DemandPrediction::from_key(mode.key()), Some(mode));
            set(manager, keys::DEMAND_PREDICTION, mode.key());
            let policy = StreamingPolicy::from_config(manager);
            assert_eq!(policy.demand_prediction, mode);
            if mode != DemandPrediction::Off {
                assert!(!seen.contains(&mode));
                seen.push(mode);
            }
        }
        let handle = manager.owner_handle(NS, OWNER).unwrap();
        assert!(
            handle.set(keys::DEMAND_PREDICTION, "velocity").is_err(),
            "not a mode"
        );
        // A hand-written value that is no mode is the default, not a crash.
        let bare: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        bare.register(
            NS,
            OWNER,
            NamespaceSchema::new("Streaming", "")
                .setting(keys::DEMAND_PREDICTION, SchemaEntry::new("x", "velocity")),
        )
        .unwrap();
        assert_eq!(
            StreamingPolicy::from_config(bare).demand_prediction,
            DemandPrediction::Off
        );
        assert!(!DemandPrediction::Off.takes_view() && !DemandPrediction::MipTrend.takes_view());
        assert!(
            DemandPrediction::MipTrendAndView.takes_view()
                && DemandPrediction::CameraView.takes_view()
        );
    }

    #[test]
    fn every_new_setting_has_a_label_a_page_and_a_description_search_can_match() {
        let manager = registered();
        for info in manager.list_settings(NS, OWNER).unwrap() {
            assert!(
                info.label.as_deref().is_some_and(|label| !label.is_empty()),
                "{} has no label",
                info.key
            );
            assert!(
                info.page.as_deref().is_some_and(|page| !page.is_empty()),
                "{}",
                info.key
            );
            assert!(info.description.len() > 20, "{}", info.key);
        }
    }

    #[test]
    fn the_derived_cache_default_matches_the_code_that_reads_it() {
        // `engine_backend::scene::helio_bridge::install_derived_cache` falls back to 32768.
        let manager = registered();
        match manager.get(NS, OWNER, "derived_cache_mb") {
            Ok(pulsar_config::ConfigValue::Int(mb)) => assert_eq!(mb, 32768),
            other => panic!("unexpected derived_cache_mb: {other:?}"),
        }
    }
}
