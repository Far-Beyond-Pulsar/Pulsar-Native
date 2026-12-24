//! A snapshot of every GPU texture the scenes share, for tools that tune the
//! texture budgets (the Memory Explorer's "Textures" view and its report).
//!
//! Nothing here runs unless a tool calls [`snapshot`]: no timer, no counter in
//! the upload path, no cost while no view is open. One call takes SceneDB's
//! shared-texture table lock once (the order the table documents: before any
//! store's, and never while the bound-texture registry is wanted), reads each
//! texture store with `try_read` (a store the frame thread is writing is
//! skipped, the call never waits on it), builds the rows into one allocation
//! sized from the table, and only then, with no lock held, resolves asset ids
//! to paths and asks for the demand. For 10 000 textures that is a few
//! milliseconds; a tool still calls it off the UI thread.
//!
//! # What a row is
//!
//! One *device texture* (what SceneDB shares between the scenes on a device:
//! one per device, asset and variant), joined to the slots the texture stores
//! hold for it. A slot whose texture is not on the device any more (vacated,
//! so materials read their fallback) has a row of its own with no bytes.
//!
//! # What is read, and from where
//!
//! * SceneDB's table (`shared_textures::table`): the resident range, the
//!   levels, native and resident bytes, the texture's format and size, the
//!   stores that show it, the slots and the uploads in flight.
//! * The *variant* is the owner's number (`texture_assets::texture_request`):
//!   bits 0-1 the use, bit 2 the format, the rest the levels the component's
//!   own size limit leaves off. It is decoded here ([`decode_variant`]); a test
//!   that binds a texture in each use keeps the two in step.
//! * The demanded level and its age are the registry's
//!   (`texture_assets`), which only that module can read: the caller of
//!   [`snapshot_with`] passes a lookup for them, and [`snapshot`] passes none
//!   (the columns read "none"). See the Issues log (P6-1) of the texture
//!   streaming plan for the hook that fills it.
//! * The budget and the bias are `texture_detail`'s.
//!
//! Native sizes of a texture that does not start at level 0 are the resident
//! size shifted back up by the first level: exact for power-of-two images, one
//! texel off per odd level otherwise.

use crate::texture_tiles::TileStats;
use pulsar_scenedb::AssetId;
use pulsar_scenedb::gpu::TextureStore;
use pulsar_scenedb::gpu::shared_textures;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// What a texture is sampled as: the use part of its variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReportUse {
    Color,
    Data,
    Normal,
    /// A variant whose use bits this module does not know.
    Unknown,
}

impl ReportUse {
    pub const ALL: [ReportUse; 4] = [
        ReportUse::Color,
        ReportUse::Data,
        ReportUse::Normal,
        ReportUse::Unknown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ReportUse::Color => "color",
            ReportUse::Data => "data",
            ReportUse::Normal => "normal",
            ReportUse::Unknown => "other",
        }
    }

    /// Index into [`TextureTotals::resident_by_use`].
    pub fn index(self) -> usize {
        match self {
            ReportUse::Color => 0,
            ReportUse::Data => 1,
            ReportUse::Normal => 2,
            ReportUse::Unknown => 3,
        }
    }
}

/// What the variant number says about a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VariantInfo {
    pub usage: ReportUse,
    /// The texture was cooked as BC7.
    pub bc7: bool,
    /// The format it was cooked in (RGBA8, BC7 or BC5).
    pub format: crate::cooked_texture::CookFormat,
    /// Levels the component's own size limit leaves off.
    pub size_drop: u32,
}

/// Decode `TextureRequest::variant` as `texture_assets` builds it (the one
/// packing, [`crate::texture_assets`]'s `pack_variant`, decoded there).
pub fn decode_variant(variant: u64) -> VariantInfo {
    let fields = crate::texture_assets::decode_variant(variant);
    VariantInfo {
        usage: match fields.usage_code {
            0 => ReportUse::Color,
            1 => ReportUse::Data,
            2 => ReportUse::Normal,
            _ => ReportUse::Unknown,
        },
        bc7: fields.format == crate::cooked_texture::CookFormat::Bc7,
        format: fields.format,
        size_drop: fields.size_drop,
    }
}

/// What the views asked of a texture, on the demand's feedback clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Demanded {
    /// The first level the demand wants the texture to hold (0 is the finest).
    pub level: u32,
    /// Milliseconds since a request last named the texture.
    pub age_ms: u64,
    /// The level is finer than any view measured: it is asked for in advance
    /// (`streaming.texture_demand_prediction`).
    pub predicted: bool,
}

/// An upload in flight for a texture's slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingUpload {
    /// The finest level the upload will hold.
    pub first_level: u32,
    /// What the new texture takes.
    pub bytes: u64,
}

/// One device texture (or one vacated slot).
#[derive(Clone, Debug)]
pub struct TextureRow {
    pub asset: AssetId,
    /// The asset's source (its path), when the asset was declared.
    pub path: Option<Arc<str>>,
    pub variant: u64,
    pub usage: ReportUse,
    /// The texture's format; `None` for a vacated slot.
    pub format: Option<wgpu::TextureFormat>,
    /// The variant says BC7 (the format of a vacated slot's next upload).
    pub bc7: bool,
    /// Levels the component's own size limit leaves off.
    pub size_drop: u32,
    /// The full image's size (see the module note on odd sizes); `(0, 0)` when
    /// vacated.
    pub native_size: (u32, u32),
    /// The levels of the full chain; 0 when vacated.
    pub total_levels: u32,
    /// The finest level resident (0 is the full image); `None` when vacated.
    pub first_level: Option<u32>,
    pub native_bytes: u64,
    pub resident_bytes: u64,
    pub pending: Option<PendingUpload>,
    /// The lowest virtual id a texture store shows it at (the id of the handle its
    /// rows hold), and how many stores show it. A texture keeps its id through
    /// eviction and revival.
    pub id: Option<u32>,
    /// The lowest physical slot of a texture table it is bound at; `None` while no
    /// store has it in video memory (vacated, or its first upload is not whole).
    pub physical: Option<u32>,
    pub store_count: u32,
    /// Which device, numbered in the order the table lists them.
    pub device: u32,
    pub demand: Option<Demanded>,
}

impl TextureRow {
    /// No texels of it are on the device.
    pub fn is_vacated(&self) -> bool {
        self.first_level.is_none() || self.resident_bytes == 0
    }

    /// Resident finer than demanded: it holds more detail than any view asked
    /// for. `false` when nothing says what is demanded.
    pub fn is_over_resident(&self) -> bool {
        match (self.first_level, self.demand) {
            (Some(held), Some(demand)) => held < demand.level,
            _ => false,
        }
    }

    /// The name a table shows: the asset's path, else its id.
    pub fn display_name(&self) -> String {
        match &self.path {
            Some(path) => path.to_string(),
            None => format!("asset {:032x}", self.asset.0),
        }
    }

    pub fn format_name(&self) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        match self.format {
            Some(wgpu::TextureFormat::Rgba8Unorm) => Cow::Borrowed("RGBA8"),
            Some(wgpu::TextureFormat::Rgba8UnormSrgb) => Cow::Borrowed("RGBA8 sRGB"),
            Some(wgpu::TextureFormat::Bc7RgbaUnorm) => Cow::Borrowed("BC7"),
            Some(wgpu::TextureFormat::Bc7RgbaUnormSrgb) => Cow::Borrowed("BC7 sRGB"),
            Some(other) => Cow::Owned(format!("{other:?}")),
            None => match decode_variant(self.variant).format {
                crate::cooked_texture::CookFormat::Bc5 => Cow::Borrowed("BC5 (vacated)"),
                _ if self.bc7 => Cow::Borrowed("BC7 (vacated)"),
                _ => Cow::Borrowed("RGBA8 (vacated)"),
            },
        }
    }
}

/// What all the rows add up to, and the budget they are held against.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextureTotals {
    /// Device textures (rows with texels).
    pub textures: usize,
    /// Slots whose texture is not on the device.
    pub vacated: usize,
    /// Slots with an upload in flight.
    pub pending: usize,
    /// At full detail, summed over the device textures.
    pub native_bytes: u64,
    /// Resident now, summed over the device textures.
    pub resident_bytes: u64,
    /// What the uploads in flight will take, on top of `resident_bytes`.
    pub pending_bytes: u64,
    /// Resident bytes by [`ReportUse::index`].
    pub resident_by_use: [u64; 4],
    /// `streaming.texture_vram_budget_mb` in bytes; 0 is no limit.
    pub budget_bytes: u64,
    /// The detail bias (levels every texture drops).
    pub bias: u32,
    /// Slots in use over every texture store that shows a texture, and the
    /// capacity of those stores (reserved slots excluded). Stores the frame
    /// thread was writing at the time are left out (`stores_skipped`).
    pub slots_in_use: u32,
    pub slots_capacity: u32,
    pub stores: u32,
    pub stores_skipped: u32,
    /// Rows the demand lookup answered for.
    pub with_demand: usize,
}

/// The result of one [`snapshot`].
#[derive(Clone, Debug, Default)]
pub struct TextureSnapshot {
    pub rows: Vec<TextureRow>,
    pub totals: TextureTotals,
    /// The tiled textures' pools, which the rows and totals do not include.
    pub tiles: TileStats,
}

/// [`snapshot_with`] over the demand the bound-texture registry holds: the
/// finest level any view needs and how long ago one last named the texture.
pub fn snapshot() -> TextureSnapshot {
    let demands = crate::texture_assets::demands();
    snapshot_with(&|asset, variant| demands.get(&(asset, variant)).copied())
}

/// Take the snapshot. `demand(asset, variant)` is asked for each row after
/// every SceneDB lock is released, so it may take the bound-texture registry.
pub fn snapshot_with(demand: &dyn Fn(AssetId, u64) -> Option<Demanded>) -> TextureSnapshot {
    let mut snapshot = collect();
    let mut with_demand = 0;
    for row in &mut snapshot.rows {
        row.path = row.asset.source().map(|(_, source)| source);
        row.demand = demand(row.asset, row.variant);
        with_demand += usize::from(row.demand.is_some());
    }
    snapshot.totals.with_demand = with_demand;
    snapshot.totals.budget_bytes = crate::texture_detail::vram_budget_bytes();
    snapshot.totals.bias = crate::texture_detail::detail_bias();
    snapshot.tiles = crate::texture_tiles::stats();
    snapshot
}

/// What the table says about one device texture, copied under its lock.
struct DeviceCopy {
    device: usize,
    asset: AssetId,
    variant: u64,
    first_level: u32,
    total_levels: u32,
    native_bytes: u64,
    resident_bytes: u64,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    users: Vec<usize>,
}

/// What the table says about one slot a store holds, copied under its lock.
struct SlotCopy {
    store: usize,
    asset: AssetId,
    variant: u64,
    slot: u32,
    pending: Option<(u32, u64)>,
    owner: Option<Arc<RwLock<TextureStore>>>,
}

/// The physical slot each copy's handle is bound at in its store, `None` while the
/// id holds none (vacated, or its first upload is not whole) or the store is being
/// written: one try-lock per store, never one per texture.
fn physical_slots(copies: &[SlotCopy]) -> Vec<Option<u32>> {
    let mut out = vec![None; copies.len()];
    let mut by_store: HashMap<usize, Vec<usize>> = HashMap::new();
    for (position, copy) in copies.iter().enumerate() {
        by_store.entry(copy.store).or_default().push(position);
    }
    for positions in by_store.values() {
        let Some(owner) = copies[positions[0]].owner.as_ref() else {
            continue;
        };
        let Ok(guard) = owner.try_read() else {
            continue;
        };
        for &position in positions {
            let id = pulsar_scenedb::gpu::texture_entry::handle_id(copies[position].slot);
            out[position] = guard
                .entry(id)
                .map(|entry| entry.physical)
                .filter(|physical| *physical != 0);
        }
    }
    out
}

/// The table's part: SceneDB's global table is locked only to copy the few
/// numbers each entry has (acquire, trim and residency wait meanwhile), and
/// the rows are built after it is released. No paths, no demand.
fn collect() -> TextureSnapshot {
    let mut out = TextureSnapshot::default();
    let (devices, slots) = {
        let Ok(table) = shared_textures::table() else {
            return out;
        };
        let devices: Vec<DeviceCopy> = table
            .devices
            .iter()
            .map(|(&(device, asset, variant), shared)| {
                let size = shared.texture.size();
                DeviceCopy {
                    device,
                    asset,
                    variant,
                    first_level: shared.first_level,
                    total_levels: shared.total_levels,
                    native_bytes: shared.native_bytes,
                    resident_bytes: shared.resident_bytes,
                    format: shared.texture.format(),
                    size: (size.width, size.height),
                    users: shared
                        .users
                        .iter()
                        .map(|user| user.as_ptr() as *const () as usize)
                        .collect(),
                }
            })
            .collect();
        let slots: Vec<SlotCopy> = table
            .slots
            .iter()
            .map(|(&(store, asset, variant), held)| SlotCopy {
                store,
                asset,
                variant,
                slot: held.slot,
                pending: held
                    .pending
                    .map(|pending| (pending.first_level, pending.bytes)),
                owner: held.owner.upgrade(),
            })
            .collect();
        (devices, slots)
    };

    // Devices by the order the table lists them (an address is no number to
    // show), and which device each store's textures live on.
    let mut device_numbers: HashMap<usize, u32> = HashMap::new();
    let mut store_device: HashMap<usize, usize> = HashMap::new();
    let mut row_of: HashMap<(usize, AssetId, u64), usize> = HashMap::with_capacity(devices.len());
    out.rows.reserve_exact(devices.len());

    for shared in &devices {
        let next = device_numbers.len() as u32;
        let number = *device_numbers.entry(shared.device).or_insert(next);
        for &user in &shared.users {
            store_device.insert(user, shared.device);
        }
        let info = decode_variant(shared.variant);
        let first = shared.first_level;
        let native_size = (
            shared.size.0.checked_shl(first).unwrap_or(u32::MAX).max(1),
            shared.size.1.checked_shl(first).unwrap_or(u32::MAX).max(1),
        );
        row_of.insert(
            (shared.device, shared.asset, shared.variant),
            out.rows.len(),
        );
        out.rows.push(TextureRow {
            asset: shared.asset,
            path: None,
            variant: shared.variant,
            usage: info.usage,
            format: Some(shared.format),
            bc7: info.bc7,
            size_drop: info.size_drop,
            native_size,
            total_levels: shared.total_levels,
            first_level: Some(first),
            native_bytes: shared.native_bytes,
            resident_bytes: shared.resident_bytes,
            pending: None,
            id: None,
            physical: None,
            store_count: 0,
            device: number,
            demand: None,
        });
        out.totals.textures += 1;
        out.totals.native_bytes += shared.native_bytes;
        out.totals.resident_bytes += shared.resident_bytes;
        out.totals.resident_by_use[info.usage.index()] += shared.resident_bytes;
    }

    // Slots: join each to its device texture, or give the vacated ones a row
    // per (asset, variant).
    let mut vacated_of: HashMap<(AssetId, u64), usize> = HashMap::new();
    let mut stores_seen: HashMap<usize, ()> = HashMap::new();
    // The physical slot each handle is bound at, read with one lock per store.
    let physicals = physical_slots(&slots);
    for (position, copy) in slots.iter().enumerate() {
        let (store, asset, variant) = (copy.store, copy.asset, copy.variant);
        if stores_seen.insert(store, ()).is_none() {
            if let Some(owner) = &copy.owner {
                match owner.try_read() {
                    Ok(guard) => {
                        out.totals.stores += 1;
                        out.totals.slots_in_use += guard.slots_in_use();
                        out.totals.slots_capacity += guard.slot_capacity();
                    }
                    Err(_) => out.totals.stores_skipped += 1,
                }
            }
        }
        let index = store_device
            .get(&store)
            .and_then(|device| row_of.get(&(*device, asset, variant)))
            .copied();
        let index = match index {
            Some(index) => index,
            None => *vacated_of.entry((asset, variant)).or_insert_with(|| {
                let info = decode_variant(variant);
                out.rows.push(TextureRow {
                    asset,
                    path: None,
                    variant,
                    usage: info.usage,
                    format: None,
                    bc7: info.bc7,
                    size_drop: info.size_drop,
                    native_size: (0, 0),
                    total_levels: 0,
                    first_level: None,
                    native_bytes: 0,
                    resident_bytes: 0,
                    pending: None,
                    id: None,
                    physical: None,
                    store_count: 0,
                    device: 0,
                    demand: None,
                });
                out.totals.vacated += 1;
                out.rows.len() - 1
            }),
        };
        let row = &mut out.rows[index];
        let id = pulsar_scenedb::gpu::texture_entry::handle_id(copy.slot);
        row.id = Some(row.id.map_or(id, |known| known.min(id)));
        if let Some(physical) = physicals[position] {
            row.physical = Some(row.physical.map_or(physical, |known| known.min(physical)));
        }
        row.store_count += 1;
        if let Some((first_level, bytes)) = copy.pending {
            let replaces = row
                .pending
                .is_none_or(|existing| first_level < existing.first_level);
            if replaces {
                match row.pending {
                    // The finer upload takes the coarser one's place in the
                    // row, and in the sum.
                    Some(existing) => {
                        out.totals.pending_bytes =
                            out.totals.pending_bytes.saturating_sub(existing.bytes);
                    }
                    None => out.totals.pending += 1,
                }
                row.pending = Some(PendingUpload { first_level, bytes });
                out.totals.pending_bytes += bytes;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cooked_texture::TextureUse;
    use crate::texture_assets::{
        TEXTURE_ASSET_KIND, decode_image_file, resident_slot, resident_slot_staged,
    };
    use pulsar_scenedb::gpu::{
        EngineGpuContext, GpuMirrorHandle, SceneGpuConfig, SceneGpuStore, TextureStore,
    };
    use std::sync::RwLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_variant_decodes_to_its_use_format_and_size_drop() {
        let info = decode_variant((1 << 2) | (3 << 3));
        assert_eq!(
            info,
            VariantInfo {
                usage: ReportUse::Color,
                bc7: true,
                format: crate::cooked_texture::CookFormat::Bc7,
                size_drop: 3
            }
        );
        assert_eq!(decode_variant(1).usage, ReportUse::Data);
        assert_eq!(decode_variant(2).usage, ReportUse::Normal);
        assert_eq!(decode_variant(3).usage, ReportUse::Unknown);
        assert!(!decode_variant(2).bc7);
        // BC5 has its own bit above the size drop: a normal map's BC5 form with a size
        // drop of 3 is neither BC7 nor a drop of 2^29.
        let bc5 = decode_variant(crate::texture_assets::pack_variant(
            crate::cooked_texture::TextureUse::Normal,
            crate::cooked_texture::CookFormat::Bc5,
            3,
        ));
        assert_eq!(bc5.usage, ReportUse::Normal);
        assert_eq!(
            (bc5.format, bc5.bc7, bc5.size_drop),
            (crate::cooked_texture::CookFormat::Bc5, false, 3)
        );
    }

    fn row(first_level: Option<u32>, resident: u64, demand: Option<Demanded>) -> TextureRow {
        TextureRow {
            asset: AssetId(1),
            path: None,
            variant: 0,
            usage: ReportUse::Color,
            format: None,
            bc7: false,
            size_drop: 0,
            native_size: (0, 0),
            total_levels: 0,
            first_level,
            native_bytes: 0,
            resident_bytes: resident,
            pending: None,
            id: None,
            physical: None,
            store_count: 0,
            device: 0,
            demand,
        }
    }

    #[test]
    fn over_resident_needs_a_demand_and_a_finer_level_than_it_asks() {
        let ask = |level| {
            Some(Demanded {
                level,
                age_ms: 10,
                predicted: false,
            })
        };
        assert!(row(Some(0), 10, ask(2)).is_over_resident());
        assert!(!row(Some(2), 10, ask(2)).is_over_resident(), "as demanded");
        assert!(!row(Some(3), 10, ask(2)).is_over_resident(), "coarser");
        assert!(!row(Some(0), 10, None).is_over_resident(), "no demand");
        assert!(!row(None, 0, ask(2)).is_over_resident(), "vacated");
        assert!(row(None, 0, None).is_vacated());
        assert!(row(Some(0), 0, None).is_vacated());
        assert!(!row(Some(0), 4, None).is_vacated());
    }

    fn context() -> Option<EngineGpuContext> {
        static RAN: AtomicUsize = AtomicUsize::new(0);
        static DEVICE_CREATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let found = {
            let _turn = DEVICE_CREATION.lock().unwrap_or_else(|p| p.into_inner());
            let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
            pollster::block_on(instance.request_adapter(&Default::default()))
                .ok()
                .and_then(|adapter| {
                    // Block compression and arrays of textures where the adapter has them, as the
                    // editor's device: a device without arrays tiles every texture (`texture_tiles`).
                    let required_features = adapter.features()
                        & (wgpu::Features::TEXTURE_COMPRESSION_BC
                            | helio_core::TEXTURE_BINDING_ARRAYS);
                    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                        required_features,
                        ..Default::default()
                    }))
                    .ok()
                })
                .map(|(device, queue)| EngineGpuContext::new(Arc::new(device), Arc::new(queue)))
        };
        if found.is_some() {
            let ran = RAN.fetch_add(1, Ordering::Relaxed) + 1;
            eprintln!("gpu-test: ran {ran}");
        } else {
            // With `PULSAR_REQUIRE_GPU=1` a missing adapter fails the test.
            assert!(
                std::env::var("PULSAR_REQUIRE_GPU").map_or(true, |value| value != "1"),
                "no GPU adapter and PULSAR_REQUIRE_GPU=1"
            );
            eprintln!("no GPU adapter; skipping");
        }
        found
    }

    fn scene(ctx: &EngineGpuContext, slots: u32) -> (GpuMirrorHandle, Arc<RwLock<TextureStore>>) {
        let store = Arc::new(SceneGpuStore::new(
            ctx,
            SceneGpuConfig {
                classes: vec![],
                tombstone_headroom: 0,
                max_cells_metadata: 0,
            },
        ));
        let textures = Arc::new(RwLock::new(TextureStore::new(slots)));
        let handle = GpuMirrorHandle::new(store, Arc::clone(ctx.queue()))
            .with_texture_store(Arc::clone(&textures))
            .expect("a texture store on the mirror's device");
        (handle, textures)
    }

    fn png(dir: &std::path::Path, name: &str, side: u32) -> std::path::PathBuf {
        let path = dir.join(name);
        image::RgbImage::from_pixel(side, side, image::Rgb([10, 20, 30]))
            .save(&path)
            .expect("write the test image");
        path
    }

    fn find(snapshot: &TextureSnapshot, asset: AssetId, usage: ReportUse) -> Option<&TextureRow> {
        snapshot
            .rows
            .iter()
            .find(|row| row.asset == asset && row.usage == usage)
    }

    #[test]
    fn each_use_is_a_row_with_its_levels_bytes_slot_and_path() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            return;
        };
        let dir = tempfile::tempdir().expect("a temp dir");
        let image = decode_image_file(&png(dir.path(), "report.png", 64)).expect("decodes");
        let id = AssetId::declare(TEXTURE_ASSET_KIND, "report-test/each-use.png");
        let (scene, textures) = scene(&ctx, 16);

        let colour = resident_slot(id, 1, &image, TextureUse::Color, &scene).expect("colour");
        let data = resident_slot(id, 1, &image, TextureUse::Data, &scene).expect("data");
        let normal = resident_slot(id, 1, &image, TextureUse::Normal, &scene).expect("normal");

        let snapshot = snapshot();
        for (usage, slot) in [
            (ReportUse::Color, colour),
            (ReportUse::Data, data),
            (ReportUse::Normal, normal),
        ] {
            let row = find(&snapshot, id, usage).unwrap_or_else(|| panic!("{usage:?} has a row"));
            assert_eq!(
                row.path.as_deref(),
                Some("report-test/each-use.png"),
                "{usage:?}"
            );
            // A row names the texture by its virtual id, and says which physical slot of the
            // table it is bound at: two different numbers.
            let id = pulsar_scenedb::gpu::texture_entry::handle_id(slot);
            assert_eq!(row.id, Some(id), "{usage:?}");
            let bound = textures
                .read()
                .unwrap()
                .entry(id)
                .expect("an entry")
                .physical;
            assert_ne!(bound, 0, "{usage:?} is bound");
            assert_eq!(row.physical, Some(bound), "{usage:?}");
            assert_eq!(row.store_count, 1);
            assert!(row.first_level.is_some() && !row.is_vacated());
            assert_eq!(row.total_levels, 7, "64 texels: 64..1");
            assert!(row.resident_bytes > 0 && row.resident_bytes <= row.native_bytes);
            assert!(row.pending.is_none());
            assert_eq!(
                row.native_size.0.max(row.native_size.1),
                64,
                "the full image's size"
            );
            let format = row.format.expect("a format");
            assert_eq!(
                format.has_srgb_suffix(),
                usage == ReportUse::Color,
                "colour is sRGB, data and normals are not: {format:?}"
            );
            assert_eq!(
                row.bc7,
                matches!(
                    format,
                    wgpu::TextureFormat::Bc7RgbaUnorm | wgpu::TextureFormat::Bc7RgbaUnormSrgb
                ),
                "the variant's format bit says what the texture is"
            );
        }
        // The totals are the table's own, and the by-use split adds up.
        let by_use: u64 = snapshot.totals.resident_by_use.iter().sum();
        assert_eq!(by_use, snapshot.totals.resident_bytes);
        assert!(snapshot.totals.slots_in_use >= 3);
        // A store of 16 physical slots binds 15 textures: slot 0 is the fallback.
        let capacity = textures.read().unwrap().slot_capacity();
        assert_eq!(capacity, 15, "slot 0 of the table is the fallback");
        assert!(snapshot.totals.slots_capacity >= capacity);
    }

    #[test]
    fn an_evicted_texture_is_a_vacated_row_and_two_scenes_share_one_device_row() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            return;
        };
        let dir = tempfile::tempdir().expect("a temp dir");
        let image = decode_image_file(&png(dir.path(), "evict.png", 32)).expect("decodes");
        let id = AssetId::declare(TEXTURE_ASSET_KIND, "report-test/evict.png");
        let (scene_a, _a) = scene(&ctx, 8);
        let (scene_b, _b) = scene(&ctx, 8);
        resident_slot(id, 1, &image, TextureUse::Color, &scene_a).expect("a");
        resident_slot(id, 1, &image, TextureUse::Color, &scene_b).expect("b");

        let shared = snapshot();
        let rows: Vec<_> = shared.rows.iter().filter(|row| row.asset == id).collect();
        assert_eq!(rows.len(), 1, "one device texture, one row");
        assert_eq!(rows[0].store_count, 2, "shown by both scenes");

        // Evicting from one scene keeps the other showing it.
        shared_textures::evict(&scene_a, id);
        let after_one = snapshot();
        let rows: Vec<_> = after_one.rows.iter().filter(|r| r.asset == id).collect();
        assert!(
            rows.iter().any(|row| !row.is_vacated()),
            "the other scene still shows it: {rows:?}"
        );

        shared_textures::evict(&scene_b, id);
        let after_both = snapshot();
        let rows: Vec<_> = after_both.rows.iter().filter(|r| r.asset == id).collect();
        assert_eq!(rows.len(), 1, "the vacated slots share one row: {rows:?}");
        assert!(rows[0].is_vacated());
        assert_eq!(rows[0].resident_bytes, 0);
        assert_eq!(rows[0].first_level, None);
        assert_eq!(rows[0].store_count, 2);
        assert!(after_both.totals.vacated >= 1);
        assert!(rows[0].format_name().contains("vacated"));
    }

    #[test]
    fn a_staged_upload_shows_as_pending_and_the_demand_lookup_fills_the_columns() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            return;
        };
        let dir = tempfile::tempdir().expect("a temp dir");
        let image = decode_image_file(&png(dir.path(), "staged.png", 256)).expect("decodes");
        let id = AssetId::declare(TEXTURE_ASSET_KIND, "report-test/staged.png");
        let (scene, _textures) = scene(&ctx, 8);
        resident_slot_staged(id, 1, &image, TextureUse::Color, &scene).expect("staged");

        let wanted = Demanded {
            level: 3,
            age_ms: 1500,
            predicted: false,
        };
        let seen = snapshot_with(&|asset, _| (asset == id).then_some(wanted));
        let row = find(&seen, id, ReportUse::Color).expect("a row for a staged upload");
        assert!(
            row.pending.is_some() || !row.is_vacated(),
            "it is in flight or already whole: {row:?}"
        );
        assert_eq!(row.demand, Some(wanted));
        assert_eq!(seen.totals.with_demand, 1, "only that asset answered");
        if row.first_level == Some(0) {
            assert!(row.is_over_resident(), "level 0 held, level 3 demanded");
        }

        // Without a lookup there is no demand and nothing is over-resident.
        let plain = snapshot();
        let row = find(&plain, id, ReportUse::Color).expect("a row");
        assert_eq!(row.demand, None);
        assert!(!row.is_over_resident());
        assert_eq!(plain.totals.with_demand, 0);
    }

    #[test]
    fn a_finer_pending_upload_replaces_a_coarser_one_in_the_sum_not_beside_it() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(ctx) = context() else {
            return;
        };
        let dir = tempfile::tempdir().expect("a temp dir");
        let image = decode_image_file(&png(dir.path(), "pending.png", 256)).expect("decodes");
        let id = AssetId::declare(TEXTURE_ASSET_KIND, "report-test/pending.png");
        let (coarse_scene, _a) = scene(&ctx, 8);
        let (fine_scene, _b) = scene(&ctx, 8);
        crate::texture_assets::pin_detail_bias(2);
        resident_slot_staged(id, 1, &image, TextureUse::Color, &coarse_scene).expect("staged");
        crate::texture_assets::pin_detail_bias(0);
        resident_slot_staged(id, 1, &image, TextureUse::Color, &fine_scene).expect("staged");
        crate::texture_assets::pin_detail_bias(0);

        let seen = snapshot_with(&|_, _| None);
        let row = find(&seen, id, ReportUse::Color).expect("a row");
        let pending = row.pending.expect("an upload is in flight");
        assert_eq!(
            seen.totals.pending_bytes,
            seen.rows
                .iter()
                .filter_map(|row| row.pending)
                .map(|pending| pending.bytes)
                .sum::<u64>(),
            "the sum counts each row's upload once"
        );
        assert!(pending.bytes > 0);
    }

    #[test]
    fn the_totals_carry_the_budget_and_the_bias() {
        let _detail = crate::texture_detail::TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        crate::texture_assets::pin_detail_bias(2);
        let totals = snapshot().totals;
        assert_eq!(totals.bias, 2);
        assert_eq!(
            totals.budget_bytes,
            crate::texture_detail::vram_budget_bytes()
        );
        crate::texture_assets::pin_detail_bias(0);
    }
}
