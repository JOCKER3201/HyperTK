//! `Value` to and from `hypertk_gvariant::Variant`, typed by the catalogue
//! (feature `gvariant`). HyperTK, no upstream counterpart.
//!
//! The GVariant type of each [`ValueType`]:
//!
//! | ValueType | GVariant |
//! |---|---|
//! | `Bool` | `b` |
//! | `Int { min, max }` | `i` (int32) when the range fits in 32 bits, else `x` (int64) |
//! | `Double` | `d` |
//! | `Str`, `Enum` | `s` |
//! | `Array(t)` | `a<t>` |
//! | `Tuple(ts)` | `(<ts>)` |
//! | `Struct(fields)` | `a{sv}` (fields are optional) |
//! | `Map(t)` | `a{s<t>}` |
//! | `Any` | inside a container `v`; at the top the value's natural type |
//!
//! The natural type of an `Any` value: `b`, `x`, `d`, `s`, `av` for a
//! list and `a{sv}` for a map.
//!
//! `to_variant` checks the value against the type first (range, choices,
//! normalisation as `Catalogue::check`). `from_variant` is lenient about
//! the representation and strict about the value: it looks through `v`
//! boxes and `just` maybes; an integer key accepts any integer type whose
//! value fits; a number key also accepts integers; a string key accepts
//! `s`, `o` and `g`; a tuple key accepts a tuple or an array of the right
//! length; a struct key a dictionary with string keys or a tuple with one
//! item per field; the result then passes the same type check.

use std::collections::BTreeMap;

use hypertk_gvariant::{Variant, VariantType};

use crate::catalogue::{ValueType, check_type};
use crate::value::{Value, ValueError};

/// Tuples and arrays nested deeper than this are refused.
const MAX_DEPTH: usize = 64;

impl Value {
    /// The GVariant of this value as a key of type `ty` (table in the module
    /// docs). The value must pass `ty`'s check; `Nil` and functions have no
    /// GVariant form.
    pub fn to_variant(&self, ty: &ValueType) -> Result<Variant, ValueError> {
        let value = check_type(ty, self).map_err(ValueError::new)?;
        to_variant_at(&value, ty, false, 0)
    }

    /// The value of a GVariant read as a key of type `ty` (see the module
    /// docs for what is accepted). The result passes `ty`'s check.
    pub fn from_variant(v: &Variant, ty: &ValueType) -> Result<Value, ValueError> {
        let value = from_variant_at(v, ty, 0)?;
        check_type(ty, &value).map_err(ValueError::new)
    }
}

/// The GVariant type string of `ty`.
fn type_string(ty: &ValueType, out: &mut String) {
    match ty {
        ValueType::Bool => out.push('b'),
        ValueType::Int { min, max } => out.push(if fits_i32(*min, *max) { 'i' } else { 'x' }),
        ValueType::Double { .. } => out.push('d'),
        ValueType::Str | ValueType::Enum(_) => out.push('s'),
        ValueType::Array(inner) => {
            out.push('a');
            type_string(inner, out);
        }
        ValueType::Tuple(items) => {
            out.push('(');
            for item in items {
                type_string(item, out);
            }
            out.push(')');
        }
        ValueType::Struct(_) => out.push_str("a{sv}"),
        ValueType::Map(inner) => {
            out.push_str("a{s");
            type_string(inner, out);
            out.push('}');
        }
        ValueType::Any => out.push('v'),
    }
}

fn fits_i32(min: i64, max: i64) -> bool {
    min >= i64::from(i32::MIN) && max <= i64::from(i32::MAX)
}

fn variant_type(text: &str) -> Result<VariantType, ValueError> {
    VariantType::new(text).map_err(|e| ValueError::new(format!("bad GVariant type {text}: {e}")))
}

fn element_type(ty: &ValueType) -> Result<VariantType, ValueError> {
    let mut text = String::new();
    type_string(ty, &mut text);
    variant_type(&text)
}

fn too_deep() -> ValueError {
    ValueError::new("the value is nested too deeply")
}

/// `boxed`: an `Any` here sits inside a container and becomes a `v`.
fn to_variant_at(
    value: &Value,
    ty: &ValueType,
    boxed: bool,
    depth: usize,
) -> Result<Variant, ValueError> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }
    Ok(match (ty, value) {
        (ValueType::Any, value) => {
            let natural = natural_variant(value, depth)?;
            if boxed {
                Variant::Variant(Box::new(natural))
            } else {
                natural
            }
        }
        (ValueType::Bool, Value::Bool(b)) => Variant::Boolean(*b),
        (ValueType::Int { min, max }, Value::Int(i)) => {
            if fits_i32(*min, *max) {
                Variant::Int32(i32::try_from(*i).map_err(|_| {
                    ValueError::new(format!("{i} does not fit in a 32-bit integer"))
                })?)
            } else {
                Variant::Int64(*i)
            }
        }
        (ValueType::Double { .. }, Value::Float(x)) => Variant::Double(*x),
        (ValueType::Str | ValueType::Enum(_), Value::Str(s)) => Variant::String(s.clone()),
        (ValueType::Array(inner), Value::List(items)) => Variant::Array(
            element_type(inner)?,
            items
                .iter()
                .map(|item| to_variant_at(item, inner, true, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        (ValueType::Tuple(types), Value::List(items)) if types.len() == items.len() => {
            Variant::Tuple(
                types
                    .iter()
                    .zip(items)
                    .map(|(ty, item)| to_variant_at(item, ty, true, depth + 1))
                    .collect::<Result<_, _>>()?,
            )
        }
        (ValueType::Struct(fields), Value::Map(map)) => {
            let mut entries = Vec::with_capacity(map.len());
            // Field order of the type, so that the dictionary is stable.
            for (name, field_ty) in fields {
                if let Some(item) = map.get(name) {
                    let inner = to_variant_at(item, field_ty, false, depth + 1)?;
                    entries.push(Variant::DictEntry(
                        Box::new(Variant::String(name.clone())),
                        Box::new(Variant::Variant(Box::new(inner))),
                    ));
                }
            }
            Variant::Array(variant_type("{sv}")?, entries)
        }
        (ValueType::Map(inner), Value::Map(map)) => {
            let mut entry = String::from("{s");
            type_string(inner, &mut entry);
            entry.push('}');
            Variant::Array(
                variant_type(&entry)?,
                map.iter()
                    .map(|(name, item)| {
                        Ok(Variant::DictEntry(
                            Box::new(Variant::String(name.clone())),
                            Box::new(to_variant_at(item, inner, true, depth + 1)?),
                        ))
                    })
                    .collect::<Result<_, ValueError>>()?,
            )
        }
        (_, value) => {
            return Err(ValueError::new(format!(
                "{} has no GVariant form of type {}",
                value.type_name(),
                {
                    let mut text = String::new();
                    type_string(ty, &mut text);
                    text
                }
            )));
        }
    })
}

/// The natural GVariant of an untyped value.
fn natural_variant(value: &Value, depth: usize) -> Result<Variant, ValueError> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }
    Ok(match value {
        Value::Bool(b) => Variant::Boolean(*b),
        Value::Int(i) => Variant::Int64(*i),
        Value::Float(x) => Variant::Double(*x),
        Value::Str(s) => Variant::String(s.clone()),
        Value::List(items) => Variant::Array(
            variant_type("v")?,
            items
                .iter()
                .map(|item| {
                    Ok(Variant::Variant(Box::new(natural_variant(
                        item,
                        depth + 1,
                    )?)))
                })
                .collect::<Result<_, ValueError>>()?,
        ),
        Value::Map(map) => Variant::Array(
            variant_type("{sv}")?,
            map.iter()
                .map(|(name, item)| {
                    Ok(Variant::DictEntry(
                        Box::new(Variant::String(name.clone())),
                        Box::new(Variant::Variant(Box::new(natural_variant(
                            item,
                            depth + 1,
                        )?))),
                    ))
                })
                .collect::<Result<_, ValueError>>()?,
        ),
        Value::Nil => return Err(ValueError::new("nil has no GVariant form")),
        Value::Function(_) => return Err(ValueError::new("a Lua function has no GVariant form")),
    })
}

/// Looks through `v` boxes and `just` maybes.
fn unwrap_boxes(mut v: &Variant) -> &Variant {
    loop {
        match v {
            Variant::Variant(inner) => v = inner,
            Variant::Maybe(_, Some(inner)) => v = inner,
            _ => return v,
        }
    }
}

fn mismatch(v: &Variant, what: &str) -> ValueError {
    ValueError::new(format!(
        "expected {what}, got a GVariant of type {}",
        v.variant_type()
    ))
}

/// The string-keyed entries of a dictionary array, or None.
fn dict_entries(v: &Variant) -> Option<Vec<(&str, &Variant)>> {
    let Variant::Array(_, items) = v else {
        return None;
    };
    items
        .iter()
        .map(|item| match item {
            Variant::DictEntry(key, value) => key.as_str().map(|key| (key, &**value)),
            _ => None,
        })
        .collect()
}

fn is_dict_array(ty: &VariantType) -> bool {
    ty.as_str().starts_with('{')
}

fn from_variant_at(v: &Variant, ty: &ValueType, depth: usize) -> Result<Value, ValueError> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }
    let v = unwrap_boxes(v);
    Ok(match ty {
        ValueType::Any => natural_value(v, depth)?,
        ValueType::Bool => Value::Bool(v.as_bool().ok_or_else(|| mismatch(v, "a boolean"))?),
        ValueType::Int { .. } => match v.as_i64() {
            Some(i) => Value::Int(i),
            None if matches!(v, Variant::Uint64(_)) => {
                return Err(ValueError::new(format!(
                    "{} does not fit in a 64-bit integer",
                    v.print(false)
                )));
            }
            None => return Err(mismatch(v, "an integer")),
        },
        ValueType::Double { .. } => match (v.as_f64(), v.as_i64()) {
            (Some(x), _) => Value::Float(x),
            (None, Some(i)) => Value::Float(i as f64),
            (None, None) => return Err(mismatch(v, "a number")),
        },
        ValueType::Str | ValueType::Enum(_) => Value::Str(
            v.as_str()
                .ok_or_else(|| mismatch(v, "a string"))?
                .to_owned(),
        ),
        ValueType::Array(inner) => match v {
            Variant::Array(_, items) => Value::List(
                items
                    .iter()
                    .map(|item| from_variant_at(item, inner, depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            _ => return Err(mismatch(v, "an array")),
        },
        ValueType::Tuple(types) => {
            let items: &[Variant] = match v {
                Variant::Tuple(items) | Variant::Array(_, items) => items,
                _ => return Err(mismatch(v, "a tuple")),
            };
            if items.len() != types.len() {
                return Err(ValueError::new(format!(
                    "expected {} items, got {}",
                    types.len(),
                    items.len()
                )));
            }
            Value::List(
                types
                    .iter()
                    .zip(items)
                    .map(|(ty, item)| from_variant_at(item, ty, depth + 1))
                    .collect::<Result<_, _>>()?,
            )
        }
        ValueType::Struct(fields) => {
            let mut map = BTreeMap::new();
            if let Some(entries) = dict_entries(v) {
                for (name, item) in entries {
                    let Some((_, field_ty)) = fields.iter().find(|(field, _)| field == name) else {
                        return Err(ValueError::new(format!("unknown field '{name}'")));
                    };
                    map.insert(name.to_owned(), from_variant_at(item, field_ty, depth + 1)?);
                }
            } else if let Variant::Tuple(items) = v {
                if items.len() != fields.len() {
                    return Err(ValueError::new(format!(
                        "expected {} fields, got {}",
                        fields.len(),
                        items.len()
                    )));
                }
                for ((name, field_ty), item) in fields.iter().zip(items) {
                    map.insert(name.clone(), from_variant_at(item, field_ty, depth + 1)?);
                }
            } else {
                return Err(mismatch(v, "a dictionary with string keys"));
            }
            Value::Map(map)
        }
        ValueType::Map(inner) => {
            let entries =
                dict_entries(v).ok_or_else(|| mismatch(v, "a dictionary with string keys"))?;
            let mut map = BTreeMap::new();
            for (name, item) in entries {
                map.insert(name.to_owned(), from_variant_at(item, inner, depth + 1)?);
            }
            Value::Map(map)
        }
    })
}

/// The value of an untyped GVariant.
fn natural_value(v: &Variant, depth: usize) -> Result<Value, ValueError> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }
    let v = unwrap_boxes(v);
    Ok(match v {
        Variant::Boolean(b) => Value::Bool(*b),
        Variant::Double(x) => Value::Float(*x),
        Variant::String(s) | Variant::ObjectPath(s) | Variant::Signature(s) => {
            Value::Str(s.clone())
        }
        Variant::Maybe(_, None) => Value::Nil,
        Variant::Array(ty, items) if is_dict_array(ty) => {
            let entries =
                dict_entries(v).ok_or_else(|| mismatch(v, "a dictionary with string keys"))?;
            let mut map = BTreeMap::new();
            for (name, item) in entries {
                map.insert(name.to_owned(), natural_value(item, depth + 1)?);
            }
            Value::Map(map)
        }
        Variant::Array(_, items) | Variant::Tuple(items) => Value::List(
            items
                .iter()
                .map(|item| natural_value(item, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        Variant::Handle(_) | Variant::DictEntry(..) => {
            return Err(mismatch(v, "a plain value"));
        }
        other => match other.as_i64() {
            Some(i) => Value::Int(i),
            None => {
                return Err(ValueError::new(format!(
                    "{} does not fit in a 64-bit integer",
                    other.print(false)
                )));
            }
        },
    })
}
