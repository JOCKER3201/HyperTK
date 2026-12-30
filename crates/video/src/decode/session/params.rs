// HyperTK, no upstream counterpart: session parameters objects, written from
// the Vulkan specification (VkVideoSessionParametersKHR and the codec
// extensions' parameter keys: H.264 SPS by seq_parameter_set_id, PPS by
// (seq_parameter_set_id, pic_parameter_set_id); H.265 VPS by
// vps_video_parameter_set_id, SPS by (VPS id, SPS id), PPS by (VPS id, SPS
// id, PPS id); AV1 one sequence header).
//! Creation of `VkVideoSessionParametersKHR` from [`SessionParameters`].

use hyperwm_vulkan::{ash, vk};

use crate::decode::session::SessionParameters;
use crate::error::DecodeError;
use crate::types::Codec;

/// Keeps the last structure of every key (a later definition of an id
/// replaces an earlier one; Vulkan refuses duplicate keys).
fn dedup_by_key<T: Copy, K: PartialEq>(
    items: impl Iterator<Item = T>,
    key: impl Fn(&T) -> K,
) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for item in items {
        let k = key(&item);
        match out.iter_mut().find(|o| key(o) == k) {
            Some(existing) => *existing = item,
            None => out.push(item),
        }
    }
    out
}

/// The codec of `parameters`.
pub(crate) fn codec_of(parameters: &SessionParameters<'_>) -> Codec {
    match parameters {
        SessionParameters::H264 { .. } => Codec::H264,
        SessionParameters::H265 { .. } => Codec::H265,
        SessionParameters::Av1 { .. } => Codec::Av1,
    }
}

/// Creates a parameters object of `session` holding every set of
/// `parameters`.
pub(crate) fn create(
    device: &ash::Device,
    video: &ash::khr::video_queue::Device,
    session: vk::VideoSessionKHR,
    parameters: &SessionParameters<'_>,
) -> Result<vk::VideoSessionParametersKHR, DecodeError> {
    let mut raw = vk::VideoSessionParametersKHR::null();
    let result = match parameters {
        SessionParameters::H264 { sps, pps } => {
            let sps = dedup_by_key(sps.iter().map(|s| *s.get()), |s| s.seq_parameter_set_id);
            let pps = dedup_by_key(pps.iter().map(|p| *p.get()), |p| {
                (p.seq_parameter_set_id, p.pic_parameter_set_id)
            });
            let add = vk::VideoDecodeH264SessionParametersAddInfoKHR::default()
                .std_sp_ss(&sps)
                .std_pp_ss(&pps);
            let mut h264 = vk::VideoDecodeH264SessionParametersCreateInfoKHR::default()
                .max_std_sps_count(sps.len() as u32)
                .max_std_pps_count(pps.len() as u32)
                .parameters_add_info(&add);
            let info = vk::VideoSessionParametersCreateInfoKHR::default()
                .video_session(session)
                .push_next(&mut h264);
            // SAFETY: valid creation parameters for a session of this
            // device; the std structures' pointers point into their owners,
            // which outlive this call (`Std`'s contract).
            unsafe {
                (video.fp().create_video_session_parameters_khr)(
                    device.handle(),
                    &info,
                    std::ptr::null(),
                    &mut raw,
                )
            }
        }
        SessionParameters::H265 { vps, sps, pps } => {
            let vps = dedup_by_key(vps.iter().map(|v| *v.get()), |v| {
                v.vps_video_parameter_set_id
            });
            let sps = dedup_by_key(sps.iter().map(|s| *s.get()), |s| {
                (s.sps_video_parameter_set_id, s.sps_seq_parameter_set_id)
            });
            let pps = dedup_by_key(pps.iter().map(|p| *p.get()), |p| {
                (
                    p.sps_video_parameter_set_id,
                    p.pps_seq_parameter_set_id,
                    p.pps_pic_parameter_set_id,
                )
            });
            let add = vk::VideoDecodeH265SessionParametersAddInfoKHR::default()
                .std_vp_ss(&vps)
                .std_sp_ss(&sps)
                .std_pp_ss(&pps);
            let mut h265 = vk::VideoDecodeH265SessionParametersCreateInfoKHR::default()
                .max_std_vps_count(vps.len() as u32)
                .max_std_sps_count(sps.len() as u32)
                .max_std_pps_count(pps.len() as u32)
                .parameters_add_info(&add);
            let info = vk::VideoSessionParametersCreateInfoKHR::default()
                .video_session(session)
                .push_next(&mut h265);
            // SAFETY: as above.
            unsafe {
                (video.fp().create_video_session_parameters_khr)(
                    device.handle(),
                    &info,
                    std::ptr::null(),
                    &mut raw,
                )
            }
        }
        SessionParameters::Av1 { sequence } => {
            let mut av1 = vk::VideoDecodeAV1SessionParametersCreateInfoKHR::default()
                .std_sequence_header(sequence.get());
            let info = vk::VideoSessionParametersCreateInfoKHR::default()
                .video_session(session)
                .push_next(&mut av1);
            // SAFETY: as above.
            unsafe {
                (video.fp().create_video_session_parameters_khr)(
                    device.handle(),
                    &info,
                    std::ptr::null(),
                    &mut raw,
                )
            }
        }
    };
    if result != vk::Result::SUCCESS {
        return Err(result.into());
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_definitions_replace_earlier_ones() {
        let items = [(0u8, 'a'), (1, 'b'), (0, 'c')];
        let out = dedup_by_key(items.iter().copied(), |(id, _)| *id);
        assert_eq!(out, vec![(0, 'c'), (1, 'b')]);
    }
}
