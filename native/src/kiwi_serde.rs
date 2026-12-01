//! Records the `open-pencil-fig` crate reads, as the `KiwiRecord`s Figler's own decoder returns:
//! the crate serializes each field by the name the schema gives it, which `KIWI_SCHEMA_NAMES`
//! turns into the field id or enum value Figler's schema has for it. A field or enum member
//! Figler's schema does not know is left out, as Figler's decoder skips one the file adds.

use serde::ser::{self, Impossible, Serialize};

use crate::{KiwiRecord, KiwiValue, KIWI_RECORD_DEFINITIONS, KIWI_RECORD_ENUM, KIWI_SCHEMA_NAMES};

/// Why a value has no `KiwiRecord` form.
#[derive(Debug)]
pub enum Unwritten {
    /// The field is unset, or Figler's schema does not know it; the record goes without it.
    Left,
    /// The value has no form in its schema type.
    Mismatch(String),
}

impl std::fmt::Display for Unwritten {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Left => formatter.write_str("left out"),
            Self::Mismatch(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for Unwritten {}

impl ser::Error for Unwritten {
    fn custom<T: std::fmt::Display>(message: T) -> Self {
        Self::Mismatch(message.to_string())
    }
}

type Result<T> = std::result::Result<T, Unwritten>;

/// `value` as the schema type `definition`: a record, or an enum member.
pub fn value<T: Serialize + ?Sized>(definition: u32, value: &T) -> Result<KiwiValue> {
    value.serialize(Value {
        ty: definition as i32,
        keys: false,
    })
}

/// The ids of the fields `value`, a record of `definition`, sets, without writing their values.
pub fn field_ids<T: Serialize + ?Sized>(definition: u32, value: &T) -> Result<Vec<u32>> {
    let fields = value.serialize(Value {
        ty: definition as i32,
        keys: true,
    })?;
    let KiwiValue::Record(fields) = fields else {
        return Err(Unwritten::Mismatch("not a record".to_owned()));
    };
    Ok(fields.field_ids())
}

/// `value` as a record of `definition`.
pub fn record<T: Serialize + ?Sized>(definition: u32, value: &T) -> Result<KiwiRecord> {
    match value.serialize(Value {
        ty: definition as i32,
        keys: false,
    })? {
        KiwiValue::Record(record) => Ok(record),
        _ => Err(Unwritten::Mismatch("not a record".to_owned())),
    }
}

/// Each definition's names, by its index in `KIWI_RECORD_DEFINITIONS`.
fn names(definition: u32) -> &'static [(&'static str, u32)] {
    static ROWS: std::sync::OnceLock<Vec<&'static [(&'static str, u32)]>> =
        std::sync::OnceLock::new();
    let rows = ROWS.get_or_init(|| {
        KIWI_RECORD_DEFINITIONS
            .iter()
            .map(|definition| {
                KIWI_SCHEMA_NAMES
                    .binary_search_by_key(&definition.name, |(name, _)| name)
                    .map_or(&[][..], |at| KIWI_SCHEMA_NAMES[at].1)
            })
            .collect()
    });
    rows[definition as usize]
}

/// The id or value the schema gives `name` in `definition`.
fn named(definition: u32, name: &str) -> Option<u32> {
    let names = names(definition);
    names
        .binary_search_by_key(&name, |(candidate, _)| candidate)
        .ok()
        .map(|at| names[at].1)
}

/// A value written as the schema type `ty`: a primitive's negated index, or a definition.
#[derive(Clone, Copy)]
struct Value {
    ty: i32,
    /// Whether a record keeps only which fields it sets, each holding `true`.
    keys: bool,
}

const BOOL: i32 = !0;
const BYTE: i32 = !1;
const INT: i32 = !2;
const UINT: i32 = !3;
const FLOAT: i32 = !4;
const STRING: i32 = !5;
const INT64: i32 = !6;
const UINT64: i32 = !7;

impl Value {
    fn definition(self) -> Option<u32> {
        u32::try_from(self.ty).ok()
    }

    fn is_enum(self) -> bool {
        self.definition().is_some_and(|definition| {
            KIWI_RECORD_DEFINITIONS[definition as usize].kind == KIWI_RECORD_ENUM
        })
    }

    fn mismatch(self, what: &str) -> Unwritten {
        Unwritten::Mismatch(format!("{what} for schema type {}", self.ty))
    }

    fn integer(self, value: i128) -> Result<KiwiValue> {
        Ok(match self.ty {
            BYTE => KiwiValue::Byte(value as u8),
            INT => KiwiValue::Int(value as i32),
            UINT => KiwiValue::Uint(value as u32),
            FLOAT => KiwiValue::Float(value as f32),
            INT64 => KiwiValue::Int64(value as i64),
            UINT64 => KiwiValue::Uint64(value as u64),
            _ if self.is_enum() => KiwiValue::Enum(value as u32, self.ty as u32),
            _ => return Err(self.mismatch("an integer")),
        })
    }

    fn variant(self, name: &str) -> Result<KiwiValue> {
        let definition = self
            .definition()
            .filter(|_| self.is_enum())
            .ok_or_else(|| self.mismatch("an enum member"))?;
        named(definition, name)
            .map(|value| KiwiValue::Enum(value, definition))
            .ok_or(Unwritten::Left)
    }
}

impl ser::Serializer for Value {
    type Ok = KiwiValue;
    type Error = Unwritten;
    type SerializeSeq = Array;
    type SerializeTuple = Array;
    type SerializeTupleStruct = Impossible<KiwiValue, Unwritten>;
    type SerializeTupleVariant = Impossible<KiwiValue, Unwritten>;
    type SerializeMap = Fields;
    type SerializeStruct = Fields;
    type SerializeStructVariant = Impossible<KiwiValue, Unwritten>;

    fn serialize_bool(self, value: bool) -> Result<KiwiValue> {
        match self.ty {
            BOOL => Ok(KiwiValue::Bool(value)),
            _ => self.integer(i128::from(value)),
        }
    }

    fn serialize_i8(self, value: i8) -> Result<KiwiValue> {
        self.integer(value.into())
    }

    fn serialize_i16(self, value: i16) -> Result<KiwiValue> {
        self.integer(value.into())
    }

    fn serialize_i32(self, value: i32) -> Result<KiwiValue> {
        self.integer(value.into())
    }

    fn serialize_i64(self, value: i64) -> Result<KiwiValue> {
        self.integer(value.into())
    }

    fn serialize_u8(self, value: u8) -> Result<KiwiValue> {
        self.integer(value.into())
    }

    fn serialize_u16(self, value: u16) -> Result<KiwiValue> {
        self.integer(value.into())
    }

    fn serialize_u32(self, value: u32) -> Result<KiwiValue> {
        self.integer(value.into())
    }

    fn serialize_u64(self, value: u64) -> Result<KiwiValue> {
        self.integer(value.into())
    }

    fn serialize_f32(self, value: f32) -> Result<KiwiValue> {
        self.serialize_f64(value.into())
    }

    fn serialize_f64(self, value: f64) -> Result<KiwiValue> {
        match self.ty {
            FLOAT => Ok(KiwiValue::Float(value as f32)),
            _ => self.integer(value as i128),
        }
    }

    fn serialize_char(self, value: char) -> Result<KiwiValue> {
        self.serialize_str(value.encode_utf8(&mut [0; 4]))
    }

    fn serialize_str(self, value: &str) -> Result<KiwiValue> {
        match self.ty {
            STRING => Ok(KiwiValue::String(value.into())),
            _ => self.variant(value),
        }
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<KiwiValue> {
        Ok(KiwiValue::Bytes(value.into()))
    }

    fn serialize_none(self) -> Result<KiwiValue> {
        Err(Unwritten::Left)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<KiwiValue> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<KiwiValue> {
        Err(Unwritten::Left)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<KiwiValue> {
        Err(Unwritten::Left)
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<KiwiValue> {
        self.variant(variant)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<KiwiValue> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<KiwiValue> {
        Err(self.mismatch("a variant with a value"))
    }

    fn serialize_seq(self, length: Option<usize>) -> Result<Array> {
        Ok(Array {
            item: self,
            items: Vec::with_capacity(length.unwrap_or(0)),
        })
    }

    fn serialize_tuple(self, length: usize) -> Result<Array> {
        self.serialize_seq(Some(length))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _length: usize,
    ) -> Result<Self::SerializeTupleStruct> {
        Err(self.mismatch("a tuple struct"))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _length: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        Err(self.mismatch("a tuple variant"))
    }

    fn serialize_map(self, _length: Option<usize>) -> Result<Fields> {
        let definition = self
            .definition()
            .filter(|_| !self.is_enum())
            .ok_or_else(|| self.mismatch("a record"))?;
        Ok(Fields {
            definition,
            fields: Vec::new(),
            key: None,
            keys: self.keys,
        })
    }

    fn serialize_struct(self, _name: &'static str, length: usize) -> Result<Fields> {
        self.serialize_map(Some(length))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _length: usize,
    ) -> Result<Self::SerializeStructVariant> {
        Err(self.mismatch("a struct variant"))
    }
}

/// An array field's values, each written as the field's type; bytes as one binary, as Figler's
/// decoder reads a byte array.
struct Array {
    item: Value,
    items: Vec<KiwiValue>,
}

impl Array {
    fn push<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        match value.serialize(self.item) {
            Ok(item) => self.items.push(item),
            Err(Unwritten::Left) => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn finish(self) -> KiwiValue {
        if self.item.ty == BYTE {
            let bytes = self
                .items
                .iter()
                .filter_map(|item| match item {
                    KiwiValue::Byte(byte) => Some(*byte),
                    _ => None,
                })
                .collect::<Vec<_>>();
            return KiwiValue::Bytes(bytes.into());
        }
        KiwiValue::Array(self.items.into())
    }
}

impl ser::SerializeSeq for Array {
    type Ok = KiwiValue;
    type Error = Unwritten;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<KiwiValue> {
        Ok(self.finish())
    }
}

impl ser::SerializeTuple for Array {
    type Ok = KiwiValue;
    type Error = Unwritten;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<KiwiValue> {
        Ok(self.finish())
    }
}

/// A record's fields, by the id Figler's schema gives each name.
struct Fields {
    definition: u32,
    fields: Vec<(u32, KiwiValue)>,
    /// The field the next value is for; none where Figler's schema does not know the name.
    key: Option<u32>,
    keys: bool,
}

impl Fields {
    fn field<T: Serialize + ?Sized>(&mut self, id: Option<u32>, value: &T) -> Result<()> {
        let Some(id) = id else { return Ok(()) };
        let fields = KIWI_RECORD_DEFINITIONS[self.definition as usize].fields;
        let Ok(at) = fields.binary_search_by_key(&id, |field| field.id) else {
            return Ok(());
        };
        if self.keys {
            self.fields.push((id, KiwiValue::Bool(true)));
            return Ok(());
        }
        match value.serialize(Value {
            ty: fields[at].type_index,
            keys: false,
        }) {
            Ok(value) => self.fields.push((id, value)),
            Err(Unwritten::Left) => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn finish(mut self) -> KiwiValue {
        self.fields.sort_by_key(|(id, _)| *id);
        self.fields.dedup_by_key(|(id, _)| *id);
        KiwiValue::Record(KiwiRecord::new(self.definition).with_fields(self.fields))
    }
}

impl ser::SerializeMap for Fields {
    type Ok = KiwiValue;
    type Error = Unwritten;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        let name = key.serialize(Key)?;
        self.key = named(self.definition, &name);
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        let key = self.key.take();
        self.field(key, value)
    }

    fn end(self) -> Result<KiwiValue> {
        Ok(self.finish())
    }
}

impl ser::SerializeStruct for Fields {
    type Ok = KiwiValue;
    type Error = Unwritten;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        self.field(named(self.definition, key), value)
    }

    fn end(self) -> Result<KiwiValue> {
        Ok(self.finish())
    }
}

/// A map key, which the crate's records always write as a field name.
struct Key;

impl ser::Serializer for Key {
    type Ok = String;
    type Error = Unwritten;
    type SerializeSeq = Impossible<String, Unwritten>;
    type SerializeTuple = Impossible<String, Unwritten>;
    type SerializeTupleStruct = Impossible<String, Unwritten>;
    type SerializeTupleVariant = Impossible<String, Unwritten>;
    type SerializeMap = Impossible<String, Unwritten>;
    type SerializeStruct = Impossible<String, Unwritten>;
    type SerializeStructVariant = Impossible<String, Unwritten>;

    fn serialize_str(self, value: &str) -> Result<String> {
        Ok(value.to_owned())
    }

    fn serialize_bool(self, _value: bool) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_i8(self, _value: i8) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_i16(self, _value: i16) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_i32(self, _value: i32) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_i64(self, _value: i64) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_u8(self, _value: u8) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_u16(self, _value: u16) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_u32(self, _value: u32) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_u64(self, _value: u64) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_f32(self, _value: f32) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_f64(self, _value: f64) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_char(self, value: char) -> Result<String> {
        Ok(value.to_string())
    }

    fn serialize_bytes(self, _value: &[u8]) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_none(self) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<String> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<String> {
        Ok(variant.to_owned())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<String> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<String> {
        Err(not_a_name())
    }

    fn serialize_seq(self, _length: Option<usize>) -> Result<Self::SerializeSeq> {
        Err(not_a_name())
    }

    fn serialize_tuple(self, _length: usize) -> Result<Self::SerializeTuple> {
        Err(not_a_name())
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _length: usize,
    ) -> Result<Self::SerializeTupleStruct> {
        Err(not_a_name())
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _length: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        Err(not_a_name())
    }

    fn serialize_map(self, _length: Option<usize>) -> Result<Self::SerializeMap> {
        Err(not_a_name())
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        _length: usize,
    ) -> Result<Self::SerializeStruct> {
        Err(not_a_name())
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _length: usize,
    ) -> Result<Self::SerializeStructVariant> {
        Err(not_a_name())
    }
}

fn not_a_name() -> Unwritten {
    Unwritten::Mismatch("a map key that is not a field name".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{kiwi_record_definitions, kiwi_records};
    use open_pencil_fig::model::{BlendMode, NodeChange, NodeType, Paint, PaintType, Vector};

    #[test]
    fn names_every_field_figler_decodes() {
        for definition in KIWI_RECORD_DEFINITIONS {
            let names = KIWI_SCHEMA_NAMES
                .binary_search_by_key(&definition.name, |(name, _)| name)
                .map(|at| KIWI_SCHEMA_NAMES[at].1)
                .unwrap_or_else(|_| panic!("{} has no names", definition.name));
            let mut ids = names.iter().map(|(_, id)| *id).collect::<Vec<_>>();
            ids.sort_unstable();
            let expected = if definition.kind == KIWI_RECORD_ENUM {
                definition
                    .variants
                    .iter()
                    .map(|variant| variant.value)
                    .collect::<Vec<_>>()
            } else {
                definition.fields.iter().map(|field| field.id).collect()
            };
            assert_eq!(ids, expected, "{}", definition.name);
        }
    }

    #[test]
    fn writes_a_record_by_the_ids_its_names_have() {
        let mut node = NodeChange::default();
        node.set_type(Some(NodeType::Frame));
        node.set_name(Some("Card".to_owned()));
        node.set_opacity(Some(0.5));
        node.set_size(Some(Vector { x: 24.0, y: 8.0 }));
        node.set_fill_paints(Some(vec![Paint {
            r#type: Some(PaintType::Solid),
            blend_mode: Some(BlendMode::Multiply),
            ..Default::default()
        }]));

        let record = record(kiwi_record_definitions::NODE_CHANGE, &node).expect("a record");

        use kiwi_records::NodeChange as field;
        assert_eq!(record.str(field::NAME), Some("Card"));
        assert_eq!(
            record.enum_value(field::TYPE),
            Some(kiwi_records::NodeType::FRAME)
        );
        assert_eq!(record.float(field::OPACITY), Some(0.5));
        let size = record.record(field::SIZE).expect("a size");
        assert_eq!(size.float(kiwi_records::Vector::X), Some(24.0));
        let paints = record.records(field::FILL_PAINTS);
        assert_eq!(paints.len(), 1);
        assert_eq!(
            paints[0].enum_value(kiwi_records::Paint::BLEND_MODE),
            Some(kiwi_records::BlendMode::MULTIPLY)
        );
    }
}
