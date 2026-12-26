//! HyperTK, no upstream counterpart: conversions between GVDB values and
//! GVariant values.

use hypertk_gvariant::{ByteOrder, Variant, VariantType};
use hypertk_gvdb::ValueRef;

/// The byte order of a file (native unless byteswapped).
pub(crate) fn file_order(byteswapped: bool) -> ByteOrder {
    match (byteswapped, ByteOrder::NATIVE) {
        (false, order) => order,
        (true, ByteOrder::Little) => ByteOrder::Big,
        (true, ByteOrder::Big) => ByteOrder::Little,
    }
}

/// The value stored in a GVDB value item (a serialised `v`).
pub(crate) fn decode(value: ValueRef<'_>) -> Option<Variant> {
    let (type_string, data) = value.split_variant()?;
    let ty = VariantType::new(type_string).ok()?;
    if !ty.is_definite() {
        return None;
    }
    Some(Variant::from_bytes(
        &ty,
        data,
        file_order(value.byteswapped),
    ))
}

/// The bytes of a GVDB value item holding `value` (a `v` in native order).
pub(crate) fn encode(value: &Variant) -> Vec<u8> {
    Variant::Variant(Box::new(value.clone())).to_bytes(ByteOrder::NATIVE)
}
