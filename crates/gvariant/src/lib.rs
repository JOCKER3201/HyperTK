//! GVariant: types, serialised form and text form.
//!
//! HyperTK, no upstream counterpart: written from the GVariant
//! specification (GLib's implementation is LGPL and is not read). The
//! public interface is fixed in docs/API.md, section 12.
//!
//! [`VariantType`] is a validated type string; [`Variant`] an owned value.
//! The serialised form follows the specification's normal form (alignment,
//! framing offsets of 1, 2, 4 or 8 bytes, maybe and variant encodings) in
//! either byte order; reading never fails: like GLib's deserialiser,
//! malformed data yields the default value of the expected type where the
//! specification says so. The text form is GLib's `g_variant_print` and
//! `g_variant_parse` syntax (`[1, 2]`, `@as []`, `{'a': <1>}`, `just 3`,
//! `nothing`, `b"bytes"`, `uint32 7`, ...).

#![forbid(unsafe_code)]

mod serial;
mod text;
mod types;

use std::collections::BTreeMap;
use std::fmt;

/// Byte order of a serialised value.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ByteOrder {
    /// Little endian.
    Little,
    /// Big endian.
    Big,
}

impl ByteOrder {
    /// The machine's byte order.
    pub const NATIVE: ByteOrder = if cfg!(target_endian = "little") {
        ByteOrder::Little
    } else {
        ByteOrder::Big
    };
}

/// An error: an invalid type string, or a text-form parse error.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Error {
    /// What is wrong.
    pub message: String,
    /// Byte range in the input the error is about.
    pub position: std::ops::Range<usize>,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}-{}: {}",
            self.position.start, self.position.end, self.message
        )
    }
}

impl std::error::Error for Error {}

/// A valid GVariant type string (`s`, `a{sv}`, `(iu)`, `mas`, `*`, `?`, `r`).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct VariantType(pub(crate) String);

impl VariantType {
    /// Validates a type string.
    pub fn new(text: &str) -> Result<VariantType, Error> {
        match types::scan(text.as_bytes(), 0, 0) {
            Ok(end) if end == text.len() => Ok(VariantType(text.to_owned())),
            Ok(end) => Err(Error {
                message: format!("trailing characters after the type '{}'", &text[..end]),
                position: end..text.len(),
            }),
            Err(pos) => Err(Error {
                message: format!("invalid type string '{text}'"),
                position: pos..(pos + 1).min(text.len()).max(pos),
            }),
        }
    }

    /// The type string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Without `*`, `?` or `r`.
    pub fn is_definite(&self) -> bool {
        types::is_definite(&self.0)
    }

    /// A basic type (`b y n q i u x t h d s o g`).
    pub fn is_basic(&self) -> bool {
        self.0.len() == 1 && types::is_basic_char(self.0.as_bytes()[0])
    }

    /// The element type of an array or maybe.
    pub fn element(&self) -> Option<VariantType> {
        match self.0.as_bytes()[0] {
            b'a' | b'm' => Some(VariantType(self.0[1..].to_owned())),
            _ => None,
        }
    }

    /// The item types of a tuple or dict entry.
    pub fn items(&self) -> Option<Vec<VariantType>> {
        match self.0.as_bytes()[0] {
            b'(' | b'{' => Some(
                types::items(&self.0)
                    .into_iter()
                    .map(|t| VariantType(t.to_owned()))
                    .collect(),
            ),
            _ => None,
        }
    }

    /// The fixed serialised size, `None` for variable-size types.
    pub fn fixed_size(&self) -> Option<usize> {
        if !self.is_definite() {
            return None;
        }
        types::fixed_size(&self.0)
    }

    /// The alignment (1, 2, 4 or 8).
    pub fn alignment(&self) -> usize {
        types::alignment(&self.0)
    }

    /// Whether `value`'s type matches this (possibly indefinite) type.
    pub fn matches(&self, other: &VariantType) -> bool {
        types::matches(&self.0, &other.0)
    }

    /// A type known to be valid (crate-internal constructor).
    fn known(text: &str) -> VariantType {
        debug_assert!(types::is_valid(text), "invalid type {text:?}");
        VariantType(text.to_owned())
    }
}

impl std::str::FromStr for VariantType {
    type Err = Error;

    fn from_str(text: &str) -> Result<VariantType, Error> {
        VariantType::new(text)
    }
}

impl fmt::Display for VariantType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A GVariant value.
#[derive(Clone, PartialEq, Debug)]
pub enum Variant {
    /// `b`.
    Boolean(bool),
    /// `y`.
    Byte(u8),
    /// `n`.
    Int16(i16),
    /// `q`.
    Uint16(u16),
    /// `i`.
    Int32(i32),
    /// `u`.
    Uint32(u32),
    /// `x`.
    Int64(i64),
    /// `t`.
    Uint64(u64),
    /// `h` (an index into a message's fd list).
    Handle(i32),
    /// `d`.
    Double(f64),
    /// `s`.
    String(String),
    /// `o`.
    ObjectPath(String),
    /// `g`.
    Signature(String),
    /// `v`.
    Variant(Box<Variant>),
    /// `m<element>`: the element type and the value if there is one.
    Maybe(VariantType, Option<Box<Variant>>),
    /// `a<element>`: the element type (needed for empty arrays) and the
    /// elements.
    Array(VariantType, Vec<Variant>),
    /// `(...)`; `()` is the unit.
    Tuple(Vec<Variant>),
    /// `{kv}`.
    DictEntry(Box<Variant>, Box<Variant>),
}

impl Variant {
    /// The value's (definite) type.
    pub fn variant_type(&self) -> VariantType {
        let mut s = String::new();
        self.push_type(&mut s);
        VariantType(s)
    }

    fn push_type(&self, s: &mut String) {
        let c = match self {
            Variant::Boolean(_) => 'b',
            Variant::Byte(_) => 'y',
            Variant::Int16(_) => 'n',
            Variant::Uint16(_) => 'q',
            Variant::Int32(_) => 'i',
            Variant::Uint32(_) => 'u',
            Variant::Int64(_) => 'x',
            Variant::Uint64(_) => 't',
            Variant::Handle(_) => 'h',
            Variant::Double(_) => 'd',
            Variant::String(_) => 's',
            Variant::ObjectPath(_) => 'o',
            Variant::Signature(_) => 'g',
            Variant::Variant(_) => 'v',
            Variant::Maybe(t, _) => {
                s.push('m');
                s.push_str(t.as_str());
                return;
            }
            Variant::Array(t, _) => {
                s.push('a');
                s.push_str(t.as_str());
                return;
            }
            Variant::Tuple(items) => {
                s.push('(');
                for i in items {
                    i.push_type(s);
                }
                ')'
            }
            Variant::DictEntry(k, v) => {
                s.push('{');
                k.push_type(s);
                v.push_type(s);
                '}'
            }
        };
        s.push(c);
    }

    /// Reads the serialised form of a value of type `ty` (which must be
    /// definite). Never fails: malformed parts read as the type's default.
    ///
    /// # Panics
    ///
    /// When `ty` is indefinite (a bug of the caller).
    pub fn from_bytes(ty: &VariantType, data: &[u8], order: ByteOrder) -> Variant {
        assert!(
            ty.is_definite(),
            "hypertk-gvariant: from_bytes needs a definite type, got {ty}"
        );
        serial::read(ty.as_str(), data, order, 0)
    }

    /// Writes the normal form.
    pub fn to_bytes(&self, order: ByteOrder) -> Vec<u8> {
        let mut out = Vec::new();
        serial::write(self, order, &mut out);
        out
    }

    /// Whether `data` is the normal form of a value of type `ty`.
    pub fn is_normal_form(ty: &VariantType, data: &[u8], order: ByteOrder) -> bool {
        if !ty.is_definite() {
            return false;
        }
        // The normal form is unique: data is normal exactly when writing
        // what it reads gives the same bytes back.
        Variant::from_bytes(ty, data, order).to_bytes(order) == data
    }

    /// The default (zero) value of a definite type.
    ///
    /// # Panics
    ///
    /// When `ty` is indefinite (a bug of the caller).
    pub fn default_for(ty: &VariantType) -> Variant {
        serial::default(ty.as_str())
    }

    /// Parses the text form; `ty` gives the expected type where the text
    /// leaves it open (`[]`, numbers).
    pub fn parse(text: &str, ty: Option<&VariantType>) -> Result<Variant, Error> {
        text::parse(text, ty)
    }

    /// The text form (`g_variant_print`); with `annotate`, type annotations
    /// where the text would otherwise not round-trip to the same type.
    pub fn print(&self, annotate: bool) -> String {
        let mut out = String::new();
        text::print(self, annotate, &mut out);
        out
    }

    /// A string array (`as`).
    pub fn string_array<S: AsRef<str>>(items: &[S]) -> Variant {
        Variant::Array(
            VariantType::known("s"),
            items
                .iter()
                .map(|s| Variant::String(s.as_ref().to_owned()))
                .collect(),
        )
    }

    /// `b` as bool.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Variant::Boolean(b) => Some(*b),
            _ => None,
        }
    }

    /// Any integer type that fits in `i64`.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Variant::Byte(x) => Some(x.into()),
            Variant::Int16(x) => Some(x.into()),
            Variant::Uint16(x) => Some(x.into()),
            Variant::Int32(x) => Some(x.into()),
            Variant::Uint32(x) => Some(x.into()),
            Variant::Int64(x) => Some(x),
            Variant::Uint64(x) => i64::try_from(x).ok(),
            _ => None,
        }
    }

    /// Any unsigned integer type.
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Variant::Byte(x) => Some(x.into()),
            Variant::Uint16(x) => Some(x.into()),
            Variant::Uint32(x) => Some(x.into()),
            Variant::Uint64(x) => Some(x),
            _ => None,
        }
    }

    /// `d`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Variant::Double(d) => Some(*d),
            _ => None,
        }
    }

    /// `s`, `o` or `g`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Variant::String(s) | Variant::ObjectPath(s) | Variant::Signature(s) => Some(s),
            _ => None,
        }
    }

    /// `as`, `ao` or `ag`.
    pub fn as_strv(&self) -> Option<Vec<&str>> {
        match self {
            Variant::Array(t, items) if matches!(t.as_str(), "s" | "o" | "g") => {
                items.iter().map(Variant::as_str).collect()
            }
            _ => None,
        }
    }

    /// The content of a `v`.
    pub fn as_variant(&self) -> Option<&Variant> {
        match self {
            Variant::Variant(v) => Some(v),
            _ => None,
        }
    }

    /// The value of `key` in a dictionary with string keys (`a{s*}`).
    pub fn lookup(&self, key: &str) -> Option<&Variant> {
        match self {
            Variant::Array(_, items) => items.iter().find_map(|e| match e {
                Variant::DictEntry(k, v) if k.as_str() == Some(key) => Some(&**v),
                _ => None,
            }),
            _ => None,
        }
    }

    /// Converts to a Rust type.
    pub fn get<T: FromVariant>(&self) -> Option<T> {
        T::from_variant(self)
    }
}

impl fmt::Display for Variant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.print(true))
    }
}

/// Rust values that convert to a [`Variant`].
pub trait ToVariant {
    /// The GVariant type of every value of the Rust type.
    fn static_type() -> VariantType
    where
        Self: Sized;
    /// The value.
    fn to_variant(&self) -> Variant;
}

/// Rust values a [`Variant`] converts to.
pub trait FromVariant: Sized {
    /// The value, `None` on a type mismatch.
    fn from_variant(variant: &Variant) -> Option<Self>;
}

macro_rules! scalar_conversions {
    ($($t:ty => $variant:ident, $code:literal;)*) => {$(
        impl ToVariant for $t {
            fn static_type() -> VariantType {
                VariantType::known($code)
            }
            fn to_variant(&self) -> Variant {
                Variant::$variant(self.clone())
            }
        }
        impl FromVariant for $t {
            fn from_variant(variant: &Variant) -> Option<Self> {
                match variant {
                    Variant::$variant(v) => Some(v.clone()),
                    _ => None,
                }
            }
        }
    )*};
}

scalar_conversions! {
    bool => Boolean, "b";
    u8 => Byte, "y";
    i16 => Int16, "n";
    u16 => Uint16, "q";
    i32 => Int32, "i";
    u32 => Uint32, "u";
    i64 => Int64, "x";
    u64 => Uint64, "t";
    f64 => Double, "d";
    String => String, "s";
}

impl ToVariant for &str {
    fn static_type() -> VariantType {
        VariantType::known("s")
    }
    fn to_variant(&self) -> Variant {
        Variant::String((*self).to_owned())
    }
}

impl<T: ToVariant> ToVariant for Vec<T> {
    fn static_type() -> VariantType {
        VariantType(format!("a{}", T::static_type().as_str()))
    }
    fn to_variant(&self) -> Variant {
        Variant::Array(
            T::static_type(),
            self.iter().map(ToVariant::to_variant).collect(),
        )
    }
}

impl<T: FromVariant> FromVariant for Vec<T> {
    fn from_variant(variant: &Variant) -> Option<Self> {
        match variant {
            Variant::Array(_, items) => items.iter().map(T::from_variant).collect(),
            _ => None,
        }
    }
}

impl<T: ToVariant> ToVariant for Option<T> {
    fn static_type() -> VariantType {
        VariantType(format!("m{}", T::static_type().as_str()))
    }
    fn to_variant(&self) -> Variant {
        Variant::Maybe(
            T::static_type(),
            self.as_ref().map(|v| Box::new(v.to_variant())),
        )
    }
}

impl<T: FromVariant> FromVariant for Option<T> {
    fn from_variant(variant: &Variant) -> Option<Self> {
        match variant {
            Variant::Maybe(_, None) => Some(None),
            Variant::Maybe(_, Some(v)) => T::from_variant(v).map(Some),
            _ => None,
        }
    }
}

impl<V: ToVariant> ToVariant for BTreeMap<String, V> {
    fn static_type() -> VariantType {
        VariantType(format!("a{{s{}}}", V::static_type().as_str()))
    }
    fn to_variant(&self) -> Variant {
        Variant::Array(
            VariantType(format!("{{s{}}}", V::static_type().as_str())),
            self.iter()
                .map(|(k, v)| {
                    Variant::DictEntry(
                        Box::new(Variant::String(k.clone())),
                        Box::new(v.to_variant()),
                    )
                })
                .collect(),
        )
    }
}

impl<V: FromVariant> FromVariant for BTreeMap<String, V> {
    fn from_variant(variant: &Variant) -> Option<Self> {
        match variant {
            Variant::Array(t, items) if t.as_str().starts_with("{s") => items
                .iter()
                .map(|e| match e {
                    Variant::DictEntry(k, v) => match &**k {
                        Variant::String(k) => Some((k.clone(), V::from_variant(v)?)),
                        _ => None,
                    },
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }
}

/// A `Variant` converts as a boxed `v`: `to_variant` wraps it, and
/// `from_variant` unwraps a `v` (so `BTreeMap<String, Variant>` is `a{sv}`).
impl ToVariant for Variant {
    fn static_type() -> VariantType {
        VariantType::known("v")
    }
    fn to_variant(&self) -> Variant {
        Variant::Variant(Box::new(self.clone()))
    }
}

impl FromVariant for Variant {
    fn from_variant(variant: &Variant) -> Option<Self> {
        match variant {
            Variant::Variant(v) => Some((**v).clone()),
            _ => None,
        }
    }
}
