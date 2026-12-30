//! `Value` to `hypertk_luaedit::Literal` (feature `edit`). HyperTK, no
//! upstream counterpart.
//!
//! The settings app writes values as literals. The value first passes the
//! key's type check (so a `Double` key gets a float even for `2`, which
//! the editor prints `2.0`); then `List` becomes an array literal, `Map` a
//! table literal (a `Struct` in the type's field order, other maps in key
//! order; nil fields are left out) and every scalar its literal. Integers
//! print in decimal, floats with a fraction. A function, or nil inside a
//! list (which would leave a hole), is an error.

use hypertk_luaedit::Literal;

use crate::catalogue::{ValueType, check_type};
use crate::value::{Value, ValueError};

/// Tables nested deeper than this are refused.
const MAX_DEPTH: usize = 64;

impl Value {
    /// Floats print with a fraction; integers in decimal.
    pub fn to_literal(&self, ty: &ValueType) -> Result<Literal, ValueError> {
        let value = check_type(ty, self).map_err(ValueError::new)?;
        literal_at(&value, Some(ty), 0)
    }
}

/// The literal of `value`; `ty` orders struct fields (None below `Any`).
fn literal_at(value: &Value, ty: Option<&ValueType>, depth: usize) -> Result<Literal, ValueError> {
    if depth > MAX_DEPTH {
        return Err(ValueError::new("the value is nested too deeply"));
    }
    Ok(match value {
        Value::Nil => Literal::Nil,
        Value::Bool(b) => Literal::Bool(*b),
        Value::Int(i) => Literal::Int(*i),
        Value::Float(x) => Literal::Float(*x),
        Value::Str(s) => Literal::Str(s.clone()),
        Value::List(items) => {
            let item_ty = |index: usize| match ty {
                Some(ValueType::Array(inner)) => Some(&**inner),
                Some(ValueType::Tuple(types)) => types.get(index),
                _ => None,
            };
            Literal::Array(
                items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| match item {
                        Value::Nil => Err(ValueError::new(format!(
                            "item {}: a list cannot hold nil",
                            index + 1
                        ))),
                        item => literal_at(item, item_ty(index), depth + 1),
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        Value::Map(map) => {
            let mut fields = Vec::with_capacity(map.len());
            match ty {
                Some(ValueType::Struct(types)) => {
                    for (name, field_ty) in types {
                        if let Some(item) = map.get(name)
                            && !matches!(item, Value::Nil)
                        {
                            fields
                                .push((name.clone(), literal_at(item, Some(field_ty), depth + 1)?));
                        }
                    }
                }
                _ => {
                    let inner = match ty {
                        Some(ValueType::Map(inner)) => Some(&**inner),
                        _ => None,
                    };
                    for (name, item) in map {
                        if !matches!(item, Value::Nil) {
                            fields.push((name.clone(), literal_at(item, inner, depth + 1)?));
                        }
                    }
                }
            }
            Literal::Table(fields)
        }
        Value::Function(_) => {
            return Err(ValueError::new(
                "a Lua function cannot be written as a literal",
            ));
        }
    })
}
