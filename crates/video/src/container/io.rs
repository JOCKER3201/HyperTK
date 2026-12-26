// HyperTK, no upstream counterpart: the bounded byte access the demuxers
// share. Owner: video-container.
//! Bounded access to the file ([`Source`]), a bounds-checked reader over a
//! byte slice ([`Bytes`]) and the bookkeeping of the duration observed while
//! reading ([`Observed`]).
//!
//! Every read is checked against the file's length before anything is
//! allocated, so a corrupt size can never make the demuxers allocate more
//! than the file can back.

use std::io::{self, SeekFrom};

use super::ReadSeek;
use crate::error::ContainerError;

/// Reads of at most half of this go through the read-ahead window.
const WINDOW: usize = 4096;

/// `num:den` reduced to lowest terms, when both are non-zero and the
/// reduced terms fit in 32 bits (a sample aspect ratio).
pub(super) fn reduced_ratio(num: u64, den: u64) -> Option<(u32, u32)> {
    if num == 0 || den == 0 {
        return None;
    }
    let (mut a, mut b) = (num, den);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    Some((u32::try_from(num / a).ok()?, u32::try_from(den / a).ok()?))
}

/// A `Malformed` error at `offset`.
pub(super) fn malformed(offset: u64, what: impl Into<String>) -> ContainerError {
    ContainerError::Malformed {
        offset,
        what: what.into(),
    }
}

/// The file: its length, and exact reads at absolute offsets with a small
/// read-ahead window so that the many header reads of a scan stay cheap.
pub(super) struct Source {
    reader: Box<dyn ReadSeek>,
    len: u64,
    /// Where the reader is positioned; `None` after a failed operation.
    pos: Option<u64>,
    window_start: u64,
    window: Vec<u8>,
}

impl Source {
    /// Measures the file.
    pub(super) fn new(mut reader: Box<dyn ReadSeek>) -> Result<Source, ContainerError> {
        let len = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;
        Ok(Source {
            reader,
            len,
            pos: Some(0),
            window_start: 0,
            window: Vec::new(),
        })
    }

    /// The file's length in bytes.
    pub(super) fn len(&self) -> u64 {
        self.len
    }

    fn raw_read(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), ContainerError> {
        if self.pos != Some(offset) {
            self.pos = None;
            self.reader.seek(SeekFrom::Start(offset))?;
        }
        self.pos = None;
        match self.reader.read_exact(buf) {
            Ok(()) => {
                self.pos = Some(offset + buf.len() as u64);
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                // The file shrank under us.
                Err(malformed(offset, "the file ended while it was read"))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Fills `buf` from `offset`; `Malformed` when the range is not inside
    /// the file.
    pub(super) fn read_exact_at(
        &mut self,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<(), ContainerError> {
        let size = buf.len() as u64;
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= self.len)
            .ok_or_else(|| malformed(offset, "data extends past the end of the file"))?;
        if buf.is_empty() {
            return Ok(());
        }
        let window_end = self.window_start + self.window.len() as u64;
        if offset >= self.window_start && end <= window_end {
            let from = (offset - self.window_start) as usize;
            buf.copy_from_slice(&self.window[from..from + buf.len()]);
            return Ok(());
        }
        if buf.len() <= WINDOW / 2 {
            let want = (self.len - offset).min(WINDOW as u64) as usize;
            let mut window = std::mem::take(&mut self.window);
            window.clear();
            window.resize(want, 0);
            let result = self.raw_read(offset, &mut window);
            self.window_start = offset;
            if result.is_err() {
                window.clear();
            }
            self.window = window;
            result?;
            buf.copy_from_slice(&self.window[..buf.len()]);
            Ok(())
        } else {
            self.raw_read(offset, buf)
        }
    }

    /// Up to `max` bytes from `offset` (fewer at the end of the file, none
    /// past it).
    pub(super) fn read_up_to(
        &mut self,
        offset: u64,
        max: usize,
    ) -> Result<Vec<u8>, ContainerError> {
        let available = self.len.saturating_sub(offset);
        let n = available.min(max as u64) as usize;
        let mut buf = vec![0; n];
        self.read_exact_at(offset, &mut buf)?;
        Ok(buf)
    }

    /// `size` bytes from `offset`: `Limit` above `limit`, `Malformed` when
    /// the range is not inside the file. Nothing is allocated before both
    /// checks pass.
    pub(super) fn read_vec(
        &mut self,
        offset: u64,
        size: u64,
        limit: u64,
        what: &str,
    ) -> Result<Vec<u8>, ContainerError> {
        if size > limit {
            return Err(ContainerError::Limit(format!(
                "{what} of {size} bytes (the limit is {limit})"
            )));
        }
        let fits = offset.checked_add(size).is_some_and(|end| end <= self.len);
        if !fits {
            return Err(malformed(
                offset,
                format!("{what} extends past the end of the file"),
            ));
        }
        let mut buf = vec![0; size as usize];
        self.read_exact_at(offset, &mut buf)?;
        Ok(buf)
    }
}

/// A big-endian reader over a byte slice that never reads past its end.
/// `base` is the file offset of `data[0]`, so errors name file offsets.
pub(super) struct Bytes<'a> {
    data: &'a [u8],
    pos: usize,
    base: u64,
}

impl<'a> Bytes<'a> {
    pub(super) fn new(data: &'a [u8], base: u64) -> Bytes<'a> {
        Bytes { data, pos: 0, base }
    }

    /// The file offset of the next byte.
    pub(super) fn offset(&self) -> u64 {
        self.base + self.pos as u64
    }

    /// Bytes left.
    pub(super) fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    /// A `Malformed` error at the current offset.
    pub(super) fn error(&self, what: &str) -> ContainerError {
        malformed(self.offset(), what)
    }

    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], ContainerError> {
        if n > self.remaining() {
            return Err(self.error(what));
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    pub(super) fn u8(&mut self) -> Result<u8, ContainerError> {
        Ok(self.take(1, "truncated structure")?[0])
    }

    pub(super) fn u16(&mut self) -> Result<u16, ContainerError> {
        let b = self.take(2, "truncated structure")?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub(super) fn u32(&mut self) -> Result<u32, ContainerError> {
        let b = self.take(4, "truncated structure")?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub(super) fn i32(&mut self) -> Result<i32, ContainerError> {
        Ok(self.u32()? as i32)
    }

    pub(super) fn u64(&mut self) -> Result<u64, ContainerError> {
        let b = self.take(8, "truncated structure")?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub(super) fn i64(&mut self) -> Result<i64, ContainerError> {
        Ok(self.u64()? as i64)
    }

    /// Four bytes (a box type).
    pub(super) fn fourcc(&mut self) -> Result<[u8; 4], ContainerError> {
        let b = self.take(4, "truncated structure")?;
        Ok([b[0], b[1], b[2], b[3]])
    }

    /// The next `n` bytes.
    pub(super) fn bytes(&mut self, n: usize) -> Result<&'a [u8], ContainerError> {
        self.take(n, "truncated structure")
    }

    /// Skips `n` bytes.
    pub(super) fn skip(&mut self, n: usize) -> Result<(), ContainerError> {
        self.take(n, "truncated structure").map(|_| ())
    }
}

/// The presentation duration seen while packets were read from the start of
/// the track to its end.
#[derive(Default)]
pub(super) struct Observed {
    /// The finished measurement.
    known: Option<i64>,
    /// A measurement under way: lowest `pts`, highest end.
    building: Option<(i64, i64)>,
    /// Whether packets are being read from the first one.
    from_start: bool,
}

impl Observed {
    /// A reading position was set: `from_start` when it is the first packet.
    pub(super) fn reposition(&mut self, from_start: bool) {
        self.from_start = from_start;
        self.building = None;
    }

    /// A packet was returned.
    pub(super) fn record(&mut self, pts: i64, duration: Option<i64>) {
        if !self.from_start {
            return;
        }
        let end = pts.saturating_add(duration.unwrap_or(0).max(0));
        self.building = Some(match self.building {
            None => (pts, end),
            Some((min, max)) => (min.min(pts), max.max(end)),
        });
    }

    /// The last packet was returned.
    pub(super) fn finish(&mut self) {
        if self.from_start
            && let Some((min, max)) = self.building.take()
        {
            self.known = Some(max.saturating_sub(min));
        }
    }

    /// The duration, once a whole pass has been read.
    pub(super) fn duration(&self) -> Option<i64> {
        self.known
    }
}
