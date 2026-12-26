// HyperTK, no upstream counterpart: the AV1 reference frame slots on DPB
// slots, written from the AV1 Bitstream & Decoding Process Specification
// (1.0.0 with Errata 1) 7.20 (reference frame update process), 7.21
// (reference frame loading process) and 7.18.2 (show_existing_frame), and
// the Vulkan specification's DPB slots (VK_KHR_video_decode_av1). The
// specification's text is not in the tree. Owner: video-decode-hevc-av1.
//! The eight reference frame slots (`ref_frame_idx` targets) mapped to the
//! decoder's DPB slots, without Vulkan.
//!
//! Every decoded frame gets a DPB slot no slot references; after the
//! decode, `refresh_frame_flags` points the slots at it (7.20), and a DPB
//! slot is free again once no reference slot names its frame. A hidden
//! frame that may be shown later (`showable_frame`) keeps its output
//! picture (`K`) until `show_existing_frame` takes it or no slot holds the
//! frame any more. The parser's slots and these always agree: the decoder
//! mirrors every refresh, also for frames it skips or fails to decode
//! (their slots become empty).

/// The number of reference frame slots (`NUM_REF_FRAMES`).
pub(crate) const NUM_REF_FRAMES: usize = 8;
/// The reference names per frame (`REFS_PER_FRAME`: LAST_FRAME to
/// ALTREF_FRAME).
pub(crate) const REFS_PER_FRAME: usize = 7;
/// DPB slots the decoder uses: the eight references and the frame being
/// decoded.
pub(crate) const DPB_SLOTS: u32 = NUM_REF_FRAMES as u32 + 1;

/// `referenceNameSlotIndices` and the distinct DPB slots a frame
/// references with their reference information.
pub(crate) type References<I> = ([i32; REFS_PER_FRAME], Vec<(u32, I)>);

/// One decoded frame held by at least one reference slot.
#[derive(Debug)]
pub(crate) struct RefFrame<I, K> {
    /// Unique per decoder.
    pub id: u64,
    /// The DPB slot it was reconstructed into.
    pub dpb_slot: u32,
    /// Its reference information (Vulkan's std reference info).
    pub info: I,
    /// `frame_type == KEY_FRAME`.
    pub key_frame: bool,
    /// Which coded frame it was (`DecodedFrame::decode_index`).
    pub decode_index: u64,
    /// The output picture of a hidden, showable frame not shown yet.
    pub kept: Option<K>,
}

/// What `show_existing_frame` found in a slot.
#[derive(Debug)]
pub(crate) struct Shown<K> {
    /// The kept output picture (`None`: the frame was already shown or is
    /// not showable).
    pub kept: Option<K>,
    /// The frame is a key frame (every slot now holds it).
    pub key_frame: bool,
    /// Its decode index.
    pub decode_index: u64,
}

/// The reference slots and the frames they hold.
#[derive(Debug)]
pub(crate) struct RefSlots<I, K> {
    slots: [Option<u64>; NUM_REF_FRAMES],
    frames: Vec<RefFrame<I, K>>,
}

impl<I, K> Default for RefSlots<I, K> {
    fn default() -> Self {
        RefSlots {
            slots: [None; NUM_REF_FRAMES],
            frames: Vec::new(),
        }
    }
}

impl<I: Copy, K> RefSlots<I, K> {
    /// The frame in reference slot `index`.
    pub(crate) fn frame(&self, index: usize) -> Option<&RefFrame<I, K>> {
        let id = (*self.slots.get(index)?)?;
        self.frames.iter().find(|f| f.id == id)
    }

    /// Frames held (each by one or more slots).
    #[cfg(test)]
    pub(crate) fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Output pictures kept for `show_existing_frame`.
    #[cfg(test)]
    pub(crate) fn kept_count(&self) -> usize {
        self.frames.iter().filter(|f| f.kept.is_some()).count()
    }

    /// The lowest DPB slot below `slots` no held frame occupies.
    pub(crate) fn free_dpb_slot(&self, slots: u32) -> Option<u32> {
        (0..slots).find(|&slot| !self.frames.iter().any(|f| f.dpb_slot == slot))
    }

    /// For an inter frame's `ref_frame_idx`: `referenceNameSlotIndices`
    /// (the DPB slot of LAST_FRAME .. ALTREF_FRAME) and the distinct DPB
    /// slots with their reference information. `None` when a named slot is
    /// empty.
    pub(crate) fn references(&self, ref_frame_idx: &[u8; REFS_PER_FRAME]) -> Option<References<I>> {
        let mut names = [-1i32; REFS_PER_FRAME];
        let mut distinct: Vec<(u32, I)> = Vec::new();
        for (name, &index) in names.iter_mut().zip(ref_frame_idx) {
            let frame = self.frame(usize::from(index))?;
            *name = frame.dpb_slot as i32;
            if !distinct.iter().any(|(slot, _)| *slot == frame.dpb_slot) {
                distinct.push((frame.dpb_slot, frame.info));
            }
        }
        Some((names, distinct))
    }

    /// Drops the frames no slot names; returns their kept pictures.
    fn collect(&mut self) -> Vec<K> {
        let slots = self.slots;
        let mut dropped = Vec::new();
        self.frames.retain_mut(|frame| {
            let held = slots.contains(&Some(frame.id));
            if !held && let Some(kept) = frame.kept.take() {
                dropped.push(kept);
            }
            held
        });
        dropped
    }

    /// 7.20 for a decoded frame: every slot of `refresh_frame_flags` holds
    /// `frame`. Returns the kept pictures of frames no slot holds any more
    /// (including `frame`'s own when it refreshes no slot).
    pub(crate) fn store(&mut self, frame: RefFrame<I, K>, refresh_frame_flags: u8) -> Vec<K> {
        let id = frame.id;
        self.frames.push(frame);
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if refresh_frame_flags & (1 << i) != 0 {
                *slot = Some(id);
            }
        }
        self.collect()
    }

    /// The slots of `refresh_frame_flags` become empty: the parser stored
    /// a frame there that was not decoded.
    pub(crate) fn invalidate(&mut self, refresh_frame_flags: u8) -> Vec<K> {
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if refresh_frame_flags & (1 << i) != 0 {
                *slot = None;
            }
        }
        self.collect()
    }

    /// `show_existing_frame` of slot `index` (7.18.2): takes the frame's
    /// kept picture; a key frame then refreshes every slot (7.21, then
    /// 7.20 with `refresh_frame_flags` 0xFF). `None` for an empty slot.
    /// The second value holds pictures of frames no slot holds any more.
    pub(crate) fn show_existing(&mut self, index: usize) -> (Option<Shown<K>>, Vec<K>) {
        let Some(id) = self.slots.get(index).copied().flatten() else {
            return (None, Vec::new());
        };
        let Some(frame) = self.frames.iter_mut().find(|f| f.id == id) else {
            return (None, Vec::new());
        };
        let shown = Shown {
            kept: frame.kept.take(),
            key_frame: frame.key_frame,
            decode_index: frame.decode_index,
        };
        let dropped = if shown.key_frame {
            self.slots = [Some(id); NUM_REF_FRAMES];
            self.collect()
        } else {
            Vec::new()
        };
        (Some(shown), dropped)
    }

    /// Every slot empty; returns every kept picture.
    pub(crate) fn clear(&mut self) -> Vec<K> {
        self.slots = [None; NUM_REF_FRAMES];
        self.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u64, dpb_slot: u32, kept: Option<&'static str>) -> RefFrame<u64, &'static str> {
        RefFrame {
            id,
            dpb_slot,
            info: id * 10,
            key_frame: id == 0,
            decode_index: id,
            kept,
        }
    }

    #[test]
    fn refresh_and_references_follow_the_slots() {
        let mut refs: RefSlots<u64, &str> = RefSlots::default();
        // A shown key frame refreshes every slot.
        assert_eq!(refs.free_dpb_slot(DPB_SLOTS), Some(0));
        assert!(refs.store(frame(0, 0, None), 0xFF).is_empty());
        assert_eq!(refs.frame_count(), 1);
        assert_eq!(refs.free_dpb_slot(DPB_SLOTS), Some(1));
        // A hidden ALTREF into slot 6.
        assert!(refs.store(frame(1, 1, Some("altref")), 0x40).is_empty());
        assert_eq!(refs.kept_count(), 1);
        // An inter frame names slots 0 (LAST..GOLDEN) and 6 (ALTREF).
        let (names, distinct) = refs.references(&[0, 0, 0, 0, 0, 0, 6]).expect("held");
        assert_eq!(names, [0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(distinct, vec![(0, 0), (1, 10)]);
        // It refreshes slot 0: the key frame stays in the other six.
        assert!(refs.store(frame(2, 2, None), 0x01).is_empty());
        assert_eq!(refs.frame(0).map(|f| f.id), Some(2));
        assert_eq!(refs.frame(1).map(|f| f.id), Some(0));
        assert_eq!(refs.free_dpb_slot(DPB_SLOTS), Some(3));
    }

    #[test]
    fn show_existing_takes_the_kept_picture_once() {
        let mut refs: RefSlots<u64, &str> = RefSlots::default();
        refs.store(frame(0, 0, None), 0xFF);
        refs.store(frame(1, 1, Some("hidden")), 0x08);
        let (shown, dropped) = refs.show_existing(3);
        let shown = shown.expect("slot 3 holds frame 1");
        assert_eq!(shown.kept, Some("hidden"));
        assert!(!shown.key_frame);
        assert_eq!(shown.decode_index, 1);
        assert!(dropped.is_empty());
        // Shown once: nothing kept any more.
        let (again, _) = refs.show_existing(3);
        assert_eq!(again.expect("still held").kept, None);
        // An empty slot.
        refs.invalidate(0x02);
        assert!(refs.show_existing(1).0.is_none());
    }

    #[test]
    fn showing_a_key_frame_refreshes_every_slot() {
        let mut refs: RefSlots<u64, &str> = RefSlots::default();
        refs.store(frame(5, 0, None), 0x0F);
        refs.store(frame(6, 1, Some("other hidden")), 0x30);
        let key = RefFrame {
            key_frame: true,
            ..frame(7, 2, Some("forward key"))
        };
        refs.store(key, 0x40);
        let (shown, dropped) = refs.show_existing(6);
        let shown = shown.expect("held");
        assert!(shown.key_frame);
        assert_eq!(shown.kept, Some("forward key"));
        // The other frames lost every slot; the hidden one's picture is released.
        assert_eq!(dropped, vec!["other hidden"]);
        assert_eq!(refs.frame_count(), 1);
        for index in 0..NUM_REF_FRAMES {
            assert_eq!(refs.frame(index).map(|f| f.id), Some(7));
        }
    }

    #[test]
    fn unreferenced_frames_release_slots_and_pictures() {
        let mut refs: RefSlots<u64, &str> = RefSlots::default();
        // A hidden frame that refreshes nothing cannot be shown later.
        assert_eq!(refs.store(frame(1, 0, Some("lost")), 0), vec!["lost"]);
        assert_eq!(refs.frame_count(), 0);
        refs.store(frame(2, 0, Some("a")), 0x01);
        refs.store(frame(3, 1, Some("b")), 0x02);
        // Overwriting slot 0 releases frame 2.
        assert_eq!(refs.store(frame(4, 2, None), 0x01), vec!["a"]);
        assert_eq!(refs.free_dpb_slot(DPB_SLOTS), Some(0));
        // A missing reference.
        assert!(refs.references(&[0, 1, 2, 0, 0, 0, 0]).is_none());
        let mut left = refs.clear();
        left.sort_unstable();
        assert_eq!(left, vec!["b"]);
        assert_eq!(refs.frame_count(), 0);
    }

    #[test]
    fn nine_dpb_slots_always_leave_one_free() {
        let mut refs: RefSlots<u64, &str> = RefSlots::default();
        for id in 0..64u64 {
            let slot = refs.free_dpb_slot(DPB_SLOTS).expect("a free DPB slot");
            // Each frame refreshes one slot, round robin, so eight
            // distinct frames stay held.
            refs.store(frame(id, slot, None), 1 << (id % 8));
            assert!(refs.frame_count() <= NUM_REF_FRAMES);
        }
    }
}
