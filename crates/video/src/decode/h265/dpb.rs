// HyperTK, no upstream counterpart: the H.265 decoded picture buffer as the
// decoding process sees it, written from ITU-T H.265 (09/2023) 8.3.1
// (decoding process for picture order count), 8.3.2 (decoding process for
// reference picture set) and C.5.2 (operation of the output order DPB).
// The specification's text is not in the tree. Owner:
// video-decode-hevc-av1.
//! Picture order counts, the reference picture set with its marking, and
//! output in POC order with the bumping process, without Vulkan: the
//! decoder maps the reference pictures to DPB slots and hands the pictures
//! waiting for output (`T`, its frames) to the consumer in the order this
//! module releases them.

use std::collections::VecDeque;

/// Clamps an intermediate POC to the `i32` range (hostile streams cannot
/// make the arithmetic overflow).
fn clamp_poc(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// The values of `prevTid0Pic` that 8.3.1 derives `PicOrderCntMsb` from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct PocState {
    prev_lsb: u32,
    prev_msb: i32,
}

impl PocState {
    /// `PicOrderCntVal` (8-1, 8-2) of a picture with
    /// `slice_pic_order_cnt_lsb` `lsb` and `MaxPicOrderCntLsb` `max_lsb`.
    /// `reset_msb`: an IRAP picture with `NoRaslOutputFlag` 1
    /// (`PicOrderCntMsb` 0). `anchor`: `TemporalId` 0 and neither a RASL,
    /// a RADL nor a sub-layer non-reference picture, so the picture becomes
    /// `prevTid0Pic` for the next ones.
    pub(crate) fn derive(&mut self, lsb: u32, max_lsb: u32, reset_msb: bool, anchor: bool) -> i32 {
        let max = i64::from(max_lsb);
        let current = i64::from(lsb);
        let msb = if reset_msb {
            0
        } else {
            let prev_lsb = i64::from(self.prev_lsb);
            let prev_msb = i64::from(self.prev_msb);
            if current < prev_lsb && prev_lsb - current >= max / 2 {
                prev_msb + max
            } else if current > prev_lsb && current - prev_lsb > max / 2 {
                prev_msb - max
            } else {
                prev_msb
            }
        };
        let msb = clamp_poc(msb);
        if anchor {
            self.prev_lsb = lsb;
            self.prev_msb = msb;
        }
        clamp_poc(i64::from(msb) + current)
    }
}

/// One long-term entry of a slice segment header (7.4.7.1): `PocLsbLt`,
/// `UsedByCurrPicLt`, `delta_poc_msb_present_flag`, `DeltaPocMsbCycleLt`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct LongTermInput {
    pub poc_lsb_lt: u32,
    pub used_by_curr_pic_lt: bool,
    pub delta_poc_msb_present_flag: bool,
    pub delta_poc_msb_cycle_lt: u32,
}

/// The five POC lists of the reference picture set (8-5).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct RpsPocs {
    /// `PocStCurrBefore`.
    pub st_curr_before: Vec<i32>,
    /// `PocStCurrAfter`.
    pub st_curr_after: Vec<i32>,
    /// `PocStFoll`.
    pub st_foll: Vec<i32>,
    /// `PocLtCurr` with `CurrDeltaPocMsbPresentFlag`.
    pub lt_curr: Vec<(i32, bool)>,
    /// `PocLtFoll` with `FollDeltaPocMsbPresentFlag`.
    pub lt_foll: Vec<(i32, bool)>,
}

impl RpsPocs {
    /// 8-5 for the picture with `PicOrderCntVal` `poc`: the short-term
    /// lists from `(DeltaPocS0[i], UsedByCurrPicS0[i])` and
    /// `(DeltaPocS1[i], UsedByCurrPicS1[i])`, the long-term lists from the
    /// slice header's entries.
    pub(crate) fn derive(
        poc: i32,
        max_lsb: u32,
        s0: impl IntoIterator<Item = (i32, bool)>,
        s1: impl IntoIterator<Item = (i32, bool)>,
        long_terms: &[LongTermInput],
    ) -> RpsPocs {
        let mut rps = RpsPocs::default();
        for (delta, used) in s0 {
            let value = clamp_poc(i64::from(poc) + i64::from(delta));
            if used {
                rps.st_curr_before.push(value);
            } else {
                rps.st_foll.push(value);
            }
        }
        for (delta, used) in s1 {
            let value = clamp_poc(i64::from(poc) + i64::from(delta));
            if used {
                rps.st_curr_after.push(value);
            } else {
                rps.st_foll.push(value);
            }
        }
        let max = i64::from(max_lsb);
        let poc_lsb = i64::from(poc) & (max - 1);
        for lt in long_terms {
            let mut value = i64::from(lt.poc_lsb_lt);
            if lt.delta_poc_msb_present_flag {
                value += i64::from(poc) - i64::from(lt.delta_poc_msb_cycle_lt) * max - poc_lsb;
            }
            let entry = (clamp_poc(value), lt.delta_poc_msb_present_flag);
            if lt.used_by_curr_pic_lt {
                rps.lt_curr.push(entry);
            } else {
                rps.lt_foll.push(entry);
            }
        }
        rps
    }
}

/// A reference picture the current picture keeps: its DPB slot, POC and
/// marking.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct RefEntry {
    pub slot: u32,
    pub poc: i32,
    pub long_term: bool,
}

/// The reference picture set of the current picture as DPB slots (8.3.2):
/// `None` entries are "no reference picture".
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct RefPicSets {
    /// `RefPicSetStCurrBefore`.
    pub st_curr_before: Vec<Option<u32>>,
    /// `RefPicSetStCurrAfter`.
    pub st_curr_after: Vec<Option<u32>>,
    /// `RefPicSetLtCurr`.
    pub lt_curr: Vec<Option<u32>>,
    /// Every reference picture of the five lists that exists: the three
    /// current lists first (in that order), then the foll lists.
    pub references: Vec<RefEntry>,
}

impl RefPicSets {
    /// Whether a list the current picture predicts from names a missing
    /// picture.
    pub(crate) fn missing_current(&self) -> bool {
        self.st_curr_before
            .iter()
            .chain(&self.st_curr_after)
            .chain(&self.lt_curr)
            .any(Option::is_none)
    }
}

/// The sub-layer values C.5.2 bumps with (`HighestTid` = the highest).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Limits {
    /// `sps_max_num_reorder_pics[HighestTid]`.
    pub max_num_reorder: u32,
    /// `SpsMaxLatencyPictures[HighestTid]`, `None` when
    /// `sps_max_latency_increase_plus1` is 0.
    pub max_latency: Option<u32>,
    /// `sps_max_dec_pic_buffering_minus1[HighestTid] + 1`.
    pub max_dec_pic_buffering: u32,
}

/// One picture storage buffer.
#[derive(Debug)]
struct Picture<T> {
    poc: i32,
    /// The DPB slot while the picture is "used for reference".
    slot: Option<u32>,
    long_term: bool,
    /// The frame while the picture is "needed for output".
    output: Option<T>,
    /// `PicLatencyCount`.
    latency: u32,
}

impl<T> Picture<T> {
    fn empty(&self) -> bool {
        self.slot.is_none() && self.output.is_none()
    }
}

/// The DPB: pictures used for reference, waiting for output, or both.
#[derive(Debug)]
pub(crate) struct Dpb<T> {
    pictures: Vec<Picture<T>>,
}

impl<T> Default for Dpb<T> {
    fn default() -> Self {
        Dpb {
            pictures: Vec::new(),
        }
    }
}

impl<T> Dpb<T> {
    /// Pictures in the DPB (used for reference or waiting for output).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.pictures.len()
    }

    /// Pictures waiting for output.
    pub(crate) fn waiting(&self) -> usize {
        self.pictures.iter().filter(|p| p.output.is_some()).count()
    }

    /// Forgets every picture (their frames are dropped).
    pub(crate) fn clear(&mut self) {
        self.pictures.clear();
    }

    fn remove_empty(&mut self) {
        self.pictures.retain(|p| !p.empty());
    }

    /// 8.3.2 for an IRAP picture with `NoRaslOutputFlag` 1: every
    /// reference picture is marked "unused for reference".
    pub(crate) fn unmark_all(&mut self) {
        for picture in &mut self.pictures {
            picture.slot = None;
            picture.long_term = false;
        }
        self.remove_empty();
    }

    /// Outputs every picture waiting for output, in POC order (repeated
    /// bumping, C.5.2.2), and empties the buffers that become unused.
    pub(crate) fn output_all(&mut self, out: &mut VecDeque<T>) {
        while self.bump(out) {}
    }

    /// Drops every picture waiting for output without output
    /// (`NoOutputOfPriorPicsFlag` 1, C.5.2.2).
    pub(crate) fn discard_output(&mut self) {
        for picture in &mut self.pictures {
            picture.output = None;
        }
        self.remove_empty();
    }

    /// The bumping process (C.5.2.4): outputs the waiting picture with the
    /// smallest POC; whether there was one.
    fn bump(&mut self, out: &mut VecDeque<T>) -> bool {
        let first = self
            .pictures
            .iter()
            .enumerate()
            .filter(|(_, p)| p.output.is_some())
            .min_by_key(|(_, p)| p.poc)
            .map(|(i, _)| i);
        let Some(index) = first else {
            return false;
        };
        if let Some(frame) = self.pictures[index].output.take() {
            out.push_back(frame);
        }
        if self.pictures[index].empty() {
            self.pictures.remove(index);
        }
        true
    }

    /// 8.3.2 for any other picture: identifies the reference pictures of
    /// `rps` (long-term entries first, among every reference picture; then
    /// short-term entries among the short-term ones), marks the long-term
    /// ones, and marks every other reference picture "unused for
    /// reference".
    pub(crate) fn apply_rps(&mut self, rps: &RpsPocs, max_lsb: u32) -> RefPicSets {
        let mask = i64::from(max_lsb) - 1;
        let mut keep = vec![false; self.pictures.len()];
        let mut long_term = vec![false; self.pictures.len()];
        let find_long_term = |pictures: &[Picture<T>], (poc, msb_present): (i32, bool)| {
            pictures.iter().position(|p| {
                p.slot.is_some()
                    && if msb_present {
                        p.poc == poc
                    } else {
                        i64::from(p.poc) & mask == i64::from(poc)
                    }
            })
        };
        let lt_curr: Vec<Option<usize>> = rps
            .lt_curr
            .iter()
            .map(|&entry| find_long_term(&self.pictures, entry))
            .collect();
        let lt_foll: Vec<Option<usize>> = rps
            .lt_foll
            .iter()
            .map(|&entry| find_long_term(&self.pictures, entry))
            .collect();
        for &index in lt_curr.iter().chain(&lt_foll).flatten() {
            keep[index] = true;
            long_term[index] = true;
        }
        let find_short_term = |pictures: &[Picture<T>], poc: i32| {
            pictures.iter().enumerate().position(|(i, p)| {
                p.slot.is_some() && !long_term[i] && !p.long_term && p.poc == poc
            })
        };
        let before: Vec<Option<usize>> = rps
            .st_curr_before
            .iter()
            .map(|&poc| find_short_term(&self.pictures, poc))
            .collect();
        let after: Vec<Option<usize>> = rps
            .st_curr_after
            .iter()
            .map(|&poc| find_short_term(&self.pictures, poc))
            .collect();
        let foll: Vec<Option<usize>> = rps
            .st_foll
            .iter()
            .map(|&poc| find_short_term(&self.pictures, poc))
            .collect();
        for &index in before.iter().chain(&after).chain(&foll).flatten() {
            keep[index] = true;
        }

        for (i, picture) in self.pictures.iter_mut().enumerate() {
            if !keep[i] {
                picture.slot = None;
                picture.long_term = false;
            } else if long_term[i] {
                picture.long_term = true;
            }
        }

        let slot_of = |pictures: &[Picture<T>], index: Option<usize>| -> Option<u32> {
            index.and_then(|i| pictures[i].slot)
        };
        let mut sets = RefPicSets {
            st_curr_before: before.iter().map(|&i| slot_of(&self.pictures, i)).collect(),
            st_curr_after: after.iter().map(|&i| slot_of(&self.pictures, i)).collect(),
            lt_curr: lt_curr
                .iter()
                .map(|&i| slot_of(&self.pictures, i))
                .collect(),
            references: Vec::new(),
        };
        let order = before
            .iter()
            .chain(&after)
            .chain(&lt_curr)
            .chain(&foll)
            .chain(&lt_foll)
            .flatten();
        for &index in order {
            let picture = &self.pictures[index];
            if let Some(slot) = picture.slot
                && !sets.references.iter().any(|r| r.slot == slot)
            {
                sets.references.push(RefEntry {
                    slot,
                    poc: picture.poc,
                    long_term: picture.long_term,
                });
            }
        }
        self.remove_empty();
        sets
    }

    /// C.5.2.2 for a picture that is not an IRAP picture with
    /// `NoRaslOutputFlag` 1, after its reference picture set: bumps while
    /// more pictures wait than `sps_max_num_reorder_pics`, one waits past
    /// `SpsMaxLatencyPictures`, or the DPB holds
    /// `sps_max_dec_pic_buffering` pictures.
    pub(crate) fn bump_before_decode(&mut self, limits: Limits, out: &mut VecDeque<T>) {
        loop {
            let waiting = self.waiting();
            if waiting == 0 {
                return;
            }
            let latency = limits.max_latency.is_some_and(|max| {
                self.pictures
                    .iter()
                    .any(|p| p.output.is_some() && p.latency >= max)
            });
            let full = self.pictures.len() >= limits.max_dec_pic_buffering as usize;
            if waiting > limits.max_num_reorder as usize || latency || full {
                self.bump(out);
            } else {
                return;
            }
        }
    }

    /// The lowest DPB slot below `slots` no reference picture occupies.
    pub(crate) fn free_slot(&self, slots: u32) -> Option<u32> {
        (0..slots).find(|&slot| !self.pictures.iter().any(|p| p.slot == Some(slot)))
    }

    /// C.5.2.3: stores the decoded current picture (`slot`: its DPB slot,
    /// it is "used for short-term reference"; `output`: its frame when
    /// `PicOutputFlag` is 1), ages the waiting pictures that follow it in
    /// output order, then bumps while more pictures wait than
    /// `sps_max_num_reorder_pics` or one waits past
    /// `SpsMaxLatencyPictures`.
    pub(crate) fn store_current(
        &mut self,
        poc: i32,
        slot: Option<u32>,
        output: Option<T>,
        limits: Limits,
        out: &mut VecDeque<T>,
    ) {
        if output.is_some() {
            for picture in &mut self.pictures {
                if picture.output.is_some() && picture.poc > poc {
                    picture.latency = picture.latency.saturating_add(1);
                }
            }
        }
        let picture = Picture {
            poc,
            slot,
            long_term: false,
            output,
            latency: 0,
        };
        if !picture.empty() {
            self.pictures.push(picture);
        }
        loop {
            let waiting = self.waiting();
            if waiting == 0 {
                return;
            }
            let latency = limits.max_latency.is_some_and(|max| {
                self.pictures
                    .iter()
                    .any(|p| p.output.is_some() && p.latency >= max)
            });
            if waiting > limits.max_num_reorder as usize || latency {
                self.bump(out);
            } else {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        max_num_reorder: 2,
        max_latency: None,
        max_dec_pic_buffering: 5,
    };

    #[test]
    fn poc_msb_wraps_both_ways() {
        // MaxPicOrderCntLsb 16: 8-1's wrap conditions.
        let mut state = PocState::default();
        assert_eq!(state.derive(0, 16, true, true), 0);
        assert_eq!(state.derive(6, 16, false, true), 6);
        assert_eq!(state.derive(12, 16, false, true), 12);
        // 2 < 12 and 12 - 2 >= 8: the MSB grows by 16.
        assert_eq!(state.derive(2, 16, false, true), 18);
        // A non-anchor picture does not move prevTid0Pic.
        assert_eq!(state.derive(1, 16, false, false), 17);
        assert_eq!(state.derive(4, 16, false, true), 20);
        // 14 > 4 and 14 - 4 > 8: the MSB shrinks by 16 (a leading picture).
        assert_eq!(state.derive(14, 16, false, false), 14);
        // An IRAP with NoRaslOutputFlag starts again at its LSB.
        assert_eq!(state.derive(9, 16, true, true), 9);
    }

    #[test]
    fn poc_arithmetic_saturates_on_hostile_input() {
        let mut state = PocState::default();
        let mut poc = 0;
        for i in 0..200_000u32 {
            poc = state.derive((i % 2) * 32768, 65536, false, true);
        }
        assert!(poc >= 0);
    }

    #[test]
    fn rps_lists_follow_8_5() {
        let rps = RpsPocs::derive(
            20,
            16,
            [(-1, true), (-3, false), (-4, true)],
            [(2, true), (6, false)],
            &[
                LongTermInput {
                    poc_lsb_lt: 3,
                    used_by_curr_pic_lt: true,
                    delta_poc_msb_present_flag: false,
                    delta_poc_msb_cycle_lt: 0,
                },
                LongTermInput {
                    // 20 - 1 * 16 - (20 & 15) + 5 = 5.
                    poc_lsb_lt: 5,
                    used_by_curr_pic_lt: false,
                    delta_poc_msb_present_flag: true,
                    delta_poc_msb_cycle_lt: 1,
                },
            ],
        );
        assert_eq!(rps.st_curr_before, vec![19, 16]);
        assert_eq!(rps.st_curr_after, vec![22]);
        assert_eq!(rps.st_foll, vec![17, 26]);
        assert_eq!(rps.lt_curr, vec![(3, false)]);
        assert_eq!(rps.lt_foll, vec![(5, true)]);
    }

    fn store(dpb: &mut Dpb<i32>, poc: i32, out: &mut VecDeque<i32>) -> u32 {
        let slot = dpb.free_slot(6).expect("a free slot");
        dpb.store_current(poc, Some(slot), Some(poc), LIMITS, out);
        slot
    }

    #[test]
    fn bumping_outputs_in_poc_order() {
        // I0 P4 B2 b1 b3 P8 B6 b5 b7 in decode order, the RPS keeping the
        // last two anchors; at most two pictures wait for reordering.
        let mut dpb = Dpb::default();
        let mut out = VecDeque::new();
        let decode_order = [0, 4, 2, 1, 3, 8, 6, 5, 7];
        for (n, &poc) in decode_order.iter().enumerate() {
            if n > 0 {
                let anchors: Vec<(i32, bool)> = match poc {
                    4 => vec![(-4, true)],
                    1..=3 => vec![(-poc, true)],
                    _ => vec![(-(poc - 4), true), (-poc, false)],
                };
                let after: Vec<(i32, bool)> = match poc {
                    1..=3 => vec![(4 - poc, true)],
                    5..=7 => vec![(8 - poc, true)],
                    _ => vec![],
                };
                let rps = RpsPocs::derive(poc, 16, anchors, after, &[]);
                let sets = dpb.apply_rps(&rps, 16);
                assert!(!sets.missing_current(), "picture {poc}");
                dpb.bump_before_decode(LIMITS, &mut out);
            }
            store(&mut dpb, poc, &mut out);
        }
        dpb.output_all(&mut out);
        assert_eq!(Vec::from(out), vec![0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn rps_marks_unused_pictures_and_maps_slots() {
        let mut dpb = Dpb::default();
        let mut out = VecDeque::new();
        let slot0 = store(&mut dpb, 0, &mut out);
        let slot4 = store(&mut dpb, 4, &mut out);
        let slot8 = store(&mut dpb, 8, &mut out);
        dpb.output_all(&mut out);
        assert_eq!(dpb.len(), 3);
        // Picture 12 keeps 8 (current, before) and 4 as long-term (LSB 4),
        // drops 0.
        let rps = RpsPocs::derive(
            12,
            16,
            [(-4, true)],
            [],
            &[LongTermInput {
                poc_lsb_lt: 4,
                used_by_curr_pic_lt: true,
                delta_poc_msb_present_flag: false,
                delta_poc_msb_cycle_lt: 0,
            }],
        );
        let sets = dpb.apply_rps(&rps, 16);
        assert_eq!(sets.st_curr_before, vec![Some(slot8)]);
        assert_eq!(sets.lt_curr, vec![Some(slot4)]);
        assert_eq!(
            sets.references,
            vec![
                RefEntry {
                    slot: slot8,
                    poc: 8,
                    long_term: false
                },
                RefEntry {
                    slot: slot4,
                    poc: 4,
                    long_term: true
                },
            ]
        );
        assert_eq!(dpb.len(), 2);
        assert_eq!(dpb.free_slot(6), Some(slot0));
        // A long-term picture is no longer found as short-term.
        let rps = RpsPocs::derive(16, 16, [(-12, true)], [], &[]);
        let sets = dpb.apply_rps(&rps, 16);
        assert!(sets.missing_current());
        assert_eq!(dpb.len(), 0);
    }

    #[test]
    fn full_dpb_bumps_before_decoding() {
        let limits = Limits {
            max_num_reorder: 4,
            max_latency: None,
            max_dec_pic_buffering: 2,
        };
        let mut dpb = Dpb::default();
        let mut out = VecDeque::new();
        dpb.store_current(0, Some(0), Some(0), limits, &mut out);
        dpb.store_current(4, Some(1), Some(4), limits, &mut out);
        assert!(out.is_empty());
        let rps = RpsPocs::derive(8, 16, [(-4, true), (-8, true)], [], &[]);
        dpb.apply_rps(&rps, 16);
        // Two reference pictures fill a DPB of two: bumping goes on until
        // nothing waits, and both stay references.
        dpb.bump_before_decode(limits, &mut out);
        assert_eq!(Vec::from(out.clone()), vec![0, 4]);
        assert_eq!(dpb.len(), 2);
        // Without pictures to output, a full DPB stops bumping.
        dpb.bump_before_decode(limits, &mut out);
        assert_eq!(Vec::from(out), vec![0, 4]);
    }

    #[test]
    fn latency_bumps_after_storing() {
        let limits = Limits {
            max_num_reorder: 4,
            max_latency: Some(2),
            max_dec_pic_buffering: 6,
        };
        let mut dpb = Dpb::default();
        let mut out = VecDeque::new();
        dpb.store_current(8, Some(0), Some(8), limits, &mut out);
        dpb.store_current(2, Some(1), Some(2), limits, &mut out);
        assert!(out.is_empty());
        // Picture 8 follows 2 and 4 in output order: its latency reaches 2.
        dpb.store_current(4, Some(2), Some(4), limits, &mut out);
        assert_eq!(Vec::from(out), vec![2, 4, 8]);
    }

    #[test]
    fn discard_and_unmark_empty_the_dpb() {
        let mut dpb = Dpb::default();
        let mut out = VecDeque::new();
        store(&mut dpb, 0, &mut out);
        store(&mut dpb, 2, &mut out);
        dpb.unmark_all();
        assert_eq!(dpb.waiting(), 2);
        dpb.discard_output();
        assert_eq!(dpb.len(), 0);
        assert!(out.is_empty());
    }
}
