// HyperTK, no upstream counterpart.
//
// The serialised form of GVariant: writing the normal form and reading any
// input without panicking. Written from the GVariant specification
// ("GVariant Serialisation Format"): alignment is relative to the start of
// the outermost value, framing offsets are little endian in both byte
// orders and their width depends on the size of their container.

use crate::types::{self, MAX_DEPTH, align_up};
use crate::{ByteOrder, Variant, VariantType};

/// The width of the framing offsets of a container of `size` bytes.
fn offset_size_for_read(size: usize) -> usize {
    if size == 0 {
        0
    } else if size <= 0xff {
        1
    } else if size <= 0xffff {
        2
    } else if size as u64 <= 0xffff_ffff {
        4
    } else {
        8
    }
}

/// The smallest offset width that frames a body of `body` bytes with `n`
/// offsets.
fn offset_size_for_write(body: usize, n: usize) -> usize {
    if body + n <= 0xff {
        1
    } else if body + 2 * n <= 0xffff {
        2
    } else if (body + 4 * n) as u64 <= 0xffff_ffff {
        4
    } else {
        8
    }
}

fn read_offset(data: &[u8], at: usize, size: usize) -> usize {
    let mut v = [0u8; 8];
    v[..size].copy_from_slice(&data[at..at + size]);
    let v = u64::from_le_bytes(v);
    usize::try_from(v).unwrap_or(usize::MAX)
}

fn pad(out: &mut Vec<u8>, align: usize) {
    while !out.len().is_multiple_of(align) {
        out.push(0);
    }
}

fn put_offsets(out: &mut Vec<u8>, offsets: impl Iterator<Item = usize>, size: usize) {
    for o in offsets {
        out.extend_from_slice(&(o as u64).to_le_bytes()[..size]);
    }
}

macro_rules! put_int {
    ($out:expr, $v:expr, $order:expr) => {
        match $order {
            ByteOrder::Little => $out.extend_from_slice(&$v.to_le_bytes()),
            ByteOrder::Big => $out.extend_from_slice(&$v.to_be_bytes()),
        }
    };
}

/// Appends the normal form of `v`. `out` must be positioned at an offset
/// aligned for `v`'s type relative to the start of the outermost value.
pub(crate) fn write(v: &Variant, order: ByteOrder, out: &mut Vec<u8>) {
    match v {
        Variant::Boolean(b) => out.push(u8::from(*b)),
        Variant::Byte(x) => out.push(*x),
        Variant::Int16(x) => put_int!(out, x, order),
        Variant::Uint16(x) => put_int!(out, x, order),
        Variant::Int32(x) | Variant::Handle(x) => put_int!(out, x, order),
        Variant::Uint32(x) => put_int!(out, x, order),
        Variant::Int64(x) => put_int!(out, x, order),
        Variant::Uint64(x) => put_int!(out, x, order),
        Variant::Double(x) => put_int!(out, x.to_bits(), order),
        Variant::String(s) | Variant::ObjectPath(s) | Variant::Signature(s) => {
            out.extend_from_slice(s.as_bytes());
            out.push(0);
        }
        Variant::Variant(inner) => {
            write(inner, order, out);
            out.push(0);
            out.extend_from_slice(inner.variant_type().as_str().as_bytes());
        }
        Variant::Maybe(ty, inner) => {
            if let Some(inner) = inner {
                write(inner, order, out);
                if types::fixed_size(ty.as_str()).is_none() {
                    out.push(0);
                }
            }
        }
        Variant::Array(ty, elems) => {
            let align = types::alignment(ty.as_str());
            if types::fixed_size(ty.as_str()).is_some() {
                for e in elems {
                    pad(out, align);
                    write(e, order, out);
                }
            } else {
                let base = out.len();
                let mut ends = Vec::with_capacity(elems.len());
                for e in elems {
                    pad(out, align);
                    write(e, order, out);
                    ends.push(out.len() - base);
                }
                let size = offset_size_for_write(out.len() - base, ends.len());
                if !ends.is_empty() {
                    put_offsets(out, ends.into_iter(), size);
                }
            }
        }
        Variant::Tuple(items) => write_tuple(items.iter(), items.len(), order, out),
        Variant::DictEntry(k, v) => write_tuple([&**k, &**v].into_iter(), 2, order, out),
    }
}

fn write_tuple<'a>(
    items: impl Iterator<Item = &'a Variant>,
    n: usize,
    order: ByteOrder,
    out: &mut Vec<u8>,
) {
    let base = out.len();
    let mut ends = Vec::new();
    let mut all_fixed = true;
    let mut align = 1;
    for (i, item) in items.enumerate() {
        let ty = item.variant_type();
        let a = types::alignment(ty.as_str());
        align = align.max(a);
        pad(out, a);
        write(item, order, out);
        if types::fixed_size(ty.as_str()).is_none() {
            all_fixed = false;
            if i + 1 != n {
                ends.push(out.len() - base);
            }
        }
    }
    if all_fixed {
        // A fixed-size tuple is padded to its alignment; the unit is one
        // zero byte.
        let size = if n == 0 {
            1
        } else {
            align_up(out.len() - base, align)
        };
        while out.len() - base < size {
            out.push(0);
        }
    } else if !ends.is_empty() {
        let size = offset_size_for_write(out.len() - base, ends.len());
        put_offsets(out, ends.into_iter().rev(), size);
    }
}

macro_rules! get_int {
    ($t:ty, $data:expr, $order:expr) => {{
        let bytes: [u8; std::mem::size_of::<$t>()] = match $data.try_into() {
            Ok(b) => b,
            Err(_) => return None,
        };
        Some(match $order {
            ByteOrder::Little => <$t>::from_le_bytes(bytes),
            ByteOrder::Big => <$t>::from_be_bytes(bytes),
        })
    }};
}

/// A string of the serialised form: nul terminated, no other nul, UTF-8.
fn read_str(data: &[u8]) -> Option<&str> {
    let (last, body) = data.split_last()?;
    if *last != 0 || body.contains(&0) {
        return None;
    }
    std::str::from_utf8(body).ok()
}

/// The value of definite type `ty` (validated) serialised in `data`.
pub(crate) fn read(ty: &str, data: &[u8], order: ByteOrder, depth: usize) -> Variant {
    if depth > MAX_DEPTH {
        return default(ty);
    }
    read_inner(ty, data, order, depth).unwrap_or_else(|| default(ty))
}

fn vt(s: &str) -> VariantType {
    VariantType(s.to_owned())
}

fn read_inner(ty: &str, data: &[u8], order: ByteOrder, depth: usize) -> Option<Variant> {
    let c = *ty.as_bytes().first()?;
    Some(match c {
        b'b' => Variant::Boolean(get_int!(u8, data, order)? != 0),
        b'y' => Variant::Byte(get_int!(u8, data, order)?),
        b'n' => Variant::Int16(get_int!(i16, data, order)?),
        b'q' => Variant::Uint16(get_int!(u16, data, order)?),
        b'i' => Variant::Int32(get_int!(i32, data, order)?),
        b'h' => Variant::Handle(get_int!(i32, data, order)?),
        b'u' => Variant::Uint32(get_int!(u32, data, order)?),
        b'x' => Variant::Int64(get_int!(i64, data, order)?),
        b't' => Variant::Uint64(get_int!(u64, data, order)?),
        b'd' => Variant::Double(f64::from_bits(get_int!(u64, data, order)?)),
        b's' => Variant::String(read_str(data)?.to_owned()),
        b'o' => {
            let s = read_str(data)?;
            if !types::is_object_path(s) {
                return None;
            }
            Variant::ObjectPath(s.to_owned())
        }
        b'g' => {
            let s = read_str(data)?;
            if !types::is_signature(s) {
                return None;
            }
            Variant::Signature(s.to_owned())
        }
        b'v' => {
            let zero = data.iter().rposition(|&b| b == 0)?;
            let inner_ty = std::str::from_utf8(&data[zero + 1..]).ok()?;
            if !types::is_valid_definite(inner_ty) {
                return None;
            }
            // A child of fixed size whose content has another size makes
            // the variant hold the unit `()` (not the child type's default),
            // as the specification and GLib read it.
            if types::fixed_size(inner_ty).is_some_and(|size| size != zero) {
                return None;
            }
            Variant::Variant(Box::new(read(inner_ty, &data[..zero], order, depth + 1)))
        }
        b'm' => {
            let elem = &ty[1..];
            let value = match types::fixed_size(elem) {
                Some(size) if data.len() == size => Some(read(elem, data, order, depth + 1)),
                Some(_) => None,
                None if data.is_empty() => None,
                None => Some(read(elem, &data[..data.len() - 1], order, depth + 1)),
            };
            Variant::Maybe(vt(elem), value.map(Box::new))
        }
        b'a' => {
            let elem = &ty[1..];
            Variant::Array(
                vt(elem),
                read_array(elem, data, order, depth).unwrap_or_default(),
            )
        }
        b'(' => Variant::Tuple(read_tuple(ty, data, order, depth)?),
        b'{' => {
            let mut items = read_tuple(ty, data, order, depth)?.into_iter();
            let k = items.next()?;
            let v = items.next()?;
            Variant::DictEntry(Box::new(k), Box::new(v))
        }
        _ => return None,
    })
}

fn read_array(elem: &str, data: &[u8], order: ByteOrder, depth: usize) -> Option<Vec<Variant>> {
    if data.is_empty() {
        return Some(Vec::new());
    }
    if let Some(size) = types::fixed_size(elem) {
        if !data.len().is_multiple_of(size) {
            return None;
        }
        return Some(
            data.chunks_exact(size)
                .map(|chunk| read(elem, chunk, order, depth + 1))
                .collect(),
        );
    }
    let osize = offset_size_for_read(data.len());
    let last = read_offset(data, data.len() - osize, osize);
    if last > data.len() {
        return None;
    }
    let table = data.len() - last;
    if !table.is_multiple_of(osize) {
        return None;
    }
    let n = table / osize;
    let align = types::alignment(elem);
    let mut out = Vec::with_capacity(n);
    let mut prev = 0usize;
    // The first item whose bounds are out of order or out of range ends
    // the ordered part: it and every later item read as defaults (GLib
    // reads non-normal arrays this way).
    let mut ordered = true;
    for i in 0..n {
        let start = align_up(prev.min(last), align);
        let end = read_offset(data, last + i * osize, osize);
        ordered = ordered && prev <= last && start <= end && end <= last;
        let child = if ordered { &data[start..end] } else { &[][..] };
        out.push(read(elem, child, order, depth + 1));
        prev = end;
    }
    Some(out)
}

fn read_tuple(ty: &str, data: &[u8], order: ByteOrder, depth: usize) -> Option<Vec<Variant>> {
    let items = types::items(ty);
    if let Some(size) = types::fixed_size(ty)
        && data.len() != size
    {
        return None;
    }
    let osize = offset_size_for_read(data.len());
    let n_frames = items
        .iter()
        .enumerate()
        .filter(|(i, t)| i + 1 != items.len() && types::fixed_size(t).is_none())
        .count();
    // Framing offset `k` (counted from the end), when it is inside `data`.
    let frame = |k: usize| {
        let back = (k + 1).checked_mul(osize)?;
        let at = data.len().checked_sub(back)?;
        Some(read_offset(data, at, osize))
    };
    // The bounds of every item; `None` when its framing offset is missing.
    // An item after one whose end is missing starts at 0.
    let mut bounds: Vec<(usize, Option<usize>)> = Vec::with_capacity(items.len());
    let mut pos = 0usize;
    let mut k = 0usize;
    for (i, t) in items.iter().enumerate() {
        let start = align_up(pos.min(data.len()), types::alignment(t));
        let end = match types::fixed_size(t) {
            Some(size) => Some(start.saturating_add(size)),
            None if i + 1 == items.len() => n_frames
                .checked_mul(osize)
                .and_then(|table| data.len().checked_sub(table)),
            None => {
                k += 1;
                frame(k - 1)
            }
        };
        bounds.push((start, end));
        pos = end.unwrap_or(0);
    }
    // No item may reach past the end of the last one (into the offset
    // table). The first item out of order or out of range ends the ordered
    // part: it and every later item read as defaults (GLib reads non-normal
    // tuples this way).
    let last_end = bounds.last().and_then(|(_, end)| *end).unwrap_or(0);
    let mut out = Vec::with_capacity(items.len());
    let mut ordered = true;
    let mut prev_end = 0usize;
    for (t, (start, end)) in items.iter().zip(bounds) {
        ordered = ordered
            && end.is_some_and(|end| {
                prev_end <= start && start <= end && end <= data.len() && end <= last_end
            });
        let child = match end {
            Some(end) if ordered => {
                prev_end = end;
                &data[start..end]
            }
            _ => &[][..],
        };
        out.push(read(t, child, order, depth + 1));
    }
    Some(out)
}

/// The default value of a definite type.
pub(crate) fn default(ty: &str) -> Variant {
    match ty.as_bytes().first() {
        Some(b'b') => Variant::Boolean(false),
        Some(b'y') => Variant::Byte(0),
        Some(b'n') => Variant::Int16(0),
        Some(b'q') => Variant::Uint16(0),
        Some(b'i') => Variant::Int32(0),
        Some(b'h') => Variant::Handle(0),
        Some(b'u') => Variant::Uint32(0),
        Some(b'x') => Variant::Int64(0),
        Some(b't') => Variant::Uint64(0),
        Some(b'd') => Variant::Double(0.0),
        Some(b's') => Variant::String(String::new()),
        Some(b'o') => Variant::ObjectPath("/".to_owned()),
        Some(b'g') => Variant::Signature(String::new()),
        Some(b'v') => Variant::Variant(Box::new(Variant::Tuple(Vec::new()))),
        Some(b'm') => Variant::Maybe(vt(&ty[1..]), None),
        Some(b'a') => Variant::Array(vt(&ty[1..]), Vec::new()),
        Some(b'(') => Variant::Tuple(types::items(ty).into_iter().map(default).collect()),
        Some(b'{') => {
            let items = types::items(ty);
            Variant::DictEntry(Box::new(default(items[0])), Box::new(default(items[1])))
        }
        _ => panic!("hypertk-gvariant: no default value for the indefinite type {ty:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_sizes() {
        assert_eq!(offset_size_for_write(0xfe, 1), 1);
        assert_eq!(offset_size_for_write(0xff, 1), 2);
        assert_eq!(offset_size_for_read(0xff), 1);
        assert_eq!(offset_size_for_read(0x100), 2);
        assert_eq!(offset_size_for_write(0xfffd, 1), 2);
        assert_eq!(offset_size_for_write(0xfffe, 1), 4);
    }
}
