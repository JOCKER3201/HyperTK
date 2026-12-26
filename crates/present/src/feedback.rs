// Ported from Mesa 26.2.0-devel (MIT):
//   src/vulkan/wsi/wsi_common_wayland.c (dmabuf feedback: format table,
//   main device, tranches; pick_format_from_surface_dmabuf_feedback,
//   sets_of_modifiers_are_the_same)
// See LICENSES/MIT-mesa.txt.
//
// PORT: one builder serves the default and the per-surface feedback (Mesa
//       has two listener sets); the default feedback keeps its tranches too
//       (Mesa folds them into one format list).
// PORT: the format table is copied out of the mapping at once (the mapping
//       is closed right away) and shared between feedbacks with `Rc`.
// PORT: formats are kept as (fourcc, modifier) pairs per tranche; the
//       Vulkan format and the modifier intersection are computed when a
//       surface allocates (`choose_format`), not when the event arrives.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;

use hypertk_vk::DrmNode;
use hypertk_vk::format::DRM_FORMAT_MOD_INVALID;

use crate::DmabufFormat;

/// `ZWP_LINUX_DMABUF_FEEDBACK_V1_TRANCHE_FLAGS_SCANOUT`.
pub(crate) const TRANCHE_FLAG_SCANOUT: u32 = 1;

/// The size of one format table entry: `u32` format, `u32` padding, `u64`
/// modifier (`struct dmabuf_feedback_format_table` entries in Mesa).
const TABLE_ENTRY_SIZE: usize = 16;

/// The compositor's format table (`zwp_linux_dmabuf_feedback_v1.format_table`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FormatTable {
    entries: Vec<(u32, u64)>,
}

impl FormatTable {
    /// Parses the table's bytes (native-endian entries; a trailing partial
    /// entry is ignored).
    pub(crate) fn from_bytes(bytes: &[u8]) -> FormatTable {
        let entries = bytes
            .as_chunks::<TABLE_ENTRY_SIZE>()
            .0
            .iter()
            .map(|e| {
                let format = u32::from_ne_bytes(e[0..4].try_into().expect("4 bytes"));
                let modifier = u64::from_ne_bytes(e[8..16].try_into().expect("8 bytes"));
                (format, modifier)
            })
            .collect();
        FormatTable { entries }
    }

    /// Maps the table's fd read-only (`MAP_PRIVATE`, as Mesa does), copies
    /// it and closes the fd.
    pub(crate) fn map(fd: OwnedFd, size: u32) -> io::Result<FormatTable> {
        if size == 0 {
            return Ok(FormatTable::default());
        }
        let size = size as usize;
        // A file shorter than the announced size would fault (SIGBUS) when
        // read through the mapping: refuse it.
        let file_size = rustix::fs::fstat(&fd)?.st_size;
        if u64::try_from(file_size).unwrap_or(0) < size as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("dmabuf format table of {file_size} bytes, {size} announced"),
            ));
        }
        // SAFETY: a fresh private read-only mapping of the compositor's
        // table; it is only read (as plain bytes) and unmapped below.
        let ptr = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                size,
                rustix::mm::ProtFlags::READ,
                rustix::mm::MapFlags::PRIVATE,
                fd.as_fd(),
                0,
            )
        }?;
        // SAFETY: the mapping covers `size` readable bytes. The compositor
        // must not shrink the file (the protocol requires a sealed or
        // otherwise stable table).
        let table =
            FormatTable::from_bytes(unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) });
        // SAFETY: unmapping the range mapped above, no longer referenced.
        unsafe { rustix::mm::munmap(ptr, size) }?;
        Ok(table)
    }

    /// Entry `index`.
    pub(crate) fn get(&self, index: usize) -> Option<(u32, u64)> {
        self.entries.get(index).copied()
    }

    /// Number of entries.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// One tranche (`struct dmabuf_feedback_tranche`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tranche {
    /// `tranche_target_device`.
    pub(crate) target_device: Option<DrmNode>,
    /// `tranche_flags`.
    pub(crate) flags: u32,
    /// The formats and modifiers of `tranche_formats`, in table order.
    pub(crate) formats: Vec<(u32, u64)>,
}

impl Tranche {
    /// Whether the tranche is for scanout.
    pub(crate) fn scanout(&self) -> bool {
        self.flags & TRANCHE_FLAG_SCANOUT != 0
    }
}

/// A complete feedback (`struct dmabuf_feedback`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Feedback {
    /// `main_device`.
    pub(crate) main_device: Option<DrmNode>,
    /// The tranches, in the compositor's order of preference.
    pub(crate) tranches: Vec<Tranche>,
    table: Option<Rc<FormatTable>>,
}

impl Feedback {
    /// Whether the feedback is valid (Mesa: "If the main_device was not
    /// advertised, we don't have valid feedback").
    pub(crate) fn is_valid(&self) -> bool {
        self.main_device.is_some()
    }

    /// The modifiers of `fourcc` in the first tranche that lists it
    /// (`pick_format_from_surface_dmabuf_feedback`), without
    /// `DRM_FORMAT_MOD_INVALID`.
    pub(crate) fn modifiers_for(&self, fourcc: u32) -> Option<Vec<u64>> {
        self.tranches.iter().find_map(|t| {
            let modifiers: Vec<u64> = t
                .formats
                .iter()
                .filter(|(f, m)| *f == fourcc && *m != DRM_FORMAT_MOD_INVALID)
                .map(|&(_, m)| m)
                .collect();
            (!modifiers.is_empty()).then_some(modifiers)
        })
    }

    /// Every format and modifier, tranche by tranche (duplicates across
    /// tranches keep their first, preferred, occurrence).
    pub(crate) fn formats(&self) -> Vec<DmabufFormat> {
        let mut out: Vec<DmabufFormat> = Vec::new();
        for tranche in &self.tranches {
            for &(fourcc, modifier) in &tranche.formats {
                if !out
                    .iter()
                    .any(|f| f.fourcc == fourcc && f.modifier == modifier)
                {
                    out.push(DmabufFormat {
                        fourcc,
                        modifier,
                        scanout: tranche.scanout(),
                    });
                }
            }
        }
        out
    }
}

/// Collects feedback events until `done`.
#[derive(Debug, Default)]
pub(crate) struct FeedbackBuilder {
    /// The last complete feedback.
    current: Feedback,
    /// The feedback being received.
    pending: Feedback,
    /// The tranche being received.
    pending_tranche: Tranche,
    /// Number of `done` events seen.
    generation: u64,
}

impl FeedbackBuilder {
    /// `format_table`.
    pub(crate) fn format_table(&mut self, table: FormatTable) {
        self.pending.table = Some(Rc::new(table));
    }

    /// `main_device` (a native-endian `dev_t` in an array).
    pub(crate) fn main_device(&mut self, device: &[u8]) {
        self.pending.main_device = DrmNode::from_dev_t_bytes(device);
        if self.pending.main_device.is_none() {
            log::warn!("dmabuf feedback: main_device of {} bytes", device.len());
        }
    }

    /// `tranche_target_device`.
    pub(crate) fn tranche_target_device(&mut self, device: &[u8]) {
        self.pending_tranche.target_device = DrmNode::from_dev_t_bytes(device);
    }

    /// `tranche_flags`.
    pub(crate) fn tranche_flags(&mut self, flags: u32) {
        self.pending_tranche.flags = flags;
    }

    /// `tranche_formats`: 16-bit native-endian indices into the table.
    pub(crate) fn tranche_formats(&mut self, indices: &[u8]) {
        // "Compositor may advertise or not a format table. If it does, we use
        // it. Otherwise, we steal the most recent advertised format table."
        if self.pending.table.is_none() {
            self.pending.table = self.current.table.clone();
        }
        let Some(table) = self.pending.table.as_ref() else {
            log::warn!("dmabuf feedback: tranche_formats without a format table");
            return;
        };
        for index in indices.as_chunks::<2>().0 {
            let index = u16::from_ne_bytes(*index) as usize;
            match table.get(index) {
                Some(entry) => self.pending_tranche.formats.push(entry),
                None => log::warn!("dmabuf feedback: format index {index} out of the table"),
            }
        }
    }

    /// `tranche_done`: "Add tranche to array of tranches."
    pub(crate) fn tranche_done(&mut self) {
        let tranche = std::mem::take(&mut self.pending_tranche);
        self.pending.tranches.push(tranche);
    }

    /// `done`: the pending feedback becomes the current one.
    pub(crate) fn done(&mut self) -> &Feedback {
        let mut finished = std::mem::take(&mut self.pending);
        if finished.table.is_none() {
            finished.table = self.current.table.clone();
        }
        self.current = finished;
        self.pending_tranche = Tranche::default();
        self.generation += 1;
        &self.current
    }

    /// The last complete feedback.
    pub(crate) fn current(&self) -> &Feedback {
        &self.current
    }

    /// Number of complete feedbacks received.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

/// `sets_of_modifiers_are_the_same`.
pub(crate) fn sets_of_modifiers_are_the_same(a: &[u64], b: &[u64]) -> bool {
    a.len() == b.len() && a.iter().all(|m| b.contains(m))
}

/// The first of `candidates` (fourccs in order of preference) for which the
/// compositor's feedback and the device share modifiers, with the
/// intersection in the compositor's order.
pub(crate) fn choose_format(
    feedback: &Feedback,
    candidates: &[u32],
    mut device_modifiers: impl FnMut(u32) -> Vec<u64>,
) -> Option<(u32, Vec<u64>)> {
    for &fourcc in candidates {
        let Some(compositor) = feedback.modifiers_for(fourcc) else {
            continue;
        };
        let device = device_modifiers(fourcc);
        let shared: Vec<u64> = compositor
            .into_iter()
            .filter(|m| device.contains(m))
            .collect();
        if !shared.is_empty() {
            return Some((fourcc, shared));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertk_vk::format::{DRM_FORMAT_MOD_LINEAR, fourcc};

    const NV_MOD: u64 = 0x0300_0000_0060_6014;

    fn table_bytes(entries: &[(u32, u64)]) -> Vec<u8> {
        let mut out = Vec::new();
        for &(format, modifier) in entries {
            out.extend_from_slice(&format.to_ne_bytes());
            out.extend_from_slice(&0u32.to_ne_bytes());
            out.extend_from_slice(&modifier.to_ne_bytes());
        }
        out
    }

    fn indices(list: &[u16]) -> Vec<u8> {
        list.iter().flat_map(|i| i.to_ne_bytes()).collect()
    }

    fn sample_table() -> Vec<(u32, u64)> {
        vec![
            (fourcc::ARGB8888, DRM_FORMAT_MOD_LINEAR),
            (fourcc::ARGB8888, NV_MOD),
            (fourcc::XRGB8888, DRM_FORMAT_MOD_LINEAR),
            (fourcc::ABGR8888, DRM_FORMAT_MOD_INVALID),
        ]
    }

    #[test]
    fn format_table_parses_entries() {
        let mut bytes = table_bytes(&sample_table());
        bytes.extend_from_slice(&[1, 2, 3]); // a partial entry is ignored
        let table = FormatTable::from_bytes(&bytes);
        assert_eq!(table.len(), 4);
        assert_eq!(table.get(1), Some((fourcc::ARGB8888, NV_MOD)));
        assert_eq!(table.get(4), None);
    }

    #[test]
    fn format_table_maps_a_memfd() {
        let bytes = table_bytes(&sample_table());
        let fd = rustix::fs::memfd_create("table", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
        rustix::io::write(&fd, &bytes).unwrap();
        let table = FormatTable::map(fd, bytes.len() as u32).unwrap();
        assert_eq!(table, FormatTable::from_bytes(&bytes));
    }

    #[test]
    fn format_table_shorter_than_announced_is_refused() {
        // Reading past the end of the file through the mapping would raise
        // SIGBUS.
        let bytes = table_bytes(&sample_table());
        let fd = rustix::fs::memfd_create("table", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
        rustix::io::write(&fd, &bytes).unwrap();
        let err = FormatTable::map(fd, bytes.len() as u32 + 4096).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    fn feed(builder: &mut FeedbackBuilder, main: u64, tranches: &[(u32, &[u16])], table: bool) {
        if table {
            builder.format_table(FormatTable::from_bytes(&table_bytes(&sample_table())));
        }
        builder.main_device(&main.to_ne_bytes());
        for &(flags, list) in tranches {
            builder.tranche_target_device(&main.to_ne_bytes());
            builder.tranche_flags(flags);
            builder.tranche_formats(&indices(list));
            builder.tranche_done();
        }
        builder.done();
    }

    #[test]
    fn feedback_flow_builds_tranches() {
        let node = DrmNode {
            major: 226,
            minor: 128,
        };
        let mut builder = FeedbackBuilder::default();
        assert!(!builder.current().is_valid());
        feed(
            &mut builder,
            node.dev_t(),
            &[(TRANCHE_FLAG_SCANOUT, &[1]), (0, &[0, 1, 2, 3, 99])],
            true,
        );
        let fb = builder.current();
        assert_eq!(builder.generation(), 1);
        assert!(fb.is_valid());
        assert_eq!(fb.main_device, Some(node));
        assert_eq!(fb.tranches.len(), 2);
        assert!(fb.tranches[0].scanout());
        assert_eq!(fb.tranches[0].target_device, Some(node));
        assert_eq!(fb.tranches[1].formats.len(), 4, "index 99 skipped");
        // The scanout tranche wins for ARGB8888.
        assert_eq!(fb.modifiers_for(fourcc::ARGB8888), Some(vec![NV_MOD]));
        assert_eq!(
            fb.modifiers_for(fourcc::XRGB8888),
            Some(vec![DRM_FORMAT_MOD_LINEAR])
        );
        // Only the implicit modifier: nothing usable.
        assert_eq!(fb.modifiers_for(fourcc::ABGR8888), None);
        let formats = fb.formats();
        assert_eq!(formats.len(), 4);
        assert_eq!(
            formats[0],
            DmabufFormat {
                fourcc: fourcc::ARGB8888,
                modifier: NV_MOD,
                scanout: true
            }
        );
        assert!(!formats[1].scanout);
    }

    #[test]
    fn later_feedback_reuses_the_table() {
        let mut builder = FeedbackBuilder::default();
        feed(&mut builder, 1, &[(0, &[0])], true);
        // A second feedback without format_table steals the previous table.
        feed(&mut builder, 2, &[(0, &[2])], false);
        let fb = builder.current();
        assert_eq!(builder.generation(), 2);
        assert_eq!(
            fb.tranches[0].formats,
            vec![(fourcc::XRGB8888, DRM_FORMAT_MOD_LINEAR)]
        );
    }

    #[test]
    fn modifier_sets_compare_as_sets() {
        assert!(sets_of_modifiers_are_the_same(&[1, 2, 3], &[3, 1, 2]));
        assert!(!sets_of_modifiers_are_the_same(&[1, 2], &[1, 2, 3]));
        assert!(!sets_of_modifiers_are_the_same(&[1, 2], &[1, 3]));
        assert!(sets_of_modifiers_are_the_same(&[], &[]));
    }

    #[test]
    fn choose_format_intersects_with_the_device() {
        let mut builder = FeedbackBuilder::default();
        feed(
            &mut builder,
            1,
            &[(TRANCHE_FLAG_SCANOUT, &[1]), (0, &[0, 2, 3])],
            true,
        );
        let fb = builder.current();
        // The device renders ARGB8888 only linearly: the scanout tranche
        // lists NV_MOD only, so ARGB8888 has no shared modifier, and the
        // next candidate wins.
        let device = |f: u32| match f {
            fourcc::ARGB8888 | fourcc::XRGB8888 => vec![DRM_FORMAT_MOD_LINEAR],
            _ => vec![],
        };
        assert_eq!(
            choose_format(fb, &[fourcc::ARGB8888, fourcc::XRGB8888], device),
            Some((fourcc::XRGB8888, vec![DRM_FORMAT_MOD_LINEAR]))
        );
        let nvidia = |f: u32| match f {
            fourcc::ARGB8888 => vec![NV_MOD, DRM_FORMAT_MOD_LINEAR],
            _ => vec![],
        };
        assert_eq!(
            choose_format(fb, &[fourcc::ARGB8888], nvidia),
            Some((fourcc::ARGB8888, vec![NV_MOD]))
        );
        assert_eq!(choose_format(fb, &[fourcc::ABGR8888], nvidia), None);
    }
}
