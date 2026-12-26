// HyperTK, no upstream counterpart: the H.264 decoded picture buffer of a
// progressive stream, written from ITU-T H.264 (08/2021) 8.2.4.1 (picture
// numbers), 8.2.5 (decoded reference picture marking: 8.2.5.1 IDR, 8.2.5.2
// gaps in frame_num, 8.2.5.3 sliding window, 8.2.5.4 adaptive marking) and
// C.4.4, C.4.5 (removal, storage and the bumping process).
//! Reference marking and output order of frames.
//!
//! A frame stays in the buffer while it is used for reference or waits
//! for output. Output follows C.4.5.3's bumping (the waiting frame with
//! the smallest picture order count first) whenever the buffer is full,
//! and in addition whenever more than `num_reorder_frames` frames wait
//! (E.2.1: no frame follows more than that many in output order), which
//! gives the same order sooner.

use crate::bitstream::h264::Mmco;

/// A frame in the buffer; `P` is what is output (the decoded picture).
#[derive(Debug)]
pub(crate) struct Frame<P> {
    /// The DPB slot holding the reconstructed picture while it is a
    /// reference.
    pub slot: Option<u32>,
    /// `FrameNum` (0 after MMCO 5).
    pub frame_num: u32,
    /// `LongTermFrameIdx` while it is a long-term reference.
    pub long_term_frame_idx: Option<u32>,
    /// Used for short-term reference.
    pub short_term: bool,
    /// A "non-existing" frame of a `frame_num` gap.
    pub non_existing: bool,
    /// `TopFieldOrderCnt`.
    pub top_poc: i32,
    /// `BottomFieldOrderCnt`.
    pub bottom_poc: i32,
    /// Waiting for output (`Some`) or output already (`None`).
    pub output: Option<P>,
}

impl<P> Frame<P> {
    /// `PicOrderCnt(frame)`: the smaller field order count.
    pub fn poc(&self) -> i32 {
        self.top_poc.min(self.bottom_poc)
    }

    /// Used for short- or long-term reference.
    pub fn is_reference(&self) -> bool {
        self.short_term || self.long_term_frame_idx.is_some()
    }

    /// Used for long-term reference.
    pub fn is_long_term(&self) -> bool {
        self.long_term_frame_idx.is_some()
    }

    fn unmark(&mut self) {
        self.short_term = false;
        self.long_term_frame_idx = None;
    }
}

/// How the current picture ends up marked (8.2.5.4.6 and 8.2.5.1).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct CurrentMarking {
    /// The current picture became long-term with this index.
    pub long_term_frame_idx: Option<u32>,
    /// It had memory_management_control_operation 5.
    pub mmco5: bool,
}

/// The frames of a progressive stream.
#[derive(Debug)]
pub(crate) struct Dpb<P> {
    /// The frames, in decoding order.
    pub frames: Vec<Frame<P>>,
    /// `MaxLongTermFrameIdx`; `None` for "no long-term frame indices".
    pub max_long_term_frame_idx: Option<u32>,
}

impl<P> Default for Dpb<P> {
    fn default() -> Dpb<P> {
        Dpb {
            frames: Vec::new(),
            max_long_term_frame_idx: None,
        }
    }
}

/// `FrameNumWrap` (8-27).
fn frame_num_wrap(frame_num: u32, current: u32, max_frame_num: u32) -> i64 {
    if frame_num > current {
        i64::from(frame_num) - i64::from(max_frame_num)
    } else {
        i64::from(frame_num)
    }
}

impl<P> Dpb<P> {
    /// An empty buffer.
    pub fn new() -> Dpb<P> {
        Dpb::default()
    }

    /// Frames used for reference.
    pub fn reference_count(&self) -> usize {
        self.frames.iter().filter(|f| f.is_reference()).count()
    }

    /// Every reference picture unused (IDR, MMCO 5) and no long-term
    /// indices.
    pub fn mark_all_unused(&mut self) {
        for frame in &mut self.frames {
            frame.unmark();
        }
        self.max_long_term_frame_idx = None;
    }

    /// The sliding window (8.2.5.3) before a picture with `frame_num` is
    /// marked as a short-term reference: when the references fill
    /// `Max(max_num_ref_frames, 1)`, the short-term one with the smallest
    /// `FrameNumWrap` becomes unused.
    pub fn sliding_window(&mut self, max_num_ref_frames: u32, frame_num: u32, max_frame_num: u32) {
        let limit = max_num_ref_frames.max(1) as usize;
        while self.reference_count() >= limit {
            let oldest = self
                .frames
                .iter_mut()
                .filter(|f| f.short_term)
                .min_by_key(|f| frame_num_wrap(f.frame_num, frame_num, max_frame_num));
            match oldest {
                Some(frame) => frame.short_term = false,
                // Only long-term references: a broken stream.
                None => break,
            }
        }
    }

    /// The adaptive marking operations (8.2.5.4) of the current picture
    /// with `frame_num` (`CurrPicNum` of a frame).
    pub fn adaptive(
        &mut self,
        operations: &[Mmco],
        frame_num: u32,
        max_frame_num: u32,
    ) -> CurrentMarking {
        let mut current = CurrentMarking::default();
        let curr_pic_num = i64::from(frame_num);
        for operation in operations {
            match *operation {
                Mmco::ForgetShortTerm {
                    difference_of_pic_nums_minus1,
                } => {
                    let pic_num_x = curr_pic_num - (i64::from(difference_of_pic_nums_minus1) + 1);
                    if let Some(frame) = self.frames.iter_mut().find(|f| {
                        f.short_term
                            && frame_num_wrap(f.frame_num, frame_num, max_frame_num) == pic_num_x
                    }) {
                        frame.short_term = false;
                    }
                }
                Mmco::ForgetLongTerm { long_term_pic_num } => {
                    if let Some(frame) = self
                        .frames
                        .iter_mut()
                        .find(|f| f.long_term_frame_idx == Some(long_term_pic_num))
                    {
                        frame.long_term_frame_idx = None;
                    }
                }
                Mmco::ShortTermToLongTerm {
                    difference_of_pic_nums_minus1,
                    long_term_frame_idx,
                } => {
                    let pic_num_x = curr_pic_num - (i64::from(difference_of_pic_nums_minus1) + 1);
                    let target = self.frames.iter().position(|f| {
                        f.short_term
                            && frame_num_wrap(f.frame_num, frame_num, max_frame_num) == pic_num_x
                    });
                    if let Some(target) = target {
                        for (i, frame) in self.frames.iter_mut().enumerate() {
                            if i != target && frame.long_term_frame_idx == Some(long_term_frame_idx)
                            {
                                frame.long_term_frame_idx = None;
                            }
                        }
                        let frame = &mut self.frames[target];
                        frame.short_term = false;
                        frame.long_term_frame_idx = Some(long_term_frame_idx);
                    }
                }
                Mmco::MaxLongTermFrameIdx {
                    max_long_term_frame_idx_plus1,
                } => {
                    let max = max_long_term_frame_idx_plus1.checked_sub(1);
                    for frame in &mut self.frames {
                        if let Some(idx) = frame.long_term_frame_idx
                            && max.is_none_or(|max| idx > max)
                        {
                            frame.long_term_frame_idx = None;
                        }
                    }
                    self.max_long_term_frame_idx = max;
                }
                Mmco::ForgetAll => {
                    self.mark_all_unused();
                    current.mmco5 = true;
                }
                Mmco::CurrentToLongTerm {
                    long_term_frame_idx,
                } => {
                    for frame in &mut self.frames {
                        if frame.long_term_frame_idx == Some(long_term_frame_idx) {
                            frame.long_term_frame_idx = None;
                        }
                    }
                    current.long_term_frame_idx = Some(long_term_frame_idx);
                }
            }
        }
        current
    }

    /// Drops frames that are neither references nor waiting for output.
    pub fn remove_unused(&mut self) {
        self.frames
            .retain(|f| f.is_reference() || f.output.is_some());
        for frame in &mut self.frames {
            if !frame.is_reference() {
                frame.slot = None;
            }
        }
    }

    /// The bumping process (C.4.5.3): outputs the waiting frame with the
    /// smallest POC; `false` when no frame waits.
    pub fn bump(&mut self, out: &mut Vec<P>) -> bool {
        let next = self
            .frames
            .iter()
            .enumerate()
            .filter(|(_, f)| f.output.is_some())
            .min_by_key(|(_, f)| f.poc())
            .map(|(i, _)| i);
        let Some(index) = next else {
            return false;
        };
        if let Some(payload) = self.frames[index].output.take() {
            out.push(payload);
        }
        self.remove_unused();
        true
    }

    /// Frames waiting for output.
    pub fn waiting(&self) -> usize {
        self.frames.iter().filter(|f| f.output.is_some()).count()
    }

    /// Outputs every waiting frame in POC order (end of stream).
    pub fn flush(&mut self, out: &mut Vec<P>) {
        while self.bump(out) {}
        self.remove_unused();
    }

    /// Stores the current frame after its marking (C.4.4, C.4.5), outputs
    /// what has to be output into `out`:
    /// - `idr_or_mmco5`: every earlier frame is output first (or dropped
    ///   with `no_output_of_prior_pics`);
    /// - otherwise unused frames go, and while the buffer of `dpb_size`
    ///   frames is full, frames are bumped (a non-reference current frame
    ///   whose POC is below every waiting one is output at once);
    /// - then frames are bumped while more than `num_reorder` wait.
    ///
    /// A buffer still full of references (a broken stream) loses its
    /// oldest short-term reference.
    pub fn store(
        &mut self,
        current: Frame<P>,
        dpb_size: usize,
        num_reorder: usize,
        idr_or_mmco5: bool,
        no_output_of_prior_pics: bool,
        out: &mut Vec<P>,
    ) {
        let dpb_size = dpb_size.max(1);
        if idr_or_mmco5 {
            if no_output_of_prior_pics {
                for frame in &mut self.frames {
                    frame.output = None;
                }
            } else {
                while self.bump(out) {}
            }
            self.remove_unused();
        } else {
            self.remove_unused();
        }
        let mut current = Some(current);
        while self.frames.len() >= dpb_size {
            let current_frame = current.as_ref().expect("the current frame is stored last");
            if !current_frame.is_reference() && current_frame.output.is_some() {
                let lowest = self
                    .frames
                    .iter()
                    .filter(|f| f.output.is_some())
                    .map(Frame::poc)
                    .min();
                if lowest.is_none_or(|lowest| current_frame.poc() < lowest) {
                    if let Some(payload) = current.take().and_then(|mut f| f.output.take()) {
                        out.push(payload);
                    }
                    break;
                }
            }
            if !self.bump(out) {
                // Full of references nothing waits for: drop the oldest
                // short-term one (the stream exceeds its DPB).
                log::warn!("H.264: the DPB is full of reference frames; dropping the oldest");
                let oldest = self
                    .frames
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.short_term)
                    .map(|(i, _)| i)
                    .next()
                    .or(if self.frames.is_empty() {
                        None
                    } else {
                        Some(0)
                    });
                match oldest {
                    Some(i) => {
                        self.frames[i].unmark();
                        self.remove_unused();
                    }
                    None => break,
                }
            }
        }
        if let Some(current) = current {
            self.frames.push(current);
        }
        while self.waiting() > num_reorder {
            if !self.bump(out) {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(frame_num: u32, poc: i32, reference: bool, id: u32) -> Frame<u32> {
        Frame {
            slot: reference.then_some(id),
            frame_num,
            long_term_frame_idx: None,
            short_term: reference,
            non_existing: false,
            top_poc: poc,
            bottom_poc: poc,
            output: Some(id),
        }
    }

    #[test]
    fn sliding_window_forgets_the_smallest_frame_num_wrap() {
        let mut dpb: Dpb<u32> = Dpb::new();
        // frame_num wraps at 16: 14, 15, 0 are in decoding order.
        dpb.frames.push(frame(14, 0, true, 0));
        dpb.frames.push(frame(15, 2, true, 1));
        dpb.frames.push(frame(0, 4, true, 2));
        dpb.sliding_window(3, 1, 16);
        let refs: Vec<u32> = dpb
            .frames
            .iter()
            .filter(|f| f.short_term)
            .map(|f| f.frame_num)
            .collect();
        assert_eq!(refs, vec![15, 0], "FrameNumWrap of 14 is −2, the smallest");
    }

    #[test]
    fn adaptive_marking_follows_8_2_5_4() {
        let mut dpb: Dpb<u32> = Dpb::new();
        for (i, n) in [3u32, 4, 5].iter().enumerate() {
            dpb.frames.push(frame(*n, *n as i32 * 2, true, i as u32));
        }
        // Current frame_num 6: picNumX = 6 − (1 + 1) = 4.
        let marking = dpb.adaptive(
            &[Mmco::ShortTermToLongTerm {
                difference_of_pic_nums_minus1: 1,
                long_term_frame_idx: 0,
            }],
            6,
            16,
        );
        assert_eq!(marking, CurrentMarking::default());
        assert_eq!(dpb.frames[1].long_term_frame_idx, Some(0));
        assert!(!dpb.frames[1].short_term);
        // MMCO 1 forgets picNumX = 6 − 1 = 5; MMCO 6 takes index 0 from
        // frame 4 for the current picture.
        let marking = dpb.adaptive(
            &[
                Mmco::ForgetShortTerm {
                    difference_of_pic_nums_minus1: 0,
                },
                Mmco::CurrentToLongTerm {
                    long_term_frame_idx: 0,
                },
            ],
            6,
            16,
        );
        assert_eq!(marking.long_term_frame_idx, Some(0));
        assert!(!dpb.frames[2].is_reference());
        assert!(!dpb.frames[1].is_reference());
        // MMCO 4 with max 0: no long-term frames; MMCO 5 forgets all.
        dpb.frames[0].long_term_frame_idx = Some(1);
        dpb.frames[0].short_term = false;
        dpb.adaptive(
            &[Mmco::MaxLongTermFrameIdx {
                max_long_term_frame_idx_plus1: 1,
            }],
            6,
            16,
        );
        assert!(!dpb.frames[0].is_reference());
        assert_eq!(dpb.max_long_term_frame_idx, Some(0));
        dpb.frames[0].short_term = true;
        let marking = dpb.adaptive(&[Mmco::ForgetAll], 6, 16);
        assert!(marking.mmco5);
        assert_eq!(dpb.reference_count(), 0);
        assert_eq!(dpb.max_long_term_frame_idx, None);
    }

    #[test]
    fn output_follows_poc_with_reordering() {
        // I0 P6 B2 B4 (POC) in decoding order, one reorder frame allowed
        // by a DPB of 2: output must be 0, 2, 4, 6.
        let mut dpb: Dpb<u32> = Dpb::new();
        let mut out = Vec::new();
        dpb.store(frame(0, 0, true, 0), 2, 2, true, false, &mut out);
        dpb.store(frame(1, 6, true, 6), 2, 2, false, false, &mut out);
        dpb.store(frame(2, 2, false, 2), 2, 2, false, false, &mut out);
        dpb.store(frame(2, 4, false, 4), 2, 2, false, false, &mut out);
        dpb.flush(&mut out);
        assert_eq!(out, vec![0, 2, 4, 6]);
    }

    #[test]
    fn idr_outputs_prior_frames_first_unless_told_not_to() {
        let mut dpb: Dpb<u32> = Dpb::new();
        let mut out = Vec::new();
        dpb.store(frame(0, 0, true, 0), 4, 4, true, false, &mut out);
        dpb.store(frame(1, 4, true, 4), 4, 4, false, false, &mut out);
        assert!(out.is_empty());
        dpb.mark_all_unused();
        dpb.store(frame(0, 0, true, 10), 4, 4, true, false, &mut out);
        assert_eq!(out, vec![0, 4]);
        out.clear();
        dpb.store(frame(1, 2, true, 12), 4, 4, false, false, &mut out);
        dpb.mark_all_unused();
        dpb.store(frame(0, 0, true, 20), 4, 4, true, true, &mut out);
        assert!(out.is_empty(), "no_output_of_prior_pics drops 10 and 12");
        dpb.flush(&mut out);
        assert_eq!(out, vec![20]);
    }

    #[test]
    fn a_non_reference_frame_below_every_waiting_one_is_output_at_once() {
        let mut dpb: Dpb<u32> = Dpb::new();
        let mut out = Vec::new();
        // A DPB of one frame holding a reference that waits (POC 8).
        dpb.store(frame(0, 8, true, 8), 1, 1, true, false, &mut out);
        assert!(out.is_empty());
        dpb.store(frame(1, 2, false, 2), 1, 1, false, false, &mut out);
        assert_eq!(out, vec![2]);
        dpb.flush(&mut out);
        assert_eq!(out, vec![2, 8]);
    }

    #[test]
    fn zero_reorder_outputs_each_frame_at_once() {
        let mut dpb: Dpb<u32> = Dpb::new();
        let mut out = Vec::new();
        for i in 0..5u32 {
            dpb.store(
                frame(i, i as i32 * 2, i == 0, i),
                4,
                0,
                i == 0,
                false,
                &mut out,
            );
            assert_eq!(out.len(), i as usize + 1);
        }
    }
}
