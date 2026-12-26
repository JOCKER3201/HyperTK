// HyperTK, no upstream counterpart: H.264 picture order counts, written
// from ITU-T H.264 (08/2021) 8.2.1 (decoding process for picture order
// count: 8.2.1.1 type 0, 8.2.1.2 type 1, 8.2.1.3 type 2) and the
// memory_management_control_operation 5 rules of 7.4.3.3 and 8.2.1.
//! Picture order counts of frames (progressive streams).

use crate::bitstream::h264::{SliceHeader, Sps};

/// The SPS fields the POC derivation reads.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct PocParams {
    pub pic_order_cnt_type: u8,
    pub log2_max_frame_num: u8,
    pub log2_max_pic_order_cnt_lsb: u8,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom_field: i32,
    pub offset_for_ref_frame: Vec<i32>,
}

impl PocParams {
    /// From an SPS.
    pub fn from_sps(sps: &Sps) -> PocParams {
        PocParams {
            pic_order_cnt_type: sps.pic_order_cnt_type,
            log2_max_frame_num: sps.log2_max_frame_num,
            log2_max_pic_order_cnt_lsb: sps.log2_max_pic_order_cnt_lsb,
            offset_for_non_ref_pic: sps.offset_for_non_ref_pic,
            offset_for_top_to_bottom_field: sps.offset_for_top_to_bottom_field,
            offset_for_ref_frame: sps.offset_for_ref_frame.clone(),
        }
    }
}

/// The POC of one picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Poc {
    /// `TopFieldOrderCnt`.
    pub top: i32,
    /// `BottomFieldOrderCnt`.
    pub bottom: i32,
    /// `PicOrderCntMsb` (type 0).
    pub msb: i32,
    /// `FrameNumOffset` (types 1 and 2).
    pub frame_num_offset: i64,
}

/// The state the POC of the next picture depends on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct PocState {
    /// `prevPicOrderCntMsb` (type 0: of the previous reference picture).
    prev_msb: i32,
    /// `prevPicOrderCntLsb`.
    prev_lsb: i32,
    /// `prevFrameNumOffset` (types 1, 2: of the previous picture).
    prev_frame_num_offset: i64,
    /// `prevFrameNum`.
    prev_frame_num: u32,
}

/// The fields of a picture the POC derivation reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PocInput {
    pub idr: bool,
    pub nal_ref_idc: u8,
    pub frame_num: u32,
    pub pic_order_cnt_lsb: u32,
    pub delta_pic_order_cnt_bottom: i32,
    pub delta_pic_order_cnt: [i32; 2],
}

impl PocInput {
    /// From a slice header.
    pub fn from_header(header: &SliceHeader) -> PocInput {
        PocInput {
            idr: header.is_idr(),
            nal_ref_idc: header.nal.nal_ref_idc,
            frame_num: header.frame_num,
            pic_order_cnt_lsb: header.pic_order_cnt_lsb,
            delta_pic_order_cnt_bottom: header.delta_pic_order_cnt_bottom,
            delta_pic_order_cnt: header.delta_pic_order_cnt,
        }
    }
}

fn saturate(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

impl PocState {
    /// The state after a reset (the next picture is a random access point).
    pub fn new() -> PocState {
        PocState::default()
    }

    /// Restarts at a non-IDR random access point (recovery point) with
    /// `frame_num`: the previous values are unknown and taken as zero.
    pub fn restart_at(&mut self, frame_num: u32) {
        *self = PocState {
            prev_frame_num: frame_num,
            ..PocState::default()
        };
    }

    fn frame_num_offset(&self, params: &PocParams, input: &PocInput) -> i64 {
        if input.idr {
            0
        } else if self.prev_frame_num > input.frame_num {
            // Saturating: a hostile stream that wraps `frame_num` on every
            // picture grows the offset without bound.
            self.prev_frame_num_offset
                .saturating_add(1i64 << params.log2_max_frame_num.min(16))
        } else {
            self.prev_frame_num_offset
        }
    }

    /// `TopFieldOrderCnt` and `BottomFieldOrderCnt` of a frame (8.2.1).
    pub fn compute(&self, params: &PocParams, input: &PocInput) -> Poc {
        match params.pic_order_cnt_type {
            0 => {
                let (prev_msb, prev_lsb) = if input.idr {
                    (0, 0)
                } else {
                    (self.prev_msb, self.prev_lsb)
                };
                let max_lsb = 1i64 << params.log2_max_pic_order_cnt_lsb;
                let lsb = i64::from(input.pic_order_cnt_lsb);
                let prev_lsb = i64::from(prev_lsb);
                let msb = if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
                    i64::from(prev_msb) + max_lsb
                } else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
                    i64::from(prev_msb) - max_lsb
                } else {
                    i64::from(prev_msb)
                };
                let top = msb + lsb;
                let bottom = top + i64::from(input.delta_pic_order_cnt_bottom);
                Poc {
                    top: saturate(top),
                    bottom: saturate(bottom),
                    msb: saturate(msb),
                    frame_num_offset: 0,
                }
            }
            1 => {
                let frame_num_offset = self.frame_num_offset(params, input);
                let cycle = params.offset_for_ref_frame.len() as i64;
                let mut abs_frame_num = if cycle != 0 {
                    frame_num_offset.saturating_add(i64::from(input.frame_num))
                } else {
                    0
                };
                if input.nal_ref_idc == 0 && abs_frame_num > 0 {
                    abs_frame_num -= 1;
                }
                let mut expected = 0i64;
                if abs_frame_num > 0 {
                    let delta_per_cycle: i64 = params
                        .offset_for_ref_frame
                        .iter()
                        .map(|&o| i64::from(o))
                        .sum();
                    let cycle_count = (abs_frame_num - 1) / cycle;
                    let in_cycle = ((abs_frame_num - 1) % cycle) as usize;
                    // 8-9 and 8-10 saturate: with 255 offsets of up to
                    // 2^31 − 1 per cycle the product leaves i64 once
                    // absFrameNum passes 2^32 / 255, which a hostile
                    // stream reaches by wrapping frame_num on every
                    // picture (the counts saturate to i32 anyway).
                    expected = cycle_count.saturating_mul(delta_per_cycle).saturating_add(
                        params.offset_for_ref_frame[..=in_cycle]
                            .iter()
                            .map(|&o| i64::from(o))
                            .sum::<i64>(),
                    );
                }
                if input.nal_ref_idc == 0 {
                    expected = expected.saturating_add(i64::from(params.offset_for_non_ref_pic));
                }
                let top = expected.saturating_add(i64::from(input.delta_pic_order_cnt[0]));
                let bottom = top
                    .saturating_add(i64::from(params.offset_for_top_to_bottom_field))
                    .saturating_add(i64::from(input.delta_pic_order_cnt[1]));
                Poc {
                    top: saturate(top),
                    bottom: saturate(bottom),
                    msb: 0,
                    frame_num_offset,
                }
            }
            _ => {
                let frame_num_offset = self.frame_num_offset(params, input);
                let doubled = frame_num_offset
                    .saturating_add(i64::from(input.frame_num))
                    .saturating_mul(2);
                let temp = if input.idr {
                    0
                } else if input.nal_ref_idc == 0 {
                    doubled.saturating_sub(1)
                } else {
                    doubled
                };
                Poc {
                    top: saturate(temp),
                    bottom: saturate(temp),
                    msb: 0,
                    frame_num_offset,
                }
            }
        }
    }

    /// Updates the state after a picture was decoded and marked: `poc` as
    /// computed (before the MMCO 5 adjustment), `mmco5` whether it had
    /// memory_management_control_operation 5.
    pub fn picture_done(&mut self, params: &PocParams, input: &PocInput, poc: &Poc, mmco5: bool) {
        if input.nal_ref_idc != 0 {
            if mmco5 {
                // 8.2.1.1: the previous reference picture had MMCO 5 and is
                // a frame: TopFieldOrderCnt after the adjustment (tempPicOrderCnt
                // = Min(Top, Bottom) subtracted).
                self.prev_msb = 0;
                self.prev_lsb = poc.top - poc.top.min(poc.bottom);
            } else {
                self.prev_msb = poc.msb;
                self.prev_lsb = input.pic_order_cnt_lsb as i32;
            }
        }
        if params.pic_order_cnt_type != 0 {
            if mmco5 {
                // The picture is inferred to have had frame_num 0
                // (7.4.3.3) and prevFrameNumOffset is 0 (8.2.1.2).
                self.prev_frame_num_offset = 0;
                self.prev_frame_num = 0;
            } else {
                self.prev_frame_num_offset = poc.frame_num_offset;
                self.prev_frame_num = input.frame_num;
            }
        } else {
            self.prev_frame_num = input.frame_num;
        }
    }

    /// Updates the state for a "non-existing" frame inferred for a gap in
    /// `frame_num` (8.2.5.2): it counts as a reference picture in decoding
    /// order for `FrameNumOffset`; type 0's POC state is left alone (the
    /// frame has no `pic_order_cnt_lsb`).
    pub fn non_existing(&mut self, params: &PocParams, frame_num: u32) {
        if params.pic_order_cnt_type != 0 {
            let input = PocInput {
                idr: false,
                nal_ref_idc: 1,
                frame_num,
                pic_order_cnt_lsb: 0,
                delta_pic_order_cnt_bottom: 0,
                delta_pic_order_cnt: [0; 2],
            };
            self.prev_frame_num_offset = self.frame_num_offset(params, &input);
        }
        self.prev_frame_num = frame_num;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(poc_type: u8) -> PocParams {
        PocParams {
            pic_order_cnt_type: poc_type,
            log2_max_frame_num: 4,
            log2_max_pic_order_cnt_lsb: 4,
            offset_for_non_ref_pic: -1,
            offset_for_top_to_bottom_field: 0,
            offset_for_ref_frame: vec![2, 4],
        }
    }

    fn input(idr: bool, nal_ref_idc: u8, frame_num: u32, lsb: u32) -> PocInput {
        PocInput {
            idr,
            nal_ref_idc,
            frame_num,
            pic_order_cnt_lsb: lsb,
            delta_pic_order_cnt_bottom: 0,
            delta_pic_order_cnt: [0; 2],
        }
    }

    /// Decodes a sequence and returns each picture's TopFieldOrderCnt.
    fn run(params: &PocParams, pictures: &[(PocInput, bool)]) -> Vec<i32> {
        let mut state = PocState::new();
        pictures
            .iter()
            .map(|(input, mmco5)| {
                let poc = state.compute(params, input);
                state.picture_done(params, input, &poc, *mmco5);
                poc.top
            })
            .collect()
    }

    #[test]
    fn type_0_follows_the_msb_across_the_lsb_wrap() {
        // MaxPicOrderCntLsb 16 (8-3): reference pictures with lsb 0, 4, 8,
        // 12, 0 count 0 .. 16; a non-reference picture with lsb 14 after
        // the wrapped one lies before it (msb back to 0).
        let p = params(0);
        let pocs = run(
            &p,
            &[
                (input(true, 3, 0, 0), false),
                (input(false, 2, 1, 4), false),
                (input(false, 2, 2, 8), false),
                (input(false, 2, 3, 12), false),
                (input(false, 2, 4, 0), false),
                (input(false, 0, 5, 14), false),
                (input(false, 2, 5, 6), false),
            ],
        );
        assert_eq!(pocs, vec![0, 4, 8, 12, 16, 14, 22]);
    }

    #[test]
    fn type_0_bottom_field_order_count() {
        let p = params(0);
        let mut i = input(true, 3, 0, 2);
        i.delta_pic_order_cnt_bottom = -1;
        let poc = PocState::new().compute(&p, &i);
        assert_eq!((poc.top, poc.bottom), (2, 1));
    }

    #[test]
    fn type_0_after_mmco5_starts_from_the_adjusted_poc() {
        // 8.2.1.1: after MMCO 5 prevPicOrderCntMsb is 0 and
        // prevPicOrderCntLsb the adjusted TopFieldOrderCnt (0 for a frame
        // with equal field counts).
        let p = params(0);
        // With prevPicOrderCntLsb 6 (no MMCO 5) lsb 14 would count 14;
        // from 0 it is more than half of MaxPicOrderCntLsb away: −2.
        let pocs = run(
            &p,
            &[
                (input(true, 3, 0, 0), false),
                (input(false, 2, 1, 6), true),
                (input(false, 2, 0, 14), false),
            ],
        );
        assert_eq!(pocs, vec![0, 6, -2]);
    }

    #[test]
    fn type_1_expected_counts() {
        // offset_for_ref_frame [2, 4] (ExpectedDeltaPerPicOrderCntCycle 6),
        // offset_for_non_ref_pic −1 (8-6 .. 8-10).
        let p = params(1);
        let pocs = run(
            &p,
            &[
                (input(true, 3, 0, 0), false),
                (input(false, 2, 1, 0), false),
                (input(false, 2, 2, 0), false),
                (input(false, 2, 3, 0), false),
                (input(false, 0, 4, 0), false),
            ],
        );
        // absFrameNum 0, 1, 2, 3, and 4 − 1 = 3 for the non-reference one.
        assert_eq!(pocs, vec![0, 2, 6, 8, 7]);
    }

    #[test]
    fn type_2_counts_and_frame_num_wrap() {
        // 8-12: 2 × (FrameNumOffset + frame_num), minus 1 for
        // non-reference pictures; FrameNumOffset grows by MaxFrameNum (16)
        // when frame_num wraps.
        let p = params(2);
        let mut pictures = vec![(input(true, 3, 0, 0), false)];
        for n in 1..16 {
            pictures.push((input(false, 2, n, 0), false));
        }
        pictures.push((input(false, 0, 0, 0), false));
        pictures.push((input(false, 2, 0, 0), false));
        let pocs = run(&p, &pictures);
        assert_eq!(pocs[1], 2);
        assert_eq!(pocs[15], 30);
        assert_eq!(pocs[16], 31, "non-reference frame_num 0 after the wrap");
        assert_eq!(pocs[17], 32);
    }

    #[test]
    fn hostile_frame_num_wraps_saturate() {
        // frame_num alternating 65535 and 0 adds MaxFrameNum (2^16) to
        // FrameNumOffset on every other picture; with one offset of
        // 2^31 − 1 per cycle, 8-9's product leaves i64 after about 131000
        // pictures. The state of such a stream, reached directly:
        let mut p = params(1);
        p.log2_max_frame_num = 16;
        p.offset_for_ref_frame = vec![i32::MAX];
        p.offset_for_top_to_bottom_field = i32::MAX;
        let mut state = PocState {
            prev_frame_num: 65535,
            prev_frame_num_offset: 1 << 40,
            ..PocState::default()
        };
        let mut i = input(false, 2, 0, 0);
        i.delta_pic_order_cnt = [i32::MAX, i32::MAX];
        let poc = state.compute(&p, &i);
        assert_eq!((poc.top, poc.bottom), (i32::MAX, i32::MAX));
        state.prev_frame_num_offset = i64::MAX;
        let poc = state.compute(&p, &i);
        assert_eq!(poc.frame_num_offset, i64::MAX);
        assert_eq!(poc.top, i32::MAX);
        state.picture_done(&p, &i, &poc, false);
        // Type 2 doubles FrameNumOffset + frame_num.
        let p = params(2);
        let poc = state.compute(&p, &input(false, 0, 0, 0));
        assert_eq!(poc.top, i32::MAX);
    }

    #[test]
    fn non_existing_frames_advance_frame_num_offset() {
        let p = params(2);
        let mut state = PocState::new();
        let idr = input(true, 3, 0, 0);
        let poc = state.compute(&p, &idr);
        state.picture_done(&p, &idr, &poc, false);
        for n in 1..16 {
            state.non_existing(&p, n);
        }
        // The next picture with frame_num 2 follows the wrap.
        let poc = state.compute(&p, &input(false, 2, 2, 0));
        assert_eq!(poc.top, 2 * (16 + 2));
    }
}
