// Ported from libinput 1.31.3 (MIT):
//   src/util-bits.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: the variadic `bitmask_from_masks`/`bitmask_from_bits`/`infmask_from_bits` take slices.
// PORT: `infmask_t` owns a `Vec<Bitmask>`; `infmask_destroy` is `drop`.
// PORT: the `long_*` helpers work on `u64` words (Linux x86_64/aarch64 `unsigned long`).

pub const fn bit(x: u32) -> u32 {
    1u32 << x
}

pub const LONG_BITS: usize = 64;

pub const fn nlongs(x: usize) -> usize {
    x.div_ceil(LONG_BITS)
}

pub const fn nchars(x: usize) -> usize {
    x.div_ceil(8)
}

pub fn bit_is_set(array: &[u8], bit: usize) -> bool {
    array[bit / 8] & (1 << (bit % 8)) != 0
}

pub fn set_bit(array: &mut [u8], bit: usize) {
    array[bit / 8] |= 1 << (bit % 8);
}

pub fn clear_bit(array: &mut [u8], bit: usize) {
    array[bit / 8] &= !(1 << (bit % 8));
}

pub fn long_bit_is_set(array: &[u64], bit: usize) -> bool {
    array[bit / LONG_BITS] & (1u64 << (bit % LONG_BITS)) != 0
}

pub fn long_set_bit(array: &mut [u64], bit: usize) {
    array[bit / LONG_BITS] |= 1u64 << (bit % LONG_BITS);
}

pub fn long_clear_bit(array: &mut [u64], bit: usize) {
    array[bit / LONG_BITS] &= !(1u64 << (bit % LONG_BITS));
}

pub fn long_set_bit_state(array: &mut [u64], bit: usize, state: bool) {
    if state {
        long_set_bit(array, bit);
    } else {
        long_clear_bit(array, bit);
    }
}

pub fn long_any_bit_set(array: &[u64]) -> bool {
    assert!(!array.is_empty());
    array.iter().any(|&v| v != 0)
}

/// A 32-bit mask (`bitmask_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Bitmask {
    pub mask: u32,
}

pub const fn bitmask_size() -> usize {
    32
}

pub fn bitmask_as_u32(mask: Bitmask) -> u32 {
    mask.mask
}

pub fn bitmask_is_empty(mask: Bitmask) -> bool {
    mask.mask == 0
}

pub fn bitmask_any(mask: Bitmask, bits: Bitmask) -> bool {
    mask.mask & bits.mask != 0
}

pub fn bitmask_all(mask: Bitmask, bits: Bitmask) -> bool {
    bits.mask != 0 && (mask.mask & bits.mask) == bits.mask
}

pub fn bitmask_merge(mask: &mut Bitmask, bits: Bitmask) -> bool {
    let all = bitmask_all(*mask, bits);
    mask.mask |= bits.mask;
    all
}

pub fn bitmask_clear(mask: &mut Bitmask, bits: Bitmask) -> bool {
    let all = bitmask_all(*mask, bits);
    mask.mask &= !bits.mask;
    all
}

pub fn bitmask_bit_is_set(mask: Bitmask, bit_: u32) -> bool {
    mask.mask & bit(bit_) != 0
}

pub fn bitmask_set_bit(mask: &mut Bitmask, bit_: u32) -> bool {
    let isset = bitmask_bit_is_set(*mask, bit_);
    mask.mask |= bit(bit_);
    isset
}

pub fn bitmask_clear_bit(mask: &mut Bitmask, bit_: u32) -> bool {
    let isset = bitmask_bit_is_set(*mask, bit_);
    mask.mask &= !bit(bit_);
    isset
}

pub fn bitmask_new() -> Bitmask {
    Bitmask { mask: 0 }
}

pub fn bitmask_from_bit(bit_: u32) -> Bitmask {
    Bitmask { mask: bit(bit_) }
}

pub fn bitmask_from_u32(mask: u32) -> Bitmask {
    Bitmask { mask }
}

pub fn bitmask_from_masks(masks: &[u32]) -> Bitmask {
    bitmask_from_u32(masks.iter().fold(0, |m, v| m | v))
}

pub fn bitmask_from_bits(bits: &[u32]) -> Bitmask {
    bitmask_from_u32(bits.iter().fold(0, |m, &b| m | bit(b)))
}

/// A bitmask of unlimited size (`infmask_t`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Infmask {
    pub mask: Vec<Bitmask>,
}

fn infmask_size_for_bit(bit_: u32) -> usize {
    (bit_ as usize / bitmask_size()) + 1
}

fn infmask_ensure_size(mask: &mut Infmask, bit_: u32) {
    let required = infmask_size_for_bit(bit_);
    if required > mask.mask.len() {
        mask.mask.resize(required, bitmask_new());
    }
}

pub fn infmask_new() -> Infmask {
    Infmask { mask: Vec::new() }
}

pub fn infmask_reset(mask: &mut Infmask) {
    mask.mask = Vec::new();
}

pub fn infmask_is_empty(mask: &Infmask) -> bool {
    mask.mask.iter().all(|m| bitmask_is_empty(*m))
}

pub fn infmask_any(mask: &Infmask, bits: &Infmask) -> bool {
    mask.mask
        .iter()
        .zip(bits.mask.iter())
        .any(|(a, b)| bitmask_any(*a, *b))
}

pub fn infmask_all(mask: &Infmask, bits: &Infmask) -> bool {
    if bits.mask.is_empty() {
        return true;
    }
    if mask.mask.is_empty() {
        return false;
    }
    let min_size = mask.mask.len().min(bits.mask.len());
    for i in 0..min_size {
        if !bitmask_all(mask.mask[i], bits.mask[i]) {
            return false;
        }
    }
    bits.mask[min_size..].iter().all(|m| bitmask_is_empty(*m))
}

pub fn infmask_merge(mask: &mut Infmask, bits: &Infmask) -> bool {
    if bits.mask.is_empty() {
        return true;
    }
    infmask_ensure_size(mask, (bits.mask.len() * bitmask_size() - 1) as u32);
    let mut all = true;
    for (i, b) in bits.mask.iter().enumerate() {
        all = all && bitmask_all(mask.mask[i], *b);
        bitmask_merge(&mut mask.mask[i], *b);
    }
    all
}

pub fn infmask_clear(mask: &mut Infmask, bits: &Infmask) -> bool {
    if mask.mask.is_empty() || bits.mask.is_empty() {
        return false;
    }
    let all = infmask_all(mask, bits);
    let min_size = mask.mask.len().min(bits.mask.len());
    for i in 0..min_size {
        bitmask_clear(&mut mask.mask[i], bits.mask[i]);
    }
    all
}

pub fn infmask_bit_is_set(mask: &Infmask, bit_: u32) -> bool {
    match mask.mask.get(bit_ as usize / bitmask_size()) {
        Some(m) => bitmask_bit_is_set(*m, bit_ % bitmask_size() as u32),
        None => false,
    }
}

pub fn infmask_set_bit(mask: &mut Infmask, bit_: u32) -> bool {
    infmask_ensure_size(mask, bit_);
    let isset = infmask_bit_is_set(mask, bit_);
    bitmask_set_bit(
        &mut mask.mask[bit_ as usize / bitmask_size()],
        bit_ % bitmask_size() as u32,
    );
    isset
}

pub fn infmask_clear_bit(mask: &mut Infmask, bit_: u32) -> bool {
    if bit_ as usize / bitmask_size() >= mask.mask.len() {
        return false;
    }
    let isset = infmask_bit_is_set(mask, bit_);
    bitmask_clear_bit(
        &mut mask.mask[bit_ as usize / bitmask_size()],
        bit_ % bitmask_size() as u32,
    );
    isset
}

pub fn infmask_from_bit(bit_: u32) -> Infmask {
    let mut m = infmask_new();
    infmask_set_bit(&mut m, bit_);
    m
}

pub fn infmask_from_bits(bits: &[u32]) -> Infmask {
    let mut m = infmask_new();
    for &b in bits {
        infmask_set_bit(&mut m, b);
    }
    m
}

/// Upstream sets the bit numbered `mask` (not the bits of `mask`); kept as is.
pub fn infmask_from_u32(mask: u32) -> Infmask {
    let mut m = infmask_new();
    infmask_set_bit(&mut m, mask);
    m
}
