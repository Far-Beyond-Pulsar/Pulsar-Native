//! Texture demand feedback: the host half of per-texture mip demand.
//!
//! Shaders that read the scene's texture table record, for each texture, the finest
//! mip any pixel read: a buffer of one `atomic<u32>` per virtual id of the scene's
//! texture store (the id of the handle a material row holds), lowered with `atomicMin`.
//! Its owner is the plugin whose shaders write it, and it encodes the words, see
//! [`DemandEncoding`]. This module is everything the engine does with such a buffer,
//! and it knows neither the plugin nor the shaders. The owner writes the buffer from
//! feedback passes that run on some frames only and says which (a frame is measured
//! only when a pass drew): the caller copies and resets once per measured frame, so
//! an idle frame is never read as "nothing is needed", and submits nothing for it,
//! which keeps the residency's feedback clock still.
//!
//! 1. each frame, before the frame draws, [`TextureDemandFeedback::record`]
//!    copies the buffer (the previous frame's, whole) into a [`ReadbackRing`]
//!    slot and resets it for the frame about to draw; the copy is skipped, and
//!    the buffer left to accumulate (a minimum only gets finer), while every
//!    ring slot is still in flight;
//! 2. [`TextureDemandFeedback::after_submit`] starts mapping what was recorded;
//! 3. [`TextureDemandFeedback::poll`] hands the newest finished copy to
//!    [`decode_demand`] (O(ids), no allocation after the first frame) and the
//!    result to [`helio_component::texture_demand::submit`].
//!
//! Nothing blocks: a copy is read only after its map callback fired, a few
//! frames behind the frame it measured.
//!
//! A word names an id and holds an **absolute** level (counted in the texture's whole
//! chain: the shader adds the first level the texture holds when it reads), so nothing
//! about the texture at the time of the measurement travels with the copy: not which
//! physical slot it was in, not which levels it held. A texture that gave its video
//! memory back is named by id like any other (the shader writes the word
//! [`DemandEncoding::vacant`] for it), which is what lets a view that still shows it
//! revive it. An id is not handed to another texture until the store's quarantine has
//! passed, which its owner sets over this ring's latency
//! (`TextureStore::set_id_quarantine`), so a word is never read for the wrong texture.
//!
//! How others do it: another engine's texture streaming reads view-dependent
//! "wanted mips" on the CPU from primitive bounds (a CPU estimate, which
//! over-requests hidden objects) and, for virtual textures, a low-resolution
//! feedback buffer read back a few frames late (the page requests of
//! `FVirtualTextureSystem`), as this does for plain textures; id Tech's
//! MegaTexture and Granite's streaming take the same GPU-feedback route.

use helio_component::texture_demand::{self, DemandEntry, DemandReport};
use pulsar_scenedb::gpu::GpuMirrorHandle;

use crate::gpu::ReadbackRing;

/// Ring slots: a copy finishes about two frames after it is recorded.
pub const DEMAND_RING: usize = 3;

/// How the shaders encode an id's word: the buffer's owner's ABI.
///
/// A word is `unseen` while no pixel read the id; `vacant` when a pixel read it while
/// the texture held no video memory (a footprint measured against the 1 by 1 fallback
/// says nothing about a level; the view still names the texture); otherwise
/// `level + bias`, where `level` counts in the texture's whole chain (0 the finest;
/// negative: the footprint wants a finer level than the chain has).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemandEncoding {
    pub unseen: u32,
    pub vacant: u32,
    pub bias: i32,
}

/// Turns the words of one copy into the entries to submit.
///
/// `words[id]` is id `id`'s word (id 0 is the fallback and is skipped). An unseen
/// word produces nothing; a vacant one produces the coarsest request (`u8::MAX`,
/// which the policy clamps to the texture's floor), so a view still naming a texture
/// without video memory brings it back and never asks for more than the floor from a
/// measurement it cannot trust; any other word is the level `word - bias`, clamped to
/// the chain (finer than level 0 is 0). `out` is cleared first.
pub fn decode_demand(words: &[u32], encoding: DemandEncoding, out: &mut Vec<DemandEntry>) {
    out.clear();
    for (id, word) in words.iter().enumerate().skip(1) {
        if *word == encoding.unseen {
            continue;
        }
        let needed_mip = if *word == encoding.vacant {
            u8::MAX
        } else {
            (i64::from(*word) - i64::from(encoding.bias)).clamp(0, i64::from(u8::MAX)) as u8
        };
        out.push(DemandEntry {
            id: id as u32,
            needed_mip,
        });
    }
}

/// The tile request bitmap a demand buffer carries after its id words ([module docs](self)): where it starts and
/// how much of it is in use.
///
/// A texture pool's page-table words are numbered from 0, so the part of the bitmap a pool can have set is its
/// prefix up to the highest block it handed out: only that is copied and reset each measured frame, so the
/// cost follows the tiled textures there are, not the table's largest size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRegion {
    /// Byte offset of the bitmap in the demand buffer (the id words are before it).
    pub offset: u64,
    /// Words of the bitmap to copy and reset (a prefix; at most the bitmap's size).
    pub words: u32,
}

/// The host half of one demand buffer ([module docs](self)). One per buffer;
/// a renderer owns one.
pub struct TextureDemandFeedback {
    label: &'static str,
    encoding: DemandEncoding,
    ring: ReadbackRing,
    /// The tile request bitmap's copies, a ring of the same depth (made on the first measured frame that has a
    /// region; the id words and the bitmap are separate because the bitmap is a prefix far from the id words).
    tile_ring: Option<ReadbackRing>,
    /// The requested table words of the newest finished copy, reused.
    tile_words: Vec<u32>,
    /// The bitmap words of that copy, reused.
    tile_scratch: Vec<u32>,
    /// The most bitmap words ever reset: a block a pool freed and gave again may have bits set from before,
    /// so a reset covers every word a pool has ever used.
    tile_reset_words: u32,
    /// The copies the ring holds ([`DEMAND_RING`] by default).
    ring_depth: usize,
    /// The buffer's initial value (every word `unseen`), the source of the
    /// reset; sized to the demand buffer.
    reset: Option<wgpu::Buffer>,
    decoded: Vec<DemandEntry>,
    /// The copy's words (a mapped range is bytes), reused.
    scratch: Vec<u32>,
}

impl TextureDemandFeedback {
    pub fn new(label: &'static str, encoding: DemandEncoding) -> Self {
        Self::with_ring_depth(label, encoding, DEMAND_RING)
    }

    /// [`Self::new`] with a ring of `depth` copies (at least 1) instead of
    /// [`DEMAND_RING`]: the owner of the buffer reads it from its project setting
    /// (`materials` readback ring depth). A deeper ring reads later and loses
    /// fewer measurements to a slow map; a shallower one reads sooner.
    pub fn with_ring_depth(label: &'static str, encoding: DemandEncoding, depth: usize) -> Self {
        let depth = depth.max(1);
        Self {
            label,
            encoding,
            ring_depth: depth,
            ring: ReadbackRing::new(label, depth),
            tile_ring: None,
            tile_words: Vec::new(),
            tile_scratch: Vec::new(),
            tile_reset_words: 0,
            reset: None,
            decoded: Vec::new(),
            scratch: Vec::new(),
        }
    }

    /// Records the copy of `demand`'s first `ids` words and the reset of the whole
    /// buffer into `encoder`: call it before the frame that writes the buffer is
    /// recorded or submitted, and [`Self::after_submit`] once `encoder` is.
    ///
    /// Returns whether the copy was recorded. When every ring slot is still in
    /// flight nothing is: not the copy and not the reset, so the words keep
    /// accumulating and none is lost.
    pub fn record(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        demand: &wgpu::Buffer,
        ids: u32,
    ) -> bool {
        self.record_with_tiles(device, encoder, demand, ids, None)
    }

    /// [`Self::record`] for a buffer that carries a tile request bitmap after its id words (`tiles`): the id words
    /// are the buffer before the bitmap, and the bitmap's prefix is copied into a ring of its own and reset to
    /// all ones. A frame whose bitmap ring is full keeps accumulating the bitmap (a bit only gets set) while its
    /// id words are read as usual.
    pub fn record_with_tiles(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        demand: &wgpu::Buffer,
        ids: u32,
        tiles: Option<TileRegion>,
    ) -> bool {
        let bytes = demand.size();
        let id_bytes = tiles.map_or(bytes, |region| region.offset.min(bytes));
        let ids = u64::from(ids).min(id_bytes / 4) as u32;
        if ids == 0 || !self.ring.has_free_slot() {
            return false;
        }
        if self
            .reset
            .as_ref()
            .is_none_or(|buffer| buffer.size() != bytes)
        {
            self.reset = Some(self.make_reset(device, bytes));
        }
        let reset = self.reset.as_ref().expect("made above");
        let copied = self.ring.copy(device, encoder, demand, 4 * u64::from(ids));
        debug_assert!(copied, "a free ring slot was found above");
        // Reset after the copy: the encoder runs in order.
        encoder.copy_buffer_to_buffer(reset, 0, demand, 0, id_bytes);
        if let Some(region) = tiles {
            self.record_tiles(device, encoder, demand, region);
        }
        true
    }

    fn record_tiles(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        demand: &wgpu::Buffer,
        region: TileRegion,
    ) {
        let depth = self.ring_depth;
        let label = self.label;
        let available =
            (demand.size().saturating_sub(region.offset) / 4).min(u64::from(u32::MAX)) as u32;
        // Every word a pool has used so far, not only now: a freed block given again held bits before.
        self.tile_reset_words = self.tile_reset_words.max(region.words.min(available));
        let words = self.tile_reset_words;
        let ring = self
            .tile_ring
            .get_or_insert_with(|| ReadbackRing::new(label, depth));
        if words == 0 || !ring.has_free_slot() {
            return;
        }
        let bytes = u64::from(words) * 4;
        let copied = ring.copy_range(device, encoder, demand, region.offset, bytes);
        debug_assert!(copied, "a free ring slot was found above");
        if let Some(reset) = self.reset.as_ref() {
            encoder.copy_buffer_to_buffer(reset, 0, demand, region.offset, bytes);
        }
    }

    fn make_reset(&self, device: &wgpu::Device, bytes: u64) -> wgpu::Buffer {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(self.label),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        let words: Vec<u8> = (0..bytes / 4)
            .flat_map(|_| self.encoding.unseen.to_le_bytes())
            .collect();
        buffer
            .slice(..)
            .get_mapped_range_mut()
            .expect("a buffer mapped at creation")
            .copy_from_slice(&words);
        buffer.unmap();
        buffer
    }

    /// Starts mapping the copies recorded; call after `encoder` is submitted.
    pub fn after_submit(&mut self) {
        self.ring.after_submit();
        if let Some(ring) = self.tile_ring.as_mut() {
            ring.after_submit();
        }
    }

    /// The newest finished copy, decoded: the entries to submit. `None` while
    /// none has finished. The slice is valid until the next call.
    pub fn poll(&mut self) -> Option<&[DemandEntry]> {
        let encoding = self.encoding;
        let decoded = &mut self.decoded;
        let scratch = &mut self.scratch;
        self.ring.read_latest(|bytes| {
            // `bytes` is `[words...]`; unaligned in a mapped range.
            scratch.clear();
            scratch.extend(
                bytes
                    .chunks_exact(4)
                    .map(|word| u32::from_le_bytes(word.try_into().expect("4 bytes"))),
            );
            decode_demand(scratch, encoding, decoded);
        })?;
        Some(&self.decoded)
    }

    /// The table words of the tiles the newest finished bitmap copy says were wanted, in increasing order (the
    /// words of the texture pool's page tables: `pulsar_scenedb::gpu::tile_pool::requested_words`). `None` while
    /// no copy has finished. The slice is valid until the next call.
    pub fn poll_tile_requests(&mut self) -> Option<&[u32]> {
        let ring = self.tile_ring.as_mut()?;
        let scratch = &mut self.tile_scratch;
        let words = &mut self.tile_words;
        ring.read_latest(|bytes| {
            scratch.clear();
            scratch.extend(
                bytes
                    .chunks_exact(4)
                    .map(|word| u32::from_le_bytes(word.try_into().expect("4 bytes"))),
            );
            pulsar_scenedb::gpu::tile_pool::requested_words(scratch, words);
        })?;
        Some(&self.tile_words)
    }

    /// [`Self::poll_tile_requests`], then the words handed to the tile residency
    /// ([`helio_component::texture_tiles::submit_requests`]).
    pub fn poll_tile_requests_and_submit(
        &mut self,
        mirror: &GpuMirrorHandle,
    ) -> Option<helio_component::texture_tiles::RequestReport> {
        let words = self.poll_tile_requests()?;
        Some(helio_component::texture_tiles::submit_requests(
            mirror, words,
        ))
    }

    /// [`Self::poll`], then the result handed to the residency
    /// ([`texture_demand::submit`]).
    pub fn poll_and_submit(&mut self, mirror: &GpuMirrorHandle) -> Option<DemandReport> {
        let entries = self.poll()?;
        Some(texture_demand::submit(mirror, entries))
    }

    /// The copies the ring holds.
    pub fn ring_depth(&self) -> usize {
        self.ring_depth
    }

    /// Buffers the ring made (the most is the ring depth).
    pub fn ring_buffers(&self) -> u64 {
        self.ring.created()
    }
}

/// How many virtual ids the mirror's texture store has handed out (what a copy of
/// the demand buffer needs to cover): the id after the highest ever allocated.
pub fn live_ids(mirror: &GpuMirrorHandle) -> u32 {
    mirror
        .texture_store()
        .and_then(|store| store.read().ok().map(|store| store.id_count()))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENCODING: DemandEncoding = DemandEncoding {
        unseen: u32::MAX,
        vacant: u32::MAX - 1,
        bias: 16,
    };

    #[test]
    fn the_ring_is_three_deep_unless_its_owner_asks_for_another_depth() {
        assert_eq!(DEMAND_RING, 3);
        assert_eq!(TextureDemandFeedback::new("a", ENCODING).ring_depth, 3);
        for (asked, held) in [(0, 1), (1, 1), (2, 2), (8, 8), (64, 64)] {
            let feedback = TextureDemandFeedback::with_ring_depth("a", ENCODING, asked);
            assert_eq!(feedback.ring_depth, held, "asked for {asked}");
        }
    }

    /// `[id 0, id 1, id 2, ...]`: id 0 is the fallback and never names a texture.
    fn words(ids: &[u32]) -> Vec<u32> {
        std::iter::once(u32::MAX)
            .chain(ids.iter().copied())
            .collect()
    }

    fn entry(id: u32, needed_mip: u8) -> DemandEntry {
        DemandEntry { id, needed_mip }
    }

    #[test]
    fn a_texture_without_video_memory_that_a_view_names_is_asked_for_at_the_coarsest_level() {
        let mut out = Vec::new();
        // The word the shader writes for a named id with no physical slot.
        decode_demand(&words(&[ENCODING.vacant]), ENCODING, &mut out);
        assert_eq!(out, vec![entry(1, u8::MAX)]);
        // A real measurement of the same id in the same copy wins the `atomicMin`
        // in the shader, so the word is a level, and the level is what is asked.
        decode_demand(&words(&[16 + 2]), ENCODING, &mut out);
        assert_eq!(out, vec![entry(1, 2)]);
    }

    #[test]
    fn unseen_ids_and_the_fallback_produce_nothing() {
        let mut out = vec![entry(99, 0)];
        decode_demand(&words(&[u32::MAX, 17, 18, u32::MAX]), ENCODING, &mut out);
        assert_eq!(out, vec![entry(2, 1), entry(3, 2)]);
        // A word at id 0 is never a texture.
        decode_demand(&[16, u32::MAX], ENCODING, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn a_word_is_the_level_in_the_whole_chain_with_no_snapshot_of_what_was_resident() {
        let mut out = Vec::new();
        // The shader added the first resident level: the word is the chain's level.
        decode_demand(&words(&[16, 21, 25]), ENCODING, &mut out);
        let mips: Vec<u8> = out.iter().map(|entry| entry.needed_mip).collect();
        assert_eq!(mips, vec![0, 5, 9]);
    }

    #[test]
    fn finer_than_the_chain_clamps_to_its_finest_level() {
        let mut out = Vec::new();
        // Three levels finer than level 0 and sixteen finer (the most a word holds).
        decode_demand(&words(&[13, 0]), ENCODING, &mut out);
        assert_eq!(out, vec![entry(1, 0), entry(2, 0)]);
    }

    #[test]
    fn a_huge_word_cannot_overflow_the_level() {
        let mut out = Vec::new();
        decode_demand(&words(&[u32::MAX - 2]), ENCODING, &mut out);
        assert_eq!(out[0].needed_mip, u8::MAX);
    }
}
