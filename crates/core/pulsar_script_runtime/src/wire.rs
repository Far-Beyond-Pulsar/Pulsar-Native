//! Script values as bytes for another process of the same game: a
//! multiplayer server and its clients. Both sides know the type, so it is not
//! written. The bytes may come from anyone: reading checks every length.

use std::collections::BTreeMap;
use std::sync::Arc;

use pulsar_scenedb::Entity;
use pulsar_script_vm::{MapKey, Type, TypeRegistry, Value};

/// What an entity is called on the other side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireEntity<'a> {
    /// No entity, or one the other side cannot know.
    Nothing,
    /// One the session numbered.
    Numbered(u32),
    /// One both sides loaded from the level.
    Named(&'a str),
}

/// Most values nested in each other.
const MAX_DEPTH: usize = 32;

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// Append `value`. `Err` when it means nothing in another process.
pub fn write_value(
    value: &Value,
    name: &dyn Fn(Entity, &mut dyn FnMut(WireEntity<'_>)),
    out: &mut Vec<u8>,
) -> Result<(), String> {
    match value {
        Value::Bool(value) => out.push(u8::from(*value)),
        Value::Int(value) => put_varint(out, ((value << 1) ^ (value >> 63)) as u64),
        Value::Float(value) => {
            // Most numbers in a script are exact in four bytes.
            let short = *value as f32;
            let exact = f64::from(short).to_bits() == value.to_bits();
            out.push(u8::from(!exact));
            if exact {
                out.extend_from_slice(&short.to_le_bytes());
            } else {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        Value::Str(value) => put_bytes(out, value.as_bytes()),
        Value::Entity(entity) => name(*entity, &mut |entity| match entity {
            WireEntity::Nothing => out.push(0),
            WireEntity::Numbered(number) => {
                out.push(1);
                put_varint(out, u64::from(number));
            }
            WireEntity::Named(name) => {
                out.push(2);
                put_bytes(out, name.as_bytes());
            }
        }),
        Value::Object(object) => {
            put_bytes(out, TypeRegistry::global().encode_value(object)?.as_bytes());
        }
        Value::List(items) => {
            put_varint(out, items.len() as u64);
            for item in items.iter() {
                write_value(item, name, out)?;
            }
        }
        Value::Tuple(items) => {
            for item in items.iter() {
                write_value(item, name, out)?;
            }
        }
        Value::Map(entries) => {
            put_varint(out, entries.len() as u64);
            for (key, value) in entries.iter() {
                write_value(&key.to_value(), name, out)?;
                write_value(value, name, out)?;
            }
        }
        Value::Unit | Value::Component(_) => {
            return Err(format!("a {} cannot travel", value.kind()));
        }
    }
    Ok(())
}

/// Reads what [`write_value`] wrote.
pub struct ValueReader<'a> {
    bytes: &'a [u8],
    /// A player's machine wrote it: every number has to be a real one.
    is_a_players: bool,
}

/// Whether every number in the literal text `json` of an object is one that an
/// `f32` has. (One that no `f64` has is not read at all.)
fn has_real_numbers(json: &str) -> bool {
    fn are_real(value: &serde_json::Value) -> bool {
        use serde_json::Value::*;
        match value {
            Number(number) => number
                .as_f64()
                .is_some_and(|number| number.abs() <= f64::from(f32::MAX)),
            Array(items) => items.iter().all(are_real),
            Object(fields) => fields.values().all(are_real),
            Null | Bool(_) | String(_) => true,
        }
    }
    serde_json::from_str(json).is_ok_and(|value| are_real(&value))
}

fn short() -> String {
    "the value is cut off".to_owned()
}

impl<'a> ValueReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            is_a_players: false,
        }
    }

    /// For what a player sent. NaN or an infinity in it is refused: a number
    /// like that spreads to all that is calculated with it, and most checks a
    /// game makes on a number let NaN pass.
    pub fn of_a_player(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            is_a_players: true,
        }
    }

    /// Whether everything was read.
    pub fn is_done(&self) -> bool {
        self.bytes.is_empty()
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        let (taken, rest) = self.bytes.split_at_checked(length).ok_or_else(short)?;
        self.bytes = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        self.take(N)?.try_into().map_err(|_| short())
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let [byte] = self.array()?;
            value |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("a number is too long".to_owned())
    }

    fn text(&mut self) -> Result<&'a str, String> {
        let length = usize::try_from(self.varint()?).map_err(|_| short())?;
        std::str::from_utf8(self.take(length)?).map_err(|_| "a text is not UTF-8".to_owned())
    }

    /// How many items follow. Each takes a byte at least, so a count that
    /// cannot be true asks for no memory.
    fn count(&mut self) -> Result<usize, String> {
        let count = usize::try_from(self.varint()?).map_err(|_| short())?;
        if count > self.bytes.len() {
            return Err(short());
        }
        Ok(count)
    }

    /// The next value, of type `ty`. `entity` finds an entity the other side
    /// named; one that is not here is `Entity::DANGLING`.
    pub fn read(
        &mut self,
        ty: &Type,
        entity: &mut dyn FnMut(WireEntity<'_>) -> Entity,
    ) -> Result<Value, String> {
        self.read_nested(ty, entity, 0)
    }

    fn read_nested(
        &mut self,
        ty: &Type,
        entity: &mut dyn FnMut(WireEntity<'_>) -> Entity,
        depth: usize,
    ) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err("a value is nested too deeply".to_owned());
        }
        let depth = depth + 1;
        Ok(match ty {
            Type::Bool => match self.array()? {
                [0] => Value::Bool(false),
                [1] => Value::Bool(true),
                [other] => return Err(format!("{other} is not a bool")),
            },
            Type::Int => {
                let value = self.varint()?;
                Value::Int((value >> 1) as i64 ^ -((value & 1) as i64))
            }
            Type::Float => {
                let number = match self.array()? {
                    [0] => f64::from(f32::from_le_bytes(self.array()?)),
                    [1] => f64::from_le_bytes(self.array()?),
                    [other] => return Err(format!("{other} is not a kind of number")),
                };
                if self.is_a_players && !number.is_finite() {
                    return Err(format!("{number} is no number to send"));
                }
                Value::Float(number)
            }
            Type::Str => Value::Str(self.text()?.into()),
            Type::Entity => {
                let named = match self.array()? {
                    [0] => WireEntity::Nothing,
                    [1] => {
                        let number = u32::try_from(self.varint()?);
                        WireEntity::Numbered(number.map_err(|_| "no such object".to_owned())?)
                    }
                    [2] => WireEntity::Named(self.text()?),
                    [other] => return Err(format!("{other} is not a kind of entity")),
                };
                Value::Entity(entity(named))
            }
            Type::Object(name) => {
                let text = self.text()?;
                if self.is_a_players && !has_real_numbers(text) {
                    return Err(format!("a number in the {name} is too large"));
                }
                TypeRegistry::global().decode_value(name, text)?
            }
            Type::List(element) => {
                let count = self.count()?;
                let mut items = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    items.push(self.read_nested(element, entity, depth)?);
                }
                Value::list(items)
            }
            Type::Tuple(types) => {
                let mut items = Vec::with_capacity(types.len());
                for ty in types {
                    items.push(self.read_nested(ty, entity, depth)?);
                }
                Value::tuple(items)
            }
            Type::Map(key, value) => {
                let mut entries = BTreeMap::new();
                for _ in 0..self.count()? {
                    let key = self.read_nested(key, entity, depth)?;
                    let key = MapKey::from_value(&key)
                        .ok_or_else(|| format!("a {} is not a map key", key.kind()))?;
                    entries.insert(key, self.read_nested(value, entity, depth)?);
                }
                Value::Map(Arc::new(entries))
            }
            Type::Unit | Type::Component(_) => return Err(format!("a {ty} cannot travel")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back(value: &Value, ty: &Type) -> (usize, Value) {
        let known = Entity::from_bits(42);
        let mut bytes = Vec::new();
        let name = |entity: Entity, put: &mut dyn FnMut(WireEntity<'_>)| {
            put(if entity == known {
                WireEntity::Numbered(7)
            } else {
                WireEntity::Named("door")
            })
        };
        write_value(value, &name, &mut bytes).expect("it can travel");
        let mut from = ValueReader::new(&bytes);
        let read = from.read(ty, &mut |entity| match entity {
            WireEntity::Numbered(7) => known,
            WireEntity::Named("door") => Entity::from_bits(43),
            _ => Entity::DANGLING,
        });
        assert!(from.is_done());
        // Any other bytes are refused or are some value; nothing panics.
        for end in 0..bytes.len() {
            let _ = ValueReader::new(&bytes[..end]).read(ty, &mut |_| Entity::DANGLING);
        }
        (bytes.len(), read.expect("it was just written"))
    }

    #[test]
    fn every_kind_of_value_arrives_as_it_was() {
        let text = |text: &str| Value::Str(text.into());
        let map = BTreeMap::from([(MapKey::Str("a".into()), Value::Bool(true))]);
        let cases = [
            (Value::Bool(true), Type::Bool, 1),
            (Value::Int(-3), Type::Int, 1),
            (Value::Int(i64::MIN), Type::Int, 10),
            (Value::Float(0.5), Type::Float, 5),
            (Value::Float(0.1), Type::Float, 9),
            (text("héllo"), Type::Str, 7),
            (Value::Entity(Entity::from_bits(42)), Type::Entity, 2),
            (Value::Entity(Entity::from_bits(43)), Type::Entity, 6),
            (
                Value::list(vec![Value::Int(1), Value::Int(2)]),
                Type::List(Box::new(Type::Int)),
                3,
            ),
            (
                Value::Map(Arc::new(map)),
                Type::Map(Box::new(Type::Str), Box::new(Type::Bool)),
                4,
            ),
            (
                Value::tuple(vec![text(""), Value::Int(1)]),
                Type::Tuple(vec![Type::Str, Type::Int]),
                2,
            ),
        ];
        for (value, ty, size) in cases {
            assert_eq!(there_and_back(&value, &ty), (size, value));
        }
        let (_, nan) = there_and_back(&Value::Float(f64::NAN), &Type::Float);
        assert!(nan.as_float().is_some_and(f64::is_nan));
    }

    #[test]
    fn a_false_count_asks_for_no_memory() {
        let bytes = [0xFF, 0xFF, 0xFF, 0xFF, 0x0F];
        let mut from = ValueReader::new(&bytes);
        let ty = Type::List(Box::new(Type::Int));
        assert!(from.read(&ty, &mut |_| Entity::DANGLING).is_err());
    }

    #[test]
    fn what_means_nothing_elsewhere_is_refused() {
        let mut out = Vec::new();
        assert!(write_value(&Value::Unit, &|_, _| {}, &mut out).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn a_player_sends_only_real_numbers() {
        let read = |bytes: &[u8], ty: &Type| {
            ValueReader::of_a_player(bytes).read(ty, &mut |_| Entity::DANGLING)
        };
        let bytes = |value: f64| {
            let mut bytes = Vec::new();
            write_value(&Value::Float(value), &|_, _| {}, &mut bytes).expect("it can travel");
            bytes
        };
        assert_eq!(read(&bytes(0.1), &Type::Float), Ok(Value::Float(0.1)));
        let list = Type::List(Box::new(Type::Float));
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(read(&bytes(value), &Type::Float).is_err(), "{value}");
            let nested = [&[1], &bytes(value)[..]].concat();
            assert!(read(&nested, &list).is_err(), "[{value}]");
        }
        assert!(has_real_numbers(r#"{"x": [1, -2.5e3], "y": "NaN"}"#));
        for text in ["[1e39]", r#"{"x": -1e39}"#, "1e999", "NaN"] {
            assert!(!has_real_numbers(text), "{text}");
        }
    }
}
