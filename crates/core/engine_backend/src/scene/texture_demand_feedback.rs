//! Texture demand feedback: the host half of per-texture mip demand.
//!
//! Shaders that read the scene's texture table record, for each slot, the finest
//! mip any pixel read (a buffer of one `atomic<u32>` per slot, lowered with
//! `atomicMin`; its owner is the plugin whose shaders write it, and it encodes
//! the words, see [`DemandEncoding`]). This module is everything the engine does
//! The owner writes the buffer from feedback passes that run on some frames only
//! (`helio_mats::feedback::PERIOD`) and says which: it copies and resets once per
//! measured frame, so an idle frame is never read as "nothing is needed".
//!
//! with such a buffer, and it knows neither the plugin nor the shaders:
//!
//! 1. each frame, before the frame draws, [`TextureDemandFeedback::record`]
//!    copies the buffer (the previous frame's, whole) into a [`ReadbackRing`]
//!    slot and resets it for the frame about to draw; the copy is skipped, and
//!    the buffer left to accumulate (a minimum only gets finer), while every
//!    ring slot is still in flight;
//! 2. [`TextureDemandFeedback::after_submit`] starts mapping what was recorded;
//! 3. [`TextureDemandFeedback::poll`] hands the newest finished copy to
//!    [`decode_demand`] (O(slots), no allocation after the first frame) and the
//!    result to [`helio_component::texture_demand::submit`].
//!
//! Nothing blocks: a copy is read only after its map callback fired, a few
//! frames behind the frame it measured.
//!
//! A word names a slot, and a slot can be given to another texture while the copy
//! is in flight, so what each slot held when the copy was recorded
//! ([`SlotState`]) travels with the copy: its first word is a tag the matching
//! snapshot is found by.
//!
//! How others do it: Unreal's texture streaming reads view-dependent
//! "wanted mips" on the CPU from primitive bounds (a CPU estimate, which
//! over-requests hidden objects) and, for virtual textures, a low-resolution
//! feedback buffer read back a few frames late (the page requests of
//! `FVirtualTextureSystem`), as this does for plain textures; id Tech's
//! MegaTexture and Granite's streaming take the same GPU-feedback route.

use std::collections::VecDeque;

use helio_component::texture_demand::{self, DemandEntry, DemandReport};
use pulsar_scenedb::gpu::GpuMirrorHandle;

use crate::gpu::ReadbackRing;

/// Ring slots: a copy finishes about two frames after it is recorded.
pub const DEMAND_RING: usize = 3;

/// How the shaders encode a slot's word: the buffer's owner's ABI.
///
/// A word is `unseen` while no pixel read the slot; otherwise it is
/// `level + bias`, where `level` counts from the first level the slot's texture
/// has resident (negative: the footprint wants a finer level than is resident).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemandEncoding {
    pub unseen: u32,
    pub bias: i32,
}

pub use texture_demand::SlotState;

/// Turns the words of one copy into the entries to submit.
///
/// `words[0]` is the copy's tag (skipped); `words[1 + slot]` is slot's word.
/// `slots[slot]` is what the slot held while the words were written (its state when the buffer was last reset): a slot
/// that held no texture, or whose word is unseen, produces nothing. The level is
/// `first_level + (word - bias)`, clamped to the chain (finer than level 0 is 0).
/// A slot that was not resident (it showed the 1 by 1 fallback: vacated, or its
/// first upload not whole) measured its footprint against the fallback, which
/// says nothing about a level: it produces the coarsest request (`u8::MAX`, which
/// the policy clamps to the texture's floor), so a view still naming the texture
/// brings it back and never asks for more than the floor from a measurement it
/// cannot trust.
/// `out` is cleared first.
pub fn decode_demand(
    words: &[u32],
    encoding: DemandEncoding,
    slots: &[Option<SlotState>],
    out: &mut Vec<DemandEntry>,
) {
    out.clear();
    for (slot, (word, state)) in words.iter().skip(1).zip(slots).enumerate() {
        if *word == encoding.unseen {
            continue;
        }
        let Some(state) = state else { continue };
        if !state.resident {
            out.push(DemandEntry {
                slot: slot as u32,
                generation: state.generation,
                needed_mip: u8::MAX,
            });
            continue;
        }
        let level = i64::from(state.first_level) + i64::from(*word) - i64::from(encoding.bias);
        out.push(DemandEntry {
            slot: slot as u32,
            generation: state.generation,
            needed_mip: level.clamp(0, i64::from(u8::MAX)) as u8,
        });
    }
}

/// The snapshot of a copy that is in flight.
struct InFlight {
    tag: u32,
    slots: Vec<Option<SlotState>>,
}

/// The host half of one demand buffer ([module docs](self)). One per buffer;
/// a renderer owns one.
pub struct TextureDemandFeedback {
    label: &'static str,
    encoding: DemandEncoding,
    ring: ReadbackRing,
    /// The copies the ring holds ([`DEMAND_RING`] by default).
    ring_depth: usize,
    /// The buffer's initial value (every word `unseen`), the source of the
    /// reset; sized to the demand buffer.
    reset: Option<wgpu::Buffer>,
    /// `[tag, words...]`: what the ring copies, so a copy carries its tag.
    staged: Option<wgpu::Buffer>,
    next_tag: u32,
    in_flight: VecDeque<InFlight>,
    /// What each slot held when the buffer was last reset: the state the words
    /// now in it were written under (a slot whose state changed since a skipped
    /// copy is `None`: its words are of two textures).
    pending: Vec<Option<SlotState>>,
    /// The slots' state now, read once per frame (reused).
    now: Vec<Option<SlotState>>,
    /// Snapshot vectors handed back by [`Self::poll`] (reused).
    spare: Vec<Vec<Option<SlotState>>>,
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
            reset: None,
            staged: None,
            next_tag: 1,
            in_flight: VecDeque::new(),
            pending: Vec::new(),
            now: Vec::new(),
            spare: Vec::new(),
            decoded: Vec::new(),
            scratch: Vec::new(),
        }
    }

    /// Records the copy of `demand`'s first `slots` words and the reset of the
    /// whole buffer into `encoder`: call it before the frame that writes the
    /// buffer is recorded or submitted, and [`Self::after_submit`] once
    /// `encoder` is.
    ///
    /// What each slot holds (`mirror`'s residency, one batched read) is taken
    /// at the reset, not at the copy: the words are written by the frame that
    /// follows the reset, under the textures the slots hold then, and a copy a
    /// frame later must be read with those, not with what an upload since has
    /// made of them.
    ///
    /// Returns whether the copy was recorded. When every ring slot is still in
    /// flight nothing is: not the copy and not the reset, so the words keep
    /// accumulating and none is lost.
    pub fn record(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        demand: &wgpu::Buffer,
        slots: u32,
        mirror: &GpuMirrorHandle,
    ) -> bool {
        let bytes = demand.size();
        let slots = u64::from(slots).min(bytes / 4) as u32;
        if slots == 0 {
            return false;
        }
        texture_demand::slot_states(mirror, 0..slots, &mut self.now);
        if !self.ring.has_free_slot() {
            // The buffer keeps accumulating: a slot that changed since the last
            // reset has words of two textures, and none is attributed.
            for (kept, now) in self.pending.iter_mut().zip(&self.now) {
                if *kept != *now {
                    *kept = None;
                }
            }
            return false;
        }
        if self
            .reset
            .as_ref()
            .is_none_or(|buffer| buffer.size() != bytes)
        {
            self.reset = Some(self.make_reset(device, bytes));
        }
        let staged_bytes = 4 + bytes;
        if self
            .staged
            .as_ref()
            .is_none_or(|buffer| buffer.size() != staged_bytes)
        {
            self.staged = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: staged_bytes,
                usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let (reset, staged) = (
            self.reset.as_ref().expect("made above"),
            self.staged.as_ref().expect("made above"),
        );
        let tag = self.next_tag;
        // Written before this encoder's commands run, read by this encoder's
        // copy and by no earlier submission still in flight (queue order).
        queue.write_buffer(staged, 0, &tag.to_le_bytes());
        let words = 4 * u64::from(slots);
        encoder.copy_buffer_to_buffer(demand, 0, staged, 4, words);
        let copied = self.ring.copy(device, encoder, staged, 4 + words);
        debug_assert!(copied, "a free ring slot was found above");
        // Reset after the copy: the encoder runs in order.
        encoder.copy_buffer_to_buffer(reset, 0, demand, 0, bytes);
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        // The copy keeps the state its words were written under; the words the
        // reset starts are written under the state now.
        let fresh = self.spare.pop().unwrap_or_default();
        let written_under = std::mem::replace(&mut self.pending, fresh);
        self.pending.clear();
        self.pending.extend_from_slice(&self.now);
        self.in_flight.push_back(InFlight {
            tag,
            slots: written_under,
        });
        // More than the ring holds can never be read.
        while self.in_flight.len() > self.ring_depth + 1 {
            if let Some(old) = self.in_flight.pop_front() {
                self.spare.push(old.slots);
            }
        }
        true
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
    }

    /// The newest finished copy, decoded: the entries to submit. `None` while
    /// none has finished (or its snapshot is gone). The slice is valid until
    /// the next call.
    pub fn poll(&mut self) -> Option<&[DemandEntry]> {
        let encoding = self.encoding;
        let in_flight = &mut self.in_flight;
        let spare = &mut self.spare;
        let decoded = &mut self.decoded;
        let scratch = &mut self.scratch;
        self.ring.read_latest(|bytes| {
            let tag = bytes
                .get(..4)
                .map(|tag| u32::from_le_bytes(tag.try_into().expect("4 bytes")))?;
            // The copy's snapshot, and the older ones, which will not be read.
            let position = in_flight.iter().position(|copy| copy.tag == tag)?;
            let mut snapshot = None;
            for old in in_flight.drain(..=position) {
                if let Some(previous) = snapshot.replace(old) {
                    spare.push(previous.slots);
                }
            }
            let snapshot = snapshot?;
            // `bytes` is `[tag, words...]`; unaligned in a mapped range.
            scratch.clear();
            scratch.extend(
                bytes
                    .chunks_exact(4)
                    .map(|word| u32::from_le_bytes(word.try_into().expect("4 bytes"))),
            );
            decode_demand(scratch, encoding, &snapshot.slots, decoded);
            Some(())
        })??;
        Some(&self.decoded)
    }

    /// [`Self::poll`], then the result handed to the residency
    /// ([`texture_demand::submit`]).
    pub fn poll_and_submit(&mut self, mirror: &GpuMirrorHandle) -> Option<DemandReport> {
        let entries = self.poll()?;
        Some(texture_demand::submit(mirror, entries))
    }

    /// Buffers the ring made (the most is the ring depth).
    pub fn ring_buffers(&self) -> u64 {
        self.ring.created()
    }
}

/// How many texture slots the mirror's store has handed out (what a copy of the
/// demand buffer needs to cover).
pub fn live_slots(mirror: &GpuMirrorHandle) -> u32 {
    mirror
        .texture_store()
        .and_then(|store| store.read().ok().map(|store| store.slot_count()))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENCODING: DemandEncoding = DemandEncoding {
        unseen: u32::MAX,
        bias: 16,
    };

    fn state(generation: u32, first_level: u8) -> Option<SlotState> {
        Some(SlotState {
            generation,
            first_level: first_level.into(),
            resident: true,
        })
    }

    #[test]
    fn the_ring_is_three_deep_unless_its_owner_asks_for_another_depth() {
        assert_eq!(DEMAND_RING, 3);
        assert_eq!(TextureDemandFeedback::new("a", ENCODING).ring_depth, 3);
        for (asked, held) in [(0, 1), (1, 1), (2, 2), (8, 8), (64, 64)] {
            let feedback = TextureDemandFeedback::with_ring_depth("a", ENCODING, asked);
            assert_eq!(feedback.ring_depth, held, "asked for {asked}");
        }
    }

    #[test]
    fn a_slot_showing_the_fallback_is_named_at_the_coarsest_level_not_at_a_footprint_of_one_texel() {
        let mut out = Vec::new();
        let waiting = Some(SlotState {
            generation: 5,
            first_level: 2,
            resident: false,
        });
        // The word is what a 1 by 1 view measures: far below level 0.
        decode_demand(&words(&[0]), ENCODING, &[waiting], &mut out);
        assert_eq!(
            out,
            vec![DemandEntry {
                slot: 0,
                generation: 5,
                needed_mip: u8::MAX
            }]
        );
        // Nothing measured, nothing asked.
        decode_demand(&words(&[u32::MAX]), ENCODING, &[waiting], &mut out);
        assert!(out.is_empty());
    }

    /// `[tag, slot 0, slot 1, ...]`.
    fn words(slots: &[u32]) -> Vec<u32> {
        std::iter::once(7).chain(slots.iter().copied()).collect()
    }

    #[test]
    fn unseen_slots_and_slots_without_a_texture_produce_nothing() {
        let mut out = vec![DemandEntry {
            slot: 99,
            generation: 0,
            needed_mip: 0,
        }];
        decode_demand(
            &words(&[u32::MAX, 17, 18, u32::MAX]),
            ENCODING,
            &[state(1, 0), None, state(3, 0), state(4, 0)],
            &mut out,
        );
        // Slot 0 unseen, slot 1 held nothing when recorded, slot 3 unseen.
        assert_eq!(
            out,
            vec![DemandEntry {
                slot: 2,
                generation: 3,
                needed_mip: 2
            }]
        );
    }

    #[test]
    fn a_word_is_the_level_from_the_resident_first_level() {
        let mut out = Vec::new();
        decode_demand(
            // Level 0, 3 and 5 from the first resident level.
            &words(&[16, 19, 21]),
            ENCODING,
            &[state(1, 0), state(1, 2), state(9, 4)],
            &mut out,
        );
        let mips: Vec<u8> = out.iter().map(|entry| entry.needed_mip).collect();
        // A trimmed texture's level 0 is its first resident level in the chain.
        assert_eq!(mips, vec![0, 5, 9]);
        assert_eq!(out[2].generation, 9);
    }

    #[test]
    fn finer_than_resident_is_representable_and_clamps_to_the_chain() {
        let mut out = Vec::new();
        decode_demand(
            // Three levels finer than resident; sixteen finer (the most).
            &words(&[13, 0]),
            ENCODING,
            &[state(1, 5), state(1, 5)],
            &mut out,
        );
        // Resident from level 5: 3 finer is level 2; 16 finer is below 0.
        assert_eq!(out[0].needed_mip, 2);
        assert_eq!(out[1].needed_mip, 0);
    }

    #[test]
    fn slots_past_the_snapshot_or_the_copy_are_ignored() {
        let mut out = Vec::new();
        // Four words, a snapshot of two slots; and the other way round.
        decode_demand(
            &words(&[16, 16, 16, 16]),
            ENCODING,
            &[state(1, 0), state(1, 0)],
            &mut out,
        );
        assert_eq!(out.len(), 2);
        decode_demand(
            &words(&[16]),
            ENCODING,
            &[state(1, 0), state(1, 0)],
            &mut out,
        );
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn a_huge_word_cannot_overflow_the_level() {
        let mut out = Vec::new();
        decode_demand(
            &words(&[u32::MAX - 1]),
            ENCODING,
            &[state(1, 200)],
            &mut out,
        );
        assert_eq!(out[0].needed_mip, u8::MAX);
    }
}
