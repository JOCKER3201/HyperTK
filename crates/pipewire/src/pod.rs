// Ported from PipeWire 1.6.12 (MIT):
//   spa/include/spa/pod/pod.h, builder.h, parser.h, iter.h, body.h
// See LICENSES/MIT-pipewire.txt.
//
// PORT: the builder writes into a growable Vec<u8> instead of a caller's
// PORT: fixed buffer with overflow callbacks; frame sizes are computed at
// PORT: pop from the write offset instead of being added up on every write.
// PORT: the parser returns the owned value tree `Pod` besides the cursor API.
// PORT: `Pod::to_bytes` writes an `Array`/`Choice` with the tree's own child
// PORT: header (`spa_pod_builder_array` style), so empty arrays keep their
// PORT: child type; items whose body is not `child_size` long are cut or
// PORT: zero-padded to it.
// PORT: hostile input bounds beyond upstream's: nesting depth (MAX_DEPTH)
// PORT: and a budget of values per parse (MAX_VALUES); unknown types are
// PORT: rejected instead of kept opaque (the tree has no variant for them).
// PORT: a last POD without its padding is accepted (upstream's parser asks
// PORT: for the padded size in bounds).
//
// Owner: pipewire-protocol.

//! SPA PODs ("plain old data"): PipeWire's self-describing binary values.
//!
//! **Layout** (`pod.h`): every POD is a header of two native-endian `u32`
//! (`size` of the body in bytes, `type` from [`crate::spa::types`]) followed
//! by the body, padded with zeros to a multiple of 8 bytes; `size` does not
//! count the padding. Bodies: `None` empty; `Bool`, `Id`, `Int` 4 bytes
//! (`Bool` as `i32` 0/1); `Long`, `Double` 8; `Float` 4; `String` the bytes
//! and a NUL; `Bytes` raw; `Rectangle` `u32 width, u32 height`; `Fraction`
//! `u32 num, u32 denom`; `Bitmap` raw; `Array` a child header (`size` of
//! one element, `type`) then the elements packed without padding; `Struct`
//! PODs one after another; `Object` `u32 type, u32 id` then properties
//! (`u32 key, u32 flags`, a POD); `Sequence` `u32 unit, u32 pad` then
//! controls (`u32 offset, u32 type`, a POD); `Pointer` `u32 type, u32 pad,
//! u64 value`; `Fd` `i64` (an index into the message's fds); `Choice` `u32
//! type, u32 flags`, a child header, the elements packed as in `Array`.
//!
//! [`Pod`] is the owned value tree; [`PodBuilder`] writes PODs as
//! `spa_pod_builder` does (frames for the containers); [`PodParser`] reads
//! them as `spa_pod_parser` does. `Pod::to_bytes` and `Pod::parse` are the
//! two directions over the tree.
//!
//! **Hostile input.** Parsing never panics: every read is bounds-checked,
//! bodies of `SPA_POD_MAX_SIZE` (1 MiB) or more are rejected as upstream
//! does, a body shorter than its type's minimum is `Invalid` (a longer one
//! is accepted and its first bytes are read, as `SPA_POD_CHECK` does),
//! containers nest at most [`MAX_DEPTH`] deep, and one parse produces at
//! most 262144 values (arrays of one-byte elements would otherwise turn a
//! 1 MiB body into a million tree nodes).

use std::fmt;

use crate::spa::types;

/// A parse failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PodError {
    /// Fewer bytes than a header or than the header's `size` says.
    Truncated,
    /// A type that does not fit (e.g. an `Array` child size of 0 with
    /// elements following, a `String` without NUL, a `Bool` body shorter
    /// than 4 bytes, an unknown type, more values than one parse allows).
    Invalid(String),
    /// [`PodParser`] expected another type.
    UnexpectedType {
        /// The type id that was expected (`SPA_TYPE_*`).
        expected: u32,
        /// The type id that was found (`SPA_TYPE_*`).
        found: u32,
    },
    /// Containers nested deeper than [`MAX_DEPTH`].
    TooDeep,
}

impl fmt::Display for PodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PodError::Truncated => f.write_str("truncated POD"),
            PodError::Invalid(what) => write!(f, "invalid POD: {what}"),
            PodError::UnexpectedType { expected, found } => {
                write!(f, "unexpected POD type {found} (expected {expected})")
            }
            PodError::TooDeep => f.write_str("POD nested too deeply"),
        }
    }
}

impl std::error::Error for PodError {}

/// The deepest nesting the parser accepts (HyperTK's bound against hostile
/// input; PipeWire's own PODs nest a few levels).
pub const MAX_DEPTH: usize = 64;

/// `SPA_POD_ALIGN`.
const POD_ALIGN: usize = 8;
/// `SPA_POD_MAX_SIZE`: bodies of this size or more are invalid
/// (`SPA_POD_IS_VALID`).
const POD_MAX_SIZE: u32 = 1 << 20;
/// The most values one parse produces (HyperTK's bound, see the module
/// docs).
const MAX_VALUES: usize = 1 << 18;

/// `SPA_POD_BUILDER_FLAG_BODY`: inside an `Array`/`Choice`, write bodies
/// only.
const FLAG_BODY: u8 = 1 << 0;
/// `SPA_POD_BUILDER_FLAG_FIRST`: the next element of an `Array`/`Choice`
/// is the first one and writes the child header.
const FLAG_FIRST: u8 = 1 << 1;

/// A POD value. `Send + Sync`.
#[derive(Clone, Debug, PartialEq)]
pub enum Pod {
    /// `SPA_TYPE_None`.
    None,
    /// `SPA_TYPE_Bool`.
    Bool(bool),
    /// `SPA_TYPE_Id`.
    Id(u32),
    /// `SPA_TYPE_Int`.
    Int(i32),
    /// `SPA_TYPE_Long`.
    Long(i64),
    /// `SPA_TYPE_Float`.
    Float(f32),
    /// `SPA_TYPE_Double`.
    Double(f64),
    /// The bytes before the NUL as UTF-8 (lossy).
    String(String),
    /// `SPA_TYPE_Bytes`.
    Bytes(Vec<u8>),
    /// `SPA_TYPE_Rectangle`.
    Rectangle {
        /// The width.
        width: u32,
        /// The height.
        height: u32,
    },
    /// `SPA_TYPE_Fraction`.
    Fraction {
        /// The numerator.
        num: u32,
        /// The denominator.
        denom: u32,
    },
    /// `SPA_TYPE_Bitmap`.
    Bitmap(Vec<u8>),
    /// `SPA_TYPE_Array`.
    Array(PodArray),
    /// `SPA_TYPE_Struct`: the fields.
    Struct(Vec<Pod>),
    /// `SPA_TYPE_Object`.
    Object(PodObject),
    /// `SPA_TYPE_Sequence`.
    Sequence(PodSequence),
    /// `SPA_TYPE_Pointer`.
    Pointer {
        /// The pointer's type (`SPA_TYPE_*`).
        pointer_type: u32,
        /// The pointer's value.
        value: u64,
    },
    /// An index into the message's fds.
    Fd(i64),
    /// `SPA_TYPE_Choice`.
    Choice(PodChoice),
}

/// An array: elements of one type and size.
#[derive(Clone, Debug, PartialEq)]
pub struct PodArray {
    /// The elements' type.
    pub child_type: u32,
    /// The size of one element's body.
    pub child_size: u32,
    /// The elements (each a POD of `child_type`).
    pub items: Vec<Pod>,
}

/// An object: a type, an id (the param id for params) and properties.
#[derive(Clone, Debug, PartialEq)]
pub struct PodObject {
    /// `SPA_TYPE_OBJECT_*`.
    pub object_type: u32,
    /// For params: the `SPA_PARAM_*` id.
    pub object_id: u32,
    /// The object's properties, in order.
    pub properties: Vec<PodProperty>,
}

/// One property of an object.
#[derive(Clone, Debug, PartialEq)]
pub struct PodProperty {
    /// The property's key (`SPA_PROP_*`, `SPA_FORMAT_*`, ... by the object type).
    pub key: u32,
    /// `SPA_POD_PROP_FLAG_*`.
    pub flags: u32,
    /// The property's value.
    pub value: Pod,
}

/// A choice (`SPA_CHOICE_None` 0, `Range` 1, `Step` 2, `Enum` 3, `Flags`
/// 4) of values of one type.
#[derive(Clone, Debug, PartialEq)]
pub struct PodChoice {
    /// `SPA_CHOICE_*`.
    pub choice_type: u32,
    /// The choice's flags.
    pub flags: u32,
    /// The values' type.
    pub child_type: u32,
    /// The size of one value's body.
    pub child_size: u32,
    /// The values: the default first, then the alternatives by the choice type.
    pub items: Vec<Pod>,
}

/// A sequence of timed controls.
#[derive(Clone, Debug, PartialEq)]
pub struct PodSequence {
    /// The unit of the controls' offsets.
    pub unit: u32,
    /// The controls, in order.
    pub controls: Vec<PodControl>,
}

/// One control of a sequence.
#[derive(Clone, Debug, PartialEq)]
pub struct PodControl {
    /// The control's offset in the sequence's unit.
    pub offset: u32,
    /// `SPA_CONTROL_*`.
    pub control_type: u32,
    /// The control's value.
    pub value: Pod,
}

impl Pod {
    /// The POD's type (`SPA_TYPE_*`).
    pub fn type_id(&self) -> u32 {
        match self {
            Pod::None => types::NONE,
            Pod::Bool(_) => types::BOOL,
            Pod::Id(_) => types::ID,
            Pod::Int(_) => types::INT,
            Pod::Long(_) => types::LONG,
            Pod::Float(_) => types::FLOAT,
            Pod::Double(_) => types::DOUBLE,
            Pod::String(_) => types::STRING,
            Pod::Bytes(_) => types::BYTES,
            Pod::Rectangle { .. } => types::RECTANGLE,
            Pod::Fraction { .. } => types::FRACTION,
            Pod::Bitmap(_) => types::BITMAP,
            Pod::Array(_) => types::ARRAY,
            Pod::Struct(_) => types::STRUCT,
            Pod::Object(_) => types::OBJECT,
            Pod::Sequence(_) => types::SEQUENCE,
            Pod::Pointer { .. } => types::POINTER,
            Pod::Fd(_) => types::FD,
            Pod::Choice(_) => types::CHOICE,
        }
    }

    /// Encodes the POD (header, body, padding).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut builder = PodBuilder::new();
        builder.pod(self);
        builder.finish()
    }

    /// Parses one POD from the start of `bytes`; returns it and the bytes
    /// used (padding included, when present).
    pub fn parse(bytes: &[u8]) -> Result<(Pod, usize), PodError> {
        let mut budget = Budget::new();
        parse_pod_at(bytes, 1, &mut budget)
    }

    /// The object, if this is one.
    pub fn as_object(&self) -> Option<&PodObject> {
        match self {
            Pod::Object(object) => Some(object),
            _ => None,
        }
    }

    /// The struct's fields, if this is one.
    pub fn as_struct(&self) -> Option<&[Pod]> {
        match self {
            Pod::Struct(fields) => Some(fields),
            _ => None,
        }
    }

    /// `Bool`, or the first value of a `Choice` of `Bool`.
    pub fn as_bool(&self) -> Option<bool> {
        match self.choice_default() {
            Pod::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// `Int` (or `Id`), or the first value of a `Choice` of them.
    pub fn as_i32(&self) -> Option<i32> {
        match self.choice_default() {
            Pod::Int(value) => Some(*value),
            Pod::Id(value) => Some(*value as i32),
            _ => None,
        }
    }

    /// `Id` (or a non-negative `Int`), or the first value of a `Choice`.
    pub fn as_id(&self) -> Option<u32> {
        match self.choice_default() {
            Pod::Id(value) => Some(*value),
            Pod::Int(value) => u32::try_from(*value).ok(),
            _ => None,
        }
    }

    /// `Float` (or `Double`), or the first value of a `Choice`.
    pub fn as_f32(&self) -> Option<f32> {
        match self.choice_default() {
            Pod::Float(value) => Some(*value),
            Pod::Double(value) => Some(*value as f32),
            _ => None,
        }
    }

    /// `String`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Pod::String(text) => Some(text),
            _ => None,
        }
    }

    /// An `Array` of `Float`.
    pub fn as_f32_array(&self) -> Option<Vec<f32>> {
        match self {
            Pod::Array(array) if array.child_type == types::FLOAT => array
                .items
                .iter()
                .map(|item| match item {
                    Pod::Float(value) => Some(*value),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }

    /// An `Array` of `Id` (or `Int`).
    pub fn as_id_array(&self) -> Option<Vec<u32>> {
        match self {
            Pod::Array(array)
                if array.child_type == types::ID || array.child_type == types::INT =>
            {
                array
                    .items
                    .iter()
                    .map(|item| match item {
                        Pod::Id(value) => Some(*value),
                        Pod::Int(value) => Some(*value as u32),
                        _ => None,
                    })
                    .collect()
            }
            _ => None,
        }
    }

    /// An array POD of floats (`child_size` 4, `SPA_TYPE_Float`).
    pub fn float_array(values: &[f32]) -> Pod {
        Pod::Array(PodArray {
            child_type: crate::spa::types::FLOAT,
            child_size: 4,
            items: values.iter().map(|v| Pod::Float(*v)).collect(),
        })
    }

    /// An array POD of ids (`child_size` 4, `SPA_TYPE_Id`).
    pub fn id_array(values: &[u32]) -> Pod {
        Pod::Array(PodArray {
            child_type: crate::spa::types::ID,
            child_size: 4,
            items: values.iter().map(|v| Pod::Id(*v)).collect(),
        })
    }

    /// The first value of a `Choice`, or the POD itself.
    fn choice_default(&self) -> &Pod {
        match self {
            Pod::Choice(choice) => choice.items.first().unwrap_or(&Pod::None),
            other => other,
        }
    }
}

impl PodObject {
    /// The value of the first property with this key.
    pub fn get(&self, key: u32) -> Option<&Pod> {
        self.properties
            .iter()
            .find(|property| property.key == key)
            .map(|property| &property.value)
    }
}

/// A container opened in a [`PodBuilder`].
#[must_use = "close the container with PodBuilder::pop"]
pub struct Frame {
    /// Where the container's header starts.
    offset: usize,
    /// The builder's flags before the container was opened.
    flags: u8,
}

/// Writes PODs (`spa_pod_builder`). Containers are opened with `push_*`
/// and closed with [`PodBuilder::pop`], which writes their size; scalars
/// inside an `Array` or `Choice` frame are written as packed elements
/// (body only), elsewhere as whole PODs. Every POD written at the top
/// level or in a `Struct`, `Object` or `Sequence` is padded to 8 bytes.
#[derive(Default)]
pub struct PodBuilder {
    data: Vec<u8>,
    /// `spa_pod_builder_state.flags`.
    flags: u8,
}

impl PodBuilder {
    /// An empty builder.
    pub fn new() -> PodBuilder {
        PodBuilder::default()
    }

    /// The bytes written so far.
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// The bytes (every frame must have been popped).
    pub fn finish(self) -> Vec<u8> {
        self.data
    }

    /// Writes a whole value tree.
    pub fn pod(&mut self, pod: &Pod) {
        match pod {
            Pod::None => self.none(),
            Pod::Bool(value) => self.bool(*value),
            Pod::Id(value) => self.id(*value),
            Pod::Int(value) => self.int(*value),
            Pod::Long(value) => self.long(*value),
            Pod::Float(value) => self.float(*value),
            Pod::Double(value) => self.double(*value),
            Pod::String(value) => self.string(Some(value)),
            Pod::Bytes(value) => self.bytes_pod(value),
            Pod::Rectangle { width, height } => self.rectangle(*width, *height),
            Pod::Fraction { num, denom } => self.fraction(*num, *denom),
            Pod::Bitmap(value) => self.primitive(types::BITMAP, value),
            Pod::Array(array) => {
                let mut body =
                    Vec::with_capacity(8 + array.items.len() * array.child_size as usize);
                body.extend_from_slice(&array.child_size.to_ne_bytes());
                body.extend_from_slice(&array.child_type.to_ne_bytes());
                push_items(&mut body, &array.items, array.child_size);
                self.primitive(types::ARRAY, &body);
            }
            Pod::Struct(fields) => {
                let frame = self.push_struct();
                for field in fields {
                    self.pod(field);
                }
                self.pop(frame);
            }
            Pod::Object(object) => {
                let frame = self.push_object(object.object_type, object.object_id);
                for property in &object.properties {
                    self.prop(property.key, property.flags);
                    self.pod(&property.value);
                }
                self.pop(frame);
            }
            Pod::Sequence(sequence) => {
                let frame = self.push_sequence(sequence.unit);
                for control in &sequence.controls {
                    self.control(control.offset, control.control_type);
                    self.pod(&control.value);
                }
                self.pop(frame);
            }
            Pod::Pointer {
                pointer_type,
                value,
            } => {
                let mut body = [0u8; 16];
                body[0..4].copy_from_slice(&pointer_type.to_ne_bytes());
                body[8..16].copy_from_slice(&value.to_ne_bytes());
                self.primitive(types::POINTER, &body);
            }
            Pod::Fd(index) => self.fd(*index),
            Pod::Choice(choice) => {
                let mut body =
                    Vec::with_capacity(16 + choice.items.len() * choice.child_size as usize);
                body.extend_from_slice(&choice.choice_type.to_ne_bytes());
                body.extend_from_slice(&choice.flags.to_ne_bytes());
                body.extend_from_slice(&choice.child_size.to_ne_bytes());
                body.extend_from_slice(&choice.child_type.to_ne_bytes());
                push_items(&mut body, &choice.items, choice.child_size);
                self.primitive(types::CHOICE, &body);
            }
        }
    }

    /// Writes a `None`.
    pub fn none(&mut self) {
        self.primitive(types::NONE, &[]);
    }

    /// Writes a `Bool`.
    pub fn bool(&mut self, value: bool) {
        self.primitive(types::BOOL, &i32::from(value).to_ne_bytes());
    }

    /// Writes an `Id`.
    pub fn id(&mut self, value: u32) {
        self.primitive(types::ID, &value.to_ne_bytes());
    }

    /// Writes an `Int`.
    pub fn int(&mut self, value: i32) {
        self.primitive(types::INT, &value.to_ne_bytes());
    }

    /// Writes a `Long`.
    pub fn long(&mut self, value: i64) {
        self.primitive(types::LONG, &value.to_ne_bytes());
    }

    /// Writes a `Float`.
    pub fn float(&mut self, value: f32) {
        self.primitive(types::FLOAT, &value.to_ne_bytes());
    }

    /// Writes a `Double`.
    pub fn double(&mut self, value: f64) {
        self.primitive(types::DOUBLE, &value.to_ne_bytes());
    }

    /// A string (`None` writes a `None` POD, as `spa_pod_builder_string`
    /// of NULL in the protocol's marshalling does).
    pub fn string(&mut self, value: Option<&str>) {
        match value {
            Some(text) => {
                // spa_pod_builder_string_len: the bytes and a NUL suffix.
                let mut body = Vec::with_capacity(text.len() + 1);
                body.extend_from_slice(text.as_bytes());
                body.push(0);
                self.primitive(types::STRING, &body);
            }
            None => self.none(),
        }
    }

    /// Writes a `Bytes`.
    pub fn bytes_pod(&mut self, value: &[u8]) {
        self.primitive(types::BYTES, value);
    }

    /// Writes a `Rectangle`.
    pub fn rectangle(&mut self, width: u32, height: u32) {
        let mut body = [0u8; 8];
        body[0..4].copy_from_slice(&width.to_ne_bytes());
        body[4..8].copy_from_slice(&height.to_ne_bytes());
        self.primitive(types::RECTANGLE, &body);
    }

    /// Writes a `Fraction`.
    pub fn fraction(&mut self, num: u32, denom: u32) {
        let mut body = [0u8; 8];
        body[0..4].copy_from_slice(&num.to_ne_bytes());
        body[4..8].copy_from_slice(&denom.to_ne_bytes());
        self.primitive(types::FRACTION, &body);
    }

    /// Writes an `Fd` (the index into the message's fds).
    pub fn fd(&mut self, index: i64) {
        self.primitive(types::FD, &index.to_ne_bytes());
    }

    /// Opens a `Struct`.
    pub fn push_struct(&mut self) -> Frame {
        self.push(types::STRUCT, &[])
    }

    /// Opens an `Object`.
    pub fn push_object(&mut self, object_type: u32, object_id: u32) -> Frame {
        let mut body = [0u8; 8];
        body[0..4].copy_from_slice(&object_type.to_ne_bytes());
        body[4..8].copy_from_slice(&object_id.to_ne_bytes());
        self.push(types::OBJECT, &body)
    }

    /// Writes a property header inside an `Object` frame; the next POD is
    /// its value.
    pub fn prop(&mut self, key: u32, flags: u32) {
        self.raw(&key.to_ne_bytes());
        self.raw(&flags.to_ne_bytes());
    }

    /// Opens an `Array` (its element header is written with the first
    /// element; an empty array gets `child_size` 0 and type `None`, as
    /// `spa_pod_builder_pop` leaves it).
    pub fn push_array(&mut self) -> Frame {
        self.push(types::ARRAY, &[])
    }

    /// Opens a `Choice` of this type and flags.
    pub fn push_choice(&mut self, choice_type: u32, flags: u32) -> Frame {
        let mut body = [0u8; 8];
        body[0..4].copy_from_slice(&choice_type.to_ne_bytes());
        body[4..8].copy_from_slice(&flags.to_ne_bytes());
        self.push(types::CHOICE, &body)
    }

    /// Opens a `Sequence` with this unit.
    pub fn push_sequence(&mut self, unit: u32) -> Frame {
        let mut body = [0u8; 8];
        body[0..4].copy_from_slice(&unit.to_ne_bytes());
        self.push(types::SEQUENCE, &body)
    }

    /// Writes a control header inside a `Sequence` frame; the next POD is
    /// its value.
    pub fn control(&mut self, offset: u32, control_type: u32) {
        self.raw(&offset.to_ne_bytes());
        self.raw(&control_type.to_ne_bytes());
    }

    /// Closes the innermost frame (frames close in reverse order).
    pub fn pop(&mut self, frame: Frame) {
        if self.flags & FLAG_FIRST != 0 {
            // An empty Array or Choice: the child header of no element.
            self.raw(&0u32.to_ne_bytes());
            self.raw(&types::NONE.to_ne_bytes());
        }
        let size = self.data.len().saturating_sub(frame.offset + 8);
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        if let Some(header) = self.data.get_mut(frame.offset..frame.offset + 4) {
            header.copy_from_slice(&size.to_ne_bytes());
        }
        self.flags = frame.flags;
        self.pad();
    }

    /// `spa_pod_builder_raw`.
    fn raw(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    /// `spa_pod_builder_pad`: zeros up to the next multiple of 8, except
    /// for packed elements.
    fn pad(&mut self) {
        if self.flags == FLAG_BODY {
            return;
        }
        let rest = self.data.len() % POD_ALIGN;
        if rest != 0 {
            self.data.resize(self.data.len() + POD_ALIGN - rest, 0);
        }
    }

    /// `spa_pod_builder_primitive_body`: the header (unless inside an
    /// `Array`/`Choice` after its first element), the body, the padding.
    fn primitive(&mut self, pod_type: u32, body: &[u8]) {
        if self.flags != FLAG_BODY {
            self.flags &= !FLAG_FIRST;
            let size = u32::try_from(body.len()).unwrap_or(u32::MAX);
            self.raw(&size.to_ne_bytes());
            self.raw(&pod_type.to_ne_bytes());
        }
        self.raw(body);
        self.pad();
    }

    /// `spa_pod_builder_push_*`: the header with size 0 (written at pop),
    /// the fixed part of the body, and the frame.
    fn push(&mut self, pod_type: u32, fixed_body: &[u8]) -> Frame {
        let offset = self.data.len();
        self.raw(&0u32.to_ne_bytes());
        self.raw(&pod_type.to_ne_bytes());
        self.raw(fixed_body);
        let frame = Frame {
            offset,
            flags: self.flags,
        };
        if pod_type == types::ARRAY || pod_type == types::CHOICE {
            self.flags = FLAG_FIRST | FLAG_BODY;
        }
        frame
    }
}

/// Appends the bodies of `items`, each cut or zero-padded to `child_size`.
fn push_items(body: &mut Vec<u8>, items: &[Pod], child_size: u32) {
    let child_size = child_size as usize;
    if child_size == 0 {
        return;
    }
    for item in items {
        let bytes = item.to_bytes();
        let size = read_u32(&bytes, 0).unwrap_or(0) as usize;
        let item_body = bytes.get(8..8 + size).unwrap_or(&[]);
        let start = body.len();
        body.extend_from_slice(&item_body[..item_body.len().min(child_size)]);
        body.resize(start + child_size, 0);
    }
}

/// Reads PODs (`spa_pod_parser`): a cursor over the bytes of a POD stream
/// or of a container's body.
pub struct PodParser<'a> {
    data: &'a [u8],
    offset: usize,
    /// The nesting level of the container whose body this is (0 for a
    /// top-level stream).
    depth: usize,
}

impl<'a> PodParser<'a> {
    /// A parser over `data`.
    pub fn new(data: &'a [u8]) -> PodParser<'a> {
        PodParser {
            data,
            offset: 0,
            depth: 0,
        }
    }

    /// Whether every byte was consumed.
    pub fn at_end(&self) -> bool {
        self.offset >= self.data.len()
    }

    /// The next POD's type without consuming it.
    pub fn peek_type(&self) -> Option<u32> {
        read_u32(self.data, self.offset.checked_add(4)?)
    }

    /// The next POD as a value tree.
    pub fn pod(&mut self) -> Result<Pod, PodError> {
        let rest = self.data.get(self.offset..).unwrap_or(&[]);
        let mut budget = Budget::new();
        let (pod, used) = parse_pod_at(rest, self.depth + 1, &mut budget)?;
        self.offset += used;
        Ok(pod)
    }

    /// Enters a `Struct`: the returned parser reads its fields.
    pub fn push_struct(&mut self) -> Result<PodParser<'a>, PodError> {
        let current = self.current()?;
        if current.pod_type != types::STRUCT {
            return Err(PodError::UnexpectedType {
                expected: types::STRUCT,
                found: current.pod_type,
            });
        }
        if self.depth + 1 > MAX_DEPTH {
            return Err(PodError::TooDeep);
        }
        self.offset += current.used;
        Ok(PodParser {
            data: current.body,
            offset: 0,
            depth: self.depth + 1,
        })
    }

    /// A `Bool`.
    pub fn bool(&mut self) -> Result<bool, PodError> {
        let body = self.scalar(types::BOOL)?;
        Ok(read_i32(body, 0).ok_or(PodError::Truncated)? != 0)
    }

    /// An `Id`.
    pub fn id(&mut self) -> Result<u32, PodError> {
        let body = self.scalar(types::ID)?;
        read_u32(body, 0).ok_or(PodError::Truncated)
    }

    /// An `Int`.
    pub fn int(&mut self) -> Result<i32, PodError> {
        let body = self.scalar(types::INT)?;
        read_i32(body, 0).ok_or(PodError::Truncated)
    }

    /// A `Long`.
    pub fn long(&mut self) -> Result<i64, PodError> {
        let body = self.scalar(types::LONG)?;
        read_i64(body, 0).ok_or(PodError::Truncated)
    }

    /// A `Float`.
    pub fn float(&mut self) -> Result<f32, PodError> {
        let body = self.scalar(types::FLOAT)?;
        read_u32(body, 0)
            .map(f32::from_bits)
            .ok_or(PodError::Truncated)
    }

    /// A `Double`.
    pub fn double(&mut self) -> Result<f64, PodError> {
        let body = self.scalar(types::DOUBLE)?;
        read_u64(body, 0)
            .map(f64::from_bits)
            .ok_or(PodError::Truncated)
    }

    /// A `String`, or `None` for a `None` POD (a NULL string in the
    /// protocol).
    pub fn string(&mut self) -> Result<Option<String>, PodError> {
        let current = self.current()?;
        let (pod_type, body) = unwrap_choice_none(current.pod_type, current.body);
        match pod_type {
            types::NONE => {
                self.offset += current.used;
                Ok(None)
            }
            types::STRING => {
                let text = string_body(body)?;
                self.offset += current.used;
                Ok(Some(text))
            }
            found => Err(PodError::UnexpectedType {
                expected: types::STRING,
                found,
            }),
        }
    }

    /// A `Bytes`.
    pub fn bytes(&mut self) -> Result<Vec<u8>, PodError> {
        let body = self.scalar(types::BYTES)?;
        Ok(body.to_vec())
    }

    /// An `Fd` (the index into the message's fds).
    pub fn fd(&mut self) -> Result<i64, PodError> {
        let body = self.scalar(types::FD)?;
        read_i64(body, 0).ok_or(PodError::Truncated)
    }

    /// Skips the next POD without parsing its body.
    pub(crate) fn skip(&mut self) -> Result<(), PodError> {
        let current = self.current()?;
        self.offset += current.used;
        Ok(())
    }

    /// The header and body of the next POD (bounds checked).
    fn current(&self) -> Result<Current<'a>, PodError> {
        let rest = self.data.get(self.offset..).unwrap_or(&[]);
        let (size, pod_type) = read_header(rest)?;
        let end = 8 + size as usize;
        Ok(Current {
            pod_type,
            body: &rest[8..end],
            used: padded(end).min(rest.len()),
        })
    }

    /// The body of the next POD if it has type `expected` (or is a
    /// `Choice` of type `None` of it) and its type's minimum size; consumes
    /// it only then.
    fn scalar(&mut self, expected: u32) -> Result<&'a [u8], PodError> {
        let current = self.current()?;
        let (pod_type, body) = unwrap_choice_none(current.pod_type, current.body);
        if pod_type != expected {
            return Err(PodError::UnexpectedType {
                expected,
                found: pod_type,
            });
        }
        check_min_size(pod_type, body.len())?;
        self.offset += current.used;
        Ok(body)
    }
}

/// The next POD of a [`PodParser`].
struct Current<'a> {
    pod_type: u32,
    body: &'a [u8],
    /// Header, body and the padding that is present.
    used: usize,
}

/// How many values one parse may still produce.
struct Budget {
    left: usize,
}

impl Budget {
    fn new() -> Budget {
        Budget { left: MAX_VALUES }
    }

    fn take(&mut self) -> Result<(), PodError> {
        if self.left == 0 {
            return Err(PodError::Invalid("too many values".into()));
        }
        self.left -= 1;
        Ok(())
    }
}

/// `size` rounded up to `SPA_POD_ALIGN`.
fn padded(size: usize) -> usize {
    size.div_ceil(POD_ALIGN) * POD_ALIGN
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_ne_bytes(slice.try_into().ok()?))
}

fn read_i32(bytes: &[u8], at: usize) -> Option<i32> {
    read_u32(bytes, at).map(|value| value as i32)
}

fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
    let slice = bytes.get(at..at.checked_add(8)?)?;
    Some(u64::from_ne_bytes(slice.try_into().ok()?))
}

fn read_i64(bytes: &[u8], at: usize) -> Option<i64> {
    read_u64(bytes, at).map(|value| value as i64)
}

/// A POD header at the start of `bytes`: `(size, type)`, with the body in
/// bounds and the size valid (`SPA_POD_IS_VALID`).
fn read_header(bytes: &[u8]) -> Result<(u32, u32), PodError> {
    let size = read_u32(bytes, 0).ok_or(PodError::Truncated)?;
    let pod_type = read_u32(bytes, 4).ok_or(PodError::Truncated)?;
    if size >= POD_MAX_SIZE {
        return Err(PodError::Invalid(format!("body of {size} bytes")));
    }
    if 8 + size as usize > bytes.len() {
        return Err(PodError::Truncated);
    }
    Ok((size, pod_type))
}

/// `spa_pod_type_size`: the smallest body of a type.
fn min_size(pod_type: u32) -> usize {
    match pod_type {
        types::STRING | types::BITMAP => 1,
        types::BOOL | types::ID | types::INT | types::FLOAT => 4,
        types::LONG
        | types::DOUBLE
        | types::FD
        | types::RECTANGLE
        | types::FRACTION
        | types::ARRAY
        | types::OBJECT
        | types::SEQUENCE => 8,
        types::POINTER | types::CHOICE => 16,
        _ => 0,
    }
}

fn check_min_size(pod_type: u32, size: usize) -> Result<(), PodError> {
    let min = min_size(pod_type);
    if size < min {
        return Err(PodError::Invalid(format!(
            "body of type {pod_type} has {size} bytes, needs {min}"
        )));
    }
    Ok(())
}

/// A `Choice` of type `None` stands for its single value (what
/// `spa_pod_parser_get` collects from it).
fn unwrap_choice_none(pod_type: u32, body: &[u8]) -> (u32, &[u8]) {
    if pod_type != types::CHOICE {
        return (pod_type, body);
    }
    let choice_type = read_u32(body, 0);
    let child_size = read_u32(body, 8);
    let child_type = read_u32(body, 12);
    match (choice_type, child_size, child_type) {
        (Some(crate::spa::choice::NONE), Some(size), Some(child_type)) => {
            match body.get(16..16usize.saturating_add(size as usize)) {
                Some(value) => (child_type, value),
                None => (pod_type, body),
            }
        }
        _ => (pod_type, body),
    }
}

/// A `String` body: the bytes before the first NUL; the last byte must be
/// a NUL (`spa_pod_body_get_string`).
fn string_body(body: &[u8]) -> Result<String, PodError> {
    match body.last() {
        Some(0) => {
            let end = body
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(body.len());
            Ok(String::from_utf8_lossy(&body[..end]).into_owned())
        }
        Some(_) => Err(PodError::Invalid("string without NUL".into())),
        None => Err(PodError::Invalid("empty string body".into())),
    }
}

/// Parses the POD at the start of `bytes` at nesting level `depth`;
/// returns it and the bytes used (padding included, when present).
fn parse_pod_at(bytes: &[u8], depth: usize, budget: &mut Budget) -> Result<(Pod, usize), PodError> {
    let (size, pod_type) = read_header(bytes)?;
    let end = 8 + size as usize;
    let pod = parse_body(pod_type, &bytes[8..end], depth, budget)?;
    Ok((pod, padded(end).min(bytes.len())))
}

/// Containers at a level deeper than [`MAX_DEPTH`] are refused.
fn enter(depth: usize) -> Result<(), PodError> {
    if depth > MAX_DEPTH {
        Err(PodError::TooDeep)
    } else {
        Ok(())
    }
}

/// Parses a body of `pod_type`; `depth` is the level of the POD itself.
fn parse_body(
    pod_type: u32,
    body: &[u8],
    depth: usize,
    budget: &mut Budget,
) -> Result<Pod, PodError> {
    budget.take()?;
    check_min_size(pod_type, body.len())?;
    let u32_at = |at: usize| read_u32(body, at).ok_or(PodError::Truncated);
    let pod = match pod_type {
        types::NONE => Pod::None,
        types::BOOL => Pod::Bool(u32_at(0)? != 0),
        types::ID => Pod::Id(u32_at(0)?),
        types::INT => Pod::Int(u32_at(0)? as i32),
        types::LONG => Pod::Long(read_i64(body, 0).ok_or(PodError::Truncated)?),
        types::FLOAT => Pod::Float(f32::from_bits(u32_at(0)?)),
        types::DOUBLE => Pod::Double(f64::from_bits(
            read_u64(body, 0).ok_or(PodError::Truncated)?,
        )),
        types::STRING => Pod::String(string_body(body)?),
        types::BYTES => Pod::Bytes(body.to_vec()),
        types::RECTANGLE => Pod::Rectangle {
            width: u32_at(0)?,
            height: u32_at(4)?,
        },
        types::FRACTION => Pod::Fraction {
            num: u32_at(0)?,
            denom: u32_at(4)?,
        },
        types::BITMAP => Pod::Bitmap(body.to_vec()),
        types::ARRAY => {
            enter(depth)?;
            let child_size = u32_at(0)?;
            let child_type = u32_at(4)?;
            let items = parse_values(child_type, child_size, &body[8..], depth + 1, budget)?;
            Pod::Array(PodArray {
                child_type,
                child_size,
                items,
            })
        }
        types::CHOICE => {
            enter(depth)?;
            let choice_type = u32_at(0)?;
            let flags = u32_at(4)?;
            let child_size = u32_at(8)?;
            let child_type = u32_at(12)?;
            let items = parse_values(child_type, child_size, &body[16..], depth + 1, budget)?;
            Pod::Choice(PodChoice {
                choice_type,
                flags,
                child_type,
                child_size,
                items,
            })
        }
        types::STRUCT => {
            enter(depth)?;
            let mut fields = Vec::new();
            let mut offset = 0;
            while offset < body.len() {
                let (field, used) = parse_pod_at(&body[offset..], depth + 1, budget)?;
                fields.push(field);
                offset += used;
            }
            Pod::Struct(fields)
        }
        types::OBJECT => {
            enter(depth)?;
            let object_type = u32_at(0)?;
            let object_id = u32_at(4)?;
            let mut properties = Vec::new();
            let mut offset = 8;
            while offset < body.len() {
                let key = read_u32(body, offset).ok_or(PodError::Truncated)?;
                let flags = read_u32(body, offset + 4).ok_or(PodError::Truncated)?;
                let rest = body.get(offset + 8..).ok_or(PodError::Truncated)?;
                let (value, used) = parse_pod_at(rest, depth + 1, budget)?;
                properties.push(PodProperty { key, flags, value });
                offset += 8 + used;
            }
            Pod::Object(PodObject {
                object_type,
                object_id,
                properties,
            })
        }
        types::SEQUENCE => {
            enter(depth)?;
            let unit = u32_at(0)?;
            let mut controls = Vec::new();
            let mut offset = 8;
            while offset < body.len() {
                let control_offset = read_u32(body, offset).ok_or(PodError::Truncated)?;
                let control_type = read_u32(body, offset + 4).ok_or(PodError::Truncated)?;
                let rest = body.get(offset + 8..).ok_or(PodError::Truncated)?;
                let (value, used) = parse_pod_at(rest, depth + 1, budget)?;
                controls.push(PodControl {
                    offset: control_offset,
                    control_type,
                    value,
                });
                offset += 8 + used;
            }
            Pod::Sequence(PodSequence { unit, controls })
        }
        types::POINTER => Pod::Pointer {
            pointer_type: u32_at(0)?,
            value: read_u64(body, 8).ok_or(PodError::Truncated)?,
        },
        types::FD => Pod::Fd(read_i64(body, 0).ok_or(PodError::Truncated)?),
        other => return Err(PodError::Invalid(format!("unknown type {other}"))),
    };
    Ok(pod)
}

/// The packed elements of an `Array` or `Choice`.
fn parse_values(
    child_type: u32,
    child_size: u32,
    values: &[u8],
    depth: usize,
    budget: &mut Budget,
) -> Result<Vec<Pod>, PodError> {
    let child_size = child_size as usize;
    if child_size == 0 {
        if values.is_empty() {
            return Ok(Vec::new());
        }
        return Err(PodError::Invalid("elements of size 0".into()));
    }
    check_min_size(child_type, child_size)?;
    let count = values.len() / child_size;
    if count > budget.left {
        return Err(PodError::Invalid("too many values".into()));
    }
    let mut items = Vec::with_capacity(count);
    for chunk in values.chunks_exact(child_size) {
        items.push(parse_body(child_type, chunk, depth, budget)?);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_rounds_up() {
        assert_eq!(padded(0), 0);
        assert_eq!(padded(1), 8);
        assert_eq!(padded(8), 8);
        assert_eq!(padded(12), 16);
    }

    #[test]
    fn choice_none_unwraps_to_value() {
        let mut builder = PodBuilder::new();
        let frame = builder.push_choice(crate::spa::choice::NONE, 0);
        builder.int(7);
        builder.pop(frame);
        let bytes = builder.finish();
        assert_eq!(PodParser::new(&bytes).int(), Ok(7));
    }

    #[test]
    fn hostile_headers_do_not_panic() {
        for size in [0u32, 1, 7, 8, 9, 0xffff_fff0, u32::MAX] {
            for pod_type in 0..24u32 {
                let mut bytes = Vec::new();
                bytes.extend_from_slice(&size.to_ne_bytes());
                bytes.extend_from_slice(&pod_type.to_ne_bytes());
                bytes.extend_from_slice(&[0xff; 24]);
                let _ = Pod::parse(&bytes);
                let mut parser = PodParser::new(&bytes);
                let _ = parser.string();
                let _ = parser.push_struct();
                let _ = parser.pod();
            }
        }
    }
}
