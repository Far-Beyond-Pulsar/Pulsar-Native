//! Tiled residency, the policy half: which textures take the tiled path, what a tile's bytes
//! are, and how requests for tiles become reads, uploads and replacements.
//!
//! The storage is SceneDB's ([`pulsar_scenedb::gpu::tile_pool`]: one atlas of pages and one table
//! of page entries per device, a tiled texture's layout, the page allocator). The read of a tiled
//! texture is the materials' one shared function (`scene_texture_table.wgsl`). This module is
//! what decides and feeds: it is to the pool what `texture_assets` is to the whole-level path.
//!
//! # Who takes the path
//!
//! [`takes_tiled_path`]: a texture whose sides are powers of two, 4 texels or more, in an aspect
//! of at most 16 to 1 (so it has a coarse tail to fall back on), and either
//!
//! - its groups all say `Tiled` (`<group>_residency`, [`crate::texture_groups`]) and its larger
//!   side is at least `streaming.texture_tiled_min_size`; or
//! - the device cannot bind an array of textures (`helio_core::texture_table_uses_binding_arrays`):
//!   the table is then one binding per texture, at most 11 on the smallest WebGPU device, and
//!   tiling is the only way a scene of more textures than that draws them all. Every texture
//!   that can be tiled is, whatever its key says.
//!
//! Anything else (a texture with a side that is not a power of two, and a project with no key on a
//! device that binds arrays) takes the whole-level path, exactly as before.
//!
//! # A tile's bytes ([`TileSource`])
//!
//! A tile is a rectangle of the cooked level's blocks (a 4 by 4 texel block for BC7, a texel for
//! RGBA8) and the blocks around it: 34 by 34 blocks (BC7) for a 128 texel tile and its 4 texel
//! border. The border is the level's own neighbours, wrapped at the texture's edge as the
//! sampler repeats, so a page's blocks are `source[(origin + i) mod size]`, with no resampling
//! and no re-encoding: the cooked bytes are copied. They are read from the derived-data cache
//! file by byte range ([`pulsar_scenedb::derived_ranges`]): a tile costs the reads of its block
//! rows, not the texture. The micro page (every level of 64 texels or less) is assembled the same
//! way, one bordered rectangle per level.
//!
//! # Requests and the frame
//!
//! [`TileDevice::request_tiles`] says which `(mip, tile)` of a texture a view wants (E2 feeds it
//! from the GPU; until then tests and tools do). It only notes them. [`TileDevice::advance`], once
//! a frame, sends the wanted tiles that are not resident (coarser levels first, so a missing tile
//! has a parent to fall back on) to the tile loader thread (`texture_tile_loader`), takes the reads
//! it has finished, gives them to the pool, which replaces its least recently used page once it
//! has been unrequested for the hold time, writes what the upload budget allows and makes each
//! page visible only once its texels are there. No tile is read on the thread that calls it.
//!
//! What is read and not yet given to the pool is bounded by [`TILE_BYTES_IN_FLIGHT`] (and
//! [`TAIL_READS_IN_FLIGHT`] tails, whose pages are taken when their texture is registered), so a
//! slow disk or a full pool holds a fixed amount of memory.
//!
//! # Not done here
//!
//! A page-table texture that outgrows the store's slot field (a store with more than 4095 physical
//! slots in use when the first tiled texture arrives) refuses the texture.

use crate::clock::Instant;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use pulsar_scenedb::gpu::texture_entry::TILED_BASE_UNIT;
use pulsar_scenedb::gpu::tile_pool::{
    MICRO_MAX_SIDE, PAGE_TEXELS, PageRequest, PoolReport, TILE_BORDER, TILE_CONTENT, TileLayout,
    TilePool, TilePoolConfig, TilePoolError, micro_rect,
};
use pulsar_scenedb::gpu::{GpuMirrorHandle, TextureError, TextureStore, UploadBudget};
use pulsar_settings::project::StreamingPolicy;

use crate::cooked_texture::{CookFormat, CookedLayout, CookedTexture};
use crate::texture_tile_loader::{self, Done, Outbox, Page, Request, Ticket};

/// Bytes of tile pages that may be read, or being read, and not yet given to a pool.
const TILE_BYTES_IN_FLIGHT: usize = 4 << 20;
/// Tails (micro pages) that may be read at once. Their pages are already taken, so they are not
/// held back by the tiles.
const TAIL_READS_IN_FLIGHT: usize = 64;
/// Reads of a texture's tail that may fail before it is given up.
const TAIL_READ_ATTEMPTS: u8 = 3;

/// Whether a texture of `width` by `height` takes the tiled path: see the module.
///
/// `requested` is what its groups say (`Resolved::tiled`); `features` the device's, which decide
/// the forced case; `min_size` is `streaming.texture_tiled_min_size`.
pub fn takes_tiled_path(
    features: wgpu::Features,
    requested: bool,
    (width, height): (u32, u32),
    min_size: u32,
) -> bool {
    if !can_be_tiled(width, height) {
        return false;
    }
    !helio_core::texture_table_uses_binding_arrays(features)
        || (requested && width.max(height) >= min_size)
}

/// Whether the texture's size has a tiled layout (a coarse tail to fall back on).
pub fn can_be_tiled(width: u32, height: u32) -> bool {
    TileLayout::new(width, height).is_some_and(|layout| layout.has_micro())
}

/// The format tiles are held and cooked in on a device with `features`: the format the pool is
/// made in. A normal map's BC5 is not a tiled format (its pages would need a second pool).
pub fn pool_format(features: wgpu::Features) -> CookFormat {
    if features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC) {
        CookFormat::Bc7
    } else {
        CookFormat::Rgba8
    }
}

fn wgpu_pool_format(format: CookFormat) -> wgpu::TextureFormat {
    match format {
        CookFormat::Bc7 => wgpu::TextureFormat::Bc7RgbaUnorm,
        _ => wgpu::TextureFormat::Rgba8Unorm,
    }
}

// ---------------------------------------------------------------------------
// A tile's bytes
// ---------------------------------------------------------------------------

/// Block geometry of a cooked format: the texels a block covers on a side, and its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockFormat {
    pub dim: u32,
    pub bytes: usize,
}

impl BlockFormat {
    pub fn of(format: CookFormat) -> Option<BlockFormat> {
        match format {
            CookFormat::Bc7 => Some(BlockFormat { dim: 4, bytes: 16 }),
            CookFormat::Rgba8 => Some(BlockFormat { dim: 1, bytes: 4 }),
            CookFormat::Bc5 => None,
        }
    }

    /// Blocks on a side of a page.
    pub fn page_blocks(self) -> u32 {
        PAGE_TEXELS / self.dim
    }

    /// Bytes of a page.
    pub fn page_bytes(self) -> usize {
        let blocks = self.page_blocks() as usize;
        blocks * blocks * self.bytes
    }
}

/// Where a cooked texture's level bytes are read from.
pub trait LevelReader: Send + Sync {
    /// Byte ranges `(offset in the level, length)` of `level`, in order.
    fn read_ranges(&self, level: u32, ranges: &[(u64, usize)]) -> Result<Vec<Vec<u8>>, String>;
}

/// `nx` by `ny` blocks of `level` starting at block `(first_x, first_y)`, which may lie outside
/// the level: a block outside is the level's block at the position modulo its size (the
/// texture repeats), so a border is the neighbour across the edge and a level smaller than the
/// rectangle is tiled over it.
fn periodic_blocks(
    reader: &dyn LevelReader,
    block: BlockFormat,
    level: u32,
    (level_w, level_h): (u32, u32),
    (first_x, first_y): (i64, i64),
    (nx, ny): (u32, u32),
) -> Result<Vec<u8>, String> {
    let (bw, bh) = (
        i64::from(level_w.div_ceil(block.dim)),
        i64::from(level_h.div_ceil(block.dim)),
    );
    let mut ranges: Vec<(u64, usize)> = Vec::new();
    let mut index: HashMap<(u64, usize), usize> = HashMap::new();
    // (target row, target column, blocks, index into `ranges`)
    let mut pieces: Vec<(u32, u32, u32, usize)> = Vec::new();
    for j in 0..ny {
        let sy = (first_y + i64::from(j)).rem_euclid(bh);
        let mut i = 0u32;
        while i < nx {
            let sx = (first_x + i64::from(i)).rem_euclid(bw);
            let run = (i64::from(nx - i)).min(bw - sx) as u32;
            let range = (
                ((sy * bw + sx) as u64) * block.bytes as u64,
                run as usize * block.bytes,
            );
            let at = *index.entry(range).or_insert_with(|| {
                ranges.push(range);
                ranges.len() - 1
            });
            pieces.push((j, i, run, at));
            i += run;
        }
    }
    let data = reader.read_ranges(level, &ranges)?;
    let mut out = vec![0u8; nx as usize * ny as usize * block.bytes];
    for (row, column, run, at) in pieces {
        let target = (row as usize * nx as usize + column as usize) * block.bytes;
        let length = run as usize * block.bytes;
        let part = data
            .get(at)
            .filter(|part| part.len() == length)
            .ok_or("a tile read came back short")?;
        out[target..target + length].copy_from_slice(part);
    }
    Ok(out)
}

/// The page of the own-level tile `(tx, ty)` of `level`: the tile's blocks and a border of 4 texels.
pub fn tile_page(
    reader: &dyn LevelReader,
    block: BlockFormat,
    layout: &TileLayout,
    level: u32,
    tx: u32,
    ty: u32,
) -> Result<Vec<u8>, String> {
    let border = i64::from(TILE_BORDER / block.dim);
    let side = block.page_blocks();
    periodic_blocks(
        reader,
        block,
        level,
        layout.level_size(level),
        (
            i64::from(tx * TILE_CONTENT / block.dim) - border,
            i64::from(ty * TILE_CONTENT / block.dim) - border,
        ),
        (side, side),
    )
}

/// The micro page: every level of `layout` from its first micro level to its last, each in its
/// rectangle ([`micro_rect`]) with its border.
pub fn micro_page(
    reader: &dyn LevelReader,
    block: BlockFormat,
    layout: &TileLayout,
) -> Result<Vec<u8>, String> {
    let side = block.page_blocks() as usize;
    let mut page = vec![0u8; side * side * block.bytes];
    let border = i64::from(TILE_BORDER / block.dim);
    for level in layout.own_levels..=layout.last_level {
        let (w, h) = layout.level_size(level);
        let longest = w.max(h);
        debug_assert!(longest <= MICRO_MAX_SIDE);
        let (rx, ry, size) = micro_rect(longest).ok_or("a micro level has no rectangle")?;
        let blocks = size / block.dim;
        let rect = periodic_blocks(
            reader,
            block,
            level,
            (w, h),
            (-border, -border),
            (blocks, blocks),
        )?;
        let (bx, by) = ((rx / block.dim) as usize, (ry / block.dim) as usize);
        for row in 0..blocks as usize {
            let from = row * blocks as usize * block.bytes;
            let to = ((by + row) * side + bx) * block.bytes;
            let length = blocks as usize * block.bytes;
            page[to..to + length].copy_from_slice(&rect[from..from + length]);
        }
    }
    Ok(page)
}

/// What a tile is read from, and its size.
pub trait TileSource: Send + Sync {
    fn size(&self) -> (u32, u32);
    fn format(&self) -> CookFormat;
    /// Whether the texture is a colour (its pages hold sRGB bytes and the read decodes them).
    fn srgb(&self) -> bool;
    fn reader(&self) -> &dyn LevelReader;
}

/// A cooked texture held in memory (a test, or a device with no derived-data cache).
pub struct MemorySource {
    cooked: Arc<CookedTexture>,
}

impl MemorySource {
    pub fn new(cooked: Arc<CookedTexture>) -> Self {
        Self { cooked }
    }
}

impl LevelReader for MemorySource {
    fn read_ranges(&self, level: u32, ranges: &[(u64, usize)]) -> Result<Vec<Vec<u8>>, String> {
        let bytes = self.cooked.mip(level);
        ranges
            .iter()
            .map(|&(offset, length)| {
                bytes
                    .get(offset as usize..offset as usize + length)
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| {
                        format!(
                            "level {level} has no bytes {offset}..{}",
                            offset as usize + length
                        )
                    })
            })
            .collect()
    }
}

impl TileSource for MemorySource {
    fn size(&self) -> (u32, u32) {
        (self.cooked.width, self.cooked.height)
    }

    fn format(&self) -> CookFormat {
        self.cooked.format
    }

    fn srgb(&self) -> bool {
        self.cooked.usage.is_srgb()
    }

    fn reader(&self) -> &dyn LevelReader {
        self
    }
}

/// A cooked texture in the derived-data cache, read by byte range.
pub struct DerivedSource {
    kind: &'static str,
    source: std::path::PathBuf,
    settings: String,
    version: u32,
    layout: CookedLayout,
    /// Makes the cache file again when it is gone (pruned, or the cache was off): cooks the
    /// texture, which stores it.
    ensure: Box<dyn Fn() -> Result<(), String> + Send + Sync>,
}

impl DerivedSource {
    /// The source for the derived entry `(kind, source, settings, version)`; `ensure` makes the
    /// entry when the cache has none. Reads the entry's header (a ranged read of its first bytes).
    pub fn open(
        kind: &'static str,
        source: std::path::PathBuf,
        settings: String,
        version: u32,
        ensure: Box<dyn Fn() -> Result<(), String> + Send + Sync>,
    ) -> Result<Self, String> {
        let read = |ranges: &[(u64, usize)]| {
            let request = pulsar_scenedb::DerivedRequest {
                kind,
                source: &source,
                settings: &settings,
                version,
            };
            pulsar_scenedb::derived_ranges(&request, ranges)
        };
        let head = match read(&[(0, CookedLayout::FIXED_LEN)]) {
            Some(head) => head,
            None => {
                ensure()?;
                read(&[(0, CookedLayout::FIXED_LEN)])
                    .ok_or("the derived-data cache holds no cooked texture to read tiles from")?
            }
        };
        let fixed = CookedLayout::parse_size(&head[0])?;
        let header_len = CookedLayout::header_len(fixed.0, fixed.1);
        let header =
            read(&[(0, header_len)]).ok_or("the cooked texture's header could not be read")?;
        let layout = CookedLayout::parse(&header[0])?;
        Ok(Self {
            kind,
            source,
            settings,
            version,
            layout,
            ensure,
        })
    }

    pub fn layout(&self) -> &CookedLayout {
        &self.layout
    }

    fn read_absolute(&self, ranges: &[(u64, usize)]) -> Option<Vec<Vec<u8>>> {
        let request = pulsar_scenedb::DerivedRequest {
            kind: self.kind,
            source: &self.source,
            settings: &self.settings,
            version: self.version,
        };
        pulsar_scenedb::derived_ranges(&request, ranges)
    }
}

impl LevelReader for DerivedSource {
    fn read_ranges(&self, level: u32, ranges: &[(u64, usize)]) -> Result<Vec<Vec<u8>>, String> {
        let base = self
            .layout
            .levels
            .get(level as usize)
            .ok_or("a level past the chain")?
            .start;
        let absolute: Vec<(u64, usize)> = ranges
            .iter()
            .map(|&(offset, length)| (base + offset, length))
            .collect();
        if let Some(parts) = self.read_absolute(&absolute) {
            return Ok(parts);
        }
        // The file went (pruned): cook it again, which stores it.
        (self.ensure)()?;
        self.read_absolute(&absolute).ok_or_else(|| {
            "the derived-data cache lost a cooked texture while its tiles were read".to_string()
        })
    }
}

impl TileSource for DerivedSource {
    fn size(&self) -> (u32, u32) {
        (self.layout.width, self.layout.height)
    }

    fn format(&self) -> CookFormat {
        self.layout.format
    }

    fn srgb(&self) -> bool {
        self.layout.usage.is_srgb()
    }

    fn reader(&self) -> &dyn LevelReader {
        self
    }
}

// ---------------------------------------------------------------------------
// One device's pool and its textures
// ---------------------------------------------------------------------------

/// A tiled texture of a device: what is resident of it is in the pool; this is what is needed
/// to read more.
struct TiledTexture {
    layout: TileLayout,
    /// The base of its block in the table, in [`TILED_BASE_UNIT`]s.
    base_units: u32,
    source: Arc<dyn TileSource>,
    block: BlockFormat,
    /// Which asset and variant it is (the key it was registered under), and the revision of the
    /// asset it was made from.
    key: TiledKey,
    revision: u64,
    /// The handle it has in each store showing it.
    handles: Vec<(Weak<RwLock<TextureStore>>, u32)>,
    /// Tells it from a later texture at the same base, whose reads it must not take.
    serial: u64,
    tail_failures: u8,
}

impl TiledTexture {
    fn word(&self, relative: u32) -> u32 {
        self.base_units * TILED_BASE_UNIT + relative
    }
}

/// What a tiled texture is registered under on a device: the owner's asset number, variant and
/// revision (what `shared_textures` calls a request).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TiledKey {
    pub asset: pulsar_scenedb::AssetId,
    pub variant: u64,
}

/// A texture of the device's pool, for [`TileDevice::request_tiles`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TiledId(pub u32);

/// The stores one pool is registered in, with the handles of the two textures it shows them.
struct StoreLink {
    store: Weak<RwLock<TextureStore>>,
    pool_handle: u32,
    table_handle: u32,
    table_generation: u64,
}

#[derive(Clone, Copy, Debug)]
struct Wanted {
    id: TiledId,
    mip: u32,
    tx: u32,
    ty: u32,
    last_request: u64,
}

/// What [`TileDevice::request_tiles`] did with a request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequestReport {
    /// Tiles noted for reading.
    pub wanted: usize,
    /// Tiles already resident (their recency refreshed).
    pub resident: usize,
    /// Requests that name no tile: a level past the texture's own levels (the micro page is always
    /// resident), a tile past its grid, an unknown texture.
    pub ignored: usize,
}

/// What one [`TileDevice::advance`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdvanceReport {
    /// Pages the loader finished since the last call (tiles and tails).
    pub tiles_read: usize,
    pub bytes_read: usize,
    /// Read tiles the pool could not take yet (every page pinned, being written or inside the hold).
    pub blocked: usize,
    /// Reads that failed (the source could not be read): counted, logged once, asked again if still
    /// wanted.
    pub failed: usize,
    pub pool: PoolReport,
}

impl AdvanceReport {
    fn add(&mut self, other: AdvanceReport) {
        self.tiles_read += other.tiles_read;
        self.bytes_read += other.bytes_read;
        self.blocked += other.blocked;
        self.failed += other.failed;
        self.pool.pages_written += other.pool.pages_written;
        self.pool.bytes_written += other.pool.bytes_written;
        self.pool.table_bytes_written += other.pool.table_bytes_written;
        self.pool.pages_pending = other.pool.pages_pending;
    }
}

/// What the tiled textures of one device, or of all ([`stats`]), hold and have asked for: the
/// Memory Explorer's readout. The `requests` and everything after count since the pool was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileStats {
    pub textures: u64,
    pub pages_capacity: u64,
    pub pages_used: u64,
    pub pages_pinned: u64,
    /// The atlas and the page table.
    pub video_bytes: u64,
    /// Tiles asked for and not resident yet, including those being read.
    pub tiles_wanted: u64,
    /// Pages read, or being read, and not yet given to the pool.
    pub reads_in_flight: u64,
    /// Tile requests from the views (resident ones included).
    pub requests: u64,
    /// Requests whose tile was already resident.
    pub requests_resident: u64,
    /// Requests that named no tile.
    pub requests_ignored: u64,
    pub tiles_read: u64,
    pub bytes_read: u64,
    pub read_failures: u64,
    /// Times a read tile waited because no page could be had.
    pub blocked: u64,
    pub pages_written: u64,
    pub pages_replaced: u64,
}

impl TileStats {
    /// Adds `other`'s counts to these.
    pub fn add(&mut self, other: &TileStats) {
        self.textures += other.textures;
        self.pages_capacity += other.pages_capacity;
        self.pages_used += other.pages_used;
        self.pages_pinned += other.pages_pinned;
        self.video_bytes += other.video_bytes;
        self.tiles_wanted += other.tiles_wanted;
        self.reads_in_flight += other.reads_in_flight;
        self.requests += other.requests;
        self.requests_resident += other.requests_resident;
        self.requests_ignored += other.requests_ignored;
        self.tiles_read += other.tiles_read;
        self.bytes_read += other.bytes_read;
        self.read_failures += other.read_failures;
        self.blocked += other.blocked;
        self.pages_written += other.pages_written;
        self.pages_replaced += other.pages_replaced;
    }
}

/// The counts of [`TileStats`] the pool does not keep.
#[derive(Clone, Copy, Default)]
struct Counters {
    requests: u64,
    requests_resident: u64,
    requests_ignored: u64,
    tiles_read: u64,
    bytes_read: u64,
    read_failures: u64,
    blocked: u64,
}

/// One device's tiled residency: the pool, the textures in it and the stores it is shown in.
pub struct TileDevice {
    pool: TilePool,
    textures: HashMap<u32, TiledTexture>,
    /// The bases of `textures` in order: the texture a table word belongs to is the last base at or before it.
    order: std::collections::BTreeSet<u32>,
    keys: HashMap<TiledKey, u32>,
    links: Vec<StoreLink>,
    wanted: HashMap<u32, Wanted>,
    failure_logged: bool,
    hold_ms: u64,
    /// The tile clock at the last frame advance: one budget a millisecond, however many callers.
    last_advance_ms: Option<u64>,
    /// The end, in table words, of the highest block ever given to a texture (never goes down).
    table_end: u32,
    /// Where the loader puts this device's finished reads.
    outbox: Arc<Outbox>,
    /// The words with a read in flight or read and not yet placed: the serial and page of each.
    held: HashMap<u32, (u64, Page)>,
    /// Reads sent and not yet collected from the outbox.
    outstanding: usize,
    /// Collected reads waiting for the pool.
    ready: Vec<(Ticket, Result<Vec<u8>, String>)>,
    /// Textures (by base) whose tail has a page and no read sent.
    tail_wanted: VecDeque<u32>,
    next_serial: u64,
    counters: Counters,
}

/// How many wanted tiles are kept at most: past it the oldest requests are dropped (a view that
/// wants more tiles than this wants more than any pool holds).
const WANTED_LIMIT: usize = 1 << 17;

impl TileDevice {
    /// A device's tiling for `device` on a queue with `features`, with the policy's pool.
    pub fn new(
        device: Arc<wgpu::Device>,
        policy: &StreamingPolicy,
    ) -> Result<TileDevice, TilePoolError> {
        let features = device.features();
        let pool = TilePool::new(
            device.clone(),
            TilePoolConfig {
                format: wgpu_pool_format(pool_format(features)),
                budget_bytes: policy.tiled_pool_mb * 1024 * 1024,
                max_texture_dimension: device.limits().max_texture_dimension_2d,
                hold_ms: policy.tiled_hold_ms,
            },
        )?;
        Ok(TileDevice {
            pool,
            textures: HashMap::new(),
            order: std::collections::BTreeSet::new(),
            keys: HashMap::new(),
            links: Vec::new(),
            wanted: HashMap::new(),
            failure_logged: false,
            hold_ms: policy.tiled_hold_ms,
            last_advance_ms: None,
            table_end: 0,
            outbox: Arc::default(),
            held: HashMap::new(),
            outstanding: 0,
            ready: Vec::new(),
            tail_wanted: VecDeque::new(),
            next_serial: 0,
            counters: Counters::default(),
        })
    }

    /// This device's counts.
    pub fn stats(&self) -> TileStats {
        let pool = self.pool.stats();
        TileStats {
            textures: self.textures.len() as u64,
            pages_capacity: u64::from(self.pool.capacity()),
            pages_used: u64::from(self.pool.pages_used()),
            pages_pinned: u64::from(self.pool.pages_pinned()),
            video_bytes: self.pool.video_bytes(),
            tiles_wanted: self.wanted.len() as u64,
            reads_in_flight: self.held.len() as u64,
            requests: self.counters.requests,
            requests_resident: self.counters.requests_resident,
            requests_ignored: self.counters.requests_ignored,
            tiles_read: self.counters.tiles_read,
            bytes_read: self.counters.bytes_read,
            read_failures: self.counters.read_failures,
            blocked: self.counters.blocked,
            pages_written: pool.pages_written,
            pages_replaced: pool.pages_replaced,
        }
    }

    pub fn pool(&self) -> &TilePool {
        &self.pool
    }

    pub fn pool_mut(&mut self) -> &mut TilePool {
        &mut self.pool
    }

    /// Applies a changed policy (the hold time).
    pub fn apply_policy(&mut self, policy: &StreamingPolicy) {
        self.pool.set_hold_ms(policy.tiled_hold_ms);
        self.hold_ms = policy.tiled_hold_ms;
    }

    /// The textures registered.
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// Wanted tiles waiting to be read.
    pub fn wanted_count(&self) -> usize {
        self.wanted.len()
    }

    /// Whether the own-level tile `(mip, tile)` of `texture` is resident (its page is written and
    /// its entry visible).
    pub fn is_resident(&self, texture: TiledId, mip: u32, tile: u32) -> bool {
        self.tile_word(texture, mip, tile)
            .is_some_and(|(word, ..)| self.pool.page_of(word).is_some())
    }

    /// Whether the page-table word `word` (what a read's feedback names a tile by) holds a tile
    /// that is resident now.
    pub fn is_word_resident(&self, word: u32) -> bool {
        // The table also holds each block's header and grid offsets, which are
        // not zero either: only a tile or micro entry names a page.
        let Some(&base) = self.order.range(..=word / TILED_BASE_UNIT).next_back() else {
            return false;
        };
        let Some(texture) = self.textures.get(&base) else {
            return false;
        };
        let relative = word - texture.word(0);
        let layout = &texture.layout;
        (relative == layout.micro_word() || layout.locate(relative).is_some())
            && self.pool.page_of(word).is_some()
    }

    /// Whether any texture still waits for its smallest levels: until then it reads white, and
    /// records no tile it wants. A texture whose tail could not be read stays blank and is not
    /// waited for.
    pub fn tails_pending(&self) -> bool {
        self.textures.values().any(|texture| {
            texture.tail_failures < TAIL_READ_ATTEMPTS
                && self
                    .pool
                    .page_of(texture.word(texture.layout.micro_word()))
                    .is_none()
        })
    }

    /// The layout of `texture`.
    pub fn layout(&self, texture: TiledId) -> Option<&TileLayout> {
        self.textures.get(&texture.0).map(|texture| &texture.layout)
    }

    fn tile_word(&self, texture: TiledId, mip: u32, tile: u32) -> Option<(u32, u32, u32)> {
        let texture = self.textures.get(&texture.0)?;
        if mip >= texture.layout.own_levels {
            return None;
        }
        let (tiles_x, tiles_y) = texture.layout.tiles(mip);
        if tile >= tiles_x * tiles_y {
            return None;
        }
        let (tx, ty) = (tile % tiles_x, tile / tiles_x);
        Some((texture.word(texture.layout.tile_word(mip, tx, ty)), tx, ty))
    }

    // ----- stores ---------------------------------------------------------

    /// The handles of the pool's atlas and table texture in `store`, registered there on the first
    /// call.
    fn link(&mut self, store: &Arc<RwLock<TextureStore>>) -> Result<(u32, u32), String> {
        self.links.retain(|link| link.store.strong_count() > 0);
        if let Some(link) = self
            .links
            .iter()
            .find(|link| std::ptr::eq(link.store.as_ptr(), Arc::as_ptr(store)))
        {
            return Ok((link.pool_handle, link.table_handle));
        }
        let mut guard = store
            .write()
            .map_err(|_| "the texture store is poisoned".to_string())?;
        let pool_handle = guard
            .register_shared(self.pool.atlas().clone(), 0)
            .map_err(store_error)?;
        let table_handle = match guard.register_shared(self.pool.table_texture().clone(), 0) {
            Ok(handle) => handle,
            Err(error) => {
                let _ = guard.unregister(pool_handle);
                return Err(store_error(error));
            }
        };
        self.links.push(StoreLink {
            store: Arc::downgrade(store),
            pool_handle,
            table_handle,
            table_generation: self.pool.table_generation(),
        });
        Ok((pool_handle, table_handle))
    }

    /// The pool's table texture as a store is showing it: replaced there when the table grew.
    fn sync_tables(&mut self) {
        let generation = self.pool.table_generation();
        for link in &mut self.links {
            if link.table_generation == generation {
                continue;
            }
            let Some(store) = link.store.upgrade() else {
                continue;
            };
            if let Ok(mut guard) = store.write() {
                match guard.replace(link.table_handle, self.pool.table_texture().clone(), 0) {
                    Ok(()) => link.table_generation = generation,
                    Err(error) => {
                        tracing::warn!("a store could not take the grown page table: {error:?}")
                    }
                }
            }
        }
    }

    // ----- textures -------------------------------------------------------

    /// Registers the texture `key` made from `source` in `store`: a block of the table, a pinned
    /// page for the tail (so a full pool refuses the texture here), and an id in the store that
    /// reads the tiles. Returns the handle a row holds, and the texture's id for
    /// [`Self::request_tiles`]. The texture reads white until the loader has read its tail and an
    /// [`Self::advance`] has written it, as an unfinished upload does.
    ///
    /// The same key registered again for the same store is the same handle; for another store the
    /// same texture gets another handle (an id of that store) over the same pages. A source of
    /// another size is a new texture (its old one is released with the stores' handle).
    pub fn register(
        &mut self,
        store: &Arc<RwLock<TextureStore>>,
        key: TiledKey,
        revision: u64,
        source: Arc<dyn TileSource>,
        now_ms: u64,
    ) -> Result<(u32, TiledId), String> {
        let (width, height) = source.size();
        let block = BlockFormat::of(source.format()).ok_or("a BC5 texture cannot be tiled")?;
        if source.format() != pool_format_of(&self.pool) {
            return Err(format!(
                "the pool holds {:?} pages and this texture is {}",
                self.pool.format(),
                source.format().label()
            ));
        }
        let layout = TileLayout::new(width, height)
            .filter(TileLayout::has_micro)
            .ok_or_else(|| format!("a {width}x{height} texture has no tiled layout"))?;
        // The same texture again: this store's handle, or a new handle in this store.
        if let Some(&base) = self.keys.get(&key) {
            let same = self
                .textures
                .get(&base)
                .is_some_and(|texture| texture.layout == layout);
            if same {
                let (pool_handle, table_handle) = self.link(store)?;
                let texture = self.textures.get_mut(&base).expect("keyed texture exists");
                texture.handles.retain(|(weak, _)| weak.strong_count() > 0);
                if let Some(&(_, handle)) = texture
                    .handles
                    .iter()
                    .find(|(weak, _)| std::ptr::eq(weak.as_ptr(), Arc::as_ptr(store)))
                {
                    if store
                        .read()
                        .map(|guard| guard.is_live(handle))
                        .unwrap_or(false)
                    {
                        return Ok((handle, TiledId(base)));
                    }
                }
                let handle = store
                    .write()
                    .map_err(|_| "the texture store is poisoned".to_string())?
                    .register_tiled(pool_handle, table_handle, base)
                    .map_err(store_error)?;
                texture
                    .handles
                    .retain(|(weak, _)| !std::ptr::eq(weak.as_ptr(), Arc::as_ptr(store)));
                texture.handles.push((Arc::downgrade(store), handle));
                return Ok((handle, TiledId(base)));
            }
            // Another size: the old texture goes, its handles with it (a row rebinds).
            self.release_texture(base);
        }
        let base = self
            .pool
            .alloc_block(layout.words)
            .map_err(|error| format!("the page table is full ({error:?})"))?;
        let first = base * TILED_BASE_UNIT;
        let end = first + layout.words.next_multiple_of(TILED_BASE_UNIT);
        self.table_end = self.table_end.max(end);
        self.pool.write_words(first + 1, &layout.directory()[1..]);
        if let Err(error) = self
            .pool
            .reserve_page(first + layout.micro_word(), true, now_ms)
        {
            self.pool.free_block(base, layout.words);
            return Err(format!(
                "the page pool has no room for the texture's tail ({error:?})"
            ));
        }
        // The header last: a reader that sees it sees a whole directory.
        self.pool
            .write_words(first, &[layout.header(source.srgb())]);
        let (pool_handle, table_handle) = match self.link(store) {
            Ok(handles) => handles,
            Err(error) => {
                self.pool.free_block(base, layout.words);
                return Err(error);
            }
        };
        let handle = match store
            .write()
            .map_err(|_| "the texture store is poisoned".to_string())?
            .register_tiled(pool_handle, table_handle, base)
        {
            Ok(handle) => handle,
            Err(error) => {
                self.pool.free_block(base, layout.words);
                return Err(store_error(error));
            }
        };
        self.keys.insert(key, base);
        self.order.insert(base);
        self.next_serial += 1;
        self.textures.insert(
            base,
            TiledTexture {
                layout,
                base_units: base,
                source,
                block,
                key,
                revision,
                handles: vec![(Arc::downgrade(store), handle)],
                serial: self.next_serial,
                tail_failures: 0,
            },
        );
        self.tail_wanted.push_back(base);
        // A table that grew for the new block is shown to the stores before they read it.
        self.sync_tables();
        Ok((handle, TiledId(base)))
    }

    /// Frees a texture: its pages, its block and its handles in the stores that still hold them.
    fn release_texture(&mut self, base: u32) {
        let Some(texture) = self.textures.remove(&base) else {
            return;
        };
        self.order.remove(&base);
        self.keys.remove(&texture.key);
        for (store, handle) in &texture.handles {
            if let Some(store) = store.upgrade() {
                if let Ok(mut guard) = store.write() {
                    let _ = guard.unregister(*handle);
                }
            }
        }
        self.pool
            .free_block(texture.base_units, texture.layout.words);
        self.wanted.retain(|_, wanted| wanted.id.0 != base);
        self.tail_wanted.retain(|&waiting| waiting != base);
    }

    /// Frees the texture registered under `key`.
    pub fn release(&mut self, key: TiledKey) {
        if let Some(&base) = self.keys.get(&key) {
            self.release_texture(base);
        }
    }

    /// The handle `key` at `revision` has in `store`, if it is registered there and the handle is
    /// live: what a bind that finds the texture already made returns.
    pub fn handle_of(
        &self,
        store: &Arc<RwLock<TextureStore>>,
        key: TiledKey,
        revision: u64,
    ) -> Option<u32> {
        let texture = self.textures.get(self.keys.get(&key)?)?;
        if texture.revision != revision {
            return None;
        }
        let (_, handle) = texture
            .handles
            .iter()
            .find(|(weak, _)| std::ptr::eq(weak.as_ptr(), Arc::as_ptr(store)))?;
        store.read().ok()?.is_live(*handle).then_some(*handle)
    }

    // ----- requests -------------------------------------------------------

    /// Notes that views want these tiles of `texture`: `(mip, tile)`, the tile being its index in
    /// the level's grid, row by row. Resident ones are refreshed (so they are the last to be
    /// replaced); the others are read by the next [`Self::advance`]. A request names what the
    /// views want *now*: ask again each time they still do.
    pub fn request_tiles(
        &mut self,
        texture: TiledId,
        tiles: &[(u32, u32)],
        now_ms: u64,
    ) -> RequestReport {
        let mut report = RequestReport::default();
        for &(mip, tile) in tiles {
            let Some((word, tx, ty)) = self.tile_word(texture, mip, tile) else {
                report.ignored += 1;
                continue;
            };
            self.note_tile(&mut report, word, texture, mip, tx, ty, now_ms);
        }
        self.count_requests(&report);
        self.trim_wanted();
        report
    }

    /// [`Self::request_tiles`] for tiles named by their page-table word (what the shading frames' feedback
    /// reports: the word of the table the shader read the tile's entry from). A word that is not a tile's entry
    /// (a header, a directory word, a block no texture holds any more) is ignored, counted.
    pub fn request_words(&mut self, words: &[u32], now_ms: u64) -> RequestReport {
        let mut report = RequestReport::default();
        for &word in words {
            let Some(&base) = self.order.range(..=word / TILED_BASE_UNIT).next_back() else {
                report.ignored += 1;
                continue;
            };
            let Some(texture) = self.textures.get(&base) else {
                report.ignored += 1;
                continue;
            };
            let Some((mip, tx, ty)) = texture.layout.locate(word - base * TILED_BASE_UNIT) else {
                report.ignored += 1;
                continue;
            };
            self.note_tile(&mut report, word, TiledId(base), mip, tx, ty, now_ms);
        }
        self.count_requests(&report);
        self.trim_wanted();
        report
    }

    /// The end, in table words, of the highest block this device ever gave a texture: the prefix of a tile
    /// request bitmap a feedback readback has to cover.
    pub fn table_words_in_use(&self) -> u32 {
        self.table_end
    }

    fn note_tile(
        &mut self,
        report: &mut RequestReport,
        word: u32,
        texture: TiledId,
        mip: u32,
        tx: u32,
        ty: u32,
        now_ms: u64,
    ) {
        if self.pool.page_of(word).is_some() {
            self.pool.touch(word, now_ms);
            report.resident += 1;
        } else {
            self.wanted.insert(
                word,
                Wanted {
                    id: texture,
                    mip,
                    tx,
                    ty,
                    last_request: now_ms,
                },
            );
            report.wanted += 1;
        }
    }

    fn count_requests(&mut self, report: &RequestReport) {
        self.counters.requests += (report.wanted + report.resident) as u64;
        self.counters.requests_resident += report.resident as u64;
        self.counters.requests_ignored += report.ignored as u64;
    }

    fn trim_wanted(&mut self) {
        if self.wanted.len() > WANTED_LIMIT {
            let mut by_age: Vec<(u64, u32)> = self
                .wanted
                .iter()
                .map(|(&word, wanted)| (wanted.last_request, word))
                .collect();
            by_age.sort_unstable();
            for (_, word) in by_age.into_iter().take(self.wanted.len() - WANTED_LIMIT) {
                self.wanted.remove(&word);
            }
        }
    }

    // ----- the frame ------------------------------------------------------

    /// Takes the reads the loader finished, gives them to the pool within the upload `budget`,
    /// writes what it allows and flushes the table, then sends the loader the wanted tiles that
    /// are not resident (coarser levels first). Once per frame, with the texture upload budget.
    /// Nothing is read or waited for here.
    pub fn advance(
        &mut self,
        queue: &wgpu::Queue,
        budget: UploadBudget,
        now_ms: u64,
    ) -> AdvanceReport {
        profiling::profile_scope!("TileDevice::advance");
        let mut report = AdvanceReport::default();
        // A request nobody renewed for four holds (and a second) is not wanted any more.
        let patience = (self.hold_ms * 4).max(1000);
        self.wanted
            .retain(|_, wanted| wanted.last_request + patience >= now_ms);
        self.collect(&mut report);
        self.place(budget, &mut report);
        report.pool = self.pool.advance(queue, budget);
        self.sync_tables();
        self.sweep();
        self.send_reads();
        report
    }

    /// [`Self::advance`] until every read it sent has come back and been offered to the pool: for
    /// tests and tools, which have no frames to wait across.
    pub fn advance_and_wait(
        &mut self,
        queue: &wgpu::Queue,
        budget: UploadBudget,
        now_ms: u64,
    ) -> AdvanceReport {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut total = self.advance(queue, budget, now_ms);
        while self.outstanding > 0 && Instant::now() < deadline {
            self.outbox.wait_for(self.outstanding, deadline);
            total.add(self.advance(queue, budget, now_ms));
        }
        total
    }

    fn collect(&mut self, report: &mut AdvanceReport) {
        for Done { ticket, bytes } in self.outbox.take() {
            self.outstanding = self.outstanding.saturating_sub(1);
            match bytes {
                // Dropped unread: the tile stays wanted; a tail is queued again.
                None => {
                    self.release_hold(&ticket);
                    if ticket.page == Page::Micro && self.is_current(&ticket) {
                        self.tail_wanted.push_back(ticket.base);
                    }
                }
                Some(bytes) => {
                    if let Ok(bytes) = &bytes {
                        report.tiles_read += 1;
                        report.bytes_read += bytes.len();
                        self.counters.tiles_read += 1;
                        self.counters.bytes_read += bytes.len() as u64;
                    }
                    self.ready.push((ticket, bytes));
                }
            }
        }
    }

    /// Whether the texture that asked for `ticket` is still the one at its base.
    fn is_current(&self, ticket: &Ticket) -> bool {
        self.textures
            .get(&ticket.base)
            .is_some_and(|texture| texture.serial == ticket.serial)
    }

    /// Forgets that `ticket`'s word has a read, unless a later texture's read holds it now.
    fn release_hold(&mut self, ticket: &Ticket) {
        if self
            .held
            .get(&ticket.word)
            .is_some_and(|&(serial, _)| serial == ticket.serial)
        {
            self.held.remove(&ticket.word);
        }
    }

    fn read_failed(&mut self, error: &str, report: &mut AdvanceReport) {
        report.failed += 1;
        self.counters.read_failures += 1;
        if !self.failure_logged {
            self.failure_logged = true;
            tracing::warn!("a texture tile could not be read: {error}");
        }
    }

    /// Gives the collected reads to the pool: tails first, then coarser tiles. Tiles go in only
    /// while the pool has less than a budget's worth of pages still to write, so a page is not
    /// taken from another tile long before its replacement's texels can be written.
    fn place(&mut self, budget: UploadBudget, report: &mut AdvanceReport) {
        let page_bytes = self.pool.page_bytes();
        let mut ready = std::mem::take(&mut self.ready);
        ready.sort_by_key(|(ticket, _)| match ticket.page {
            Page::Micro => (0, std::cmp::Reverse(0)),
            Page::Tile { mip, .. } => (1, std::cmp::Reverse(mip)),
        });
        let mut pool_full = false;
        for (ticket, bytes) in ready {
            if !self.is_current(&ticket) {
                self.release_hold(&ticket);
                continue;
            }
            if ticket.page == Page::Micro {
                self.release_hold(&ticket);
                self.place_tail(ticket, bytes, report);
                continue;
            }
            // A request that expired while the tile was read is not placed.
            let Some(last_request) = self.wanted.get(&ticket.word).map(|w| w.last_request) else {
                self.release_hold(&ticket);
                continue;
            };
            let bytes = match bytes {
                Ok(bytes) => bytes,
                Err(error) => {
                    self.read_failed(&error, report);
                    self.wanted.remove(&ticket.word);
                    self.release_hold(&ticket);
                    continue;
                }
            };
            let pending = self.pool.pages_pending();
            if pool_full || (pending > 0 && (pending + 1) * page_bytes > budget.bytes) {
                self.ready.push((ticket, Ok(bytes)));
                continue;
            }
            match self.pool.reserve_page(ticket.word, false, last_request) {
                Ok(reserved) => {
                    if matches!(reserved, PageRequest::Queued { .. }) {
                        if let Err(error) = self.pool.fill_page(ticket.word, bytes) {
                            self.pool.cancel_reservation(ticket.word);
                            self.read_failed(&format!("{error:?}"), report);
                        }
                    }
                    self.wanted.remove(&ticket.word);
                    self.release_hold(&ticket);
                }
                Err(TilePoolError::PagesFull) => {
                    // No page can be had until one's hold ends: keep the bytes.
                    report.blocked += 1;
                    self.counters.blocked += 1;
                    pool_full = true;
                    self.ready.push((ticket, Ok(bytes)));
                }
                Err(error) => {
                    self.read_failed(&format!("{error:?}"), report);
                    self.wanted.remove(&ticket.word);
                    self.release_hold(&ticket);
                }
            }
        }
    }

    fn place_tail(
        &mut self,
        ticket: Ticket,
        bytes: Result<Vec<u8>, String>,
        report: &mut AdvanceReport,
    ) {
        let filled = bytes.and_then(|bytes| {
            self.pool
                .fill_page(ticket.word, bytes)
                .map_err(|error| format!("{error:?}"))
        });
        let Err(error) = filled else {
            return;
        };
        self.read_failed(&error, report);
        let Some(texture) = self.textures.get_mut(&ticket.base) else {
            return;
        };
        texture.tail_failures += 1;
        if texture.tail_failures < TAIL_READ_ATTEMPTS {
            self.tail_wanted.push_back(ticket.base);
        } else {
            // The texture stays white; its page goes back to the pool.
            self.pool.cancel_reservation(ticket.word);
            tracing::warn!("a tiled texture's smallest levels could not be read; it stays blank");
        }
    }

    /// Sends the loader the tails, then the wanted tiles, up to the in-flight bounds.
    fn send_reads(&mut self) {
        let mut tails = self
            .held
            .values()
            .filter(|(_, page)| *page == Page::Micro)
            .count();
        while tails < TAIL_READS_IN_FLIGHT {
            let Some(base) = self.tail_wanted.pop_front() else {
                break;
            };
            let Some(texture) = self.textures.get(&base) else {
                continue;
            };
            let word = base * TILED_BASE_UNIT + texture.layout.micro_word();
            self.send_read(base, word, Page::Micro);
            tails += 1;
        }
        let limit = (TILE_BYTES_IN_FLIGHT / self.pool.page_bytes()).max(1);
        let room = limit.saturating_sub(self.held.len() - tails);
        if room == 0 || self.wanted.is_empty() {
            return;
        }
        let pool = &self.pool;
        self.wanted
            .retain(|&word, _| pool.page_of(word).is_none() && !pool.is_queued(word));
        let mut order: Vec<(u32, Wanted)> = self
            .wanted
            .iter()
            .filter(|(word, _)| !self.held.contains_key(word))
            .map(|(&word, &wanted)| (word, wanted))
            .collect();
        // Coarse first: a tile's parent is resident before it is, so it never reads past a hole;
        // among equals, the most recently asked for.
        order.sort_by_key(|(word, wanted)| {
            (
                std::cmp::Reverse(wanted.mip),
                std::cmp::Reverse(wanted.last_request),
                *word,
            )
        });
        for (word, wanted) in order.into_iter().take(room) {
            let page = Page::Tile {
                mip: wanted.mip,
                tx: wanted.tx,
                ty: wanted.ty,
            };
            self.send_read(wanted.id.0, word, page);
        }
    }

    fn send_read(&mut self, base: u32, word: u32, page: Page) {
        let Some(texture) = self.textures.get(&base) else {
            self.wanted.remove(&word);
            return;
        };
        let request = Request {
            source: texture.source.clone(),
            block: texture.block,
            layout: texture.layout.clone(),
            ticket: Ticket {
                word,
                base,
                serial: texture.serial,
                page,
            },
            outbox: Some(self.outbox.clone()),
        };
        self.held.insert(word, (texture.serial, page));
        self.outstanding += 1;
        texture_tile_loader::submit(request);
    }

    /// Frees the textures no store holds any more.
    fn sweep(&mut self) {
        let dead: Vec<u32> = self
            .textures
            .iter()
            .filter(|(_, texture)| {
                texture
                    .handles
                    .iter()
                    .all(|(store, _)| store.strong_count() == 0)
            })
            .map(|(&base, _)| base)
            .collect();
        for base in dead {
            self.release_texture(base);
        }
    }
}

fn pool_format_of(pool: &TilePool) -> CookFormat {
    if pool.block_dim() == 4 {
        CookFormat::Bc7
    } else {
        CookFormat::Rgba8
    }
}

fn store_error(error: TextureError) -> String {
    format!("the texture store refused a tiled texture: {error:?}")
}

// ---------------------------------------------------------------------------
// The device registry
// ---------------------------------------------------------------------------

fn devices() -> &'static Mutex<HashMap<usize, Arc<Mutex<TileDevice>>>> {
    // Static: the pool is a device's, asked for from every scene on it.
    static DEVICES: std::sync::OnceLock<Mutex<HashMap<usize, Arc<Mutex<TileDevice>>>>> =
        std::sync::OnceLock::new();
    DEVICES.get_or_init(Default::default)
}

fn device_address(mirror: &GpuMirrorHandle) -> usize {
    Arc::as_ptr(&mirror.store().device_arc()) as usize
}

/// The tiling of `mirror`'s device, made (with its pool) on the first call.
pub fn device_for(mirror: &GpuMirrorHandle) -> Result<Arc<Mutex<TileDevice>>, String> {
    let address = device_address(mirror);
    let mut table = devices()
        .lock()
        .map_err(|_| "the tile device table is poisoned".to_string())?;
    // A device that was dropped may have had its address reused: a pool of another device is
    // not this one's. The pool keeps its device alive, so the address is only reused once the pool is gone.
    if let Some(device) = table.get(&address) {
        return Ok(device.clone());
    }
    let policy = crate::texture_policy::current();
    let device = TileDevice::new(mirror.store().device_arc(), &policy)
        .map_err(|error| format!("the tile pool could not be made: {error:?}"))?;
    let device = Arc::new(Mutex::new(device));
    table.insert(address, device.clone());
    Ok(device)
}

/// The tiled textures of every device in this copy of the crate, summed: all zeros with none.
pub fn stats() -> TileStats {
    let pools: Vec<_> = match devices().lock() {
        Ok(table) => table.values().cloned().collect(),
        Err(_) => Vec::new(),
    };
    let mut total = TileStats::default();
    for device in pools {
        if let Ok(device) = device.lock() {
            total.add(&device.stats());
        }
    }
    total
}

/// Whether any device has tile reads out or pages still to write: frames are needed for them to
/// arrive, so a viewport must not go idle.
pub fn loading() -> bool {
    let Ok(table) = devices().lock() else {
        return false;
    };
    table.values().any(|device| {
        device
            .lock()
            .is_ok_and(|device| device.outstanding > 0 || device.pool.pages_pending() > 0)
    })
}

/// Once a frame, for the scene of `mirror`: places the finished tile reads, writes them within the
/// upload budget and sends the loader the next ones. Free when the device has no tiled texture.
pub fn advance(mirror: &GpuMirrorHandle) {
    let address = device_address(mirror);
    let device = match devices().lock() {
        Ok(table) => table.get(&address).cloned(),
        Err(_) => None,
    };
    let Some(device) = device else {
        return;
    };
    let policy = crate::texture_policy::current();
    let budget = UploadBudget {
        bytes: if policy.texture_upload_budget_kb == 0 {
            usize::MAX
        } else {
            policy.texture_upload_budget_kb as usize * 1024
        },
        time: (policy.texture_upload_budget_ms > 0)
            .then(|| std::time::Duration::from_millis(policy.texture_upload_budget_ms)),
    };
    let Ok(mut device) = device.lock() else {
        return;
    };
    device.apply_policy(&policy);
    if device.texture_count() == 0
        && device.wanted_count() == 0
        && device.outstanding == 0
        && device.ready.is_empty()
    {
        return;
    }
    let now = clock_ms();
    if device.last_advance_ms == Some(now) {
        return;
    }
    device.last_advance_ms = Some(now);
    device.advance(mirror.queue(), budget, now);
}

/// The tiles the shading frames wanted, as the page-table words their feedback read (the words of
/// [`pulsar_scenedb::gpu::tile_pool::requested_words`]): requests them of the device's pool as
/// [`TileDevice::request_tiles`] does, on the tile clock. Free when the device has no tiled texture.
pub fn submit_requests(mirror: &GpuMirrorHandle, words: &[u32]) -> RequestReport {
    let address = device_address(mirror);
    let device = match devices().lock() {
        Ok(table) => table.get(&address).cloned(),
        Err(_) => None,
    };
    let Some(device) = device else {
        return RequestReport::default();
    };
    let Ok(mut device) = device.lock() else {
        return RequestReport::default();
    };
    device.request_words(words, clock_ms())
}

/// Which of the page-table words `words` of `mirror`'s device name a tile that is resident now
/// ([`TileDevice::is_word_resident`]): what a reader that must not read a coarser parent (an
/// offline bake) checks.
pub fn resident_words(
    mirror: &GpuMirrorHandle,
    words: impl IntoIterator<Item = u32>,
) -> std::collections::HashSet<u32> {
    with_device(mirror, |device| {
        words
            .into_iter()
            .filter(|&word| device.is_word_resident(word))
            .collect()
    })
    .unwrap_or_default()
}

/// Whether a tiled texture of `mirror`'s device still waits for its smallest levels
/// ([`TileDevice::tails_pending`]). False with no tiled texture.
pub fn tails_pending(mirror: &GpuMirrorHandle) -> bool {
    with_device(mirror, |device| device.tails_pending()).unwrap_or(false)
}

/// `read` of the tiling of `mirror`'s device, if it has one.
fn with_device<T>(mirror: &GpuMirrorHandle, read: impl FnOnce(&TileDevice) -> T) -> Option<T> {
    let device = devices()
        .lock()
        .ok()?
        .get(&device_address(mirror))
        .cloned()?;
    let device = device.lock().ok()?;
    Some(read(&device))
}

/// How many page-table words of `mirror's` device a tile request bitmap has to cover now (0 with no tiled
/// texture): the host copies and resets that prefix of the bitmap each measured frame.
pub fn table_words_in_use(mirror: &GpuMirrorHandle) -> u32 {
    let address = device_address(mirror);
    let device = match devices().lock() {
        Ok(table) => table.get(&address).cloned(),
        Err(_) => None,
    };
    device
        .and_then(|device| device.lock().ok().map(|device| device.table_words_in_use()))
        .unwrap_or(0)
}

/// Milliseconds on the tile clock (monotonic, from the first use).
pub fn clock_ms() -> u64 {
    static START: std::sync::OnceLock<crate::clock::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(crate::clock::Instant::now)
        .elapsed()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A level whose every block holds its own coordinates, so a page's contents say where each
    /// of its blocks came from.
    struct Coordinates {
        /// Per level, blocks wide and high.
        levels: Vec<(u32, u32)>,
        block: BlockFormat,
    }

    impl Coordinates {
        fn new(width: u32, height: u32, block: BlockFormat) -> Self {
            let count = crate::cooked_texture::mip_level_count(width, height);
            let levels = (0..count)
                .map(|level| {
                    (
                        ((width >> level).max(1)).div_ceil(block.dim),
                        ((height >> level).max(1)).div_ceil(block.dim),
                    )
                })
                .collect();
            Self { levels, block }
        }

        /// What block `(x, y)` of `level` holds.
        fn block(&self, level: u32, x: u32, y: u32) -> Vec<u8> {
            let mut bytes = vec![0u8; self.block.bytes];
            bytes[0] = level as u8;
            bytes[1] = (x & 0xFF) as u8;
            bytes[2] = (x >> 8) as u8;
            bytes[3] = (y & 0xFF) as u8;
            if self.block.bytes > 4 {
                bytes[4] = (y >> 8) as u8;
            }
            bytes
        }
    }

    impl LevelReader for Coordinates {
        fn read_ranges(&self, level: u32, ranges: &[(u64, usize)]) -> Result<Vec<Vec<u8>>, String> {
            let (bw, _) = self.levels[level as usize];
            Ok(ranges
                .iter()
                .map(|&(offset, length)| {
                    let first = offset as usize / self.block.bytes;
                    (0..length / self.block.bytes)
                        .flat_map(|i| {
                            let at = (first + i) as u32;
                            self.block(level, at % bw, at / bw)
                        })
                        .collect()
                })
                .collect())
        }
    }

    fn block_of(page: &[u8], side: u32, block: BlockFormat, x: u32, y: u32) -> &[u8] {
        let at = (y * side + x) as usize * block.bytes;
        &page[at..at + block.bytes]
    }

    #[test]
    fn a_tile_page_is_its_blocks_and_a_wrapped_border_for_both_formats() {
        for block in [
            BlockFormat::of(CookFormat::Bc7).unwrap(),
            BlockFormat::of(CookFormat::Rgba8).unwrap(),
        ] {
            let layout = TileLayout::new(512, 256).unwrap();
            let reader = Coordinates::new(512, 256, block);
            let side = block.page_blocks();
            let border = TILE_BORDER / block.dim;
            let per_tile = TILE_CONTENT / block.dim;
            let (bw, bh) = (512 / block.dim, 256 / block.dim);
            for (tx, ty) in [(0, 0), (3, 1), (2, 0)] {
                let page = tile_page(&reader, block, &layout, 0, tx, ty).unwrap();
                assert_eq!(page.len(), block.page_bytes());
                for j in 0..side {
                    for i in 0..side {
                        let sx = (tx * per_tile + i + bw - border) % bw;
                        let sy = (ty * per_tile + j + bh - border) % bh;
                        assert_eq!(
                            block_of(&page, side, block, i, j),
                            reader.block(0, sx, sy).as_slice(),
                            "{block:?} tile {tx},{ty} block {i},{j}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_level_smaller_than_a_page_is_repeated_over_it() {
        let block = BlockFormat::of(CookFormat::Bc7).unwrap();
        // 512x256 -> level 2 is 128x64: one tile in x, and 16 blocks high: the page repeats it.
        let layout = TileLayout::new(512, 256).unwrap();
        let reader = Coordinates::new(512, 256, block);
        let page = tile_page(&reader, block, &layout, 2, 0, 0).unwrap();
        let side = block.page_blocks();
        let (bw, bh) = (32u32, 16u32);
        for j in 0..side {
            for i in 0..side {
                let (sx, sy) = ((i + bw - 1) % bw, (j + bh - 1) % bh);
                assert_eq!(
                    block_of(&page, side, block, i, j),
                    reader.block(2, sx, sy).as_slice(),
                    "block {i},{j}"
                );
            }
        }
    }

    #[test]
    fn the_micro_page_holds_every_small_level_in_its_rectangle_with_its_border() {
        for block in [
            BlockFormat::of(CookFormat::Bc7).unwrap(),
            BlockFormat::of(CookFormat::Rgba8).unwrap(),
        ] {
            let layout = TileLayout::new(1024, 512).unwrap();
            assert_eq!(
                layout.own_levels, 4,
                "1024x512, 512x256, 256x128, 128x64 have pages"
            );
            let reader = Coordinates::new(1024, 512, block);
            let page = micro_page(&reader, block, &layout).unwrap();
            let side = block.page_blocks();
            let mut covered = 0;
            for level in layout.own_levels..=layout.last_level {
                let (w, h) = layout.level_size(level);
                let (rx, ry, size) = micro_rect(w.max(h)).unwrap();
                let (bw, bh) = (w.div_ceil(block.dim), h.div_ceil(block.dim));
                let border = TILE_BORDER / block.dim;
                for j in 0..size / block.dim {
                    for i in 0..size / block.dim {
                        let (sx, sy) = ((i + bw * 8 - border) % bw, (j + bh * 8 - border) % bh);
                        let at =
                            block_of(&page, side, block, rx / block.dim + i, ry / block.dim + j);
                        assert_eq!(
                            at,
                            reader.block(level, sx, sy).as_slice(),
                            "{block:?} level {level} block {i},{j}"
                        );
                        covered += 1;
                    }
                }
            }
            assert!(covered > 0);
        }
    }

    #[test]
    fn who_takes_the_tiled_path() {
        let with = wgpu::Features::TEXTURE_BINDING_ARRAY
            | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
        let arrays = helio_core::TEXTURE_BINDING_ARRAYS;
        // A device that binds arrays: only what a group asks for, and only large textures.
        assert!(helio_core::texture_table_uses_binding_arrays(arrays));
        assert!(
            !takes_tiled_path(arrays, false, (4096, 4096), 256),
            "no key, no tiling"
        );
        assert!(takes_tiled_path(arrays, true, (4096, 4096), 256));
        assert!(takes_tiled_path(arrays, true, (256, 256), 256));
        assert!(
            !takes_tiled_path(arrays, true, (128, 128), 256),
            "under the minimum size"
        );
        assert!(
            !takes_tiled_path(arrays, true, (4000, 4000), 256),
            "not a power of two"
        );
        assert!(
            !takes_tiled_path(arrays, true, (4096, 128), 256),
            "an aspect of 32 to 1 has no coarse tail"
        );
        assert!(takes_tiled_path(arrays, true, (4096, 256), 256));
        // A device without them tiles every texture that can be, whatever the key.
        assert!(!helio_core::texture_table_uses_binding_arrays(
            wgpu::Features::empty()
        ));
        assert!(!helio_core::texture_table_uses_binding_arrays(
            with & wgpu::Features::TEXTURE_BINDING_ARRAY
        ));
        for features in [
            wgpu::Features::empty(),
            wgpu::Features::TEXTURE_BINDING_ARRAY,
        ] {
            assert!(
                takes_tiled_path(features, false, (64, 64), 256),
                "forced, whatever the size"
            );
            assert!(takes_tiled_path(features, false, (4096, 4096), 256));
            assert!(
                !takes_tiled_path(features, false, (100, 64), 256),
                "a side that is not a power of two stays whole"
            );
        }
    }

    #[test]
    fn block_formats_and_the_pool_format() {
        assert_eq!(
            BlockFormat::of(CookFormat::Bc7).unwrap().page_bytes(),
            18_496
        );
        assert_eq!(
            BlockFormat::of(CookFormat::Rgba8).unwrap().page_bytes(),
            73_984
        );
        assert_eq!(BlockFormat::of(CookFormat::Bc5), None);
        assert_eq!(pool_format(wgpu::Features::empty()), CookFormat::Rgba8);
        assert_eq!(
            pool_format(wgpu::Features::TEXTURE_COMPRESSION_BC),
            CookFormat::Bc7
        );
    }
}
