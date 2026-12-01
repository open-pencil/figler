use rustler::types::atom::Atom;


use rustler::{Binary, Encoder, Env, Error, NifResult, Term};


use std::sync::OnceLock;


use crate::runtime::Decoder;


/// The atom for a schema name, interned once per process. Atoms are never freed, so a cached
/// atom stays valid across calls and threads; the names are static, so their address and length
/// identify them without hashing their text. Each scheduler thread keeps its own copy of the
/// atoms it has used, so a lookup takes no lock once that thread has seen the name.
fn kiwi_atom(env: Env<'_>, name: &'static str) -> Atom {
    type KiwiAtoms = std::collections::HashMap<(usize, usize), Atom, KiwiAtomHasher>;

    static SHARED: std::sync::OnceLock<std::sync::RwLock<KiwiAtoms>> = std::sync::OnceLock::new();

    thread_local! {
        static LOCAL: std::cell::RefCell<KiwiAtoms> = std::cell::RefCell::new(KiwiAtoms::default());
    }

    let key = (name.as_ptr() as usize, name.len());

    LOCAL.with(|local| {
        *local.borrow_mut().entry(key).or_insert_with(|| {
            let shared = SHARED.get_or_init(Default::default);
            let known = shared.read().ok().and_then(|atoms| atoms.get(&key).copied());

            known.unwrap_or_else(|| {
                let atom = Atom::from_str(env, name).unwrap();
                if let Ok(mut atoms) = shared.write() {
                    atoms.insert(key, atom);
                }
                atom
            })
        })
    })
}

/// Mixes a static name's address and length; the keys need no protection from collisions.
#[derive(Default)]
struct KiwiAtomHash(u64);

impl std::hash::Hasher for KiwiAtomHash {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

type KiwiAtomHasher = std::hash::BuildHasherDefault<KiwiAtomHash>;

pub type KiwiDecodeFn = for<'a> fn(Env<'a>, &mut Decoder<'_>) -> NifResult<Term<'a>>;


#[derive(Clone, Debug)]
pub struct KiwiEnumVariant {
    pub value: u32,
    pub name: &'static str,
}


macro_rules! kiwi_enum_decoder {
        (fn $name:ident;
        variants [$($variant_value:literal, $variant_name:literal;)*]) => {
                fn $name<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
                        kiwi_enum_value(env, decoder, &[$(KiwiEnumVariant { value: $variant_value, name: $variant_name },)*])
                }
        };
}

fn kiwi_bool_value<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
    Ok(decoder.read_bool()?.encode(env))
}


fn kiwi_byte_value<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
    Ok(decoder.read_byte()?.encode(env))
}


fn kiwi_int_value<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
    Ok(decoder.read_var_int()?.encode(env))
}


fn kiwi_uint_value<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
    Ok(decoder.read_var_uint()?.encode(env))
}


fn kiwi_float_value<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
    decoder.read_var_float(env)
}


fn kiwi_string_value<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
) -> NifResult<Term<'a>> {
    decoder.read_string(env)
}


fn kiwi_int64_value<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
    Ok(decoder.read_var_int64()?.encode(env))
}


fn kiwi_uint64_value<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
) -> NifResult<Term<'a>> {
    Ok(decoder.read_var_uint64()?.encode(env))
}


fn kiwi_bytes_value<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
    decoder.read_byte_array(env)
}


fn kiwi_enum_value<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
    variants: &[KiwiEnumVariant],
) -> NifResult<Term<'a>> {
    let value = decoder.read_var_uint()?;
    match variants.binary_search_by_key(&value, |variant| variant.value) {
        Ok(index) => Ok(kiwi_atom(env, variants[index].name).encode(env)),
        Err(_index) => Ok(value.encode(env)),
    }
}


fn kiwi_field_value<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
    repeated: bool,
    decode: KiwiDecodeFn,
) -> NifResult<Term<'a>> {
    if repeated {
        Ok(decoder.read_repeated(|decoder| decode(env, decoder))?.encode(env))
    } else {
        decode(env, decoder)
    }
}


#[derive(Clone, Debug)]
pub struct KiwiSparseField {
    pub id: u32,
    pub name: &'static str,
    pub repeated: bool,
    pub decode: KiwiDecodeFn,
}


macro_rules! kiwi_sparse_struct_decoder {
        (fn $name:ident;
        module $module_name:literal;
        fields [$($field_id:literal, $field_name:literal, $field_repeated:literal, $field_decode:ident;)*]) => {
                fn $name<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
                        kiwi_sparse_struct_fields(env, decoder, $module_name, &[$(KiwiSparseField { id: $field_id, name: $field_name, repeated: $field_repeated, decode: $field_decode },)*])
                }
        };
}

fn kiwi_sparse_struct_fields<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
    module_name: &'static str,
    fields: &[KiwiSparseField],
) -> NifResult<Term<'a>> {
    let mut keys = Vec::with_capacity(fields.len() + 1);
    let mut values = Vec::with_capacity(fields.len() + 1);
    kiwi_sparse_module_entry(env, module_name, &mut keys, &mut values);
    for field in fields {
        keys.push(kiwi_atom(env, field.name).encode(env));
        values.push(kiwi_field_value(env, decoder, field.repeated, field.decode)?);
    }
    Term::map_from_term_arrays(env, &keys, &values)
}


fn kiwi_sparse_message_fields<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
    module_name: &'static str,
    definition_name: &str,
    fields: &[KiwiSparseField],
) -> NifResult<Term<'a>> {
    let mut keys = Vec::with_capacity(fields.len() + 1);
    let mut values = Vec::with_capacity(fields.len() + 1);
    kiwi_sparse_module_entry(env, module_name, &mut keys, &mut values);
    kiwi_sparse_message_fields_remaining(
        env,
        decoder,
        definition_name,
        fields,
        &mut keys,
        &mut values,
    )?;
    Term::map_from_term_arrays(env, &keys, &values)
}


fn kiwi_sparse_message_fields_remaining<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
    definition_name: &str,
    fields: &[KiwiSparseField],
    keys: &mut Vec<Term<'a>>,
    values: &mut Vec<Term<'a>>,
) -> NifResult<()> {
    let field_id = decoder.read_var_uint()?;
    if field_id == 0 {
        Ok(())
    } else {
        match fields.binary_search_by_key(&field_id, |field| field.id) {
            Ok(index) => {
                let field = &fields[index];
                keys.push(kiwi_atom(env, field.name).encode(env));
                values
                    .push(kiwi_field_value(env, decoder, field.repeated, field.decode)?);
            }
            Err(_index) => {
                kiwi_unknown_field(decoder, definition_name, field_id)?;
            }
        };
        kiwi_sparse_message_fields_remaining(
            env,
            decoder,
            definition_name,
            fields,
            keys,
            values,
        )
    }
}


fn kiwi_sparse_module_entry<'a>(
    env: Env<'a>,
    module_name: &'static str,
    keys: &mut Vec<Term<'a>>,
    values: &mut Vec<Term<'a>>,
) {
    keys.push(kiwi_atom(env, "__kiwi_module__").encode(env));
    values.push(kiwi_atom(env, module_name).encode(env));
}


#[derive(Clone, Debug)]
pub struct KiwiSkipField {
    pub id: u32,
    pub kind: KiwiSkipKind,
}


pub type KiwiSkipFn = fn(&mut Decoder<'_>) -> NifResult<()>;


#[derive(Clone, Debug)]
pub enum KiwiSkipKind {
    One(KiwiSkipFn),
    Repeated(KiwiSkipFn),
    Bytes,
}


macro_rules! kiwi_skip_struct_decoder {
        (fn $name:ident;
        fields [$($field_repeated:literal, $field_bytes:literal, $field_skip:ident;)*]) => {
                fn $name(decoder: &mut Decoder<'_>) -> NifResult<()> {
                        kiwi_skip_struct_fields(decoder, &[$(kiwi_skip_descriptor_kind($field_repeated, $field_bytes, $field_skip),)*])
                }
        };
}

fn kiwi_skip_bool_value(decoder: &mut Decoder<'_>) -> NifResult<()> {
    decoder.read_bool()?;
    Ok(())
}


fn kiwi_skip_byte_value(decoder: &mut Decoder<'_>) -> NifResult<()> {
    decoder.read_byte()?;
    Ok(())
}


fn kiwi_skip_int_value(decoder: &mut Decoder<'_>) -> NifResult<()> {
    decoder.read_var_int()?;
    Ok(())
}


fn kiwi_skip_uint_value(decoder: &mut Decoder<'_>) -> NifResult<()> {
    decoder.read_var_uint()?;
    Ok(())
}


fn kiwi_skip_float_value(decoder: &mut Decoder<'_>) -> NifResult<()> {
    decoder.read_var_float_value()?;
    Ok(())
}


fn kiwi_skip_string_value(decoder: &mut Decoder<'_>) -> NifResult<()> {
    decoder.skip_string()?;
    Ok(())
}


fn kiwi_skip_int64_value(decoder: &mut Decoder<'_>) -> NifResult<()> {
    decoder.read_var_int64()?;
    Ok(())
}


fn kiwi_skip_uint64_value(decoder: &mut Decoder<'_>) -> NifResult<()> {
    decoder.read_var_uint64()?;
    Ok(())
}


fn kiwi_skip_bytes_value(decoder: &mut Decoder<'_>) -> NifResult<()> {
    decoder.skip_byte_array()?;
    Ok(())
}


fn kiwi_skip_descriptor_kind(
    repeated: bool,
    bytes: bool,
    skip: KiwiSkipFn,
) -> KiwiSkipKind {
    if bytes {
        KiwiSkipKind::Bytes
    } else if repeated {
        KiwiSkipKind::Repeated(skip)
    } else {
        KiwiSkipKind::One(skip)
    }
}


fn kiwi_skip_repeated(decoder: &mut Decoder<'_>, item: KiwiSkipFn) -> NifResult<()> {
    decoder.read_repeated(|decoder| item(decoder))?;
    Ok(())
}


fn kiwi_skip_kind(decoder: &mut Decoder<'_>, kind: &KiwiSkipKind) -> NifResult<()> {
    match kind {
        KiwiSkipKind::One(skip) => skip(decoder),
        KiwiSkipKind::Repeated(skip) => kiwi_skip_repeated(decoder, *skip),
        KiwiSkipKind::Bytes => kiwi_skip_bytes_value(decoder),
    }
}


fn kiwi_skip_struct_fields(
    decoder: &mut Decoder<'_>,
    fields: &[KiwiSkipKind],
) -> NifResult<()> {
    for kind in fields {
        kiwi_skip_kind(decoder, kind)?;
    }
    Ok(())
}


fn kiwi_skip_message_fields(
    decoder: &mut Decoder<'_>,
    definition_name: &str,
    fields: &[KiwiSkipField],
) -> NifResult<()> {
    let field_id = decoder.read_var_uint()?;
    if field_id == 0 {
        Ok(())
    } else {
        match fields.binary_search_by_key(&field_id, |field| field.id) {
            Ok(index) => {
                kiwi_skip_kind(decoder, &fields[index].kind)?;
            }
            Err(_index) => {
                kiwi_unknown_field(decoder, definition_name, field_id)?;
            }
        };
        kiwi_skip_message_fields(decoder, definition_name, fields)
    }
}


macro_rules! kiwi_sparse_skip_message_decoder {
        (sparse_fn $sparse_name:ident;
        skip_fn $skip_name:ident;
        module $module_name:literal;
        definition $definition_name:literal;
        fields [$($field_id:literal, $field_name:literal, $field_repeated:literal, $field_decode:ident, $field_skip_repeated:literal, $field_skip_bytes:literal, $field_skip:ident;)*]) => {
                fn $sparse_name<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
                        kiwi_sparse_message_fields(env, decoder, $module_name, $definition_name, &[$(KiwiSparseField { id: $field_id, name: $field_name, repeated: $field_repeated, decode: $field_decode },)*])
                }
                
                fn $skip_name(decoder: &mut Decoder<'_>) -> NifResult<()> {
                        kiwi_skip_message_fields(decoder, $definition_name, &[$(KiwiSkipField { id: $field_id, kind: kiwi_skip_descriptor_kind($field_skip_repeated, $field_skip_bytes, $field_skip) },)*])
                }
        };
}

/// A binary Kiwi schema read at runtime.
///
/// Encoded Kiwi data is not self-describing, so a decoder compiled from one schema
/// cannot step over a message field added by a newer one. Files usually carry the
/// schema they were written with; this keeps the types it declares so compiled
/// decoders can skip fields they do not know instead of rejecting the data.
pub struct KiwiRuntimeSchema {
    definitions: Vec<KiwiRuntimeDefinition>,
    by_name: std::collections::HashMap<String, usize>,
}

struct KiwiRuntimeDefinition {
    kind: u8,
    /// Struct fields in wire order; message fields sorted by id.
    fields: Vec<KiwiRuntimeField>,
}

#[derive(Clone, Copy)]
struct KiwiRuntimeField {
    id: u32,
    /// Bitwise-negated primitive index when negative, otherwise a definition index.
    type_index: i32,
    array: bool,
}

const KIWI_RUNTIME_ENUM: u8 = 0;
const KIWI_RUNTIME_STRUCT: u8 = 1;
const KIWI_RUNTIME_MESSAGE: u8 = 2;
const KIWI_RUNTIME_PRIMITIVES: i32 = 8;
const KIWI_RUNTIME_BYTE: i32 = !1;
const KIWI_RUNTIME_MAX_DEPTH: usize = 512;

impl KiwiRuntimeSchema {
    /// Reads a schema in Kiwi's compact binary format.
    pub fn decode(bytes: &[u8]) -> NifResult<Self> {
        let mut decoder = Decoder::new(bytes);
        let count = decoder.read_var_uint()? as usize;
        let mut definitions = Vec::with_capacity(count.min(bytes.len()));
        let mut by_name = std::collections::HashMap::with_capacity(count.min(bytes.len()));

        for index in 0..count {
            let name = decoder.read_string_value()?;
            let kind = decoder.read_byte()?;
            if kind > KIWI_RUNTIME_MESSAGE {
                return Err(Error::BadArg);
            }

            let field_count = decoder.read_var_uint()? as usize;
            let mut fields = Vec::with_capacity(field_count.min(bytes.len()));
            for _ in 0..field_count {
                decoder.skip_string()?;
                let type_index = decoder.read_var_int()?;
                let array = decoder.read_byte()? != 0;
                let id = decoder.read_var_uint()?;
                fields.push(KiwiRuntimeField { id, type_index, array });
            }

            if kind == KIWI_RUNTIME_MESSAGE {
                fields.sort_by_key(|field| field.id);
            }

            definitions.push(KiwiRuntimeDefinition { kind, fields });
            by_name.insert(name, index);
        }

        decoder.finish()?;

        let valid_type = |type_index: i32| {
            (type_index < 0 && !type_index < KIWI_RUNTIME_PRIMITIVES)
                || (type_index >= 0 && (type_index as usize) < definitions.len())
        };

        let valid = definitions
            .iter()
            .filter(|definition| definition.kind != KIWI_RUNTIME_ENUM)
            .flat_map(|definition| definition.fields.iter())
            .all(|field| valid_type(field.type_index));

        if valid {
            Ok(Self { definitions, by_name })
        } else {
            Err(Error::BadArg)
        }
    }

    /// Skips the value of `field` in the message named `definition`.
    pub fn skip_field(&self, decoder: &mut Decoder<'_>, definition: &str, field: u32) -> NifResult<()> {
        let index = *self.by_name.get(definition).ok_or(Error::BadArg)?;
        let field = self.message_field(index, field)?;
        self.skip_value(decoder, field, 0)
    }

    fn message_field(&self, definition: usize, id: u32) -> NifResult<KiwiRuntimeField> {
        let fields = &self.definitions[definition].fields;
        fields
            .binary_search_by_key(&id, |field| field.id)
            .map(|index| fields[index])
            .map_err(|_| Error::BadArg)
    }

    fn skip_value(&self, decoder: &mut Decoder<'_>, field: KiwiRuntimeField, depth: usize) -> NifResult<()> {
        if !field.array {
            return self.skip_one(decoder, field.type_index, depth);
        }

        if field.type_index == KIWI_RUNTIME_BYTE {
            return decoder.skip_byte_array();
        }

        let count = decoder.read_var_uint()?;
        for _ in 0..count {
            self.skip_one(decoder, field.type_index, depth)?;
        }
        Ok(())
    }

    fn skip_one(&self, decoder: &mut Decoder<'_>, type_index: i32, depth: usize) -> NifResult<()> {
        if depth > KIWI_RUNTIME_MAX_DEPTH {
            return Err(Error::BadArg);
        }

        if type_index < 0 {
            return match !type_index {
                0 => decoder.read_bool().map(|_| ()),
                1 => decoder.read_byte().map(|_| ()),
                2 => decoder.read_var_int().map(|_| ()),
                3 => decoder.read_var_uint().map(|_| ()),
                4 => decoder.read_var_float_value().map(|_| ()),
                5 => decoder.skip_string(),
                6 => decoder.read_var_int64().map(|_| ()),
                _ => decoder.read_var_uint64().map(|_| ()),
            };
        }

        let index = type_index as usize;
        match self.definitions[index].kind {
            KIWI_RUNTIME_ENUM => decoder.read_var_uint().map(|_| ()),
            KIWI_RUNTIME_STRUCT => {
                for field in &self.definitions[index].fields {
                    self.skip_value(decoder, *field, depth + 1)?;
                }
                Ok(())
            }
            _ => loop {
                match decoder.read_var_uint()? {
                    0 => return Ok(()),
                    id => {
                        let field = self.message_field(index, id)?;
                        self.skip_value(decoder, field, depth + 1)?;
                    }
                }
            },
        }
    }
}

/// Skips a message field the compiled schema does not define, using the schema the
/// decoder was given for the data. Without one, the field is rejected.
fn kiwi_unknown_field(decoder: &mut Decoder<'_>, definition: &str, field: u32) -> NifResult<()> {
    match decoder.runtime_schema() {
        Some(schema) => schema.skip_field(decoder, definition, field),
        None => Err(Error::BadArg),
    }
}

fn cached_atom(env: Env, cell: &OnceLock<Atom>, name: &str) -> Atom {
    *cell.get_or_init(|| Atom::from_str(env, name).unwrap())
}


fn cached_struct_keys(
    env: Env<'_>,
    cache: &'static OnceLock<Vec<Atom>>,
    fields: &[&str],
) -> &'static [Atom] {
    cache
        .get_or_init(|| {
            let mut keys = Vec::with_capacity(fields.len() + 1);
            keys.push(Atom::from_str(env, "__struct__").unwrap());
            for field in fields {
                keys.push(Atom::from_str(env, field).unwrap());
            }
            keys
        })
}


fn default_struct_values<'a>(env: Env<'a>, module: Atom, len: usize) -> Vec<Term<'a>> {
    let mut values = Vec::with_capacity(len + 1);
    values.resize(len + 1, Atom::from_str(env, "nil").unwrap().to_term(env));
    values[0] = module.to_term(env);
    values
}


fn make_struct_from_arrays<'a>(
    env: Env<'a>,
    keys: &[Atom],
    values: &[Term<'a>],
) -> NifResult<Term<'a>> {
    let key_terms = keys.iter().map(|key| key.to_term(env)).collect::<Vec<_>>();
    Term::map_from_term_arrays(env, &key_terms, values)
}


kiwi_enum_decoder! { 
    fn decode_sparse_message_type_from_decoder;
    variants [
        0, "join_start";
        1, "node_changes";
        2, "user_changes";
        3, "join_end";
        4, "signal";
        5, "style";
        6, "style_set";
        7, "join_start_skip_reload";
        8, "notify_should_upgrade";
        9, "upgrade_done";
        10, "upgrade_refresh";
        11, "scene_graph_query";
        12, "scene_graph_reply";
        13, "diff";
        14, "client_broadcast";
        15, "join_start_journaled";
        16, "stream_start";
        17, "stream_end";
        18, "interactive_slide_change";
        19, "reconnect_scene_graph_query";
        20, "reconnect_scene_graph_reply";
        21, "join_end_incremental_reconnect";
        22, "node_status_change";
        23, "client_rendered";
        24, "buzz_approval_change";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_axis_from_decoder;
    variants [
        0, "x";
        1, "y";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_access_from_decoder;
    variants [
        0, "read_only";
        1, "read_write";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_node_phase_from_decoder;
    variants [
        0, "created";
        1, "removed";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_winding_rule_from_decoder;
    variants [
        0, "nonzero";
        1, "odd";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_node_type_from_decoder;
    variants [
        0, "none";
        1, "document";
        2, "canvas";
        3, "group";
        4, "frame";
        5, "boolean_operation";
        6, "vector";
        7, "star";
        8, "line";
        9, "ellipse";
        10, "rectangle";
        11, "regular_polygon";
        12, "rounded_rectangle";
        13, "text";
        14, "slice";
        15, "symbol";
        16, "instance";
        17, "sticky";
        18, "shape_with_text";
        19, "connector";
        20, "code_block";
        21, "widget";
        22, "stamp";
        23, "media";
        24, "highlight";
        25, "section";
        26, "section_overlay";
        27, "washi_tape";
        28, "variable";
        29, "table";
        30, "table_cell";
        31, "variable_set";
        32, "slide";
        33, "assisted_layout";
        34, "interactive_slide_element";
        35, "variable_override";
        36, "module";
        37, "slide_grid";
        38, "slide_row";
        39, "responsive_set";
        40, "code_component";
        41, "text_path";
        42, "code_instance";
        43, "code_library";
        44, "code_file";
        45, "code_layer";
        46, "brush";
        47, "managed_string";
        48, "transform";
        49, "cms_rich_text";
        50, "repeater";
        51, "jsx";
        52, "embedded_prototype";
        53, "react_fiber";
        54, "responsive_node_set";
        55, "webpage";
        56, "keyframe";
        57, "keyframe_track";
        58, "animation_preset_instance";
        59, "code_embed";
        60, "binary_file";
        61, "spec_block";
        62, "tool_instance";
        63, "custom_effect_instance";
        64, "native_code_layer_instance";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_shape_with_text_type_from_decoder;
    variants [
        0, "square";
        1, "ellipse";
        2, "diamond";
        3, "triangle_up";
        4, "triangle_down";
        5, "rounded_rectangle";
        6, "parallelogram_right";
        7, "parallelogram_left";
        8, "eng_database";
        9, "eng_queue";
        10, "eng_file";
        11, "eng_folder";
        12, "trapezoid";
        13, "predefined_process";
        14, "shield";
        15, "document_single";
        16, "document_multiple";
        17, "manual_input";
        18, "hexagon";
        19, "chevron";
        20, "pentagon";
        21, "octagon";
        22, "star";
        23, "plus";
        24, "arrow_left";
        25, "arrow_right";
        26, "summing_junction";
        27, "or";
        28, "speech_bubble";
        29, "internal_storage";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_blend_mode_from_decoder;
    variants [
        0, "pass_through";
        1, "normal";
        2, "darken";
        3, "multiply";
        4, "linear_burn";
        5, "color_burn";
        6, "lighten";
        7, "screen";
        8, "linear_dodge";
        9, "color_dodge";
        10, "overlay";
        11, "soft_light";
        12, "hard_light";
        13, "difference";
        14, "exclusion";
        15, "hue";
        16, "saturation";
        17, "color";
        18, "luminosity";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_paint_type_from_decoder;
    variants [
        0, "solid";
        1, "gradient_linear";
        2, "gradient_radial";
        3, "gradient_angular";
        4, "gradient_diamond";
        5, "image";
        6, "emoji";
        7, "video";
        8, "pattern";
        9, "noise";
        10, "custom";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_image_scale_mode_from_decoder;
    variants [
        0, "stretch";
        1, "fit";
        2, "fill";
        3, "tile";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_effect_type_from_decoder;
    variants [
        0, "inner_shadow";
        1, "drop_shadow";
        2, "foreground_blur";
        3, "background_blur";
        4, "repeat";
        5, "symmetry";
        6, "grain";
        7, "noise";
        8, "glass";
        9, "custom";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_text_case_from_decoder;
    variants [
        0, "original";
        1, "upper";
        2, "lower";
        3, "title";
        4, "small_caps";
        5, "small_caps_forced";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_text_decoration_from_decoder;
    variants [
        0, "none";
        1, "underline";
        2, "strikethrough";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_text_decoration_style_from_decoder;
    variants [
        0, "solid";
        1, "dotted";
        2, "wavy";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_leading_trim_from_decoder;
    variants [
        0, "none";
        1, "cap_height";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_number_units_from_decoder;
    variants [
        0, "raw";
        1, "pixels";
        2, "percent";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_constraint_type_from_decoder;
    variants [
        0, "min";
        1, "center";
        2, "max";
        3, "stretch";
        4, "scale";
        5, "fixed_min";
        6, "fixed_max";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stroke_align_from_decoder;
    variants [
        0, "center";
        1, "inside";
        2, "outside";
        3, "offset";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stroke_cap_from_decoder;
    variants [
        0, "none";
        1, "round";
        2, "square";
        3, "arrow_lines";
        4, "arrow_equilateral";
        5, "diamond_filled";
        6, "triangle_filled";
        7, "highlight";
        8, "washi_tape_1";
        9, "washi_tape_2";
        10, "washi_tape_3";
        11, "washi_tape_4";
        12, "washi_tape_5";
        13, "washi_tape_6";
        14, "circle_filled";
        15, "erd_zero_or_one";
        16, "erd_exactly_one";
        17, "erd_zero_or_more";
        18, "erd_one_or_more";
        19, "erd_one";
        20, "erd_many";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stroke_join_from_decoder;
    variants [
        0, "miter";
        1, "bevel";
        2, "round";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_boolean_operation_from_decoder;
    variants [
        0, "union";
        1, "intersect";
        2, "subtract";
        3, "xor";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_text_align_horizontal_from_decoder;
    variants [
        0, "left";
        1, "center";
        2, "right";
        3, "justified";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_text_align_vertical_from_decoder;
    variants [
        0, "top";
        1, "center";
        2, "bottom";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_mouse_cursor_from_decoder;
    variants [
        0, "default";
        1, "crosshair";
        2, "eyedropper";
        3, "hand";
        4, "paint_bucket";
        5, "pen";
        6, "pencil";
        7, "marker";
        8, "eraser";
        9, "highlighter";
        10, "lasso";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_vector_mirror_from_decoder;
    variants [
        0, "none";
        1, "angle";
        2, "angle_and_length";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_image_type_from_decoder;
    variants [
        0, "png";
        1, "jpeg";
        2, "svg";
        3, "pdf";
        4, "mp4";
        5, "gif";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_export_constraint_type_from_decoder;
    variants [
        0, "content_scale";
        1, "content_width";
        2, "content_height";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_layout_grid_type_from_decoder;
    variants [
        0, "min";
        1, "center";
        2, "stretch";
        3, "max";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_layout_grid_pattern_from_decoder;
    variants [
        0, "stripes";
        1, "grid";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_text_auto_resize_from_decoder;
    variants [
        0, "none";
        1, "width_and_height";
        2, "height";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_text_truncation_from_decoder;
    variants [
        0, "disabled";
        1, "ending";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_style_set_type_from_decoder;
    variants [
        0, "personal";
        1, "team";
        2, "custom";
        3, "frequency";
        4, "temporary";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_style_set_content_type_from_decoder;
    variants [
        0, "solid";
        1, "gradient";
        2, "image";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stack_mode_from_decoder;
    variants [
        0, "none";
        1, "horizontal";
        2, "vertical";
        3, "grid";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stack_align_from_decoder;
    variants [
        0, "min";
        1, "center";
        2, "max";
        3, "baseline";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stack_counter_align_from_decoder;
    variants [
        0, "min";
        1, "center";
        2, "max";
        3, "stretch";
        4, "auto";
        5, "baseline";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stack_justify_from_decoder;
    variants [
        0, "min";
        1, "center";
        2, "max";
        3, "space_evenly";
        4, "space_between";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_grid_child_align_from_decoder;
    variants [
        0, "auto";
        1, "min";
        2, "center";
        3, "max";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_grid_auto_tracks_from_decoder;
    variants [
        0, "none";
        1, "rows";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stack_size_from_decoder;
    variants [
        0, "fixed";
        1, "resize_to_fit";
        2, "resize_to_fit_with_implicit_size";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stack_positioning_from_decoder;
    variants [
        0, "auto";
        1, "absolute";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stack_wrap_from_decoder;
    variants [
        0, "no_wrap";
        1, "wrap";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_stack_counter_align_content_from_decoder;
    variants [
        0, "auto";
        1, "space_between";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_connection_type_from_decoder;
    variants [
        0, "none";
        1, "internal_node";
        2, "url";
        3, "back";
        4, "close";
        5, "set_variable";
        6, "update_media_runtime";
        7, "conditional";
        8, "set_variable_mode";
        9, "object_animation";
        10, "update_animation_timeline_state";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_interaction_type_from_decoder;
    variants [
        0, "on_click";
        1, "after_timeout";
        2, "mouse_in";
        3, "mouse_out";
        4, "on_hover";
        5, "mouse_down";
        6, "mouse_up";
        7, "on_press";
        8, "none";
        9, "drag";
        10, "on_key_down";
        11, "on_voice";
        12, "on_media_hit";
        13, "on_media_end";
        14, "mouse_enter";
        15, "mouse_leave";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_transition_type_from_decoder;
    variants [
        0, "instant_transition";
        1, "dissolve";
        2, "fade";
        3, "slide_from_left";
        4, "slide_from_right";
        5, "slide_from_top";
        6, "slide_from_bottom";
        7, "push_from_left";
        8, "push_from_right";
        9, "push_from_top";
        10, "push_from_bottom";
        11, "move_from_left";
        12, "move_from_right";
        13, "move_from_top";
        14, "move_from_bottom";
        15, "slide_out_to_left";
        16, "slide_out_to_right";
        17, "slide_out_to_top";
        18, "slide_out_to_bottom";
        19, "move_out_to_left";
        20, "move_out_to_right";
        21, "move_out_to_top";
        22, "move_out_to_bottom";
        23, "magic_move";
        24, "smart_animate";
        25, "scroll_animate";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_easing_type_from_decoder;
    variants [
        0, "in_cubic";
        1, "out_cubic";
        2, "inout_cubic";
        3, "linear";
        4, "in_back_cubic";
        5, "out_back_cubic";
        6, "inout_back_cubic";
        7, "custom_cubic";
        8, "spring";
        9, "gentle_spring";
        10, "custom_spring";
        11, "spring_preset_one";
        12, "spring_preset_two";
        13, "spring_preset_three";
        14, "hold";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_scroll_direction_from_decoder;
    variants [
        0, "none";
        1, "horizontal";
        2, "vertical";
        3, "both";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_scroll_contracted_state_from_decoder;
    variants [
        0, "expanded";
        1, "contracted";
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_guid_from_decoder;
    module "Elixir.Figler.Schema.GUID";
    fields [
        1, "session_id", false, kiwi_uint_value;
        2, "local_id", false, kiwi_uint_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_color_from_decoder;
    module "Elixir.Figler.Schema.Color";
    fields [
        1, "r", false, kiwi_float_value;
        2, "g", false, kiwi_float_value;
        3, "b", false, kiwi_float_value;
        4, "a", false, kiwi_float_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_vector_from_decoder;
    module "Elixir.Figler.Schema.Vector";
    fields [
        1, "x", false, kiwi_float_value;
        2, "y", false, kiwi_float_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_rect_from_decoder;
    module "Elixir.Figler.Schema.Rect";
    fields [
        1, "x", false, kiwi_float_value;
        2, "y", false, kiwi_float_value;
        3, "w", false, kiwi_float_value;
        4, "h", false, kiwi_float_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_color_stop_from_decoder;
    module "Elixir.Figler.Schema.ColorStop";
    fields [
        1, "color", false, decode_sparse_color_from_decoder;
        2, "position", false, kiwi_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_color_stop_var_from_decoder;
    skip_fn skip_color_stop_var_from_decoder;
    module "Elixir.Figler.Schema.ColorStopVar";
    definition "ColorStopVar";
    fields [
        1, "color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        2, "color_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        3, "position", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_matrix_from_decoder;
    module "Elixir.Figler.Schema.Matrix";
    fields [
        1, "m00", false, kiwi_float_value;
        2, "m01", false, kiwi_float_value;
        3, "m02", false, kiwi_float_value;
        4, "m10", false, kiwi_float_value;
        5, "m11", false, kiwi_float_value;
        6, "m12", false, kiwi_float_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_parent_index_from_decoder;
    module "Elixir.Figler.Schema.ParentIndex";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder;
        2, "position", false, kiwi_string_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_number_from_decoder;
    module "Elixir.Figler.Schema.Number";
    fields [
        1, "value", false, kiwi_float_value;
        2, "units", false, decode_sparse_number_units_from_decoder;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_font_name_from_decoder;
    module "Elixir.Figler.Schema.FontName";
    fields [
        1, "family", false, kiwi_string_value;
        2, "style", false, kiwi_string_value;
        3, "postscript", false, kiwi_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_font_variant_numeric_figure_from_decoder;
    variants [
        0, "normal";
        1, "lining";
        2, "oldstyle";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_font_variant_numeric_spacing_from_decoder;
    variants [
        0, "normal";
        1, "proportional";
        2, "tabular";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_font_variant_numeric_fraction_from_decoder;
    variants [
        0, "normal";
        1, "diagonal";
        2, "stacked";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_font_variant_caps_from_decoder;
    variants [
        0, "normal";
        1, "small";
        2, "all_small";
        3, "petite";
        4, "all_petite";
        5, "unicase";
        6, "titling";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_font_variant_position_from_decoder;
    variants [
        0, "normal";
        1, "sub";
        2, "super";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_font_style_from_decoder;
    variants [
        0, "normal";
        1, "italic";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_semantic_weight_from_decoder;
    variants [
        0, "normal";
        1, "bold";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_semantic_italic_from_decoder;
    variants [
        0, "normal";
        1, "italic";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_code_snapshot_state_from_decoder;
    variants [
        0, "initial";
        1, "snapshotting";
        2, "ok";
        3, "snapshot_error";
        4, "llm_in_progress";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_snapshot_capture_mode_from_decoder;
    variants [
        0, "full";
        1, "partial";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_source_info_from_decoder;
    skip_fn skip_code_source_info_from_decoder;
    module "Elixir.Figler.Schema.CodeSourceInfo";
    definition "CodeSourceInfo";
    fields [
        1, "origin_reference_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "origin_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "linked_snapshot_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "capture_mode", false, decode_sparse_snapshot_capture_mode_from_decoder, false, false, kiwi_skip_uint_value;
        5, "source_blob_ref", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        6, "source_element_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_code_object_type_from_decoder;
    variants [
        0, "web_layer";
        1, "web_interaction";
        2, "native_layer";
        3, "animation_preset";
        4, "tool";
        5, "custom_effect";
        6, "plugin";
        7, "web_layer_generic";
        8, "custom_fill";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_custom_tool_artifact_ref_from_decoder;
    skip_fn skip_custom_tool_artifact_ref_from_decoder;
    module "Elixir.Figler.Schema.CustomToolArtifactRef";
    definition "CustomToolArtifactRef";
    fields [
        1, "custom_tool_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "custom_tool_version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "published_custom_tool_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "published_custom_tool_version_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_lock_mode_from_decoder;
    variants [
        0, "none";
        1, "all";
        2, "background_only";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_open_type_feature_from_decoder;
    variants [
        0, "pcap";
        1, "c2_pc";
        2, "case";
        3, "cpsp";
        4, "titl";
        5, "unic";
        6, "zero";
        7, "sinf";
        8, "ordn";
        9, "afrc";
        10, "dnom";
        11, "numr";
        12, "liga";
        13, "clig";
        14, "dlig";
        15, "hlig";
        16, "rlig";
        17, "aalt";
        18, "calt";
        19, "rclt";
        20, "salt";
        21, "rvrn";
        22, "vert";
        23, "swsh";
        24, "cswh";
        25, "nalt";
        26, "ccmp";
        27, "stch";
        28, "hist";
        29, "size";
        30, "ornm";
        31, "ital";
        32, "rand";
        33, "dtls";
        34, "flac";
        35, "mgrk";
        36, "ssty";
        37, "kern";
        38, "fwid";
        39, "hwid";
        40, "halt";
        41, "twid";
        42, "qwid";
        43, "pwid";
        44, "just";
        45, "lfbd";
        46, "opbd";
        47, "rtbd";
        48, "palt";
        49, "pkna";
        50, "ltra";
        51, "ltrm";
        52, "rtla";
        53, "rtlm";
        54, "abrv";
        55, "abvm";
        56, "abvs";
        57, "valt";
        58, "vhal";
        59, "blwf";
        60, "blwm";
        61, "blws";
        62, "akhn";
        63, "cjct";
        64, "cfar";
        65, "cpct";
        66, "curs";
        67, "dist";
        68, "expt";
        69, "falt";
        70, "fina";
        71, "fin2";
        72, "fin3";
        73, "half";
        74, "haln";
        75, "hkna";
        76, "hngl";
        77, "hojo";
        78, "init";
        79, "isol";
        80, "jp78";
        81, "jp83";
        82, "jp90";
        83, "jp04";
        84, "ljmo";
        85, "locl";
        86, "mark";
        87, "medi";
        88, "med2";
        89, "mkmk";
        90, "nlck";
        91, "nukt";
        92, "pref";
        93, "pres";
        94, "vpal";
        95, "pstf";
        96, "psts";
        97, "rkrf";
        98, "rphf";
        99, "ruby";
        100, "smpl";
        101, "tjmo";
        102, "tnam";
        103, "trad";
        104, "vatu";
        105, "vjmo";
        106, "vkna";
        107, "vkrn";
        108, "vrtr";
        109, "vrt2";
        110, "ss01";
        111, "ss02";
        112, "ss03";
        113, "ss04";
        114, "ss05";
        115, "ss06";
        116, "ss07";
        117, "ss08";
        118, "ss09";
        119, "ss10";
        120, "ss11";
        121, "ss12";
        122, "ss13";
        123, "ss14";
        124, "ss15";
        125, "ss16";
        126, "ss17";
        127, "ss18";
        128, "ss19";
        129, "ss20";
        130, "cv01";
        131, "cv02";
        132, "cv03";
        133, "cv04";
        134, "cv05";
        135, "cv06";
        136, "cv07";
        137, "cv08";
        138, "cv09";
        139, "cv10";
        140, "cv11";
        141, "cv12";
        142, "cv13";
        143, "cv14";
        144, "cv15";
        145, "cv16";
        146, "cv17";
        147, "cv18";
        148, "cv19";
        149, "cv20";
        150, "cv21";
        151, "cv22";
        152, "cv23";
        153, "cv24";
        154, "cv25";
        155, "cv26";
        156, "cv27";
        157, "cv28";
        158, "cv29";
        159, "cv30";
        160, "cv31";
        161, "cv32";
        162, "cv33";
        163, "cv34";
        164, "cv35";
        165, "cv36";
        166, "cv37";
        167, "cv38";
        168, "cv39";
        169, "cv40";
        170, "cv41";
        171, "cv42";
        172, "cv43";
        173, "cv44";
        174, "cv45";
        175, "cv46";
        176, "cv47";
        177, "cv48";
        178, "cv49";
        179, "cv50";
        180, "cv51";
        181, "cv52";
        182, "cv53";
        183, "cv54";
        184, "cv55";
        185, "cv56";
        186, "cv57";
        187, "cv58";
        188, "cv59";
        189, "cv60";
        190, "cv61";
        191, "cv62";
        192, "cv63";
        193, "cv64";
        194, "cv65";
        195, "cv66";
        196, "cv67";
        197, "cv68";
        198, "cv69";
        199, "cv70";
        200, "cv71";
        201, "cv72";
        202, "cv73";
        203, "cv74";
        204, "cv75";
        205, "cv76";
        206, "cv77";
        207, "cv78";
        208, "cv79";
        209, "cv80";
        210, "cv81";
        211, "cv82";
        212, "cv83";
        213, "cv84";
        214, "cv85";
        215, "cv86";
        216, "cv87";
        217, "cv88";
        218, "cv89";
        219, "cv90";
        220, "cv91";
        221, "cv92";
        222, "cv93";
        223, "cv94";
        224, "cv95";
        225, "cv96";
        226, "cv97";
        227, "cv98";
        228, "cv99";
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_export_constraint_from_decoder;
    module "Elixir.Figler.Schema.ExportConstraint";
    fields [
        1, "type", false, decode_sparse_export_constraint_type_from_decoder;
        2, "value", false, kiwi_float_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_guid_mapping_from_decoder;
    module "Elixir.Figler.Schema.GUIDMapping";
    fields [
        1, "from", false, decode_sparse_guid_from_decoder;
        2, "to", false, decode_sparse_guid_from_decoder;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_blob_from_decoder;
    module "Elixir.Figler.Schema.Blob";
    fields [
        1, "bytes", false, kiwi_bytes_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_image_from_decoder;
    skip_fn skip_image_from_decoder;
    module "Elixir.Figler.Schema.Image";
    definition "Image";
    fields [
        1, "hash", false, kiwi_bytes_value, false, true, kiwi_skip_bytes_value;
        2, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "data_blob", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_video_from_decoder;
    skip_fn skip_video_from_decoder;
    module "Elixir.Figler.Schema.Video";
    definition "Video";
    fields [
        1, "hash", false, kiwi_bytes_value, false, true, kiwi_skip_bytes_value;
        2, "s3_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_paste_source_from_decoder;
    skip_fn skip_paste_source_from_decoder;
    module "Elixir.Figler.Schema.PasteSource";
    definition "PasteSource";
    fields [
        1, "src_file", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "src_node", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_filter_color_adjust_from_decoder;
    module "Elixir.Figler.Schema.FilterColorAdjust";
    fields [
        1, "tint", false, kiwi_float_value;
        2, "shadows", false, kiwi_float_value;
        3, "highlights", false, kiwi_float_value;
        4, "detail", false, kiwi_float_value;
        5, "exposure", false, kiwi_float_value;
        6, "vignette", false, kiwi_float_value;
        7, "temperature", false, kiwi_float_value;
        8, "vibrance", false, kiwi_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_paint_filter_message_from_decoder;
    skip_fn skip_paint_filter_message_from_decoder;
    module "Elixir.Figler.Schema.PaintFilterMessage";
    definition "PaintFilterMessage";
    fields [
        1, "tint", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "shadows", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "highlights", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "detail", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "exposure", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        6, "vignette", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        7, "temperature", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        8, "vibrance", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        9, "contrast", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        10, "brightness", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_paint_from_decoder;
    skip_fn skip_paint_from_decoder;
    module "Elixir.Figler.Schema.Paint";
    definition "Paint";
    fields [
        1, "type", false, decode_sparse_paint_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        3, "opacity", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "visible", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "blend_mode", false, decode_sparse_blend_mode_from_decoder, false, false, kiwi_skip_uint_value;
        6, "stops", true, decode_sparse_color_stop_from_decoder, true, false, skip_color_stop_from_decoder;
        7, "transform", false, decode_sparse_matrix_from_decoder, false, false, skip_matrix_from_decoder;
        8, "image", false, decode_sparse_image_from_decoder, false, false, skip_image_from_decoder;
        9, "image_thumbnail", false, decode_sparse_image_from_decoder, false, false, skip_image_from_decoder;
        10, "image_scale_mode", false, decode_sparse_image_scale_mode_from_decoder, false, false, kiwi_skip_uint_value;
        11, "rotation", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        12, "scale", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        13, "filter_color_adjust", false, decode_sparse_filter_color_adjust_from_decoder, false, false, skip_filter_color_adjust_from_decoder;
        14, "paint_filter", false, decode_sparse_paint_filter_message_from_decoder, false, false, skip_paint_filter_message_from_decoder;
        15, "emoji_code_points", true, kiwi_uint_value, true, false, kiwi_skip_uint_value;
        16, "animated_image", false, decode_sparse_image_from_decoder, false, false, skip_image_from_decoder;
        17, "animation_frame", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        18, "video", false, decode_sparse_video_from_decoder, false, false, skip_video_from_decoder;
        19, "original_image_width", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        20, "original_image_height", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        21, "color_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        22, "image_should_color_manage", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        23, "stops_var", true, decode_sparse_color_stop_var_from_decoder, true, false, skip_color_stop_var_from_decoder;
        24, "thumb_hash_base64", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        25, "thumb_hash", false, kiwi_bytes_value, false, true, kiwi_skip_bytes_value;
        26, "source_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        27, "spacing", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        28, "pattern_tile_type", false, decode_sparse_pattern_tile_type_from_decoder, false, false, kiwi_skip_uint_value;
        29, "vertical_alignment", false, decode_sparse_pattern_alignment_from_decoder, false, false, kiwi_skip_uint_value;
        30, "horizontal_alignment", false, decode_sparse_pattern_alignment_from_decoder, false, false, kiwi_skip_uint_value;
        31, "image_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        32, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        33, "alt_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        34, "noise_type", false, decode_sparse_noise_type_from_decoder, false, false, kiwi_skip_uint_value;
        35, "density", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        36, "noise_size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        37, "pattern_spacing", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        38, "opacity_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        39, "custom_effect_id", false, decode_sparse_code_component_id_from_decoder, false, false, skip_code_component_id_from_decoder;
        40, "component_prop_assignments", true, decode_sparse_component_prop_assignment_from_decoder, true, false, skip_component_prop_assignment_from_decoder;
        41, "interpolation_color_space", false, decode_sparse_interpolation_color_space_from_decoder, false, false, kiwi_skip_uint_value;
        42, "interpolation_hue_method", false, decode_sparse_interpolation_hue_method_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_noise_type_from_decoder;
    variants [
        0, "multitone";
        1, "monotone";
        2, "duotone";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_pattern_tile_type_from_decoder;
    variants [
        0, "rectangular";
        1, "horizontal_hexagonal";
        2, "vertical_hexagonal";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_pattern_alignment_from_decoder;
    variants [
        0, "start";
        1, "center";
        2, "end";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_interpolation_color_space_from_decoder;
    variants [
        0, "default";
        1, "oklab";
        2, "oklch";
        3, "hsl";
        4, "srgb_linear";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_interpolation_hue_method_from_decoder;
    variants [
        0, "shorter";
        1, "longer";
        2, "increasing";
        3, "decreasing";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_font_meta_data_from_decoder;
    skip_fn skip_font_meta_data_from_decoder;
    module "Elixir.Figler.Schema.FontMetaData";
    definition "FontMetaData";
    fields [
        1, "key", false, decode_sparse_font_name_from_decoder, false, false, skip_font_name_from_decoder;
        2, "font_line_height", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "font_digest", false, kiwi_bytes_value, false, true, kiwi_skip_bytes_value;
        4, "font_style", false, decode_sparse_font_style_from_decoder, false, false, kiwi_skip_uint_value;
        5, "font_weight", false, kiwi_int_value, false, false, kiwi_skip_int_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_font_variation_from_decoder;
    skip_fn skip_font_variation_from_decoder;
    module "Elixir.Figler.Schema.FontVariation";
    definition "FontVariation";
    fields [
        1, "axis_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "axis_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "value", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_text_data_from_decoder;
    skip_fn skip_text_data_from_decoder;
    module "Elixir.Figler.Schema.TextData";
    definition "TextData";
    fields [
        1, "characters", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "character_style_i_ds", true, kiwi_uint_value, true, false, kiwi_skip_uint_value;
        3, "style_override_table", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
        4, "layout_size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        5, "baselines", true, decode_sparse_baseline_from_decoder, true, false, skip_baseline_from_decoder;
        6, "glyphs", true, decode_sparse_glyph_from_decoder, true, false, skip_glyph_from_decoder;
        7, "decorations", true, decode_sparse_decoration_from_decoder, true, false, skip_decoration_from_decoder;
        8, "layout_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        9, "font_meta_data", true, decode_sparse_font_meta_data_from_decoder, true, false, skip_font_meta_data_from_decoder;
        10, "fallback_fonts", true, decode_sparse_font_name_from_decoder, true, false, skip_font_name_from_decoder;
        11, "hyperlink_boxes", true, decode_sparse_hyperlink_box_from_decoder, true, false, skip_hyperlink_box_from_decoder;
        12, "lines", true, decode_sparse_text_line_data_from_decoder, true, false, skip_text_line_data_from_decoder;
        13, "truncation_start_index", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        14, "truncated_height", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        15, "logical_index_to_character_offset_map", true, kiwi_float_value, true, false, kiwi_skip_float_value;
        16, "blockquotes", true, decode_sparse_blockquote_from_decoder, true, false, skip_blockquote_from_decoder;
        17, "min_content_height", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        18, "mention_boxes", true, decode_sparse_mention_box_from_decoder, true, false, skip_mention_box_from_decoder;
        19, "derived_lines", true, decode_sparse_derived_text_line_data_from_decoder, true, false, skip_derived_text_line_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_derived_text_data_from_decoder;
    skip_fn skip_derived_text_data_from_decoder;
    module "Elixir.Figler.Schema.DerivedTextData";
    definition "DerivedTextData";
    fields [
        1, "layout_size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        2, "baselines", true, decode_sparse_baseline_from_decoder, true, false, skip_baseline_from_decoder;
        3, "glyphs", true, decode_sparse_glyph_from_decoder, true, false, skip_glyph_from_decoder;
        4, "decorations", true, decode_sparse_decoration_from_decoder, true, false, skip_decoration_from_decoder;
        5, "blockquotes", true, decode_sparse_blockquote_from_decoder, true, false, skip_blockquote_from_decoder;
        6, "font_meta_data", true, decode_sparse_font_meta_data_from_decoder, true, false, skip_font_meta_data_from_decoder;
        7, "hyperlink_boxes", true, decode_sparse_hyperlink_box_from_decoder, true, false, skip_hyperlink_box_from_decoder;
        8, "truncation_start_index", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        9, "truncated_height", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        10, "logical_index_to_character_offset_map", true, kiwi_float_value, true, false, kiwi_skip_float_value;
        11, "mention_boxes", true, decode_sparse_mention_box_from_decoder, true, false, skip_mention_box_from_decoder;
        12, "derived_lines", true, decode_sparse_derived_text_line_data_from_decoder, true, false, skip_derived_text_line_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_hyperlink_box_from_decoder;
    skip_fn skip_hyperlink_box_from_decoder;
    module "Elixir.Figler.Schema.HyperlinkBox";
    definition "HyperlinkBox";
    fields [
        1, "bounds", false, decode_sparse_rect_from_decoder, false, false, skip_rect_from_decoder;
        2, "url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "hyperlink_id", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        5, "cms_target", false, decode_sparse_cms_item_page_target_from_decoder, false, false, skip_cms_item_page_target_from_decoder;
        6, "open_in_new_tab", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_mention_box_from_decoder;
    skip_fn skip_mention_box_from_decoder;
    module "Elixir.Figler.Schema.MentionBox";
    definition "MentionBox";
    fields [
        1, "bounds", false, decode_sparse_rect_from_decoder, false, false, skip_rect_from_decoder;
        2, "start_index", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "end_index", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        4, "is_valid", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "mention_key", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_baseline_from_decoder;
    skip_fn skip_baseline_from_decoder;
    module "Elixir.Figler.Schema.Baseline";
    definition "Baseline";
    fields [
        1, "position", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        2, "width", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "line_y", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "line_height", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "first_character", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        6, "end_character", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        7, "line_ascent", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        8, "ignore_leading_trim", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_glyph_from_decoder;
    skip_fn skip_glyph_from_decoder;
    module "Elixir.Figler.Schema.Glyph";
    definition "Glyph";
    fields [
        1, "commands_blob", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "position", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        3, "style_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        4, "font_size", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "first_character", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        6, "advance", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        7, "emoji_code_points", true, kiwi_uint_value, true, false, kiwi_skip_uint_value;
        8, "emoji_image_set", false, decode_sparse_emoji_image_set_from_decoder, false, false, kiwi_skip_uint_value;
        9, "rotation", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_decoration_from_decoder;
    skip_fn skip_decoration_from_decoder;
    module "Elixir.Figler.Schema.Decoration";
    definition "Decoration";
    fields [
        1, "rects", true, decode_sparse_rect_from_decoder, true, false, skip_rect_from_decoder;
        2, "style_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_blockquote_from_decoder;
    skip_fn skip_blockquote_from_decoder;
    module "Elixir.Figler.Schema.Blockquote";
    definition "Blockquote";
    fields [
        1, "vertical_bar", false, decode_sparse_rect_from_decoder, false, false, skip_rect_from_decoder;
        2, "quote_mark_bounds", false, decode_sparse_rect_from_decoder, false, false, skip_rect_from_decoder;
        3, "style_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_vector_data_from_decoder;
    skip_fn skip_vector_data_from_decoder;
    module "Elixir.Figler.Schema.VectorData";
    definition "VectorData";
    fields [
        1, "vector_network_blob", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "normalized_size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        3, "style_override_table", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_text_path_start_from_decoder;
    skip_fn skip_text_path_start_from_decoder;
    module "Elixir.Figler.Schema.TextPathStart";
    definition "TextPathStart";
    fields [
        1, "t_value", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "forward", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_guid_path_from_decoder;
    skip_fn skip_guid_path_from_decoder;
    module "Elixir.Figler.Schema.GUIDPath";
    definition "GUIDPath";
    fields [
        1, "guids", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_symbol_data_from_decoder;
    skip_fn skip_symbol_data_from_decoder;
    module "Elixir.Figler.Schema.SymbolData";
    definition "SymbolData";
    fields [
        1, "symbol_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "symbol_overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
        3, "uniform_scale_factor", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_guid_path_mapping_from_decoder;
    skip_fn skip_guid_path_mapping_from_decoder;
    module "Elixir.Figler.Schema.GUIDPathMapping";
    definition "GUIDPathMapping";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "path", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_derived_breakpoint_data_from_decoder;
    skip_fn skip_derived_breakpoint_data_from_decoder;
    module "Elixir.Figler.Schema.DerivedBreakpointData";
    definition "DerivedBreakpointData";
    fields [
        1, "overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_generation_data_from_decoder;
    skip_fn skip_node_generation_data_from_decoder;
    module "Elixir.Figler.Schema.NodeGenerationData";
    definition "NodeGenerationData";
    fields [
        1, "overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
        2, "use_fine_grained_syncing", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        3, "diff_only_removals", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_derived_immutable_frame_data_from_decoder;
    skip_fn skip_derived_immutable_frame_data_from_decoder;
    module "Elixir.Figler.Schema.DerivedImmutableFrameData";
    definition "DerivedImmutableFrameData";
    fields [
        1, "overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
        2, "version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_jsx_data_from_decoder;
    skip_fn skip_jsx_data_from_decoder;
    module "Elixir.Figler.Schema.JsxData";
    definition "JsxData";
    fields [
        1, "overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_derived_jsx_data_from_decoder;
    skip_fn skip_derived_jsx_data_from_decoder;
    module "Elixir.Figler.Schema.DerivedJsxData";
    definition "DerivedJsxData";
    fields [
        1, "overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_asset_id_map_from_decoder;
    skip_fn skip_asset_id_map_from_decoder;
    module "Elixir.Figler.Schema.AssetIdMap";
    definition "AssetIdMap";
    fields [
        1, "entries", true, decode_sparse_asset_id_entry_from_decoder, true, false, skip_asset_id_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_asset_id_entry_from_decoder;
    skip_fn skip_asset_id_entry_from_decoder;
    module "Elixir.Figler.Schema.AssetIdEntry";
    definition "AssetIdEntry";
    fields [
        1, "asset_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "asset_id", false, decode_sparse_asset_id_from_decoder, false, false, skip_asset_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_asset_ref_from_decoder;
    skip_fn skip_asset_ref_from_decoder;
    module "Elixir.Figler.Schema.AssetRef";
    definition "AssetRef";
    fields [
        1, "key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_asset_id_from_decoder;
    skip_fn skip_asset_id_from_decoder;
    module "Elixir.Figler.Schema.AssetId";
    definition "AssetId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
        3, "state_group_id", false, decode_sparse_state_group_id_from_decoder, false, false, skip_state_group_id_from_decoder;
        4, "style_id", false, decode_sparse_style_id_from_decoder, false, false, skip_style_id_from_decoder;
        5, "symbol_id", false, decode_sparse_symbol_id_from_decoder, false, false, skip_symbol_id_from_decoder;
        6, "variable_id", false, decode_sparse_variable_id_from_decoder, false, false, skip_variable_id_from_decoder;
        7, "variable_set_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_state_group_id_from_decoder;
    skip_fn skip_state_group_id_from_decoder;
    module "Elixir.Figler.Schema.StateGroupId";
    definition "StateGroupId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_style_id_from_decoder;
    skip_fn skip_style_id_from_decoder;
    module "Elixir.Figler.Schema.StyleId";
    definition "StyleId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_symbol_id_from_decoder;
    skip_fn skip_symbol_id_from_decoder;
    module "Elixir.Figler.Schema.SymbolId";
    definition "SymbolId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_id_from_decoder;
    skip_fn skip_variable_id_from_decoder;
    module "Elixir.Figler.Schema.VariableID";
    definition "VariableID";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_override_id_from_decoder;
    skip_fn skip_variable_override_id_from_decoder;
    module "Elixir.Figler.Schema.VariableOverrideId";
    definition "VariableOverrideId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_set_id_from_decoder;
    skip_fn skip_variable_set_id_from_decoder;
    module "Elixir.Figler.Schema.VariableSetID";
    definition "VariableSetID";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_theme_id_from_decoder;
    skip_fn skip_theme_id_from_decoder;
    module "Elixir.Figler.Schema.ThemeID";
    definition "ThemeID";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_library_id_from_decoder;
    skip_fn skip_code_library_id_from_decoder;
    module "Elixir.Figler.Schema.CodeLibraryId";
    definition "CodeLibraryId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_file_id_from_decoder;
    skip_fn skip_code_file_id_from_decoder;
    module "Elixir.Figler.Schema.CodeFileId";
    definition "CodeFileId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_component_id_from_decoder;
    skip_fn skip_code_component_id_from_decoder;
    module "Elixir.Figler.Schema.CodeComponentId";
    definition "CodeComponentId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_canvas_node_id_from_decoder;
    skip_fn skip_canvas_node_id_from_decoder;
    module "Elixir.Figler.Schema.CanvasNodeId";
    definition "CanvasNodeId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "symbol_id", false, decode_sparse_symbol_id_from_decoder, false, false, skip_symbol_id_from_decoder;
        3, "state_group_id", false, decode_sparse_state_group_id_from_decoder, false, false, skip_state_group_id_from_decoder;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_index_range_from_decoder;
    module "Elixir.Figler.Schema.IndexRange";
    fields [
        1, "start_index", false, kiwi_uint_value;
        2, "end_index_exclusive", false, kiwi_uint_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_collaborative_text_op_id_from_decoder;
    module "Elixir.Figler.Schema.CollaborativeTextOpID";
    fields [
        1, "session_id", false, kiwi_uint_value;
        2, "counter_id", false, kiwi_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_collaborative_text_op_type_from_decoder;
    variants [
        0, "insert";
        1, "delete";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_collaborative_text_stripped_op_run_with_i_ds_from_decoder;
    skip_fn skip_collaborative_text_stripped_op_run_with_i_ds_from_decoder;
    module "Elixir.Figler.Schema.CollaborativeTextStrippedOpRunWithIDs";
    definition "CollaborativeTextStrippedOpRunWithIDs";
    fields [
        1, "first_id", false, decode_sparse_collaborative_text_op_id_from_decoder, false, false, skip_collaborative_text_op_id_from_decoder;
        2, "run_length", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "parent_ids", true, decode_sparse_collaborative_text_op_id_from_decoder, true, false, skip_collaborative_text_op_id_from_decoder;
        4, "rebased_on_op_ids", true, decode_sparse_collaborative_text_op_id_from_decoder, true, false, skip_collaborative_text_op_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_collaborative_text_stripped_op_run_with_loc_from_decoder;
    skip_fn skip_collaborative_text_stripped_op_run_with_loc_from_decoder;
    module "Elixir.Figler.Schema.CollaborativeTextStrippedOpRunWithLoc";
    definition "CollaborativeTextStrippedOpRunWithLoc";
    fields [
        1, "type", false, decode_sparse_collaborative_text_op_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "range", false, decode_sparse_index_range_from_decoder, false, false, skip_index_range_from_decoder;
        3, "range_should_be_iterated_in_reverse", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        4, "content_bytes_in_buffer", false, decode_sparse_index_range_from_decoder, false, false, skip_index_range_from_decoder;
        5, "rebased_range", false, decode_sparse_index_range_from_decoder, false, false, skip_index_range_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_collaborative_text_op_run_from_decoder;
    skip_fn skip_collaborative_text_op_run_from_decoder;
    module "Elixir.Figler.Schema.CollaborativeTextOpRun";
    definition "CollaborativeTextOpRun";
    fields [
        1, "id", false, decode_sparse_collaborative_text_op_id_from_decoder, false, false, skip_collaborative_text_op_id_from_decoder;
        2, "parent_ids", true, decode_sparse_collaborative_text_op_id_from_decoder, true, false, skip_collaborative_text_op_id_from_decoder;
        3, "type", false, decode_sparse_collaborative_text_op_type_from_decoder, false, false, kiwi_skip_uint_value;
        4, "range", false, decode_sparse_index_range_from_decoder, false, false, skip_index_range_from_decoder;
        5, "range_should_be_iterated_in_reverse", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        6, "content", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        7, "rebased_on_op_ids", true, decode_sparse_collaborative_text_op_id_from_decoder, true, false, skip_collaborative_text_op_id_from_decoder;
        8, "rebased_range", false, decode_sparse_index_range_from_decoder, false, false, skip_index_range_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_collaborative_plain_text_from_decoder;
    skip_fn skip_collaborative_plain_text_from_decoder;
    module "Elixir.Figler.Schema.CollaborativePlainText";
    definition "CollaborativePlainText";
    fields [
        1, "history_ops_with_ids", true, decode_sparse_collaborative_text_stripped_op_run_with_i_ds_from_decoder, true, false, skip_collaborative_text_stripped_op_run_with_i_ds_from_decoder;
        2, "history_ops_with_loc", true, decode_sparse_collaborative_text_stripped_op_run_with_loc_from_decoder, true, false, skip_collaborative_text_stripped_op_run_with_loc_from_decoder;
        3, "history_string_content_buffer", false, kiwi_bytes_value, false, true, kiwi_skip_bytes_value;
        4, "changes_to_append", true, decode_sparse_collaborative_text_op_run_from_decoder, true, false, skip_collaborative_text_op_run_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_collaborative_text_selection_from_decoder;
    skip_fn skip_collaborative_text_selection_from_decoder;
    module "Elixir.Figler.Schema.CollaborativeTextSelection";
    definition "CollaborativeTextSelection";
    fields [
        1, "node", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "field", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "selected_range", false, decode_sparse_index_range_from_decoder, false, false, skip_index_range_from_decoder;
        4, "caret_at_front", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "text_version", true, decode_sparse_collaborative_text_op_id_from_decoder, true, false, skip_collaborative_text_op_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_responsive_text_style_variant_from_decoder;
    skip_fn skip_responsive_text_style_variant_from_decoder;
    module "Elixir.Figler.Schema.ResponsiveTextStyleVariant";
    definition "ResponsiveTextStyleVariant";
    fields [
        1, "min_width", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "fields", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
        3, "variable_font_size", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        4, "variable_line_height", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        5, "variable_letter_spacing", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        6, "variable_paragraph_spacing", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        7, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_flapp_type_from_decoder;
    variants [
        0, "poll";
        1, "embed";
        2, "facepile";
        3, "alignment";
        4, "youtube";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_slide_theme_props_from_decoder;
    skip_fn skip_slide_theme_props_from_decoder;
    module "Elixir.Figler.Schema.SlideThemeProps";
    definition "SlideThemeProps";
    fields [
        1, "theme_version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "variable_set_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
        3, "text_style_ids", true, decode_sparse_style_id_from_decoder, true, false, skip_style_id_from_decoder;
        4, "is_text_color_manually_selected", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "is_border_color_manually_selected", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        6, "subscribed_theme_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
        7, "schema_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        8, "is_generated_from_design", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_slide_theme_map_from_decoder;
    skip_fn skip_slide_theme_map_from_decoder;
    module "Elixir.Figler.Schema.SlideThemeMap";
    definition "SlideThemeMap";
    fields [
        1, "entries", true, decode_sparse_slide_theme_map_entry_from_decoder, true, false, skip_slide_theme_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_slide_theme_map_entry_from_decoder;
    skip_fn skip_slide_theme_map_entry_from_decoder;
    module "Elixir.Figler.Schema.SlideThemeMapEntry";
    definition "SlideThemeMapEntry";
    fields [
        1, "theme_id", false, decode_sparse_theme_id_from_decoder, false, false, skip_theme_id_from_decoder;
        2, "theme_props", false, decode_sparse_slide_theme_props_from_decoder, false, false, skip_slide_theme_props_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_shared_symbol_reference_from_decoder;
    skip_fn skip_shared_symbol_reference_from_decoder;
    module "Elixir.Figler.Schema.SharedSymbolReference";
    definition "SharedSymbolReference";
    fields [
        1, "file_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "symbol_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "version_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "guid_path_mappings", true, decode_sparse_guid_path_mapping_from_decoder, true, false, skip_guid_path_mapping_from_decoder;
        5, "bytes", false, kiwi_bytes_value, false, true, kiwi_skip_bytes_value;
        6, "library_guid_to_subscribing_guid", true, decode_sparse_guid_mapping_from_decoder, true, false, skip_guid_mapping_from_decoder;
        7, "component_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        8, "unflattening_mappings", true, decode_sparse_guid_path_mapping_from_decoder, true, false, skip_guid_path_mapping_from_decoder;
        9, "is_unflattened", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_shared_component_master_data_from_decoder;
    skip_fn skip_shared_component_master_data_from_decoder;
    module "Elixir.Figler.Schema.SharedComponentMasterData";
    definition "SharedComponentMasterData";
    fields [
        1, "component_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "publishing_guid_path_to_team_library_guid", true, decode_sparse_guid_path_mapping_from_decoder, true, false, skip_guid_path_mapping_from_decoder;
        3, "is_unflattened", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_instance_override_stash_from_decoder;
    skip_fn skip_instance_override_stash_from_decoder;
    module "Elixir.Figler.Schema.InstanceOverrideStash";
    definition "InstanceOverrideStash";
    fields [
        1, "override_path_of_swapped_instance", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        2, "component_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_instance_override_stash_v2_from_decoder;
    skip_fn skip_instance_override_stash_v2_from_decoder;
    module "Elixir.Figler.Schema.InstanceOverrideStashV2";
    definition "InstanceOverrideStashV2";
    fields [
        1, "override_path_of_swapped_instance", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        2, "local_symbol_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_imported_code_file_entry_from_decoder;
    skip_fn skip_imported_code_file_entry_from_decoder;
    module "Elixir.Figler.Schema.ImportedCodeFileEntry";
    definition "ImportedCodeFileEntry";
    fields [
        1, "code_file_id", false, decode_sparse_code_file_id_from_decoder, false, false, skip_code_file_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_imported_code_files_from_decoder;
    skip_fn skip_imported_code_files_from_decoder;
    module "Elixir.Figler.Schema.ImportedCodeFiles";
    definition "ImportedCodeFiles";
    fields [
        1, "entries", true, decode_sparse_imported_code_file_entry_from_decoder, true, false, skip_imported_code_file_entry_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_blur_op_type_from_decoder;
    variants [
        0, "normal";
        1, "progressive";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_repeat_type_from_decoder;
    variants [
        0, "linear";
        1, "radial";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_unit_type_from_decoder;
    variants [
        0, "pixels";
        1, "relative";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_repeat_order_from_decoder;
    variants [
        0, "forward";
        1, "reverse";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_effect_axis_from_decoder;
    variants [
        0, "x";
        1, "y";
        2, "x_and_y";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_effect_from_decoder;
    skip_fn skip_effect_from_decoder;
    module "Elixir.Figler.Schema.Effect";
    definition "Effect";
    fields [
        1, "type", false, decode_sparse_effect_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        3, "offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        4, "radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "visible", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        6, "blend_mode", false, decode_sparse_blend_mode_from_decoder, false, false, kiwi_skip_uint_value;
        7, "spread", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        8, "show_shadow_behind_node", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        9, "radius_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        10, "color_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        11, "spread_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        12, "x_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        13, "y_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        14, "count", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        15, "repeat_type", false, decode_sparse_repeat_type_from_decoder, false, false, kiwi_skip_uint_value;
        16, "axis", false, decode_sparse_effect_axis_from_decoder, false, false, kiwi_skip_uint_value;
        17, "unit_type", false, decode_sparse_unit_type_from_decoder, false, false, kiwi_skip_uint_value;
        18, "order", false, decode_sparse_repeat_order_from_decoder, false, false, kiwi_skip_uint_value;
        19, "blur_op_type", false, decode_sparse_blur_op_type_from_decoder, false, false, kiwi_skip_uint_value;
        20, "start_offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        21, "start_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        22, "noise_size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        23, "clip_to_shape", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        24, "secondary_color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        25, "density", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        26, "noise_type", false, decode_sparse_noise_type_from_decoder, false, false, kiwi_skip_uint_value;
        27, "opacity", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        28, "end_offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        29, "seed", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        30, "refraction_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        31, "specular_angle", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        32, "specular_intensity", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        33, "bevel_size", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        34, "chromatic_aberration", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        35, "reflection_distance", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        36, "refraction_intensity", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        37, "refraction_radius_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        38, "specular_angle_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        39, "specular_intensity_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        40, "chromatic_aberration_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        41, "splay_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        42, "refraction_intensity_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        43, "custom_effect_id", false, decode_sparse_code_component_id_from_decoder, false, false, skip_code_component_id_from_decoder;
        44, "component_prop_assignments", true, decode_sparse_component_prop_assignment_from_decoder, true, false, skip_component_prop_assignment_from_decoder;
        45, "start_radius_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        46, "start_offset_x_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        47, "start_offset_y_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        48, "end_offset_x_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        49, "end_offset_y_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        50, "noise_size_x_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        51, "noise_size_y_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        52, "density_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        53, "effect_opacity_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        54, "secondary_color_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        55, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_transform_modifier_type_from_decoder;
    variants [
        0, "repeat";
        1, "symmetry";
        2, "skew";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transform_modifier_from_decoder;
    skip_fn skip_transform_modifier_from_decoder;
    module "Elixir.Figler.Schema.TransformModifier";
    definition "TransformModifier";
    fields [
        1, "type", false, decode_sparse_transform_modifier_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        3, "visible", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        4, "count", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        5, "repeat_type", false, decode_sparse_repeat_type_from_decoder, false, false, kiwi_skip_uint_value;
        6, "axis", false, decode_sparse_effect_axis_from_decoder, false, false, kiwi_skip_uint_value;
        7, "unit_type", false, decode_sparse_unit_type_from_decoder, false, false, kiwi_skip_uint_value;
        8, "order", false, decode_sparse_repeat_order_from_decoder, false, false, kiwi_skip_uint_value;
        9, "skew_x", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        10, "skew_y", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_transform_schema_type_from_decoder;
    variants [
        0, "none";
        1, "fixed_order";
        2, "freeform";
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_matrix4f_from_decoder;
    module "Elixir.Figler.Schema.Matrix4f";
    fields [
        1, "m00", false, kiwi_float_value;
        2, "m01", false, kiwi_float_value;
        3, "m02", false, kiwi_float_value;
        4, "m03", false, kiwi_float_value;
        5, "m10", false, kiwi_float_value;
        6, "m11", false, kiwi_float_value;
        7, "m12", false, kiwi_float_value;
        8, "m13", false, kiwi_float_value;
        9, "m20", false, kiwi_float_value;
        10, "m21", false, kiwi_float_value;
        11, "m22", false, kiwi_float_value;
        12, "m23", false, kiwi_float_value;
        13, "m30", false, kiwi_float_value;
        14, "m31", false, kiwi_float_value;
        15, "m32", false, kiwi_float_value;
        16, "m33", false, kiwi_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_fixed_order_transform3d_from_decoder;
    skip_fn skip_fixed_order_transform3d_from_decoder;
    module "Elixir.Figler.Schema.FixedOrderTransform3d";
    definition "FixedOrderTransform3d";
    fields [
        1, "perspective", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "translate_z", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "rotate_x", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "rotate_y", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "rotate_z", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_transform_fn_type_from_decoder;
    variants [
        0, "none";
        1, "matrix_3_d";
        2, "perspective";
        3, "translate_z";
        4, "rotate_x";
        5, "rotate_y";
        6, "rotate_z";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transform_fn_value_from_decoder;
    skip_fn skip_transform_fn_value_from_decoder;
    module "Elixir.Figler.Schema.TransformFnValue";
    definition "TransformFnValue";
    fields [
        1, "matrix3d", false, decode_sparse_matrix4f_from_decoder, false, false, skip_matrix4f_from_decoder;
        2, "perspective", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "rotate_angle", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "translate_value", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transform_fn_from_decoder;
    skip_fn skip_transform_fn_from_decoder;
    module "Elixir.Figler.Schema.TransformFn";
    definition "TransformFn";
    fields [
        1, "type", false, decode_sparse_transform_fn_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "value", false, decode_sparse_transform_fn_value_from_decoder, false, false, skip_transform_fn_value_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transform_schema_value_from_decoder;
    skip_fn skip_transform_schema_value_from_decoder;
    module "Elixir.Figler.Schema.TransformSchemaValue";
    definition "TransformSchemaValue";
    fields [
        1, "fixed_order_transform3d", false, decode_sparse_fixed_order_transform3d_from_decoder, false, false, skip_fixed_order_transform3d_from_decoder;
        2, "transform_functions", true, decode_sparse_transform_fn_from_decoder, true, false, skip_transform_fn_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transform3d_from_decoder;
    skip_fn skip_transform3d_from_decoder;
    module "Elixir.Figler.Schema.Transform3d";
    definition "Transform3d";
    fields [
        1, "type", false, decode_sparse_transform_schema_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "value", false, decode_sparse_transform_schema_value_from_decoder, false, false, skip_transform_schema_value_from_decoder;
        3, "backface_hidden", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_number_vector2_d_from_decoder;
    module "Elixir.Figler.Schema.NumberVector2D";
    fields [
        1, "x", false, decode_sparse_number_from_decoder;
        2, "y", false, decode_sparse_number_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_scene3d_from_decoder;
    skip_fn skip_scene3d_from_decoder;
    module "Elixir.Figler.Schema.Scene3d";
    definition "Scene3d";
    fields [
        1, "perspective", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "perspective_origin", false, decode_sparse_number_vector2_d_from_decoder, false, false, skip_number_vector2_d_from_decoder;
        3, "preserve3d", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transform_origin_from_decoder;
    skip_fn skip_transform_origin_from_decoder;
    module "Elixir.Figler.Schema.TransformOrigin";
    definition "TransformOrigin";
    fields [
        1, "x", false, decode_sparse_number_from_decoder, false, false, skip_number_from_decoder;
        2, "y", false, decode_sparse_number_from_decoder, false, false, skip_number_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transition_info_from_decoder;
    skip_fn skip_transition_info_from_decoder;
    module "Elixir.Figler.Schema.TransitionInfo";
    definition "TransitionInfo";
    fields [
        1, "type", false, decode_sparse_transition_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "duration", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_prototype_device_type_from_decoder;
    variants [
        0, "none";
        1, "preset";
        2, "custom";
        3, "presentation";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_device_rotation_from_decoder;
    variants [
        0, "none";
        1, "ccw_90";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_prototype_device_from_decoder;
    skip_fn skip_prototype_device_from_decoder;
    module "Elixir.Figler.Schema.PrototypeDevice";
    definition "PrototypeDevice";
    fields [
        1, "type", false, decode_sparse_prototype_device_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        3, "preset_identifier", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "rotation", false, decode_sparse_device_rotation_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_overlay_position_type_from_decoder;
    variants [
        0, "center";
        1, "top_left";
        2, "top_center";
        3, "top_right";
        4, "bottom_left";
        5, "bottom_center";
        6, "bottom_right";
        7, "manual";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_overlay_background_interaction_from_decoder;
    variants [
        0, "none";
        1, "close_on_click_outside";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_overlay_background_type_from_decoder;
    variants [
        0, "none";
        1, "solid_color";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_overlay_background_appearance_from_decoder;
    skip_fn skip_overlay_background_appearance_from_decoder;
    module "Elixir.Figler.Schema.OverlayBackgroundAppearance";
    definition "OverlayBackgroundAppearance";
    fields [
        1, "background_type", false, decode_sparse_overlay_background_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "background_color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_navigation_type_from_decoder;
    variants [
        0, "navigate";
        1, "overlay";
        2, "swap";
        3, "swap_state";
        4, "scroll_to";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_export_color_profile_from_decoder;
    variants [
        0, "document";
        1, "srgb";
        2, "display_p3_v4";
        3, "cmyk";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_export_background_type_from_decoder;
    variants [
        0, "solid";
        1, "transparent";
        2, "grid";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_export_settings_from_decoder;
    skip_fn skip_export_settings_from_decoder;
    module "Elixir.Figler.Schema.ExportSettings";
    definition "ExportSettings";
    fields [
        1, "suffix", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "image_type", false, decode_sparse_image_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "constraint", false, decode_sparse_export_constraint_from_decoder, false, false, skip_export_constraint_from_decoder;
        4, "svg_data_name", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "svg_id_mode", false, decode_sparse_export_svgid_mode_from_decoder, false, false, kiwi_skip_uint_value;
        6, "svg_outline_text", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        7, "contents_only", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        8, "svg_force_stroke_masks", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        9, "use_absolute_bounds", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        10, "color_profile", false, decode_sparse_export_color_profile_from_decoder, false, false, kiwi_skip_uint_value;
        11, "quality", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        12, "use_bicubic_sampler", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        13, "frame_rate", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        14, "loop_count", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        15, "background_type", false, decode_sparse_export_background_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_export_svgid_mode_from_decoder;
    variants [
        0, "if_needed";
        1, "always";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_layout_grid_from_decoder;
    skip_fn skip_layout_grid_from_decoder;
    module "Elixir.Figler.Schema.LayoutGrid";
    definition "LayoutGrid";
    fields [
        1, "type", false, decode_sparse_layout_grid_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "axis", false, decode_sparse_axis_from_decoder, false, false, kiwi_skip_uint_value;
        3, "visible", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        4, "num_sections", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        5, "offset", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        6, "section_size", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        7, "gutter_size", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        8, "color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        9, "pattern", false, decode_sparse_layout_grid_pattern_from_decoder, false, false, kiwi_skip_uint_value;
        10, "num_sections_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        11, "offset_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        12, "section_size_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        13, "gutter_size_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_guide_from_decoder;
    skip_fn skip_guide_from_decoder;
    module "Elixir.Figler.Schema.Guide";
    definition "Guide";
    fields [
        1, "axis", false, decode_sparse_axis_from_decoder, false, false, kiwi_skip_uint_value;
        2, "offset", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_path_from_decoder;
    skip_fn skip_path_from_decoder;
    module "Elixir.Figler.Schema.Path";
    definition "Path";
    fields [
        1, "winding_rule", false, decode_sparse_winding_rule_from_decoder, false, false, kiwi_skip_uint_value;
        2, "commands_blob", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "style_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_style_type_from_decoder;
    variants [
        0, "none";
        1, "fill";
        2, "stroke";
        3, "text";
        4, "effect";
        5, "export";
        6, "grid";
        7, "animation";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_brush_orientation_from_decoder;
    variants [
        0, "forward";
        1, "reverse";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_brush_type_from_decoder;
    variants [
        0, "stretch";
        1, "scatter";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_dynamic_stroke_settings_from_decoder;
    skip_fn skip_dynamic_stroke_settings_from_decoder;
    module "Elixir.Figler.Schema.DynamicStrokeSettings";
    definition "DynamicStrokeSettings";
    fields [
        1, "frequency", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "wiggle", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "smoothen", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_scatter_stroke_settings_from_decoder;
    skip_fn skip_scatter_stroke_settings_from_decoder;
    module "Elixir.Figler.Schema.ScatterStrokeSettings";
    definition "ScatterStrokeSettings";
    fields [
        1, "gap", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "wiggle", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "angular_jitter", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "rotation", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "size_jitter", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_stretch_stroke_settings_from_decoder;
    skip_fn skip_stretch_stroke_settings_from_decoder;
    module "Elixir.Figler.Schema.StretchStrokeSettings";
    definition "StretchStrokeSettings";
    fields [
        1, "orientation", false, decode_sparse_brush_orientation_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_stroke_data_from_decoder;
    skip_fn skip_stroke_data_from_decoder;
    module "Elixir.Figler.Schema.StrokeData";
    definition "StrokeData";
    fields [
        1, "strokes", true, decode_sparse_stroke_from_decoder, true, false, skip_stroke_from_decoder;
        2, "version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_stroke_from_decoder;
    skip_fn skip_stroke_from_decoder;
    module "Elixir.Figler.Schema.Stroke";
    definition "Stroke";
    fields [
        1, "stroke_id", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        2, "stroke_weight", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "stroke_weight_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        4, "stroke_paint", true, decode_sparse_paint_from_decoder, true, false, skip_paint_from_decoder;
        5, "style_id_for_stroke_fill", false, decode_sparse_style_id_from_decoder, false, false, skip_style_id_from_decoder;
        6, "stroke_align", false, decode_sparse_stroke_align_from_decoder, false, false, kiwi_skip_uint_value;
        7, "stroke_cap", false, decode_sparse_stroke_cap_from_decoder, false, false, kiwi_skip_uint_value;
        8, "stroke_cap_size", false, decode_sparse_number_from_decoder, false, false, skip_number_from_decoder;
        9, "stroke_join", false, decode_sparse_stroke_join_from_decoder, false, false, kiwi_skip_uint_value;
        10, "miter_limit", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        11, "dash_pattern", true, kiwi_float_value, true, false, kiwi_skip_float_value;
        12, "path_trim", false, decode_sparse_optional_vector_from_decoder, false, false, skip_optional_vector_from_decoder;
        13, "stroke_offset", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        14, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_width_point_from_decoder;
    skip_fn skip_variable_width_point_from_decoder;
    module "Elixir.Figler.Schema.VariableWidthPoint";
    definition "VariableWidthPoint";
    fields [
        1, "position", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "ascent", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "descent", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "segment_id", false, kiwi_int_value, false, false, kiwi_skip_int_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_shared_style_reference_from_decoder;
    skip_fn skip_shared_style_reference_from_decoder;
    module "Elixir.Figler.Schema.SharedStyleReference";
    definition "SharedStyleReference";
    fields [
        1, "style_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "version_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_shared_style_master_data_from_decoder;
    skip_fn skip_shared_style_master_data_from_decoder;
    module "Elixir.Figler.Schema.SharedStyleMasterData";
    definition "SharedStyleMasterData";
    fields [
        1, "style_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "sort_position", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "file_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_scroll_behavior_from_decoder;
    variants [
        0, "scrolls";
        1, "fixed_when_child_of_scrolling_frame";
        2, "sticky_scrolls";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_arc_data_from_decoder;
    skip_fn skip_arc_data_from_decoder;
    module "Elixir.Figler.Schema.ArcData";
    definition "ArcData";
    fields [
        1, "starting_angle", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "ending_angle", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "inner_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_symbol_link_from_decoder;
    skip_fn skip_symbol_link_from_decoder;
    module "Elixir.Figler.Schema.SymbolLink";
    definition "SymbolLink";
    fields [
        1, "uri", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "display_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "display_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_plugin_data_from_decoder;
    skip_fn skip_plugin_data_from_decoder;
    module "Elixir.Figler.Schema.PluginData";
    definition "PluginData";
    fields [
        1, "plugin_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_plugin_relaunch_data_from_decoder;
    skip_fn skip_plugin_relaunch_data_from_decoder;
    module "Elixir.Figler.Schema.PluginRelaunchData";
    definition "PluginRelaunchData";
    fields [
        1, "plugin_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "message", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "command", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "custom_tool_id", false, decode_sparse_code_component_id_from_decoder, false, false, skip_code_component_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_multiplayer_field_version_from_decoder;
    skip_fn skip_multiplayer_field_version_from_decoder;
    module "Elixir.Figler.Schema.MultiplayerFieldVersion";
    definition "MultiplayerFieldVersion";
    fields [
        1, "counter", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "session_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_connector_magnet_from_decoder;
    variants [
        0, "none";
        1, "auto";
        2, "top";
        3, "left";
        4, "bottom";
        5, "right";
        6, "center";
        7, "auto_horizontal";
        8, "edge";
        9, "absolute";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_connector_endpoint_from_decoder;
    skip_fn skip_connector_endpoint_from_decoder;
    module "Elixir.Figler.Schema.ConnectorEndpoint";
    definition "ConnectorEndpoint";
    fields [
        1, "endpoint_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "position", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        3, "magnet", false, decode_sparse_connector_magnet_from_decoder, false, false, kiwi_skip_uint_value;
        4, "relative_position", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_connector_control_point_from_decoder;
    skip_fn skip_connector_control_point_from_decoder;
    module "Elixir.Figler.Schema.ConnectorControlPoint";
    definition "ConnectorControlPoint";
    fields [
        1, "position", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        2, "axis", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_connector_text_section_from_decoder;
    variants [
        0, "middle_to_start";
        1, "middle_to_end";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_connector_off_axis_offset_from_decoder;
    variants [
        0, "none";
        1, "above";
        2, "below";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_connector_text_midpoint_from_decoder;
    skip_fn skip_connector_text_midpoint_from_decoder;
    module "Elixir.Figler.Schema.ConnectorTextMidpoint";
    definition "ConnectorTextMidpoint";
    fields [
        1, "section", false, decode_sparse_connector_text_section_from_decoder, false, false, kiwi_skip_uint_value;
        2, "offset", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "off_axis_offset", false, decode_sparse_connector_off_axis_offset_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_connector_line_style_from_decoder;
    variants [
        0, "elbowed";
        1, "straight";
        2, "curved";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_connector_type_from_decoder;
    variants [
        0, "manual";
        1, "diagram";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_annotation_property_type_from_decoder;
    variants [
        0, "fill";
        1, "stroke";
        2, "width";
        3, "height";
        4, "min_width";
        5, "min_height";
        6, "max_width";
        7, "max_height";
        8, "stroke_width";
        9, "corner_radius";
        10, "effect";
        11, "text_style";
        12, "text_align_horizontal";
        13, "font_family";
        14, "font_size";
        15, "font_weight";
        16, "line_height";
        17, "letter_spacing";
        18, "stack_spacing";
        19, "stack_padding";
        20, "stack_mode";
        21, "stack_alignment";
        22, "opacity";
        23, "component";
        24, "font_style";
        25, "grid_row_gap";
        26, "grid_column_gap";
        27, "grid_row_count";
        28, "grid_column_count";
        29, "grid_row_anchor_index";
        30, "grid_column_anchor_index";
        31, "grid_row_span";
        32, "grid_column_span";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_annotation_property_from_decoder;
    skip_fn skip_annotation_property_from_decoder;
    module "Elixir.Figler.Schema.AnnotationProperty";
    definition "AnnotationProperty";
    fields [
        1, "type", false, decode_sparse_annotation_property_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_annotation_category_preset_from_decoder;
    variants [
        0, "none";
        1, "accessibility";
        2, "behavior";
        3, "content";
        4, "development";
        5, "interaction";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_annotation_category_color_from_decoder;
    variants [
        0, "yellow";
        1, "orange";
        2, "red";
        3, "pink";
        4, "violet";
        5, "blue";
        6, "teal";
        7, "green";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_annotation_category_custom_from_decoder;
    skip_fn skip_annotation_category_custom_from_decoder;
    module "Elixir.Figler.Schema.AnnotationCategoryCustom";
    definition "AnnotationCategoryCustom";
    fields [
        1, "color", false, decode_sparse_annotation_category_color_from_decoder, false, false, kiwi_skip_uint_value;
        2, "custom_color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        3, "label", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_annotation_category_from_decoder;
    skip_fn skip_annotation_category_from_decoder;
    module "Elixir.Figler.Schema.AnnotationCategory";
    definition "AnnotationCategory";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "preset", false, decode_sparse_annotation_category_preset_from_decoder, false, false, kiwi_skip_uint_value;
        3, "custom", false, decode_sparse_annotation_category_custom_from_decoder, false, false, skip_annotation_category_custom_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_annotation_categories_from_decoder;
    skip_fn skip_annotation_categories_from_decoder;
    module "Elixir.Figler.Schema.AnnotationCategories";
    definition "AnnotationCategories";
    fields [
        1, "version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "items", true, decode_sparse_annotation_category_from_decoder, true, false, skip_annotation_category_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_annotation_from_decoder;
    skip_fn skip_annotation_from_decoder;
    module "Elixir.Figler.Schema.Annotation";
    definition "Annotation";
    fields [
        1, "label", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "properties", true, decode_sparse_annotation_property_from_decoder, true, false, skip_annotation_property_from_decoder;
        3, "label_v2", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "category_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_annotation_measurement_node_side_from_decoder;
    variants [
        0, "top";
        1, "bottom";
        2, "left";
        3, "right";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_annotation_measurement_from_decoder;
    skip_fn skip_annotation_measurement_from_decoder;
    module "Elixir.Figler.Schema.AnnotationMeasurement";
    definition "AnnotationMeasurement";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "from_node", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "to_node", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "from_node_side", false, decode_sparse_annotation_measurement_node_side_from_decoder, false, false, kiwi_skip_uint_value;
        5, "to_same_side", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        6, "inner_offset_relative", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        7, "outer_offset_fixed", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        8, "to_node_stable_path", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        9, "free_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_library_move_info_from_decoder;
    skip_fn skip_library_move_info_from_decoder;
    module "Elixir.Figler.Schema.LibraryMoveInfo";
    definition "LibraryMoveInfo";
    fields [
        1, "old_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "paste_file_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_library_move_history_item_from_decoder;
    skip_fn skip_library_move_history_item_from_decoder;
    module "Elixir.Figler.Schema.LibraryMoveHistoryItem";
    definition "LibraryMoveHistoryItem";
    fields [
        1, "source_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "source_component_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_developer_related_link_from_decoder;
    skip_fn skip_developer_related_link_from_decoder;
    module "Elixir.Figler.Schema.DeveloperRelatedLink";
    definition "DeveloperRelatedLink";
    fields [
        1, "node_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "file_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "link_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "link_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_widget_pointer_from_decoder;
    skip_fn skip_widget_pointer_from_decoder;
    module "Elixir.Figler.Schema.WidgetPointer";
    definition "WidgetPointer";
    fields [
        1, "node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_edit_info_from_decoder;
    skip_fn skip_edit_info_from_decoder;
    module "Elixir.Figler.Schema.EditInfo";
    definition "EditInfo";
    fields [
        1, "timestamp_iso8601", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "last_edited_at", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        4, "created_at", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_editor_type_from_decoder;
    variants [
        0, "design";
        1, "whiteboard";
        2, "slides";
        3, "dev_handoff";
        4, "sites";
        5, "cooper";
        6, "illustration";
        7, "figmake";
        8, "figspec";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_mask_type_from_decoder;
    variants [
        0, "alpha";
        1, "outline";
        2, "luminance";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_module_type_from_decoder;
    variants [
        0, "none";
        1, "single_node";
        2, "multi_node";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_section_status_from_decoder;
    variants [
        0, "none";
        1, "build";
        2, "completed";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_section_status_info_from_decoder;
    skip_fn skip_section_status_info_from_decoder;
    module "Elixir.Figler.Schema.SectionStatusInfo";
    definition "SectionStatusInfo";
    fields [
        1, "status", false, decode_sparse_section_status_from_decoder, false, false, kiwi_skip_uint_value;
        2, "last_update_unix_timestamp", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "prev_status", false, decode_sparse_section_status_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_buzz_approval_request_info_from_decoder;
    skip_fn skip_buzz_approval_request_info_from_decoder;
    module "Elixir.Figler.Schema.BuzzApprovalRequestInfo";
    definition "BuzzApprovalRequestInfo";
    fields [
        1, "request_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "requester_user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "requested_at", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        4, "reviewer_user_ids", true, kiwi_string_value, true, false, kiwi_skip_string_value;
        5, "title", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        6, "note", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        7, "assets_in_request", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_buzz_approval_requests_from_decoder;
    skip_fn skip_buzz_approval_requests_from_decoder;
    module "Elixir.Figler.Schema.BuzzApprovalRequests";
    definition "BuzzApprovalRequests";
    fields [
        1, "requests", true, decode_sparse_buzz_approval_request_info_from_decoder, true, false, skip_buzz_approval_request_info_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_buzz_approval_node_status_from_decoder;
    variants [
        0, "none";
        1, "in_review";
        2, "approved";
        3, "changes_requested";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_buzz_approval_node_status_info_from_decoder;
    skip_fn skip_buzz_approval_node_status_info_from_decoder;
    module "Elixir.Figler.Schema.BuzzApprovalNodeStatusInfo";
    definition "BuzzApprovalNodeStatusInfo";
    fields [
        1, "current_status", false, decode_sparse_buzz_approval_node_status_from_decoder, false, false, kiwi_skip_uint_value;
        2, "was_previously_approved", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        3, "approval_revoked_at_history", true, kiwi_uint_value, true, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_embed_info_from_decoder;
    skip_fn skip_code_embed_info_from_decoder;
    module "Elixir.Figler.Schema.CodeEmbedInfo";
    definition "CodeEmbedInfo";
    fields [
        1, "url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "src_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "title", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "thumbnail_image_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "is_published_site", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_variable_timing_display_unit_from_decoder;
    variants [
        0, "milliseconds";
        1, "seconds";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_change_from_decoder;
    skip_fn skip_node_change_from_decoder;
    module "Elixir.Figler.Schema.NodeChange";
    definition "NodeChange";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "phase", false, decode_sparse_node_phase_from_decoder, false, false, kiwi_skip_uint_value;
        3, "parent_index", false, decode_sparse_parent_index_from_decoder, false, false, skip_parent_index_from_decoder;
        4, "type", false, decode_sparse_node_type_from_decoder, false, false, kiwi_skip_uint_value;
        5, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        6, "visible", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        7, "locked", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        8, "opacity", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        9, "blend_mode", false, decode_sparse_blend_mode_from_decoder, false, false, kiwi_skip_uint_value;
        10, "count", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        11, "size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        12, "transform", false, decode_sparse_matrix_from_decoder, false, false, skip_matrix_from_decoder;
        13, "dash_pattern", true, kiwi_float_value, true, false, kiwi_skip_float_value;
        14, "auto_rename", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        15, "background_enabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        16, "mask", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        17, "export_contents_only", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        18, "mask_is_outline", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        19, "background_opacity", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        20, "corner_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        21, "font_size", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        22, "paragraph_indent", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        23, "paragraph_spacing", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        24, "star_inner_scale", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        25, "miter_limit", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        26, "stroke_weight", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        27, "text_tracking", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        28, "horizontal_constraint", false, decode_sparse_constraint_type_from_decoder, false, false, kiwi_skip_uint_value;
        29, "stroke_align", false, decode_sparse_stroke_align_from_decoder, false, false, kiwi_skip_uint_value;
        30, "stroke_cap", false, decode_sparse_stroke_cap_from_decoder, false, false, kiwi_skip_uint_value;
        31, "stroke_join", false, decode_sparse_stroke_join_from_decoder, false, false, kiwi_skip_uint_value;
        32, "text_align_horizontal", false, decode_sparse_text_align_horizontal_from_decoder, false, false, kiwi_skip_uint_value;
        33, "text_align_vertical", false, decode_sparse_text_align_vertical_from_decoder, false, false, kiwi_skip_uint_value;
        34, "text_case", false, decode_sparse_text_case_from_decoder, false, false, kiwi_skip_uint_value;
        35, "text_decoration", false, decode_sparse_text_decoration_from_decoder, false, false, kiwi_skip_uint_value;
        36, "boolean_operation", false, decode_sparse_boolean_operation_from_decoder, false, false, kiwi_skip_uint_value;
        37, "vertical_constraint", false, decode_sparse_constraint_type_from_decoder, false, false, kiwi_skip_uint_value;
        38, "fill_paints", true, decode_sparse_paint_from_decoder, true, false, skip_paint_from_decoder;
        39, "stroke_paints", true, decode_sparse_paint_from_decoder, true, false, skip_paint_from_decoder;
        40, "line_height", false, decode_sparse_number_from_decoder, false, false, skip_number_from_decoder;
        41, "font_name", false, decode_sparse_font_name_from_decoder, false, false, skip_font_name_from_decoder;
        42, "text_data", false, decode_sparse_text_data_from_decoder, false, false, skip_text_data_from_decoder;
        43, "effects", true, decode_sparse_effect_from_decoder, true, false, skip_effect_from_decoder;
        44, "handle_mirroring", false, decode_sparse_vector_mirror_from_decoder, false, false, kiwi_skip_uint_value;
        45, "export_settings", true, decode_sparse_export_settings_from_decoder, true, false, skip_export_settings_from_decoder;
        46, "text_auto_resize", false, decode_sparse_text_auto_resize_from_decoder, false, false, kiwi_skip_uint_value;
        47, "layout_grids", true, decode_sparse_layout_grid_from_decoder, true, false, skip_layout_grid_from_decoder;
        48, "vector_data", false, decode_sparse_vector_data_from_decoder, false, false, skip_vector_data_from_decoder;
        49, "style_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        50, "background_color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        51, "fill_geometry", true, decode_sparse_path_from_decoder, true, false, skip_path_from_decoder;
        52, "stroke_geometry", true, decode_sparse_path_from_decoder, true, false, skip_path_from_decoder;
        53, "guid_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        54, "phase_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        55, "parent_index_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        56, "type_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        57, "name_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        58, "visible_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        59, "locked_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        60, "opacity_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        61, "blend_mode_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        62, "count_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        63, "size_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        64, "transform_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        65, "dash_pattern_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        66, "auto_rename_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        67, "background_enabled_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        68, "mask_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        69, "export_contents_only_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        70, "mask_is_outline_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        71, "background_opacity_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        72, "corner_radius_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        73, "font_size_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        74, "paragraph_indent_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        75, "paragraph_spacing_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        76, "star_inner_scale_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        77, "miter_limit_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        78, "stroke_weight_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        79, "text_tracking_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        80, "horizontal_constraint_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        81, "stroke_align_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        82, "stroke_cap_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        83, "stroke_join_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        84, "text_align_horizontal_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        85, "text_align_vertical_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        86, "text_case_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        87, "text_decoration_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        88, "boolean_operation_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        89, "vertical_constraint_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        90, "fill_paints_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        91, "stroke_paints_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        92, "line_height_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        93, "font_name_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        94, "text_data_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        95, "effects_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        96, "handle_mirroring_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        97, "export_settings_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        98, "text_auto_resize_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        99, "layout_grids_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        100, "vector_data_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        101, "style_id_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        102, "background_color_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        103, "fill_geometry_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        104, "stroke_geometry_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        105, "stack_mode", false, decode_sparse_stack_mode_from_decoder, false, false, kiwi_skip_uint_value;
        106, "stack_mode_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        107, "stack_spacing", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        108, "stack_spacing_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        109, "stack_padding", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        110, "stack_padding_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        111, "guid_path", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        112, "guid_path_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        113, "symbol_data", false, decode_sparse_symbol_data_from_decoder, false, false, skip_symbol_data_from_decoder;
        114, "symbol_data_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        115, "frame_mask_disabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        116, "frame_mask_disabled_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        117, "resize_to_fit", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        118, "resize_to_fit_tag", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        119, "export_background_disabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        120, "stack_counter_align", false, decode_sparse_stack_counter_align_from_decoder, false, false, kiwi_skip_uint_value;
        121, "stack_justify", false, decode_sparse_stack_justify_from_decoder, false, false, kiwi_skip_uint_value;
        122, "shared_symbol_reference", false, decode_sparse_shared_symbol_reference_from_decoder, false, false, skip_shared_symbol_reference_from_decoder;
        123, "is_symbol_publishable", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        124, "shared_symbol_mappings", true, decode_sparse_guid_path_mapping_from_decoder, true, false, skip_guid_path_mapping_from_decoder;
        125, "derived_symbol_data", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
        126, "shared_symbol_version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        127, "font_variant_common_ligatures", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        128, "font_variant_contextual_ligatures", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        129, "font_variant_discretionary_ligatures", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        130, "font_variant_historical_ligatures", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        131, "font_variant_ordinal", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        132, "font_variant_slashed_zero", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        133, "font_variant_numeric_figure", false, decode_sparse_font_variant_numeric_figure_from_decoder, false, false, kiwi_skip_uint_value;
        134, "font_variant_numeric_spacing", false, decode_sparse_font_variant_numeric_spacing_from_decoder, false, false, kiwi_skip_uint_value;
        135, "font_variant_numeric_fraction", false, decode_sparse_font_variant_numeric_fraction_from_decoder, false, false, kiwi_skip_uint_value;
        136, "font_variant_caps", false, decode_sparse_font_variant_caps_from_decoder, false, false, kiwi_skip_uint_value;
        137, "font_variant_position", false, decode_sparse_font_variant_position_from_decoder, false, false, kiwi_skip_uint_value;
        138, "guides", true, decode_sparse_guide_from_decoder, true, false, skip_guide_from_decoder;
        139, "transition_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        140, "prototype_start_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        141, "prototype_background_color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        142, "internal_only", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        143, "overridden_symbol_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        144, "symbol_description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        145, "rectangle_top_left_corner_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        146, "rectangle_top_right_corner_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        147, "rectangle_bottom_left_corner_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        148, "rectangle_bottom_right_corner_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        149, "rectangle_corner_radii_independent", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        150, "rectangle_corner_tool_independent", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        151, "proportions_constrained", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        152, "shared_component_master_data", false, decode_sparse_shared_component_master_data_from_decoder, false, false, skip_shared_component_master_data_from_decoder;
        153, "transition_info", false, decode_sparse_transition_info_from_decoder, false, false, skip_transition_info_from_decoder;
        154, "transition_type", false, decode_sparse_transition_type_from_decoder, false, false, kiwi_skip_uint_value;
        155, "transition_duration", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        156, "easing_type", false, decode_sparse_easing_type_from_decoder, false, false, kiwi_skip_uint_value;
        157, "is_fill_style", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        158, "inherit_fill_style_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        159, "scroll_direction", false, decode_sparse_scroll_direction_from_decoder, false, false, kiwi_skip_uint_value;
        160, "corner_smoothing", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        161, "is_stroke_style", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        162, "inherit_stroke_style_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        163, "style_type", false, decode_sparse_style_type_from_decoder, false, false, kiwi_skip_uint_value;
        164, "unflattening_mappings", true, decode_sparse_guid_path_mapping_from_decoder, true, false, skip_guid_path_mapping_from_decoder;
        165, "letter_spacing", false, decode_sparse_number_from_decoder, false, false, skip_number_from_decoder;
        166, "scroll_offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        167, "inherit_text_style_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        168, "inherit_export_style_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        169, "inherit_effect_style_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        170, "inherit_grid_style_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        171, "version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        172, "shared_style_master_data", false, decode_sparse_shared_style_master_data_from_decoder, false, false, skip_shared_style_master_data_from_decoder;
        173, "shared_style_reference", false, decode_sparse_shared_style_reference_from_decoder, false, false, skip_shared_style_reference_from_decoder;
        174, "is_publishable", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        175, "export_text_as_svg_text", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        176, "is_soft_deleted_style", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        177, "is_non_updateable", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        178, "scroll_contracted_state", false, decode_sparse_scroll_contracted_state_from_decoder, false, false, kiwi_skip_uint_value;
        179, "contracted_size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        180, "fixed_children_divider", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        181, "transition_preserve_scroll", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        182, "connection_type", false, decode_sparse_connection_type_from_decoder, false, false, kiwi_skip_uint_value;
        183, "connection_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        184, "prototype_device", false, decode_sparse_prototype_device_from_decoder, false, false, skip_prototype_device_from_decoder;
        185, "inherit_fill_style_id_for_stroke", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        186, "scroll_behavior", false, decode_sparse_scroll_behavior_from_decoder, false, false, kiwi_skip_uint_value;
        187, "interaction_type", false, decode_sparse_interaction_type_from_decoder, false, false, kiwi_skip_uint_value;
        188, "transition_timeout", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        189, "interaction_maintained", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        190, "interaction_duration", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        191, "style_description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        192, "destination_is_overlay", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        193, "background_paints", true, decode_sparse_paint_from_decoder, true, false, skip_paint_from_decoder;
        194, "inherit_fill_style_id_for_background", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        195, "arc_data", false, decode_sparse_arc_data_from_decoder, false, false, skip_arc_data_from_decoder;
        196, "derived_symbol_data_layout_version", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        197, "navigation_type", false, decode_sparse_navigation_type_from_decoder, false, false, kiwi_skip_uint_value;
        198, "overlay_position_type", false, decode_sparse_overlay_position_type_from_decoder, false, false, kiwi_skip_uint_value;
        199, "overlay_relative_position", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        200, "overlay_background_interaction", false, decode_sparse_overlay_background_interaction_from_decoder, false, false, kiwi_skip_uint_value;
        201, "overlay_background_appearance", false, decode_sparse_overlay_background_appearance_from_decoder, false, false, skip_overlay_background_appearance_from_decoder;
        202, "font_version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        203, "text_user_layout_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        204, "plugin_data", true, decode_sparse_plugin_data_from_decoder, true, false, skip_plugin_data_from_decoder;
        205, "toggled_on_ot_features", true, decode_sparse_open_type_feature_from_decoder, true, false, kiwi_skip_uint_value;
        206, "toggled_off_ot_features", true, decode_sparse_open_type_feature_from_decoder, true, false, kiwi_skip_uint_value;
        207, "transition_should_smart_animate", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        208, "stack_align", false, decode_sparse_stack_align_from_decoder, false, false, kiwi_skip_uint_value;
        209, "stack_horizontal_padding", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        210, "stack_vertical_padding", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        211, "stack_width", false, decode_sparse_stack_size_from_decoder, false, false, kiwi_skip_uint_value;
        212, "stack_height", false, decode_sparse_stack_size_from_decoder, false, false, kiwi_skip_uint_value;
        213, "override_key", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        214, "publish_file", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        215, "publish_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        216, "component_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        217, "is_c2", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        218, "published_version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        219, "plugin_relaunch_data", true, decode_sparse_plugin_relaunch_data_from_decoder, true, false, skip_plugin_relaunch_data_from_decoder;
        220, "container_supports_fill_stroke_and_corners", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        221, "stack_counter_sizing", false, decode_sparse_stack_size_from_decoder, false, false, kiwi_skip_uint_value;
        222, "containers_support_fill_stroke_and_corners", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        223, "hyperlink", false, decode_sparse_hyperlink_from_decoder, false, false, skip_hyperlink_from_decoder;
        224, "key_trigger", false, decode_sparse_key_trigger_from_decoder, false, false, skip_key_trigger_from_decoder;
        225, "is_state_group", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        226, "prototype_interactions", true, decode_sparse_prototype_interaction_from_decoder, true, false, skip_prototype_interaction_from_decoder;
        227, "voice_event_phrase", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        228, "force_unflattening_mappings", true, decode_sparse_guid_path_mapping_from_decoder, true, false, skip_guid_path_mapping_from_decoder;
        229, "stack_primary_sizing", false, decode_sparse_stack_size_from_decoder, false, false, kiwi_skip_uint_value;
        230, "stack_primary_align_items", false, decode_sparse_stack_justify_from_decoder, false, false, kiwi_skip_uint_value;
        231, "stack_counter_align_items", false, decode_sparse_stack_align_from_decoder, false, false, kiwi_skip_uint_value;
        232, "stack_child_primary_grow", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        233, "stack_padding_right", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        234, "stack_padding_bottom", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        235, "ancestor_path_before_deletion", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
        236, "stack_child_align_self", false, decode_sparse_stack_counter_align_from_decoder, false, false, kiwi_skip_uint_value;
        237, "symbol_links", true, decode_sparse_symbol_link_from_decoder, true, false, skip_symbol_link_from_decoder;
        238, "state_group_property_value_orders", true, decode_sparse_state_group_property_value_order_from_decoder, true, false, skip_state_group_property_value_order_from_decoder;
        239, "text_list_data", false, decode_sparse_text_list_data_from_decoder, false, false, skip_text_list_data_from_decoder;
        240, "node_generation_data", false, decode_sparse_node_generation_data_from_decoder, false, false, skip_node_generation_data_from_decoder;
        241, "shape_with_text_type", false, decode_sparse_shape_with_text_type_from_decoder, false, false, kiwi_skip_uint_value;
        242, "connector_start", false, decode_sparse_connector_endpoint_from_decoder, false, false, skip_connector_endpoint_from_decoder;
        243, "connector_end", false, decode_sparse_connector_endpoint_from_decoder, false, false, skip_connector_endpoint_from_decoder;
        244, "connector_line_style", false, decode_sparse_connector_line_style_from_decoder, false, false, kiwi_skip_uint_value;
        245, "connector_start_cap", false, decode_sparse_stroke_cap_from_decoder, false, false, kiwi_skip_uint_value;
        246, "connector_end_cap", false, decode_sparse_stroke_cap_from_decoder, false, false, kiwi_skip_uint_value;
        247, "shape_user_height", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        248, "override_stash", true, decode_sparse_instance_override_stash_from_decoder, true, false, skip_instance_override_stash_from_decoder;
        249, "prototype_starting_point", false, decode_sparse_prototype_starting_point_from_decoder, false, false, skip_prototype_starting_point_from_decoder;
        250, "override_stash_v2", true, decode_sparse_instance_override_stash_v2_from_decoder, true, false, skip_instance_override_stash_v2_from_decoder;
        251, "internal_enum_for_test", false, decode_sparse_internal_enum_for_test_from_decoder, false, false, kiwi_skip_uint_value;
        252, "origin_component_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        253, "connector_control_points", true, decode_sparse_connector_control_point_from_decoder, true, false, skip_connector_control_point_from_decoder;
        254, "derived_immutable_frame_data", false, decode_sparse_derived_immutable_frame_data_from_decoder, false, false, skip_derived_immutable_frame_data_from_decoder;
        255, "connector_text_midpoint", false, decode_sparse_connector_text_midpoint_from_decoder, false, false, skip_connector_text_midpoint_from_decoder;
        256, "library_move_info", false, decode_sparse_library_move_info_from_decoder, false, false, skip_library_move_info_from_decoder;
        257, "internal_data_for_test", false, decode_sparse_internal_data_for_test_from_decoder, false, false, skip_internal_data_for_test_from_decoder;
        258, "use_absolute_bounds", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        259, "code_block_language", false, decode_sparse_code_block_language_from_decoder, false, false, kiwi_skip_uint_value;
        260, "font_variations", true, decode_sparse_font_variation_from_decoder, true, false, skip_font_variation_from_decoder;
        261, "detach_optical_size_from_font_size", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        262, "widget_metadata", false, decode_sparse_widget_metadata_from_decoder, false, false, skip_widget_metadata_from_decoder;
        263, "widget_events", true, decode_sparse_widget_event_from_decoder, true, false, kiwi_skip_uint_value;
        264, "list_spacing", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        265, "widget_property_menu_items", true, decode_sparse_widget_property_menu_item_from_decoder, true, false, skip_widget_property_menu_item_from_decoder;
        266, "component_prop_defs", true, decode_sparse_component_prop_def_from_decoder, true, false, skip_component_prop_def_from_decoder;
        267, "component_prop_refs", true, decode_sparse_component_prop_ref_from_decoder, true, false, skip_component_prop_ref_from_decoder;
        268, "component_prop_assignments", true, decode_sparse_component_prop_assignment_from_decoder, true, false, skip_component_prop_assignment_from_decoder;
        269, "stack_positioning", false, decode_sparse_stack_positioning_from_decoder, false, false, kiwi_skip_uint_value;
        270, "embed_data", false, decode_sparse_embed_data_from_decoder, false, false, skip_embed_data_from_decoder;
        271, "stack_reverse_z_index", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        272, "rich_media_data", false, decode_sparse_rich_media_data_from_decoder, false, false, skip_rich_media_data_from_decoder;
        273, "widget_synced_state", false, decode_sparse_multiplayer_map_from_decoder, false, false, skip_multiplayer_map_from_decoder;
        274, "widget_sync_cursor", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        275, "widget_derived_subtree_cursor", false, decode_sparse_widget_derived_subtree_cursor_from_decoder, false, false, skip_widget_derived_subtree_cursor_from_decoder;
        276, "widget_cached_ancestor", false, decode_sparse_widget_pointer_from_decoder, false, false, skip_widget_pointer_from_decoder;
        277, "rendered_synced_state", false, decode_sparse_multiplayer_map_from_decoder, false, false, skip_multiplayer_map_from_decoder;
        278, "link_preview_data", false, decode_sparse_link_preview_data_from_decoder, false, false, skip_link_preview_data_from_decoder;
        279, "text_bidi_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        280, "text_truncation", false, decode_sparse_text_truncation_from_decoder, false, false, kiwi_skip_uint_value;
        281, "library_move_history", true, decode_sparse_library_move_history_item_from_decoder, true, false, skip_library_move_history_item_from_decoder;
        282, "shape_truncates", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        283, "section_contents_hidden", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        284, "simplify_instance_panels", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        285, "widget_input_behavior", false, decode_sparse_widget_input_behavior_from_decoder, false, false, kiwi_skip_uint_value;
        286, "widget_tooltip", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        287, "border_top_hidden", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        288, "border_bottom_hidden", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        289, "border_left_hidden", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        290, "border_right_hidden", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        291, "widget_hover_style", false, decode_sparse_widget_hover_style_from_decoder, false, false, skip_widget_hover_style_from_decoder;
        292, "has_had_rtl_text", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        293, "is_widget_stickable", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        294, "borders_take_space", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        295, "border_top_weight", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        296, "border_bottom_weight", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        297, "border_left_weight", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        298, "border_right_weight", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        299, "border_stroke_weights_independent", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        300, "video_playback", false, decode_sparse_video_playback_from_decoder, false, false, skip_video_playback_from_decoder;
        301, "stamp_data", false, decode_sparse_stamp_data_from_decoder, false, false, skip_stamp_data_from_decoder;
        302, "accessible_html_tag", false, decode_sparse_html_tag_from_decoder, false, false, kiwi_skip_uint_value;
        303, "aria_role", false, decode_sparse_aria_role_from_decoder, false, false, kiwi_skip_uint_value;
        304, "accessible_label", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        305, "props_are_bubbled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        306, "variable_data", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        307, "variable_consumption_map", false, decode_sparse_variable_data_map_from_decoder, false, false, skip_variable_data_map_from_decoder;
        308, "table_row_positions", false, decode_sparse_table_row_column_position_map_from_decoder, false, false, skip_table_row_column_position_map_from_decoder;
        309, "table_column_positions", false, decode_sparse_table_row_column_position_map_from_decoder, false, false, skip_table_row_column_position_map_from_decoder;
        310, "table_row_heights", false, decode_sparse_table_row_column_size_map_from_decoder, false, false, skip_table_row_column_size_map_from_decoder;
        311, "table_column_widths", false, decode_sparse_table_row_column_size_map_from_decoder, false, false, skip_table_row_column_size_map_from_decoder;
        312, "variable_set_modes", true, decode_sparse_variable_set_mode_from_decoder, true, false, skip_variable_set_mode_from_decoder;
        313, "variable_set_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
        314, "variable_resolved_type", false, decode_sparse_variable_resolved_data_type_from_decoder, false, false, kiwi_skip_uint_value;
        315, "variable_data_values", false, decode_sparse_variable_data_values_from_decoder, false, false, skip_variable_data_values_from_decoder;
        316, "variable_mode_by_set_map", false, decode_sparse_variable_mode_by_set_map_from_decoder, false, false, skip_variable_mode_by_set_map_from_decoder;
        317, "mask_type", false, decode_sparse_mask_type_from_decoder, false, false, kiwi_skip_uint_value;
        318, "description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        319, "key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        320, "sort_position", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        321, "override_level", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        322, "leading_trim", false, decode_sparse_leading_trim_from_decoder, false, false, kiwi_skip_uint_value;
        323, "stack_wrap", false, decode_sparse_stack_wrap_from_decoder, false, false, kiwi_skip_uint_value;
        324, "stack_counter_spacing", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        325, "min_size", false, decode_sparse_optional_vector_from_decoder, false, false, skip_optional_vector_from_decoder;
        326, "max_size", false, decode_sparse_optional_vector_from_decoder, false, false, skip_optional_vector_from_decoder;
        327, "agenda_position_map", false, decode_sparse_agenda_position_map_from_decoder, false, false, skip_agenda_position_map_from_decoder;
        328, "agenda_metadata_map", false, decode_sparse_agenda_metadata_map_from_decoder, false, false, skip_agenda_metadata_map_from_decoder;
        329, "migration_status", false, decode_sparse_migration_status_from_decoder, false, false, skip_migration_status_from_decoder;
        330, "is_soft_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        331, "edit_info", false, decode_sparse_edit_info_from_decoder, false, false, skip_edit_info_from_decoder;
        332, "style_id_for_fill", false, decode_sparse_style_id_from_decoder, false, false, skip_style_id_from_decoder;
        333, "style_id_for_stroke_fill", false, decode_sparse_style_id_from_decoder, false, false, skip_style_id_from_decoder;
        334, "style_id_for_text", false, decode_sparse_style_id_from_decoder, false, false, skip_style_id_from_decoder;
        335, "style_id_for_effect", false, decode_sparse_style_id_from_decoder, false, false, skip_style_id_from_decoder;
        336, "style_id_for_grid", false, decode_sparse_style_id_from_decoder, false, false, skip_style_id_from_decoder;
        337, "hanging_punctuation", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        338, "derived_immutable_frame_data_version", false, decode_sparse_multiplayer_field_version_from_decoder, false, false, skip_multiplayer_field_version_from_decoder;
        339, "hanging_list", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        340, "mention", false, decode_sparse_mention_from_decoder, false, false, skip_mention_from_decoder;
        341, "color_profile", false, decode_sparse_color_profile_from_decoder, false, false, kiwi_skip_uint_value;
        342, "detached_symbol_id", false, decode_sparse_symbol_id_from_decoder, false, false, skip_symbol_id_from_decoder;
        343, "stack_counter_align_content", false, decode_sparse_stack_counter_align_content_from_decoder, false, false, kiwi_skip_uint_value;
        344, "is_snake_game_board", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        345, "ojans_super_secret_node_field", false, decode_sparse_shared_style_master_data_from_decoder, false, false, skip_shared_style_master_data_from_decoder;
        346, "child_reading_direction", false, decode_sparse_child_reading_direction_from_decoder, false, false, kiwi_skip_uint_value;
        347, "reading_index", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        348, "sev_moonlit_lily_data", false, decode_sparse_shared_style_master_data_from_decoder, false, false, skip_shared_style_master_data_from_decoder;
        349, "document_color_profile", false, decode_sparse_document_color_profile_from_decoder, false, false, kiwi_skip_uint_value;
        350, "variable_token_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        351, "max_lines", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        352, "section_status", false, decode_sparse_section_status_from_decoder, false, false, kiwi_skip_uint_value;
        353, "variable_scopes", true, decode_sparse_variable_scope_from_decoder, true, false, kiwi_skip_uint_value;
        354, "developer_related_links", true, decode_sparse_developer_related_link_from_decoder, true, false, skip_developer_related_link_from_decoder;
        355, "section_status_info", false, decode_sparse_section_status_info_from_decoder, false, false, skip_section_status_info_from_decoder;
        356, "slide_active_theme_lib_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        357, "aria_attributes", false, decode_sparse_aria_attributes_map_from_decoder, false, false, skip_aria_attributes_map_from_decoder;
        358, "code_syntax", false, decode_sparse_code_syntax_map_from_decoder, false, false, skip_code_syntax_map_from_decoder;
        359, "derived_text_data", false, decode_sparse_derived_text_data_from_decoder, false, false, skip_derived_text_data_from_decoder;
        360, "should_hide_cursors_on_widget_hover", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        361, "handoff_status_map", false, decode_sparse_handoff_status_map_from_decoder, false, false, skip_handoff_status_map_from_decoder;
        362, "layout_root", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        363, "diagram_parent_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        364, "layout_position", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        365, "edit_scope_info", false, decode_sparse_edit_scope_info_from_decoder, false, false, skip_edit_scope_info_from_decoder;
        366, "diagram_layout_rule_type", false, decode_sparse_diagram_layout_rule_type_from_decoder, false, false, kiwi_skip_uint_value;
        367, "diagram_parent_index", false, decode_sparse_diagram_parent_index_from_decoder, false, false, skip_diagram_parent_index_from_decoder;
        368, "diagram_layout_paused", false, decode_sparse_diagram_layout_paused_from_decoder, false, false, kiwi_skip_uint_value;
        369, "annotations", true, decode_sparse_annotation_from_decoder, true, false, skip_annotation_from_decoder;
        370, "section_preset_info", false, decode_sparse_section_preset_info_from_decoder, false, false, skip_section_preset_info_from_decoder;
        371, "interactive_slide_config_data", false, decode_sparse_multiplayer_map_from_decoder, false, false, skip_multiplayer_map_from_decoder;
        372, "interactive_slide_participant_data", false, decode_sparse_multiplayer_map_from_decoder, false, false, skip_multiplayer_map_from_decoder;
        373, "connector_type", false, decode_sparse_connector_type_from_decoder, false, false, kiwi_skip_uint_value;
        374, "semantic_weight", false, decode_sparse_semantic_weight_from_decoder, false, false, kiwi_skip_uint_value;
        375, "semantic_italic", false, decode_sparse_semantic_italic_from_decoder, false, false, kiwi_skip_uint_value;
        376, "is_override_over_text_style", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        377, "backing_variable_set_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
        378, "backing_variable_id", false, decode_sparse_variable_id_or_variable_override_id_from_decoder, false, false, skip_variable_id_or_variable_override_id_from_decoder;
        379, "theme_id", false, decode_sparse_theme_id_from_decoder, false, false, skip_theme_id_from_decoder;
        380, "is_page_divider", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        381, "slide_theme_data", false, decode_sparse_slide_theme_data_from_decoder, false, false, skip_slide_theme_data_from_decoder;
        382, "module_type", false, decode_sparse_module_type_from_decoder, false, false, kiwi_skip_uint_value;
        383, "file_asset_ids", false, decode_sparse_asset_id_map_from_decoder, false, false, skip_asset_id_map_from_decoder;
        384, "measurements", true, decode_sparse_annotation_measurement_from_decoder, true, false, skip_annotation_measurement_from_decoder;
        385, "is_collection_extendable", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        386, "root_variable_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        387, "is_responsive_set", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        388, "paste_source", false, decode_sparse_paste_source_from_decoder, false, false, skip_paste_source_from_decoder;
        389, "slide_speaker_notes", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        390, "slide_theme_map", false, decode_sparse_slide_theme_map_from_decoder, false, false, skip_slide_theme_map_from_decoder;
        391, "emoji_image_set", false, decode_sparse_emoji_image_set_from_decoder, false, false, kiwi_skip_uint_value;
        392, "slide_thumbnail_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        393, "slide_template_file_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        394, "nested_instance_resize_enabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        395, "source_library_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        396, "text_explicit_layout_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        397, "page_type", false, decode_sparse_editor_type_from_decoder, false, false, kiwi_skip_uint_value;
        398, "default_responsive_set_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        399, "user_facing_version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        400, "responsive_set_settings", false, decode_sparse_responsive_set_settings_from_decoder, false, false, skip_responsive_set_settings_from_decoder;
        401, "widget_input_text_node_type", false, decode_sparse_widget_input_text_node_type_from_decoder, false, false, kiwi_skip_uint_value;
        402, "flapp_type", false, decode_sparse_flapp_type_from_decoder, false, false, kiwi_skip_uint_value;
        403, "are_slides_manually_indented", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        404, "behaviors", false, decode_sparse_node_behaviors_from_decoder, false, false, skip_node_behaviors_from_decoder;
        405, "ai_edited_node_change_field_numbers", true, kiwi_uint_value, true, false, kiwi_skip_uint_value;
        406, "sorted_moving_child_indices", true, kiwi_int_value, true, false, kiwi_skip_int_value;
        407, "first_draft_data", false, decode_sparse_first_draft_data_from_decoder, false, false, skip_first_draft_data_from_decoder;
        408, "ai_edit_scope_label", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        409, "platform_shape_definition", false, decode_sparse_platform_shape_definition_from_decoder, false, false, skip_platform_shape_definition_from_decoder;
        410, "is_skipped_slide", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        411, "text_decoration_fill_paints", true, decode_sparse_paint_from_decoder, true, false, skip_paint_from_decoder;
        412, "text_decoration_skip_ink", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        413, "text_underline_offset", false, decode_sparse_number_from_decoder, false, false, skip_number_from_decoder;
        414, "source_code", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        415, "text_decoration_thickness", false, decode_sparse_number_from_decoder, false, false, skip_number_from_decoder;
        416, "text_decoration_style", false, decode_sparse_text_decoration_style_from_decoder, false, false, kiwi_skip_uint_value;
        417, "responsive_text_style_variants", true, decode_sparse_responsive_text_style_variant_from_decoder, true, false, skip_responsive_text_style_variant_from_decoder;
        418, "first_draft_kit_element_data", false, decode_sparse_first_draft_kit_element_data_from_decoder, false, false, skip_first_draft_kit_element_data_from_decoder;
        419, "cms_selector", false, decode_sparse_cms_selector_from_decoder, false, false, skip_cms_selector_from_decoder;
        420, "cms_consumption_map", false, decode_sparse_cms_consumption_map_from_decoder, false, false, skip_cms_consumption_map_from_decoder;
        421, "cooper_revert_data", false, decode_sparse_cooper_revert_data_from_decoder, false, false, skip_cooper_revert_data_from_decoder;
        422, "hub_file_attribution", false, decode_sparse_hub_file_attribution_from_decoder, false, false, skip_hub_file_attribution_from_decoder;
        423, "target_aspect_ratio", false, decode_sparse_optional_vector_from_decoder, false, false, skip_optional_vector_from_decoder;
        424, "rotation_origin", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        425, "vector_operation_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        426, "object_animations", true, decode_sparse_prototype_interaction_from_decoder, true, false, skip_prototype_interaction_from_decoder;
        427, "belongs_to_code_library_id", false, decode_sparse_code_library_id_from_decoder, false, false, skip_code_library_id_from_decoder;
        428, "exported_from_code_file_id", false, decode_sparse_code_file_id_from_decoder, false, false, skip_code_file_id_from_decoder;
        429, "backing_code_component_id", false, decode_sparse_code_component_id_from_decoder, false, false, skip_code_component_id_from_decoder;
        430, "code_export_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        431, "code_snapshot_state", false, decode_sparse_code_snapshot_state_from_decoder, false, false, kiwi_skip_uint_value;
        432, "text_path_start", false, decode_sparse_text_path_start_from_decoder, false, false, skip_text_path_start_from_decoder;
        433, "code_block_theme", false, decode_sparse_code_block_theme_from_decoder, false, false, kiwi_skip_uint_value;
        434, "lock_mode", false, decode_sparse_lock_mode_from_decoder, false, false, kiwi_skip_uint_value;
        435, "grid_rows", false, decode_sparse_guid_position_map_from_decoder, false, false, skip_guid_position_map_from_decoder;
        436, "grid_columns", false, decode_sparse_guid_position_map_from_decoder, false, false, skip_guid_position_map_from_decoder;
        437, "grid_row_gap", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        438, "grid_column_gap", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        439, "grid_row_anchor", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        440, "grid_column_anchor", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        441, "grid_row_span", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        442, "grid_column_span", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        443, "slide_number", false, decode_sparse_slide_number_from_decoder, false, false, kiwi_skip_uint_value;
        444, "collaborative_source_code", false, decode_sparse_collaborative_plain_text_from_decoder, false, false, skip_collaborative_plain_text_from_decoder;
        445, "parameter_consumption_map", false, decode_sparse_variable_data_map_from_decoder, false, false, skip_variable_data_map_from_decoder;
        446, "stroke_brush_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        447, "variable_width_points", true, decode_sparse_variable_width_point_from_decoder, true, false, skip_variable_width_point_from_decoder;
        448, "dynamic_stroke_settings", false, decode_sparse_dynamic_stroke_settings_from_decoder, false, false, skip_dynamic_stroke_settings_from_decoder;
        449, "scatter_stroke_settings", false, decode_sparse_scatter_stroke_settings_from_decoder, false, false, skip_scatter_stroke_settings_from_decoder;
        450, "stretch_stroke_settings", false, decode_sparse_stretch_stroke_settings_from_decoder, false, false, skip_stretch_stroke_settings_from_decoder;
        451, "chat_messages", true, decode_sparse_node_chat_message_from_decoder, true, false, skip_node_chat_message_from_decoder;
        452, "brush_type", false, decode_sparse_brush_type_from_decoder, false, false, kiwi_skip_uint_value;
        453, "annotation_categories", false, decode_sparse_annotation_categories_from_decoder, false, false, skip_annotation_categories_from_decoder;
        454, "managed_string_data", false, decode_sparse_managed_string_data_from_decoder, false, false, skip_managed_string_data_from_decoder;
        455, "transform_modifiers", true, decode_sparse_transform_modifier_from_decoder, true, false, skip_transform_modifier_from_decoder;
        456, "slide_number_separator", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        457, "primary_responsive_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        458, "is_primary_breakpoint", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        459, "code_snapshot", false, decode_sparse_code_snapshot_from_decoder, false, false, skip_code_snapshot_from_decoder;
        460, "cms_rich_text_style_map", false, decode_sparse_cms_rich_text_style_map_from_decoder, false, false, skip_cms_rich_text_style_map_from_decoder;
        461, "cooper_template_data", false, decode_sparse_cooper_template_data_from_decoder, false, false, skip_cooper_template_data_from_decoder;
        462, "multi_edit_glue_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        463, "is_slot", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        464, "overridden_variable_id", false, decode_sparse_variable_id_from_decoder, false, false, skip_variable_id_from_decoder;
        465, "is_code_behavior", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        466, "thumbnail_info", false, decode_sparse_thumbnail_info_from_decoder, false, false, skip_thumbnail_info_from_decoder;
        467, "imported_code_files", false, decode_sparse_imported_code_files_from_decoder, false, false, skip_imported_code_files_from_decoder;
        468, "code_file_canvas_node_id", false, decode_sparse_canvas_node_id_from_decoder, false, false, skip_canvas_node_id_from_decoder;
        469, "auto_fork_code", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        470, "has_been_manually_renamed", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        471, "code_created_from_design", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        472, "code_file_path", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        473, "image_imports", false, decode_sparse_image_import_map_from_decoder, false, false, skip_image_import_map_from_decoder;
        474, "grid_columns_sizing", false, decode_sparse_guid_grid_track_size_map_from_decoder, false, false, skip_guid_grid_track_size_map_from_decoder;
        475, "grid_rows_sizing", false, decode_sparse_guid_grid_track_size_map_from_decoder, false, false, skip_guid_grid_track_size_map_from_decoder;
        476, "grid_child_vertical_align", false, decode_sparse_grid_child_align_from_decoder, false, false, kiwi_skip_uint_value;
        477, "grid_child_horizontal_align", false, decode_sparse_grid_child_align_from_decoder, false, false, kiwi_skip_uint_value;
        478, "code_behavior_data", false, decode_sparse_code_behavior_data_from_decoder, false, false, skip_code_behavior_data_from_decoder;
        479, "connector_bezier_control_points", true, decode_sparse_connector_control_point_from_decoder, true, false, skip_connector_control_point_from_decoder;
        480, "code_snapshot_invalidated_at", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        481, "code_created_from_design_node_id", false, decode_sparse_canvas_node_id_from_decoder, false, false, skip_canvas_node_id_from_decoder;
        482, "stroke_seed", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        483, "variant_prop_specs", true, decode_sparse_variant_prop_spec_from_decoder, true, false, skip_variant_prop_spec_from_decoder;
        484, "code_chat_messages_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        485, "chat_compression_state", false, decode_sparse_node_chat_compression_state_from_decoder, false, false, skip_node_chat_compression_state_from_decoder;
        486, "is_embedded_prototype", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        487, "is_main_code_component", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        488, "scatter_brush_transforms", true, decode_sparse_matrix_from_decoder, true, false, skip_matrix_from_decoder;
        489, "jsx_props", false, decode_sparse_multiplayer_map_from_decoder, false, false, skip_multiplayer_map_from_decoder;
        490, "is_decorative_image", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        491, "jsx_data", false, decode_sparse_jsx_data_from_decoder, false, false, skip_jsx_data_from_decoder;
        492, "derived_jsx_data", false, decode_sparse_derived_jsx_data_from_decoder, false, false, skip_derived_jsx_data_from_decoder;
        493, "stable_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        494, "ai_canvas_prompt", false, decode_sparse_ai_canvas_prompt_from_decoder, false, false, skip_ai_canvas_prompt_from_decoder;
        495, "is_slot_content", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        496, "ai_chat_thread", false, decode_sparse_ai_chat_thread_from_decoder, false, false, skip_ai_chat_thread_from_decoder;
        497, "stroke_cap_size", false, decode_sparse_number_from_decoder, false, false, skip_number_from_decoder;
        498, "is_entrypoint_code_file", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        499, "backing_node_id", false, decode_sparse_canvas_node_id_from_decoder, false, false, skip_canvas_node_id_from_decoder;
        500, "derived_breakpoint_data", false, decode_sparse_derived_breakpoint_data_from_decoder, false, false, skip_derived_breakpoint_data_from_decoder;
        501, "breakpoint_min_width", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        502, "component_or_state_group_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        503, "component_or_state_group_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        504, "source_code_library_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        505, "interpolation_type", false, decode_sparse_interpolation_type_from_decoder, false, false, kiwi_skip_uint_value;
        506, "timeline_position", false, kiwi_int64_value, false, false, kiwi_skip_int64_value;
        507, "keyframe_value", false, decode_sparse_keyframe_value_data_from_decoder, false, false, skip_keyframe_value_data_from_decoder;
        508, "bezier_handles", false, decode_sparse_bezier_handles_from_decoder, false, false, skip_bezier_handles_from_decoder;
        509, "keyframe_operation", false, decode_sparse_keyframe_operation_from_decoder, false, false, kiwi_skip_uint_value;
        510, "timeline_position_type", false, decode_sparse_timeline_position_type_from_decoder, false, false, kiwi_skip_uint_value;
        511, "clip_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        512, "timeline_duration", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        513, "timeline_offset", false, kiwi_int64_value, false, false, kiwi_skip_int64_value;
        514, "playback_style", false, decode_sparse_playback_style_from_decoder, false, false, kiwi_skip_uint_value;
        515, "source_code_library_keys", true, kiwi_string_value, true, false, kiwi_skip_string_value;
        516, "code_object_type", false, decode_sparse_code_object_type_from_decoder, false, false, kiwi_skip_uint_value;
        517, "inherited_variable_ids", false, decode_sparse_inherited_variables_data_from_decoder, false, false, skip_inherited_variables_data_from_decoder;
        518, "make_library_component_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        519, "code_library_format", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        520, "should_hide_preview_for_make_kit_creation", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        521, "animation_presets", false, decode_sparse_animation_presets_from_decoder, false, false, skip_animation_presets_from_decoder;
        522, "is_breakpoint_in_focus", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        523, "motion_transform", false, decode_sparse_trss_transform2_d_from_decoder, false, false, skip_trss_transform2_d_from_decoder;
        524, "used_make_libraries", true, decode_sparse_used_make_library_from_decoder, true, false, skip_used_make_library_from_decoder;
        525, "code_examples", true, decode_sparse_code_example_from_decoder, true, false, skip_code_example_from_decoder;
        526, "transition_overrides", false, decode_sparse_transition_override_data_from_decoder, false, false, skip_transition_override_data_from_decoder;
        527, "is_code_preview_playing_on_canvas", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        528, "buzz_approval_requests", false, decode_sparse_buzz_approval_requests_from_decoder, false, false, skip_buzz_approval_requests_from_decoder;
        529, "buzz_approval_node_status_info", false, decode_sparse_buzz_approval_node_status_info_from_decoder, false, false, skip_buzz_approval_node_status_info_from_decoder;
        530, "is_stroke_paint_derived", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        531, "code_preview_settings", false, decode_sparse_prototype_device_from_decoder, false, false, skip_prototype_device_from_decoder;
        532, "code_embed_info", false, decode_sparse_code_embed_info_from_decoder, false, false, skip_code_embed_info_from_decoder;
        533, "connector_version", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        534, "source_code_collaborative_text_version", true, decode_sparse_collaborative_text_op_id_from_decoder, true, false, skip_collaborative_text_op_id_from_decoder;
        535, "easing_data", false, decode_sparse_easing_data_from_decoder, false, false, skip_easing_data_from_decoder;
        536, "mime_type", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        537, "blob_ref", false, kiwi_bytes_value, false, true, kiwi_skip_bytes_value;
        538, "table_merged_cells", false, decode_sparse_table_merged_cell_map_from_decoder, false, false, skip_table_merged_cell_map_from_decoder;
        539, "repeater_symbol_id", false, decode_sparse_symbol_id_from_decoder, false, false, skip_symbol_id_from_decoder;
        540, "repeater_cms_override_data", false, decode_sparse_repeater_cms_override_data_from_decoder, false, false, skip_repeater_cms_override_data_from_decoder;
        541, "repeater_override_data", false, decode_sparse_repeater_override_data_from_decoder, false, false, skip_repeater_override_data_from_decoder;
        542, "path_trim", false, decode_sparse_optional_vector_from_decoder, false, false, skip_optional_vector_from_decoder;
        543, "timeline_disabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        544, "use_legacy_smart_animate", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        545, "is_clip", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        546, "is_embed_code_layer", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        547, "code_component_description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        548, "page_status", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        549, "repeater_symbol_override_data", false, decode_sparse_repeater_symbol_override_data_from_decoder, false, false, skip_repeater_symbol_override_data_from_decoder;
        550, "fallback_glyphs", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        551, "is_make_kit", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        552, "timeline_definitions", false, decode_sparse_timeline_definitions_map_from_decoder, false, false, skip_timeline_definitions_map_from_decoder;
        553, "timeline_assignments", false, decode_sparse_timeline_assignments_map_from_decoder, false, false, skip_timeline_assignments_map_from_decoder;
        554, "stroke_offset", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        555, "grid_auto_tracks", false, decode_sparse_grid_auto_tracks_from_decoder, false, false, kiwi_skip_uint_value;
        556, "grid_reflow_enabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        557, "source_control_config", false, decode_sparse_source_control_config_from_decoder, false, false, skip_source_control_config_from_decoder;
        558, "code_source_info", false, decode_sparse_code_source_info_from_decoder, false, false, skip_code_source_info_from_decoder;
        559, "spec_block_type", false, decode_sparse_spec_block_type_from_decoder, false, false, kiwi_skip_uint_value;
        560, "spec_block_content", false, decode_sparse_collaborative_plain_text_from_decoder, false, false, skip_collaborative_plain_text_from_decoder;
        561, "spec_code_block_language", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        562, "spec_block_table_alignment", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        563, "spec_block_indent_level", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        564, "offset_fill_mask_geometry", true, decode_sparse_path_from_decoder, true, false, skip_path_from_decoder;
        565, "placeholder", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        566, "timing_display_unit", false, decode_sparse_variable_timing_display_unit_from_decoder, false, false, kiwi_skip_uint_value;
        567, "disable_jit_dst", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        568, "tools", false, decode_sparse_tools_from_decoder, false, false, skip_tools_from_decoder;
        569, "custom_effects", false, decode_sparse_custom_effects_from_decoder, false, false, skip_custom_effects_from_decoder;
        570, "transform3d", false, decode_sparse_transform3d_from_decoder, false, false, skip_transform3d_from_decoder;
        571, "stroke_data", false, decode_sparse_stroke_data_from_decoder, false, false, skip_stroke_data_from_decoder;
        572, "scene3d", false, decode_sparse_scene3d_from_decoder, false, false, skip_scene3d_from_decoder;
        573, "presentation_outlines", false, decode_sparse_multiplayer_map_from_decoder, false, false, skip_multiplayer_map_from_decoder;
        574, "stack_layout_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        575, "spec_image_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        576, "spec_width", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        577, "spec_height", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        578, "spec_block_table_row_heights", false, decode_sparse_table_row_column_size_map_from_decoder, false, false, skip_table_row_column_size_map_from_decoder;
        579, "spec_block_table_column_widths", false, decode_sparse_table_row_column_size_map_from_decoder, false, false, skip_table_row_column_size_map_from_decoder;
        580, "style_animations", true, decode_sparse_style_animation_from_decoder, true, false, skip_style_animation_from_decoder;
        581, "partial_paste_annotation", false, decode_sparse_partial_paste_annotation_from_decoder, false, false, skip_partial_paste_annotation_from_decoder;
        582, "style_ids_for_animation", true, decode_sparse_style_id_for_animation_from_decoder, true, false, skip_style_id_for_animation_from_decoder;
        583, "backing_animation_preset_id", false, decode_sparse_animation_preset_id_from_decoder, false, false, skip_animation_preset_id_from_decoder;
        584, "placeholder_client_lifecycle_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        585, "placeholder_invalidate_at", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        586, "keyframe_value_ref", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        587, "transform_origin", false, decode_sparse_transform_origin_from_decoder, false, false, skip_transform_origin_from_decoder;
        588, "custom_tool_artifact_ref", false, decode_sparse_custom_tool_artifact_ref_from_decoder, false, false, skip_custom_tool_artifact_ref_from_decoder;
        589, "code_snapshot_layers", false, decode_sparse_code_snapshot_layers_from_decoder, false, false, skip_code_snapshot_layers_from_decoder;
        590, "spec_embed_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_git_repo_ref_provider_from_decoder;
    variants [
        0, "ugit";
        1, "github";
        2, "other";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_git_repo_ref_from_decoder;
    skip_fn skip_git_repo_ref_from_decoder;
    module "Elixir.Figler.Schema.GitRepoRef";
    definition "GitRepoRef";
    fields [
        1, "provider", false, decode_sparse_git_repo_ref_provider_from_decoder, false, false, kiwi_skip_uint_value;
        2, "git_repo", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "git_ref", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_source_control_config_from_decoder;
    skip_fn skip_source_control_config_from_decoder;
    module "Elixir.Figler.Schema.SourceControlConfig";
    definition "SourceControlConfig";
    fields [
        1, "origin", false, decode_sparse_git_repo_ref_from_decoder, false, false, skip_git_repo_ref_from_decoder;
        2, "upstream", false, decode_sparse_git_repo_ref_from_decoder, false, false, skip_git_repo_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_snapshot_from_decoder;
    skip_fn skip_code_snapshot_from_decoder;
    module "Elixir.Figler.Schema.CodeSnapshot";
    definition "CodeSnapshot";
    fields [
        1, "paints", true, decode_sparse_paint_from_decoder, true, false, skip_paint_from_decoder;
        2, "offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        3, "layout_size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        4, "device_pixel_ratio", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        5, "canvas_size", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        6, "state", false, decode_sparse_code_snapshot_state_from_decoder, false, false, kiwi_skip_uint_value;
        7, "invalidated_at", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_output_layer_from_decoder;
    skip_fn skip_code_output_layer_from_decoder;
    module "Elixir.Figler.Schema.CodeOutputLayer";
    definition "CodeOutputLayer";
    fields [
        1, "node", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_snapshot_layers_from_decoder;
    skip_fn skip_code_snapshot_layers_from_decoder;
    module "Elixir.Figler.Schema.CodeSnapshotLayers";
    definition "CodeSnapshotLayers";
    fields [
        1, "state", false, decode_sparse_code_snapshot_state_from_decoder, false, false, kiwi_skip_uint_value;
        2, "invalidated_at", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "layers", true, decode_sparse_code_output_layer_from_decoder, true, false, skip_code_output_layer_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_behavior_data_from_decoder;
    skip_fn skip_code_behavior_data_from_decoder;
    module "Elixir.Figler.Schema.CodeBehaviorData";
    definition "CodeBehaviorData";
    fields [
        1, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "icon", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "node_types", true, kiwi_string_value, true, false, kiwi_skip_string_value;
        4, "category", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "api_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_example_from_decoder;
    skip_fn skip_code_example_from_decoder;
    module "Elixir.Figler.Schema.CodeExample";
    definition "CodeExample";
    fields [
        1, "example_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "code_export_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_used_make_library_from_decoder;
    skip_fn skip_used_make_library_from_decoder;
    module "Elixir.Figler.Schema.UsedMakeLibrary";
    definition "UsedMakeLibrary";
    fields [
        1, "make_library_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cookie_banner_text_from_decoder;
    skip_fn skip_cookie_banner_text_from_decoder;
    module "Elixir.Figler.Schema.CookieBannerText";
    definition "CookieBannerText";
    fields [
        1, "banner_header", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "banner_disclaimer_explicit", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "banner_disclaimer_implicit", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "policy_label", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "accept_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        6, "acknowledge_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        7, "manage_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        8, "reject_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        9, "necessary_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        10, "necessary_description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        11, "analytics_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        12, "analytics_description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        13, "preferences_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        14, "preferences_description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        15, "marketing_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        16, "marketing_description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        17, "save_label", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        18, "trigger_label", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cookie_banner_settings_from_decoder;
    skip_fn skip_cookie_banner_settings_from_decoder;
    module "Elixir.Figler.Schema.CookieBannerSettings";
    definition "CookieBannerSettings";
    fields [
        1, "enabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        2, "component_type", false, decode_sparse_cookie_banner_component_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "x_alignment", false, decode_sparse_cookie_x_alignment_from_decoder, false, false, kiwi_skip_uint_value;
        4, "y_alignment", false, decode_sparse_cookie_y_alignment_from_decoder, false, false, kiwi_skip_uint_value;
        5, "trigger_x_alignment", false, decode_sparse_cookie_x_alignment_from_decoder, false, false, kiwi_skip_uint_value;
        6, "trigger_y_alignment", false, decode_sparse_cookie_y_alignment_from_decoder, false, false, kiwi_skip_uint_value;
        7, "trigger_component_type", false, decode_sparse_trigger_component_type_from_decoder, false, false, kiwi_skip_uint_value;
        8, "policy_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        9, "text", false, decode_sparse_cookie_banner_text_from_decoder, false, false, skip_cookie_banner_text_from_decoder;
        10, "policy_link", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        11, "locale", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_cookie_banner_component_type_from_decoder;
    variants [
        0, "banner";
        1, "modal";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_trigger_component_type_from_decoder;
    variants [
        0, "banner";
        1, "tag";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_cookie_x_alignment_from_decoder;
    variants [
        0, "left";
        1, "center";
        2, "right";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_cookie_y_alignment_from_decoder;
    variants [
        0, "top";
        1, "center";
        2, "bottom";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_responsive_set_settings_from_decoder;
    skip_fn skip_responsive_set_settings_from_decoder;
    module "Elixir.Figler.Schema.ResponsiveSetSettings";
    definition "ResponsiveSetSettings";
    fields [
        1, "title", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "scaling_mode", false, decode_sparse_responsive_scaling_mode_from_decoder, false, false, kiwi_skip_uint_value;
        4, "scaling_min_font_size", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "scaling_max_font_size", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        6, "scaling_min_layout_width", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        7, "scaling_max_layout_width", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        8, "lang", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        9, "favicon_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        10, "social_image_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        11, "google_analytics_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        12, "block_search_indexing", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        13, "custom_code_head_start", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        14, "custom_code_head_end", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        15, "custom_code_body_start", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        16, "custom_code_body_end", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        17, "favicon_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        18, "social_image_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        19, "add_bypass_links", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        20, "ignore_reduced_motion", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        21, "cookie_banner", false, decode_sparse_cookie_banner_settings_from_decoder, false, false, skip_cookie_banner_settings_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_responsive_scaling_mode_from_decoder;
    variants [
        0, "reflow";
        1, "scale";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_selector_from_decoder;
    skip_fn skip_cms_selector_from_decoder;
    module "Elixir.Figler.Schema.CMSSelector";
    definition "CMSSelector";
    fields [
        1, "cms_collection_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "filter_criteria", false, decode_sparse_cms_filter_critera_from_decoder, false, false, skip_cms_filter_critera_from_decoder;
        3, "sorts", true, decode_sparse_cms_selector_sort_from_decoder, true, false, skip_cms_selector_sort_from_decoder;
        4, "limit", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_filter_critera_from_decoder;
    skip_fn skip_cms_filter_critera_from_decoder;
    module "Elixir.Figler.Schema.CMSFilterCritera";
    definition "CMSFilterCritera";
    fields [
        1, "match_type", false, decode_sparse_cms_filter_criteria_match_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "filters", true, decode_sparse_cms_selector_filter_from_decoder, true, false, skip_cms_selector_filter_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_cms_filter_criteria_match_type_from_decoder;
    variants [
        0, "match_all";
        1, "match_any";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_selector_filter_from_decoder;
    skip_fn skip_cms_selector_filter_from_decoder;
    module "Elixir.Figler.Schema.CMSSelectorFilter";
    definition "CMSSelectorFilter";
    fields [
        1, "cms_field_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "op", false, decode_sparse_cms_selector_filter_operator_from_decoder, false, false, kiwi_skip_uint_value;
        3, "comparison_value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_cms_selector_filter_operator_from_decoder;
    variants [
        0, "equals";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_selector_sort_from_decoder;
    skip_fn skip_cms_selector_sort_from_decoder;
    module "Elixir.Figler.Schema.CMSSelectorSort";
    definition "CMSSelectorSort";
    fields [
        1, "cms_field_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "order_by", false, decode_sparse_cms_field_order_by_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_cms_field_order_by_from_decoder;
    variants [
        0, "ascending";
        1, "descending";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_consumption_map_from_decoder;
    skip_fn skip_cms_consumption_map_from_decoder;
    module "Elixir.Figler.Schema.CMSConsumptionMap";
    definition "CMSConsumptionMap";
    fields [
        1, "entries", true, decode_sparse_cms_consumption_map_entry_from_decoder, true, false, skip_cms_consumption_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_consumption_map_entry_from_decoder;
    skip_fn skip_cms_consumption_map_entry_from_decoder;
    module "Elixir.Figler.Schema.CMSConsumptionMapEntry";
    definition "CMSConsumptionMapEntry";
    fields [
        1, "consumption_field", false, decode_sparse_cms_consumption_field_from_decoder, false, false, kiwi_skip_uint_value;
        2, "cms_field_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_cms_consumption_field_from_decoder;
    variants [
        0, "missing";
        1, "text_data";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_rich_text_style_map_from_decoder;
    skip_fn skip_cms_rich_text_style_map_from_decoder;
    module "Elixir.Figler.Schema.CMSRichTextStyleMap";
    definition "CMSRichTextStyleMap";
    fields [
        1, "entries", true, decode_sparse_cms_rich_text_style_entry_from_decoder, true, false, skip_cms_rich_text_style_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_rich_text_style_entry_from_decoder;
    skip_fn skip_cms_rich_text_style_entry_from_decoder;
    module "Elixir.Figler.Schema.CMSRichTextStyleEntry";
    definition "CMSRichTextStyleEntry";
    fields [
        1, "style_class", false, decode_sparse_cms_rich_text_style_class_from_decoder, false, false, kiwi_skip_uint_value;
        2, "text_descriptor", false, decode_sparse_cms_rich_text_descriptor_from_decoder, false, false, skip_cms_rich_text_descriptor_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_cms_rich_text_style_class_from_decoder;
    variants [
        0, "heading1";
        1, "heading2";
        2, "heading3";
        3, "heading4";
        4, "heading5";
        5, "heading6";
        6, "paragraph";
        7, "link";
        8, "blockquote";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_rich_text_descriptor_from_decoder;
    skip_fn skip_cms_rich_text_descriptor_from_decoder;
    module "Elixir.Figler.Schema.CMSRichTextDescriptor";
    definition "CMSRichTextDescriptor";
    fields [
        1, "text_style_id", false, decode_sparse_style_id_from_decoder, false, false, skip_style_id_from_decoder;
        2, "font_name_variants", true, decode_sparse_font_name_from_decoder, true, false, skip_font_name_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_repeater_cms_override_data_from_decoder;
    skip_fn skip_repeater_cms_override_data_from_decoder;
    module "Elixir.Figler.Schema.RepeaterCmsOverrideData";
    definition "RepeaterCmsOverrideData";
    fields [
        1, "overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_repeater_override_data_from_decoder;
    skip_fn skip_repeater_override_data_from_decoder;
    module "Elixir.Figler.Schema.RepeaterOverrideData";
    definition "RepeaterOverrideData";
    fields [
        1, "parent_index_overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_repeater_symbol_override_data_from_decoder;
    skip_fn skip_repeater_symbol_override_data_from_decoder;
    module "Elixir.Figler.Schema.RepeaterSymbolOverrideData";
    definition "RepeaterSymbolOverrideData";
    fields [
        1, "overrides_by_position", true, decode_sparse_repeater_position_overrides_from_decoder, true, false, skip_repeater_position_overrides_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_repeater_position_overrides_from_decoder;
    skip_fn skip_repeater_position_overrides_from_decoder;
    module "Elixir.Figler.Schema.RepeaterPositionOverrides";
    definition "RepeaterPositionOverrides";
    fields [
        1, "position", false, decode_sparse_parent_index_from_decoder, false, false, skip_parent_index_from_decoder;
        2, "overrides", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_inherited_variables_data_from_decoder;
    skip_fn skip_inherited_variables_data_from_decoder;
    module "Elixir.Figler.Schema.InheritedVariablesData";
    definition "InheritedVariablesData";
    fields [
        1, "variable_ids", true, decode_sparse_inherited_variable_entry_from_decoder, true, false, skip_inherited_variable_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_inherited_variable_entry_from_decoder;
    skip_fn skip_inherited_variable_entry_from_decoder;
    module "Elixir.Figler.Schema.InheritedVariableEntry";
    definition "InheritedVariableEntry";
    fields [
        1, "variable_id", false, decode_sparse_variable_id_from_decoder, false, false, skip_variable_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_hub_file_attribution_from_decoder;
    skip_fn skip_hub_file_attribution_from_decoder;
    module "Elixir.Figler.Schema.HubFileAttribution";
    definition "HubFileAttribution";
    fields [
        1, "hub_file_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "hub_file_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_data_from_decoder;
    skip_fn skip_managed_string_data_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringData";
    definition "ManagedStringData";
    fields [
        1, "key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "context", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "locale", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "content", false, decode_sparse_managed_string_node_from_decoder, false, false, skip_managed_string_node_from_decoder;
        5, "content_schema", false, decode_sparse_managed_string_content_schema_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_managed_string_content_schema_from_decoder;
    variants [
        0, "v0";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_managed_string_node_type_from_decoder;
    variants [
        0, "text";
        1, "concatenate";
        2, "plural";
        3, "placeholder";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_node_from_decoder;
    skip_fn skip_managed_string_node_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringNode";
    definition "ManagedStringNode";
    fields [
        1, "type", false, decode_sparse_managed_string_node_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "text_node_data", false, decode_sparse_managed_string_text_node_data_from_decoder, false, false, skip_managed_string_text_node_data_from_decoder;
        3, "concatenate_node_data", false, decode_sparse_managed_string_concatenate_ast_node_data_from_decoder, false, false, skip_managed_string_concatenate_ast_node_data_from_decoder;
        4, "plural_node_data", false, decode_sparse_managed_string_plural_ast_node_data_from_decoder, false, false, skip_managed_string_plural_ast_node_data_from_decoder;
        5, "placeholder_node_data", false, decode_sparse_managed_string_placeholder_ast_node_data_from_decoder, false, false, skip_managed_string_placeholder_ast_node_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_text_node_data_from_decoder;
    skip_fn skip_managed_string_text_node_data_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringTextNodeData";
    definition "ManagedStringTextNodeData";
    fields [
        1, "value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_concatenate_ast_node_data_from_decoder;
    skip_fn skip_managed_string_concatenate_ast_node_data_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringConcatenateAstNodeData";
    definition "ManagedStringConcatenateAstNodeData";
    fields [
        1, "values", true, decode_sparse_managed_string_node_from_decoder, true, false, skip_managed_string_node_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_managed_string_plural_type_from_decoder;
    variants [
        0, "zero";
        1, "one";
        2, "two";
        3, "few";
        4, "many";
        5, "other";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_plural_ast_node_data_from_decoder;
    skip_fn skip_managed_string_plural_ast_node_data_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringPluralAstNodeData";
    definition "ManagedStringPluralAstNodeData";
    fields [
        1, "identifier", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "conditions", true, decode_sparse_managed_string_plural_type_map_entry_from_decoder, true, false, skip_managed_string_plural_type_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_plural_type_map_entry_from_decoder;
    skip_fn skip_managed_string_plural_type_map_entry_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringPluralTypeMapEntry";
    definition "ManagedStringPluralTypeMapEntry";
    fields [
        1, "key", false, decode_sparse_managed_string_plural_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "value", false, decode_sparse_managed_string_node_from_decoder, false, false, skip_managed_string_node_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_managed_string_format_type_from_decoder;
    variants [
        0, "text";
        1, "date";
        2, "time";
        3, "number";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_placeholder_ast_node_data_from_decoder;
    skip_fn skip_managed_string_placeholder_ast_node_data_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringPlaceholderAstNodeData";
    definition "ManagedStringPlaceholderAstNodeData";
    fields [
        1, "identifier", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "format_type", false, decode_sparse_managed_string_format_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "format_pattern", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cooper_revert_data_from_decoder;
    skip_fn skip_cooper_revert_data_from_decoder;
    module "Elixir.Figler.Schema.CooperRevertData";
    definition "CooperRevertData";
    fields [
        1, "original_values", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_video_playback_from_decoder;
    skip_fn skip_video_playback_from_decoder;
    module "Elixir.Figler.Schema.VideoPlayback";
    definition "VideoPlayback";
    fields [
        1, "autoplay", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        2, "media_loop", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        3, "muted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        4, "show_controls", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "start_time_ms", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        6, "end_time_ms", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_media_action_from_decoder;
    variants [
        0, "play";
        1, "pause";
        2, "toggle_play_pause";
        3, "mute";
        4, "unmute";
        5, "toggle_mute_unmute";
        6, "skip_forward";
        7, "skip_backward";
        8, "skip_to";
        9, "set_playback_rate";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_animation_timeline_action_from_decoder;
    variants [
        0, "play";
        1, "pause";
        2, "toggle_play_pause";
        3, "set_playhead";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_widget_hover_style_from_decoder;
    skip_fn skip_widget_hover_style_from_decoder;
    module "Elixir.Figler.Schema.WidgetHoverStyle";
    definition "WidgetHoverStyle";
    fields [
        1, "fill_paints", true, decode_sparse_paint_from_decoder, true, false, skip_paint_from_decoder;
        2, "stroke_paints", true, decode_sparse_paint_from_decoder, true, false, skip_paint_from_decoder;
        3, "opacity", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "are_fill_paints_set", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "are_stroke_paints_set", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        6, "is_opacity_set", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_widget_derived_subtree_cursor_from_decoder;
    skip_fn skip_widget_derived_subtree_cursor_from_decoder;
    module "Elixir.Figler.Schema.WidgetDerivedSubtreeCursor";
    definition "WidgetDerivedSubtreeCursor";
    fields [
        1, "session_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "counter", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_multiplayer_map_from_decoder;
    skip_fn skip_multiplayer_map_from_decoder;
    module "Elixir.Figler.Schema.MultiplayerMap";
    definition "MultiplayerMap";
    fields [
        1, "entries", true, decode_sparse_multiplayer_map_entry_from_decoder, true, false, skip_multiplayer_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_multiplayer_map_entry_from_decoder;
    skip_fn skip_multiplayer_map_entry_from_decoder;
    module "Elixir.Figler.Schema.MultiplayerMapEntry";
    definition "MultiplayerMapEntry";
    fields [
        1, "key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_data_map_from_decoder;
    skip_fn skip_variable_data_map_from_decoder;
    module "Elixir.Figler.Schema.VariableDataMap";
    definition "VariableDataMap";
    fields [
        1, "entries", true, decode_sparse_variable_data_map_entry_from_decoder, true, false, skip_variable_data_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_data_map_entry_from_decoder;
    skip_fn skip_variable_data_map_entry_from_decoder;
    module "Elixir.Figler.Schema.VariableDataMapEntry";
    definition "VariableDataMapEntry";
    fields [
        1, "node_field", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "variable_data", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        3, "variable_field", false, decode_sparse_variable_field_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_variable_field_from_decoder;
    variants [
        0, "missing";
        1, "corner_radius";
        2, "paragraph_spacing";
        3, "paragraph_indent";
        4, "stroke_weight";
        5, "stack_spacing";
        6, "stack_padding_left";
        7, "stack_padding_top";
        8, "stack_padding_right";
        9, "stack_padding_bottom";
        10, "visible";
        11, "text_data";
        12, "width";
        13, "height";
        14, "rectangle_top_left_corner_radius";
        15, "rectangle_top_right_corner_radius";
        16, "rectangle_bottom_left_corner_radius";
        17, "rectangle_bottom_right_corner_radius";
        18, "border_top_weight";
        19, "border_bottom_weight";
        20, "border_left_weight";
        21, "border_right_weight";
        22, "variant_properties";
        23, "stack_counter_spacing";
        24, "min_width";
        25, "max_width";
        26, "min_height";
        27, "max_height";
        28, "font_family";
        29, "font_style";
        30, "font_variations";
        31, "opacity";
        32, "font_size";
        34, "letter_spacing";
        36, "line_height";
        37, "overridden_symbol_id";
        38, "hyperlink";
        39, "cms_serialized_rich_text_data";
        40, "slot_content_id";
        41, "grid_row_gap";
        42, "grid_column_gap";
        43, "x_position";
        44, "y_position";
        45, "rotation";
        46, "motion_translation_x";
        47, "motion_translation_y";
        48, "motion_rotation";
        49, "motion_scale_x";
        50, "motion_scale_y";
        51, "motion_shear";
        52, "scroll_offset_x";
        53, "scroll_offset_y";
        54, "path_trim_start";
        55, "path_trim_end";
        56, "dissolve_progress";
        57, "easing_data";
        58, "media_current_time";
        59, "transform_3_d_perspective";
        60, "transform_3_d_translation_z";
        61, "transform_3_d_rotation_x";
        62, "transform_3_d_rotation_y";
        63, "transform_3_d_rotation_z";
        64, "polygon_count";
        65, "arc_data_starting_angle";
        66, "arc_data_ending_angle";
        67, "arc_data_inner_radius";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_mode_by_set_map_from_decoder;
    skip_fn skip_variable_mode_by_set_map_from_decoder;
    module "Elixir.Figler.Schema.VariableModeBySetMap";
    definition "VariableModeBySetMap";
    fields [
        1, "entries", true, decode_sparse_variable_mode_by_set_map_entry_from_decoder, true, false, skip_variable_mode_by_set_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_mode_by_set_map_entry_from_decoder;
    skip_fn skip_variable_mode_by_set_map_entry_from_decoder;
    module "Elixir.Figler.Schema.VariableModeBySetMapEntry";
    definition "VariableModeBySetMapEntry";
    fields [
        1, "variable_set_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
        2, "variable_mode_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "variable_set_extension_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_syntax_map_from_decoder;
    skip_fn skip_code_syntax_map_from_decoder;
    module "Elixir.Figler.Schema.CodeSyntaxMap";
    definition "CodeSyntaxMap";
    fields [
        1, "entries", true, decode_sparse_code_syntax_map_entry_from_decoder, true, false, skip_code_syntax_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_syntax_map_entry_from_decoder;
    skip_fn skip_code_syntax_map_entry_from_decoder;
    module "Elixir.Figler.Schema.CodeSyntaxMapEntry";
    definition "CodeSyntaxMapEntry";
    fields [
        1, "platform", false, decode_sparse_code_syntax_platform_from_decoder, false, false, kiwi_skip_uint_value;
        2, "value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_table_merged_cell_map_from_decoder;
    skip_fn skip_table_merged_cell_map_from_decoder;
    module "Elixir.Figler.Schema.TableMergedCellMap";
    definition "TableMergedCellMap";
    fields [
        1, "entries", true, decode_sparse_table_merged_cell_map_entry_from_decoder, true, false, skip_table_merged_cell_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_table_merged_cell_map_entry_from_decoder;
    skip_fn skip_table_merged_cell_map_entry_from_decoder;
    module "Elixir.Figler.Schema.TableMergedCellMapEntry";
    definition "TableMergedCellMapEntry";
    fields [
        1, "row_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "col_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "row_span", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        4, "col_span", false, kiwi_int_value, false, false, kiwi_skip_int_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_table_row_column_position_map_from_decoder;
    skip_fn skip_table_row_column_position_map_from_decoder;
    module "Elixir.Figler.Schema.TableRowColumnPositionMap";
    definition "TableRowColumnPositionMap";
    fields [
        1, "entries", true, decode_sparse_table_row_column_position_map_entry_from_decoder, true, false, skip_table_row_column_position_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_table_row_column_position_map_entry_from_decoder;
    skip_fn skip_table_row_column_position_map_entry_from_decoder;
    module "Elixir.Figler.Schema.TableRowColumnPositionMapEntry";
    definition "TableRowColumnPositionMapEntry";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "position", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_guid_position_map_from_decoder;
    skip_fn skip_guid_position_map_from_decoder;
    module "Elixir.Figler.Schema.GUIDPositionMap";
    definition "GUIDPositionMap";
    fields [
        1, "entries", true, decode_sparse_guid_position_map_entry_from_decoder, true, false, skip_guid_position_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_guid_position_map_entry_from_decoder;
    skip_fn skip_guid_position_map_entry_from_decoder;
    module "Elixir.Figler.Schema.GUIDPositionMapEntry";
    definition "GUIDPositionMapEntry";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "position", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_guid_grid_track_size_map_from_decoder;
    skip_fn skip_guid_grid_track_size_map_from_decoder;
    module "Elixir.Figler.Schema.GUIDGridTrackSizeMap";
    definition "GUIDGridTrackSizeMap";
    fields [
        1, "entries", true, decode_sparse_guid_grid_track_size_map_entry_from_decoder, true, false, skip_guid_grid_track_size_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_guid_grid_track_size_map_entry_from_decoder;
    skip_fn skip_guid_grid_track_size_map_entry_from_decoder;
    module "Elixir.Figler.Schema.GUIDGridTrackSizeMapEntry";
    definition "GUIDGridTrackSizeMapEntry";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "track_size", false, decode_sparse_grid_track_size_from_decoder, false, false, skip_grid_track_size_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_object_animation_list_from_decoder;
    skip_fn skip_object_animation_list_from_decoder;
    module "Elixir.Figler.Schema.ObjectAnimationList";
    definition "ObjectAnimationList";
    fields [
        1, "entries", true, decode_sparse_object_animation_list_item_from_decoder, true, false, skip_object_animation_list_item_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_object_animation_list_item_from_decoder;
    skip_fn skip_object_animation_list_item_from_decoder;
    module "Elixir.Figler.Schema.ObjectAnimationListItem";
    definition "ObjectAnimationListItem";
    fields [
        1, "target_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "animation", false, decode_sparse_prototype_action_from_decoder, false, false, skip_prototype_action_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_grid_track_size_from_decoder;
    skip_fn skip_grid_track_size_from_decoder;
    module "Elixir.Figler.Schema.GridTrackSize";
    definition "GridTrackSize";
    fields [
        1, "min_sizing", false, decode_sparse_grid_track_sizing_function_from_decoder, false, false, skip_grid_track_sizing_function_from_decoder;
        2, "max_sizing", false, decode_sparse_grid_track_sizing_function_from_decoder, false, false, skip_grid_track_sizing_function_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_grid_track_sizing_function_from_decoder;
    skip_fn skip_grid_track_sizing_function_from_decoder;
    module "Elixir.Figler.Schema.GridTrackSizingFunction";
    definition "GridTrackSizingFunction";
    fields [
        1, "type", false, decode_sparse_grid_track_sizing_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "value", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_grid_track_sizing_type_from_decoder;
    variants [
        0, "flex";
        1, "fixed";
        2, "hug";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_table_row_column_size_map_from_decoder;
    skip_fn skip_table_row_column_size_map_from_decoder;
    module "Elixir.Figler.Schema.TableRowColumnSizeMap";
    definition "TableRowColumnSizeMap";
    fields [
        1, "entries", true, decode_sparse_table_row_column_size_map_entry_from_decoder, true, false, skip_table_row_column_size_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_table_row_column_size_map_entry_from_decoder;
    skip_fn skip_table_row_column_size_map_entry_from_decoder;
    module "Elixir.Figler.Schema.TableRowColumnSizeMapEntry";
    definition "TableRowColumnSizeMapEntry";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "size", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_agenda_position_map_from_decoder;
    skip_fn skip_agenda_position_map_from_decoder;
    module "Elixir.Figler.Schema.AgendaPositionMap";
    definition "AgendaPositionMap";
    fields [
        1, "entries", true, decode_sparse_agenda_position_map_entry_from_decoder, true, false, skip_agenda_position_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_agenda_position_map_entry_from_decoder;
    skip_fn skip_agenda_position_map_entry_from_decoder;
    module "Elixir.Figler.Schema.AgendaPositionMapEntry";
    definition "AgendaPositionMapEntry";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "position", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_agenda_item_type_from_decoder;
    variants [
        0, "node";
        1, "block";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_agenda_metadata_map_from_decoder;
    skip_fn skip_agenda_metadata_map_from_decoder;
    module "Elixir.Figler.Schema.AgendaMetadataMap";
    definition "AgendaMetadataMap";
    fields [
        1, "entries", true, decode_sparse_agenda_metadata_map_entry_from_decoder, true, false, skip_agenda_metadata_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_agenda_metadata_map_entry_from_decoder;
    skip_fn skip_agenda_metadata_map_entry_from_decoder;
    module "Elixir.Figler.Schema.AgendaMetadataMapEntry";
    definition "AgendaMetadataMapEntry";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "data", false, decode_sparse_agenda_metadata_from_decoder, false, false, skip_agenda_metadata_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_agenda_metadata_from_decoder;
    skip_fn skip_agenda_metadata_from_decoder;
    module "Elixir.Figler.Schema.AgendaMetadata";
    definition "AgendaMetadata";
    fields [
        1, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "type", false, decode_sparse_agenda_item_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "target_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "timer_info", false, decode_sparse_agenda_timer_info_from_decoder, false, false, skip_agenda_timer_info_from_decoder;
        5, "vote_info", false, decode_sparse_agenda_vote_info_from_decoder, false, false, skip_agenda_vote_info_from_decoder;
        6, "music_info", false, decode_sparse_agenda_music_info_from_decoder, false, false, skip_agenda_music_info_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_agenda_timer_info_from_decoder;
    skip_fn skip_agenda_timer_info_from_decoder;
    module "Elixir.Figler.Schema.AgendaTimerInfo";
    definition "AgendaTimerInfo";
    fields [
        1, "timer_length", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_agenda_vote_info_from_decoder;
    skip_fn skip_agenda_vote_info_from_decoder;
    module "Elixir.Figler.Schema.AgendaVoteInfo";
    definition "AgendaVoteInfo";
    fields [
        1, "vote_count", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_agenda_music_info_from_decoder;
    skip_fn skip_agenda_music_info_from_decoder;
    module "Elixir.Figler.Schema.AgendaMusicInfo";
    definition "AgendaMusicInfo";
    fields [
        1, "song_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "start_time_ms", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_diagram_layout_rule_type_from_decoder;
    variants [
        0, "none";
        1, "tree";
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_diagram_parent_index_from_decoder;
    module "Elixir.Figler.Schema.DiagramParentIndex";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder;
        2, "position", false, kiwi_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_diagram_layout_paused_from_decoder;
    variants [
        0, "no";
        1, "yes";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_component_prop_ref_from_decoder;
    skip_fn skip_component_prop_ref_from_decoder;
    module "Elixir.Figler.Schema.ComponentPropRef";
    definition "ComponentPropRef";
    fields [
        1, "node_field", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "zombie_fallback_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "component_prop_node_field", false, decode_sparse_component_prop_node_field_from_decoder, false, false, kiwi_skip_uint_value;
        5, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_component_prop_node_field_from_decoder;
    variants [
        0, "visible";
        1, "text_data";
        2, "overridden_symbol_id";
        3, "inherit_fill_style_id";
        4, "slot_content_id";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_component_prop_assignment_from_decoder;
    skip_fn skip_component_prop_assignment_from_decoder;
    module "Elixir.Figler.Schema.ComponentPropAssignment";
    definition "ComponentPropAssignment";
    fields [
        1, "def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "value", false, decode_sparse_component_prop_value_from_decoder, false, false, skip_component_prop_value_from_decoder;
        3, "var_value", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        4, "legacy_derived_text_data", false, decode_sparse_derived_text_data_from_decoder, false, false, skip_derived_text_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_component_prop_def_from_decoder;
    skip_fn skip_component_prop_def_from_decoder;
    module "Elixir.Figler.Schema.ComponentPropDef";
    definition "ComponentPropDef";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "initial_value", false, decode_sparse_component_prop_value_from_decoder, false, false, skip_component_prop_value_from_decoder;
        4, "sort_position", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "parent_prop_def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        6, "type", false, decode_sparse_component_prop_type_from_decoder, false, false, kiwi_skip_uint_value;
        7, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        8, "preferred_values", false, decode_sparse_component_prop_preferred_values_from_decoder, false, false, skip_component_prop_preferred_values_from_decoder;
        9, "var_value", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        10, "parameter_config", false, decode_sparse_parameter_config_from_decoder, false, false, skip_parameter_config_from_decoder;
        11, "description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        12, "slot_prop_config", false, decode_sparse_slot_prop_config_from_decoder, false, false, skip_slot_prop_config_from_decoder;
        13, "color_array_config", false, decode_sparse_color_array_config_from_decoder, false, false, skip_color_array_config_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_component_prop_value_from_decoder;
    skip_fn skip_component_prop_value_from_decoder;
    module "Elixir.Figler.Schema.ComponentPropValue";
    definition "ComponentPropValue";
    fields [
        1, "bool_value", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        2, "text_value", false, decode_sparse_text_data_from_decoder, false, false, skip_text_data_from_decoder;
        3, "guid_value", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "float_value", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "easing_data", false, decode_sparse_easing_data_from_decoder, false, false, skip_easing_data_from_decoder;
        6, "vector_value", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        7, "line_value", false, decode_sparse_line_from_decoder, false, false, skip_line_from_decoder;
        8, "circle_value", false, decode_sparse_circle_from_decoder, false, false, skip_circle_from_decoder;
        9, "rotation3_d_value", false, decode_sparse_rotation3_d_from_decoder, false, false, skip_rotation3_d_from_decoder;
        10, "circle_point_value", false, decode_sparse_circle_point_from_decoder, false, false, skip_circle_point_from_decoder;
        11, "gradient_value", false, decode_sparse_gradient_from_decoder, false, false, skip_gradient_from_decoder;
        12, "color_point_value", false, decode_sparse_color_point_from_decoder, false, false, skip_color_point_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_timeline_data_from_decoder;
    skip_fn skip_timeline_data_from_decoder;
    module "Elixir.Figler.Schema.TimelineData";
    definition "TimelineData";
    fields [
        1, "duration_us", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        2, "default_timeline", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        3, "parent_timeline_def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "playback_style", false, decode_sparse_playback_style_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_timeline_definitions_map_from_decoder;
    skip_fn skip_timeline_definitions_map_from_decoder;
    module "Elixir.Figler.Schema.TimelineDefinitionsMap";
    definition "TimelineDefinitionsMap";
    fields [
        1, "entries", true, decode_sparse_timeline_definitions_map_entry_from_decoder, true, false, skip_timeline_definitions_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_timeline_definitions_map_entry_from_decoder;
    skip_fn skip_timeline_definitions_map_entry_from_decoder;
    module "Elixir.Figler.Schema.TimelineDefinitionsMapEntry";
    definition "TimelineDefinitionsMapEntry";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "data", false, decode_sparse_timeline_data_from_decoder, false, false, skip_timeline_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_timeline_assignment_key_from_decoder;
    skip_fn skip_timeline_assignment_key_from_decoder;
    module "Elixir.Figler.Schema.TimelineAssignmentKey";
    definition "TimelineAssignmentKey";
    fields [
        1, "assigned_timeline_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "containing_timeline_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_timeline_binding_data_from_decoder;
    skip_fn skip_timeline_binding_data_from_decoder;
    module "Elixir.Figler.Schema.TimelineBindingData";
    definition "TimelineBindingData";
    fields [
        1, "offset_us", false, kiwi_int64_value, false, false, kiwi_skip_int64_value;
        2, "disabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_timeline_assignments_map_from_decoder;
    skip_fn skip_timeline_assignments_map_from_decoder;
    module "Elixir.Figler.Schema.TimelineAssignmentsMap";
    definition "TimelineAssignmentsMap";
    fields [
        1, "entries", true, decode_sparse_timeline_assignments_map_entry_from_decoder, true, false, skip_timeline_assignments_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_timeline_assignments_map_entry_from_decoder;
    skip_fn skip_timeline_assignments_map_entry_from_decoder;
    module "Elixir.Figler.Schema.TimelineAssignmentsMapEntry";
    definition "TimelineAssignmentsMapEntry";
    fields [
        1, "key", false, decode_sparse_timeline_assignment_key_from_decoder, false, false, skip_timeline_assignment_key_from_decoder;
        2, "value", false, decode_sparse_timeline_binding_data_from_decoder, false, false, skip_timeline_binding_data_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_component_prop_type_from_decoder;
    variants [
        0, "bool";
        1, "text";
        2, "color";
        3, "instance_swap";
        4, "variant";
        5, "number";
        6, "image";
        7, "slot";
        8, "easing";
        9, "color_array";
        10, "vector";
        11, "line";
        12, "circle";
        13, "rotation_3_d";
        14, "circle_point";
        15, "gradient";
        16, "color_point";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_component_prop_preferred_values_from_decoder;
    skip_fn skip_component_prop_preferred_values_from_decoder;
    module "Elixir.Figler.Schema.ComponentPropPreferredValues";
    definition "ComponentPropPreferredValues";
    fields [
        1, "string_values", true, kiwi_string_value, true, false, kiwi_skip_string_value;
        2, "instance_swap_values", true, decode_sparse_instance_swap_preferred_value_from_decoder, true, false, skip_instance_swap_preferred_value_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_parameter_config_from_decoder;
    skip_fn skip_parameter_config_from_decoder;
    module "Elixir.Figler.Schema.ParameterConfig";
    definition "ParameterConfig";
    fields [
        1, "number_prop_config", false, decode_sparse_number_prop_config_from_decoder, false, false, skip_number_prop_config_from_decoder;
        2, "control", false, decode_sparse_parameter_config_control_from_decoder, false, false, kiwi_skip_uint_value;
        3, "slider_config", false, decode_sparse_slider_config_from_decoder, false, false, skip_slider_config_from_decoder;
        4, "label", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        5, "input_config", false, decode_sparse_input_config_from_decoder, false, false, skip_input_config_from_decoder;
        6, "select_config", false, decode_sparse_select_config_from_decoder, false, false, skip_select_config_from_decoder;
        7, "point_config", false, decode_sparse_point_config_from_decoder, false, false, skip_point_config_from_decoder;
        8, "line_config", false, decode_sparse_line_config_from_decoder, false, false, skip_line_config_from_decoder;
        9, "point_radius_config", false, decode_sparse_point_radius_config_from_decoder, false, false, skip_point_radius_config_from_decoder;
        10, "rotation3_d_config", false, decode_sparse_rotation3_d_config_from_decoder, false, false, skip_rotation3_d_config_from_decoder;
        11, "circle_point_config", false, decode_sparse_circle_point_config_from_decoder, false, false, skip_circle_point_config_from_decoder;
        12, "color_point_config", false, decode_sparse_color_point_config_from_decoder, false, false, skip_color_point_config_from_decoder;
        13, "show_divider_above", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_parameter_config_control_from_decoder;
    variants [
        0, "default";
        1, "slider";
        2, "input";
        3, "select";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_input_config_from_decoder;
    skip_fn skip_input_config_from_decoder;
    module "Elixir.Figler.Schema.InputConfig";
    definition "InputConfig";
    fields [
        1, "unit", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        2, "min", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        3, "max", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_slider_config_from_decoder;
    skip_fn skip_slider_config_from_decoder;
    module "Elixir.Figler.Schema.SliderConfig";
    definition "SliderConfig";
    fields [
        1, "min", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        2, "max", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        3, "step", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        4, "unit", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_point_mode_from_decoder;
    variants [
        0, "canvas_and_ui";
        1, "canvas";
        2, "ui";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_point_config_from_decoder;
    skip_fn skip_point_config_from_decoder;
    module "Elixir.Figler.Schema.PointConfig";
    definition "PointConfig";
    fields [
        1, "mode", false, decode_sparse_point_mode_from_decoder, false, false, kiwi_skip_uint_value;
        2, "unit", false, decode_sparse_number_units_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_line_from_decoder;
    skip_fn skip_line_from_decoder;
    module "Elixir.Figler.Schema.Line";
    definition "Line";
    fields [
        1, "a", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        2, "b", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_line_config_from_decoder;
    skip_fn skip_line_config_from_decoder;
    module "Elixir.Figler.Schema.LineConfig";
    definition "LineConfig";
    fields [
        1, "mode", false, decode_sparse_point_mode_from_decoder, false, false, kiwi_skip_uint_value;
        2, "unit", false, decode_sparse_number_units_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_circle_from_decoder;
    skip_fn skip_circle_from_decoder;
    module "Elixir.Figler.Schema.Circle";
    definition "Circle";
    fields [
        1, "center", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        2, "radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_point_radius_config_from_decoder;
    skip_fn skip_point_radius_config_from_decoder;
    module "Elixir.Figler.Schema.PointRadiusConfig";
    definition "PointRadiusConfig";
    fields [
        1, "mode", false, decode_sparse_point_mode_from_decoder, false, false, kiwi_skip_uint_value;
        2, "position_unit", false, decode_sparse_number_units_from_decoder, false, false, kiwi_skip_uint_value;
        3, "radius_unit", false, decode_sparse_number_units_from_decoder, false, false, kiwi_skip_uint_value;
        4, "min_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "max_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_rotation3_d_from_decoder;
    skip_fn skip_rotation3_d_from_decoder;
    module "Elixir.Figler.Schema.Rotation3D";
    definition "Rotation3D";
    fields [
        1, "x", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "y", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "z", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "translate_z", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_rotation3_d_config_from_decoder;
    skip_fn skip_rotation3_d_config_from_decoder;
    module "Elixir.Figler.Schema.Rotation3DConfig";
    definition "Rotation3DConfig";
    fields [
        1, "mode", false, decode_sparse_point_mode_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_circle_point_from_decoder;
    skip_fn skip_circle_point_from_decoder;
    module "Elixir.Figler.Schema.CirclePoint";
    definition "CirclePoint";
    fields [
        1, "center", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        2, "radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "angle", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_circle_point_config_from_decoder;
    skip_fn skip_circle_point_config_from_decoder;
    module "Elixir.Figler.Schema.CirclePointConfig";
    definition "CirclePointConfig";
    fields [
        1, "mode", false, decode_sparse_point_mode_from_decoder, false, false, kiwi_skip_uint_value;
        2, "position_unit", false, decode_sparse_number_units_from_decoder, false, false, kiwi_skip_uint_value;
        3, "radius_unit", false, decode_sparse_number_units_from_decoder, false, false, kiwi_skip_uint_value;
        4, "min_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "max_radius", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_color_point_from_decoder;
    skip_fn skip_color_point_from_decoder;
    module "Elixir.Figler.Schema.ColorPoint";
    definition "ColorPoint";
    fields [
        1, "point", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        2, "color", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_color_point_config_from_decoder;
    skip_fn skip_color_point_config_from_decoder;
    module "Elixir.Figler.Schema.ColorPointConfig";
    definition "ColorPointConfig";
    fields [
        1, "mode", false, decode_sparse_point_mode_from_decoder, false, false, kiwi_skip_uint_value;
        2, "unit", false, decode_sparse_number_units_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_gradient_from_decoder;
    skip_fn skip_gradient_from_decoder;
    module "Elixir.Figler.Schema.Gradient";
    definition "Gradient";
    fields [
        1, "stops", true, decode_sparse_gradient_stop_from_decoder, true, false, skip_gradient_stop_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_gradient_stop_from_decoder;
    skip_fn skip_gradient_stop_from_decoder;
    module "Elixir.Figler.Schema.GradientStop";
    definition "GradientStop";
    fields [
        1, "position", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "color", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_select_option_from_decoder;
    skip_fn skip_select_option_from_decoder;
    module "Elixir.Figler.Schema.SelectOption";
    definition "SelectOption";
    fields [
        1, "value", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        2, "label", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_select_config_from_decoder;
    skip_fn skip_select_config_from_decoder;
    module "Elixir.Figler.Schema.SelectConfig";
    definition "SelectConfig";
    fields [
        1, "options", true, decode_sparse_select_option_from_decoder, true, false, skip_select_option_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_color_array_config_from_decoder;
    skip_fn skip_color_array_config_from_decoder;
    module "Elixir.Figler.Schema.ColorArrayConfig";
    definition "ColorArrayConfig";
    fields [
        1, "min_length", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "max_length", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_slot_prop_config_from_decoder;
    skip_fn skip_slot_prop_config_from_decoder;
    module "Elixir.Figler.Schema.SlotPropConfig";
    definition "SlotPropConfig";
    fields [
        1, "stretch_child_on_insert", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        2, "display_by_default", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        3, "min_children", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        4, "max_children", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        5, "allow_preferred_values_only", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_number_prop_config_from_decoder;
    skip_fn skip_number_prop_config_from_decoder;
    module "Elixir.Figler.Schema.NumberPropConfig";
    definition "NumberPropConfig";
    fields [
        1, "control", false, decode_sparse_parameter_config_control_from_decoder, false, false, kiwi_skip_uint_value;
        2, "min", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        3, "max", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        4, "step", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_instance_swap_preferred_value_from_decoder;
    skip_fn skip_instance_swap_preferred_value_from_decoder;
    module "Elixir.Figler.Schema.InstanceSwapPreferredValue";
    definition "InstanceSwapPreferredValue";
    fields [
        1, "type", false, decode_sparse_instance_swap_preferred_value_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_instance_swap_preferred_value_type_from_decoder;
    variants [
        0, "component";
        1, "state_group";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_widget_event_from_decoder;
    variants [
        0, "mouse_down";
        1, "click";
        2, "text_edit_end";
        3, "attached_stickables_changed";
        4, "stuck_status_changed";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_widget_input_behavior_from_decoder;
    variants [
        0, "wrap";
        1, "truncate";
        2, "multiline";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_widget_metadata_from_decoder;
    skip_fn skip_widget_metadata_from_decoder;
    module "Elixir.Figler.Schema.WidgetMetadata";
    definition "WidgetMetadata";
    fields [
        1, "plugin_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "plugin_version_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "widget_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "is_resizable", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "is_rotatable", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_widget_property_menu_item_type_from_decoder;
    variants [
        0, "action";
        1, "separator";
        2, "color";
        3, "dropdown";
        4, "color_selector";
        5, "toggle";
        6, "link";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_widget_property_menu_selector_option_from_decoder;
    skip_fn skip_widget_property_menu_selector_option_from_decoder;
    module "Elixir.Figler.Schema.WidgetPropertyMenuSelectorOption";
    definition "WidgetPropertyMenuSelectorOption";
    fields [
        1, "option", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "tooltip", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_widget_input_text_node_type_from_decoder;
    variants [
        0, "widget_controlled";
        1, "rich_text";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_widget_property_menu_item_from_decoder;
    skip_fn skip_widget_property_menu_item_from_decoder;
    module "Elixir.Figler.Schema.WidgetPropertyMenuItem";
    definition "WidgetPropertyMenuItem";
    fields [
        1, "property_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "tooltip", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "item_type", false, decode_sparse_widget_property_menu_item_type_from_decoder, false, false, kiwi_skip_uint_value;
        4, "icon", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "options", true, decode_sparse_widget_property_menu_selector_option_from_decoder, true, false, skip_widget_property_menu_selector_option_from_decoder;
        6, "selected_option", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        7, "is_toggled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        8, "href", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        9, "allow_custom_color", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_code_block_language_from_decoder;
    variants [
        0, "typescript";
        1, "cpp";
        2, "ruby";
        3, "css";
        4, "javascript";
        5, "html";
        6, "json";
        7, "graphql";
        8, "python";
        9, "go";
        10, "sql";
        11, "swift";
        12, "kotlin";
        13, "rust";
        14, "bash";
        15, "plaintext";
        16, "markdown";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_code_block_theme_from_decoder;
    variants [
        0, "figjam_dark";
        1, "dracula";
        2, "duotone_sea";
        3, "duotone_space";
        4, "duotone_earth";
        5, "duotone_forest";
        6, "duotone_light";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_spec_block_type_from_decoder;
    variants [
        0, "default";
        1, "paragraph";
        2, "heading_1";
        3, "heading_2";
        4, "heading_3";
        5, "heading_4";
        6, "heading_5";
        7, "heading_6";
        8, "code_block";
        9, "block_quote";
        10, "horizontal_rule";
        11, "ordered_list_item";
        12, "unordered_list_item";
        13, "document";
        14, "table";
        15, "table_row";
        16, "table_cell";
        17, "todo_list_item_unchecked";
        18, "todo_list_item_checked";
        19, "image";
        20, "embed";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_internal_enum_for_test_from_decoder;
    variants [
        1, "old";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_internal_data_for_test_from_decoder;
    skip_fn skip_internal_data_for_test_from_decoder;
    module "Elixir.Figler.Schema.InternalDataForTest";
    definition "InternalDataForTest";
    fields [
        1, "test_field_a", false, kiwi_int_value, false, false, kiwi_skip_int_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_state_group_property_value_order_from_decoder;
    skip_fn skip_state_group_property_value_order_from_decoder;
    module "Elixir.Figler.Schema.StateGroupPropertyValueOrder";
    definition "StateGroupPropertyValueOrder";
    fields [
        1, "property", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "values", true, kiwi_string_value, true, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_backfill_error_from_decoder;
    variants [
        0, "none";
        1, "transient_retrying";
        2, "permanently_failed";
        3, "paste_failed";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_partial_paste_annotation_from_decoder;
    skip_fn skip_partial_paste_annotation_from_decoder;
    module "Elixir.Figler.Schema.PartialPasteAnnotation";
    definition "PartialPasteAnnotation";
    fields [
        1, "is_partial", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        2, "annotated_at", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        3, "error_state", false, decode_sparse_backfill_error_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variant_prop_spec_from_decoder;
    skip_fn skip_variant_prop_spec_from_decoder;
    module "Elixir.Figler.Schema.VariantPropSpec";
    definition "VariantPropSpec";
    fields [
        1, "prop_def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_text_list_data_from_decoder;
    skip_fn skip_text_list_data_from_decoder;
    module "Elixir.Figler.Schema.TextListData";
    definition "TextListData";
    fields [
        1, "list_id", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        2, "bullet_type", false, decode_sparse_bullet_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "indentation_level", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        4, "line_number", false, kiwi_int_value, false, false, kiwi_skip_int_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_bullet_type_from_decoder;
    variants [
        0, "ordered";
        1, "unordered";
        2, "indent";
        3, "no_list";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_text_line_data_from_decoder;
    skip_fn skip_text_line_data_from_decoder;
    module "Elixir.Figler.Schema.TextLineData";
    definition "TextLineData";
    fields [
        1, "line_type", false, decode_sparse_line_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "indentation_level", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        3, "directionality", false, decode_sparse_directionality_from_decoder, false, false, kiwi_skip_uint_value;
        4, "directionality_intent", false, decode_sparse_directionality_intent_from_decoder, false, false, kiwi_skip_uint_value;
        5, "downgrade_style_id", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        6, "consistency_style_id", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        7, "list_start_offset", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        8, "is_first_line_of_list", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        9, "source_directionality", false, decode_sparse_source_directionality_from_decoder, false, false, kiwi_skip_uint_value;
        10, "style_id", false, kiwi_int_value, false, false, kiwi_skip_int_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_derived_text_line_data_from_decoder;
    skip_fn skip_derived_text_line_data_from_decoder;
    module "Elixir.Figler.Schema.DerivedTextLineData";
    definition "DerivedTextLineData";
    fields [
        1, "directionality", false, decode_sparse_directionality_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_line_type_from_decoder;
    variants [
        0, "plain";
        1, "ordered_list";
        2, "unordered_list";
        3, "blockquote";
        4, "header";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_source_directionality_from_decoder;
    variants [
        0, "auto";
        1, "ltr";
        2, "rtl";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_directionality_from_decoder;
    variants [
        0, "ltr";
        1, "rtl";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_directionality_intent_from_decoder;
    variants [
        0, "implicit";
        1, "explicit";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_prototype_interaction_from_decoder;
    skip_fn skip_prototype_interaction_from_decoder;
    module "Elixir.Figler.Schema.PrototypeInteraction";
    definition "PrototypeInteraction";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "event", false, decode_sparse_prototype_event_from_decoder, false, false, skip_prototype_event_from_decoder;
        3, "actions", true, decode_sparse_prototype_action_from_decoder, true, false, skip_prototype_action_from_decoder;
        4, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "state_management_version", false, kiwi_int_value, false, false, kiwi_skip_int_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_prototype_event_from_decoder;
    skip_fn skip_prototype_event_from_decoder;
    module "Elixir.Figler.Schema.PrototypeEvent";
    definition "PrototypeEvent";
    fields [
        1, "interaction_type", false, decode_sparse_interaction_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "interaction_maintained", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        3, "interaction_duration", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "key_trigger", false, decode_sparse_key_trigger_from_decoder, false, false, skip_key_trigger_from_decoder;
        5, "voice_event_phrase", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        6, "transition_timeout", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        7, "media_hit_time", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_prototype_variable_target_from_decoder;
    skip_fn skip_prototype_variable_target_from_decoder;
    module "Elixir.Figler.Schema.PrototypeVariableTarget";
    definition "PrototypeVariableTarget";
    fields [
        1, "id", false, decode_sparse_variable_id_from_decoder, false, false, skip_variable_id_from_decoder;
        2, "node_field_alias", false, decode_sparse_node_field_alias_from_decoder, false, false, skip_node_field_alias_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_conditional_actions_from_decoder;
    skip_fn skip_conditional_actions_from_decoder;
    module "Elixir.Figler.Schema.ConditionalActions";
    definition "ConditionalActions";
    fields [
        1, "actions", true, decode_sparse_prototype_action_from_decoder, true, false, skip_prototype_action_from_decoder;
        2, "condition", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_prototype_action_from_decoder;
    skip_fn skip_prototype_action_from_decoder;
    module "Elixir.Figler.Schema.PrototypeAction";
    definition "PrototypeAction";
    fields [
        1, "transition_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "transition_type", false, decode_sparse_transition_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "transition_duration", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "easing_type", false, decode_sparse_easing_type_from_decoder, false, false, kiwi_skip_uint_value;
        5, "transition_timeout", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        6, "transition_should_smart_animate", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        7, "connection_type", false, decode_sparse_connection_type_from_decoder, false, false, kiwi_skip_uint_value;
        8, "connection_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        9, "overlay_relative_position", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        10, "navigation_type", false, decode_sparse_navigation_type_from_decoder, false, false, kiwi_skip_uint_value;
        11, "transition_preserve_scroll", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        12, "easing_function", true, kiwi_float_value, true, false, kiwi_skip_float_value;
        13, "extra_scroll_offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        14, "target_variable_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        15, "target_variable_value", false, decode_sparse_variable_any_value_from_decoder, false, false, skip_variable_any_value_from_decoder;
        16, "media_action", false, decode_sparse_media_action_from_decoder, false, false, kiwi_skip_uint_value;
        17, "transition_reset_video_position", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        18, "open_url_in_new_tab", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        19, "target_variable", false, decode_sparse_prototype_variable_target_from_decoder, false, false, skip_prototype_variable_target_from_decoder;
        20, "target_variable_data", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        21, "media_skip_to_time", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        22, "media_skip_by_amount", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        23, "conditions", true, decode_sparse_variable_data_from_decoder, true, false, skip_variable_data_from_decoder;
        24, "conditional_actions", true, decode_sparse_conditional_actions_from_decoder, true, false, skip_conditional_actions_from_decoder;
        25, "transition_reset_scroll_position", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        26, "transition_reset_interactive_components", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        27, "target_variable_set_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
        28, "target_variable_mode_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        29, "target_variable_set_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        30, "animation_type", false, decode_sparse_animation_type_from_decoder, false, false, kiwi_skip_uint_value;
        31, "animation_target_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        32, "animation_phase", false, decode_sparse_animation_phase_from_decoder, false, false, kiwi_skip_uint_value;
        33, "animation_state", false, decode_sparse_animation_state_from_decoder, false, false, skip_animation_state_from_decoder;
        34, "link_param", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        35, "cms_target", false, decode_sparse_cms_item_page_target_from_decoder, false, false, skip_cms_item_page_target_from_decoder;
        36, "media_playback_rate", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        37, "simple_link", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        38, "variable_set_target_extension_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
        39, "animation_timeline_action", false, decode_sparse_animation_timeline_action_from_decoder, false, false, kiwi_skip_uint_value;
        40, "animation_skip_to_time", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        41, "animation_timeline_def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        42, "transition_overrides_enabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_animation_phase_from_decoder;
    variants [
        0, "in";
        1, "out";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_animation_type_from_decoder;
    variants [
        0, "none";
        1, "fade";
        2, "slide_from_left";
        3, "slide_from_right";
        4, "slide_from_top";
        5, "slide_from_bottom";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_animation_state_from_decoder;
    skip_fn skip_animation_state_from_decoder;
    module "Elixir.Figler.Schema.AnimationState";
    definition "AnimationState";
    fields [
        1, "opacity", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "transform", false, decode_sparse_matrix_from_decoder, false, false, skip_matrix_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_prototype_starting_point_from_decoder;
    skip_fn skip_prototype_starting_point_from_decoder;
    module "Elixir.Figler.Schema.PrototypeStartingPoint";
    definition "PrototypeStartingPoint";
    fields [
        1, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "position", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_trigger_device_from_decoder;
    variants [
        0, "keyboard";
        1, "unknown_controller";
        2, "xbox_one";
        3, "ps4";
        4, "switch_pro";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_key_trigger_from_decoder;
    skip_fn skip_key_trigger_from_decoder;
    module "Elixir.Figler.Schema.KeyTrigger";
    definition "KeyTrigger";
    fields [
        1, "key_codes", true, kiwi_int_value, true, false, kiwi_skip_int_value;
        2, "trigger_device", false, decode_sparse_trigger_device_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_hyperlink_from_decoder;
    skip_fn skip_hyperlink_from_decoder;
    module "Elixir.Figler.Schema.Hyperlink";
    definition "Hyperlink";
    fields [
        1, "url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "open_in_new_tab", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        4, "cms_target", false, decode_sparse_cms_item_page_target_from_decoder, false, false, skip_cms_item_page_target_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_item_page_target_from_decoder;
    skip_fn skip_cms_item_page_target_from_decoder;
    module "Elixir.Figler.Schema.CMSItemPageTarget";
    definition "CMSItemPageTarget";
    fields [
        1, "node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "cms_item_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "field_schema_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_mention_source_from_decoder;
    variants [
        0, "default";
        1, "copy_duplicate";
        2, "silent_insert";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_mention_from_decoder;
    skip_fn skip_mention_from_decoder;
    module "Elixir.Figler.Schema.Mention";
    definition "Mention";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "mentioned_user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "mentioned_by_user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "file_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "source", false, decode_sparse_mention_source_from_decoder, false, false, kiwi_skip_uint_value;
        6, "mentioned_user_id_int", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        7, "mentioned_by_user_id_int", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        8, "mentioned_user_group_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_embed_data_from_decoder;
    skip_fn skip_embed_data_from_decoder;
    module "Elixir.Figler.Schema.EmbedData";
    definition "EmbedData";
    fields [
        1, "url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "src_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "title", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "thumbnail_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "width", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        6, "height", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        7, "embed_type", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        8, "thumbnail_image_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        9, "favicon_image_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        10, "provider", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        11, "original_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        12, "description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        13, "embed_version_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        14, "is_published_site", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_stamp_data_from_decoder;
    skip_fn skip_stamp_data_from_decoder;
    module "Elixir.Figler.Schema.StampData";
    definition "StampData";
    fields [
        1, "user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "voting_session_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "stamped_by_user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_link_preview_data_from_decoder;
    skip_fn skip_link_preview_data_from_decoder;
    module "Elixir.Figler.Schema.LinkPreviewData";
    definition "LinkPreviewData";
    fields [
        1, "url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "title", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "provider", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "description", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "thumbnail_image_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        6, "favicon_image_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        7, "thumbnail_image_width", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        8, "thumbnail_image_height", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_viewport_from_decoder;
    skip_fn skip_viewport_from_decoder;
    module "Elixir.Figler.Schema.Viewport";
    definition "Viewport";
    fields [
        1, "canvas_space_bounds", false, decode_sparse_rect_from_decoder, false, false, skip_rect_from_decoder;
        2, "pixel_preview", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        3, "pixel_density", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "canvas_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_mouse_from_decoder;
    skip_fn skip_mouse_from_decoder;
    module "Elixir.Figler.Schema.Mouse";
    definition "Mouse";
    fields [
        1, "cursor", false, decode_sparse_mouse_cursor_from_decoder, false, false, kiwi_skip_uint_value;
        2, "canvas_space_location", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        3, "canvas_space_selection_box", false, decode_sparse_rect_from_decoder, false, false, skip_rect_from_decoder;
        4, "canvas_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        5, "cursor_hidden_reason", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_click_from_decoder;
    module "Elixir.Figler.Schema.Click";
    fields [
        1, "id", false, kiwi_uint_value;
        2, "point", false, decode_sparse_vector_from_decoder;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_scroll_position_from_decoder;
    module "Elixir.Figler.Schema.ScrollPosition";
    fields [
        1, "node", false, decode_sparse_guid_from_decoder;
        2, "scroll_offset", false, decode_sparse_vector_from_decoder;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_triggered_overlay_from_decoder;
    module "Elixir.Figler.Schema.TriggeredOverlay";
    fields [
        1, "overlay_guid", false, decode_sparse_guid_from_decoder;
        2, "hotspot_guid", false, decode_sparse_guid_from_decoder;
        3, "swap_guid", false, decode_sparse_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_triggered_overlay_data_from_decoder;
    skip_fn skip_triggered_overlay_data_from_decoder;
    module "Elixir.Figler.Schema.TriggeredOverlayData";
    definition "TriggeredOverlayData";
    fields [
        1, "overlay_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "hotspot_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "swap_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "prototype_interaction_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        5, "hotspot_blueprint_id", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_triggered_set_variable_action_data_from_decoder;
    skip_fn skip_triggered_set_variable_action_data_from_decoder;
    module "Elixir.Figler.Schema.TriggeredSetVariableActionData";
    definition "TriggeredSetVariableActionData";
    fields [
        1, "node_for_finding_topmost_screen_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "target_variable_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "target_variable_data", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "resolved_variable_modes", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_triggered_set_variable_mode_action_data_from_decoder;
    skip_fn skip_triggered_set_variable_mode_action_data_from_decoder;
    module "Elixir.Figler.Schema.TriggeredSetVariableModeActionData";
    definition "TriggeredSetVariableModeActionData";
    fields [
        1, "node_for_finding_topmost_screen_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "target_variable_set_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "target_variable_mode_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "target_variable_set_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_video_state_change_data_from_decoder;
    skip_fn skip_video_state_change_data_from_decoder;
    module "Elixir.Figler.Schema.VideoStateChangeData";
    definition "VideoStateChangeData";
    fields [
        1, "target_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "is_playing", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        3, "is_playing_sound", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        4, "current_times", true, kiwi_uint_value, true, false, kiwi_skip_uint_value;
        5, "action_taken_timestamp", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_embedded_prototype_data_from_decoder;
    skip_fn skip_embedded_prototype_data_from_decoder;
    module "Elixir.Figler.Schema.EmbeddedPrototypeData";
    definition "EmbeddedPrototypeData";
    fields [
        1, "node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "session_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_presented_state_from_decoder;
    skip_fn skip_presented_state_from_decoder;
    module "Elixir.Figler.Schema.PresentedState";
    definition "PresentedState";
    fields [
        1, "base_screen_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "overlays", true, decode_sparse_triggered_overlay_data_from_decoder, true, false, skip_triggered_overlay_data_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_transition_direction_from_decoder;
    variants [
        0, "forward";
        1, "reverse";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_top_level_playback_change_from_decoder;
    skip_fn skip_top_level_playback_change_from_decoder;
    module "Elixir.Figler.Schema.TopLevelPlaybackChange";
    definition "TopLevelPlaybackChange";
    fields [
        1, "old_state", false, decode_sparse_presented_state_from_decoder, false, false, skip_presented_state_from_decoder;
        2, "new_state", false, decode_sparse_presented_state_from_decoder, false, false, skip_presented_state_from_decoder;
        3, "hotspot_blueprint_id", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        4, "interaction_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        5, "is_hotspot_in_new_presented_state", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        6, "direction", false, decode_sparse_transition_direction_from_decoder, false, false, kiwi_skip_uint_value;
        7, "instance_stable_path", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_instance_state_change_from_decoder;
    skip_fn skip_instance_state_change_from_decoder;
    module "Elixir.Figler.Schema.InstanceStateChange";
    definition "InstanceStateChange";
    fields [
        1, "state_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "interaction_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "hotspot_stable_path", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        4, "instance_stable_path", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        5, "phase", false, decode_sparse_playback_change_phase_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_text_cursor_from_decoder;
    skip_fn skip_text_cursor_from_decoder;
    module "Elixir.Figler.Schema.TextCursor";
    definition "TextCursor";
    fields [
        1, "selection_box", false, decode_sparse_rect_from_decoder, false, false, skip_rect_from_decoder;
        2, "canvas_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "text_node_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_text_selection_from_decoder;
    skip_fn skip_text_selection_from_decoder;
    module "Elixir.Figler.Schema.TextSelection";
    definition "TextSelection";
    fields [
        1, "selection_boxes", true, decode_sparse_rect_from_decoder, true, false, skip_rect_from_decoder;
        2, "canvas_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "text_node_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "text_selection_range", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        5, "text_node_or_containing_if_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        6, "table_cell_row_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        7, "table_cell_col_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_playback_change_phase_from_decoder;
    variants [
        0, "initiated";
        1, "aborted";
        2, "committed";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_playback_change_keyframe_from_decoder;
    skip_fn skip_playback_change_keyframe_from_decoder;
    module "Elixir.Figler.Schema.PlaybackChangeKeyframe";
    definition "PlaybackChangeKeyframe";
    fields [
        1, "phase", false, decode_sparse_playback_change_phase_from_decoder, false, false, kiwi_skip_uint_value;
        2, "progress", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "timestamp", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_state_mapping_from_decoder;
    skip_fn skip_state_mapping_from_decoder;
    module "Elixir.Figler.Schema.StateMapping";
    definition "StateMapping";
    fields [
        1, "stable_path", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        2, "last_top_level_change", false, decode_sparse_top_level_playback_change_from_decoder, false, false, skip_top_level_playback_change_from_decoder;
        3, "last_top_level_change_status", false, decode_sparse_playback_change_keyframe_from_decoder, false, false, skip_playback_change_keyframe_from_decoder;
        4, "timestamp", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_scroll_mapping_from_decoder;
    skip_fn skip_scroll_mapping_from_decoder;
    module "Elixir.Figler.Schema.ScrollMapping";
    definition "ScrollMapping";
    fields [
        1, "blueprint_id", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        2, "overlay_index", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "scroll_offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_playback_update_from_decoder;
    skip_fn skip_playback_update_from_decoder;
    module "Elixir.Figler.Schema.PlaybackUpdate";
    definition "PlaybackUpdate";
    fields [
        1, "last_top_level_change", false, decode_sparse_top_level_playback_change_from_decoder, false, false, skip_top_level_playback_change_from_decoder;
        2, "last_top_level_change_status", false, decode_sparse_playback_change_keyframe_from_decoder, false, false, skip_playback_change_keyframe_from_decoder;
        3, "scroll_mappings", true, decode_sparse_scroll_mapping_from_decoder, true, false, skip_scroll_mapping_from_decoder;
        4, "timestamp", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "pointer_location", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        6, "is_top_level_frame_change", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        7, "state_mappings", true, decode_sparse_state_mapping_from_decoder, true, false, skip_state_mapping_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_chat_message_from_decoder;
    skip_fn skip_chat_message_from_decoder;
    module "Elixir.Figler.Schema.ChatMessage";
    definition "ChatMessage";
    fields [
        1, "text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "previous_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_voice_metadata_from_decoder;
    skip_fn skip_voice_metadata_from_decoder;
    module "Elixir.Figler.Schema.VoiceMetadata";
    definition "VoiceMetadata";
    fields [
        1, "connected_call_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_april_fun_cursor_from_decoder;
    skip_fn skip_april_fun_cursor_from_decoder;
    module "Elixir.Figler.Schema.AprilFunCursor";
    definition "AprilFunCursor";
    fields [
        1, "id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "trail_enabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_april_fun_fig_pal_from_decoder;
    skip_fn skip_april_fun_fig_pal_from_decoder;
    module "Elixir.Figler.Schema.AprilFunFigPal";
    definition "AprilFunFigPal";
    fields [
        1, "customization", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_heartbeat_from_decoder;
    variants [
        0, "foreground";
        1, "background";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_sites_view_state_from_decoder;
    variants [
        0, "file";
        1, "code";
        2, "dakota";
        3, "settings";
        4, "insert";
        5, "variables";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_design_full_page_view_state_from_decoder;
    variants [
        0, "none";
        1, "design_system";
        2, "variables";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_agent_info_from_decoder;
    skip_fn skip_agent_info_from_decoder;
    module "Elixir.Figler.Schema.AgentInfo";
    definition "AgentInfo";
    fields [
        1, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "logo", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "oauth_client_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_user_change_from_decoder;
    skip_fn skip_user_change_from_decoder;
    module "Elixir.Figler.Schema.UserChange";
    definition "UserChange";
    fields [
        1, "session_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "connected", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        3, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "color", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        5, "image_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        6, "viewport", false, decode_sparse_viewport_from_decoder, false, false, skip_viewport_from_decoder;
        7, "mouse", false, decode_sparse_mouse_from_decoder, false, false, skip_mouse_from_decoder;
        8, "selection", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
        9, "observing", true, kiwi_uint_value, true, false, kiwi_skip_uint_value;
        10, "device_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        11, "recent_clicks", true, decode_sparse_click_from_decoder, true, false, skip_click_from_decoder;
        12, "scroll_positions", true, decode_sparse_scroll_position_from_decoder, true, false, skip_scroll_position_from_decoder;
        13, "triggered_overlays", true, decode_sparse_triggered_overlay_from_decoder, true, false, skip_triggered_overlay_from_decoder;
        14, "user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        15, "last_triggered_hotspot", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        16, "last_triggered_prototype_interaction_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        17, "triggered_overlays_data", true, decode_sparse_triggered_overlay_data_from_decoder, true, false, skip_triggered_overlay_data_from_decoder;
        18, "playback_updates", true, decode_sparse_playback_update_from_decoder, true, false, skip_playback_update_from_decoder;
        19, "chat_message", false, decode_sparse_chat_message_from_decoder, false, false, skip_chat_message_from_decoder;
        20, "voice_metadata", false, decode_sparse_voice_metadata_from_decoder, false, false, skip_voice_metadata_from_decoder;
        21, "can_write", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        22, "high_five_status", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        23, "instance_state_changes", true, decode_sparse_instance_state_change_from_decoder, true, false, skip_instance_state_change_from_decoder;
        24, "text_cursor", false, decode_sparse_text_cursor_from_decoder, false, false, skip_text_cursor_from_decoder;
        25, "text_selection", false, decode_sparse_text_selection_from_decoder, false, false, skip_text_selection_from_decoder;
        26, "connected_at_time_s", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        27, "focus_on_text_cursor", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        28, "heartbeat", false, decode_sparse_heartbeat_from_decoder, false, false, kiwi_skip_uint_value;
        29, "triggered_set_variable_action_data", true, decode_sparse_triggered_set_variable_action_data_from_decoder, true, false, skip_triggered_set_variable_action_data_from_decoder;
        30, "video_state_change_data", true, decode_sparse_video_state_change_data_from_decoder, true, false, skip_video_state_change_data_from_decoder;
        31, "client_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        32, "focused_slide_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        33, "triggered_set_variable_mode_action_data", true, decode_sparse_triggered_set_variable_mode_action_data_from_decoder, true, false, skip_triggered_set_variable_mode_action_data_from_decoder;
        34, "april_fun_cursor", false, decode_sparse_april_fun_cursor_from_decoder, false, false, skip_april_fun_cursor_from_decoder;
        35, "embedded_prototype_data", true, decode_sparse_embedded_prototype_data_from_decoder, true, false, skip_embedded_prototype_data_from_decoder;
        36, "active_slides_embeddable_prototype", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        37, "active_code_component_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        38, "last_triggered_object_animation_index", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        39, "april_fun_fig_pal", false, decode_sparse_april_fun_fig_pal_from_decoder, false, false, skip_april_fun_fig_pal_from_decoder;
        40, "collaborative_text_selection", false, decode_sparse_collaborative_text_selection_from_decoder, false, false, skip_collaborative_text_selection_from_decoder;
        41, "sites_view_state", false, decode_sparse_sites_view_state_from_decoder, false, false, kiwi_skip_uint_value;
        42, "node_chat_exchanges", true, decode_sparse_node_chat_exchange_from_decoder, true, false, skip_node_chat_exchange_from_decoder;
        43, "active_embedded_prototypes", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
        44, "stable_session_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        45, "design_full_page_view_state", false, decode_sparse_design_full_page_view_state_from_decoder, false, false, kiwi_skip_uint_value;
        46, "agent_info", false, decode_sparse_agent_info_from_decoder, false, false, skip_agent_info_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_interactive_slide_element_change_from_decoder;
    skip_fn skip_interactive_slide_element_change_from_decoder;
    module "Elixir.Figler.Schema.InteractiveSlideElementChange";
    definition "InteractiveSlideElementChange";
    fields [
        1, "user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "anonymous_user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "response_data", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_status_change_from_decoder;
    skip_fn skip_node_status_change_from_decoder;
    module "Elixir.Figler.Schema.NodeStatusChange";
    definition "NodeStatusChange";
    fields [
        1, "node_ids", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
        2, "status_info", false, decode_sparse_section_status_info_from_decoder, false, false, skip_section_status_info_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_buzz_approval_asset_entry_from_decoder;
    skip_fn skip_buzz_approval_asset_entry_from_decoder;
    module "Elixir.Figler.Schema.BuzzApprovalAssetEntry";
    definition "BuzzApprovalAssetEntry";
    fields [
        1, "asset_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "approved", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_buzz_approval_change_from_decoder;
    skip_fn skip_buzz_approval_change_from_decoder;
    module "Elixir.Figler.Schema.BuzzApprovalChange";
    definition "BuzzApprovalChange";
    fields [
        1, "asset_entries", true, decode_sparse_buzz_approval_asset_entry_from_decoder, true, false, skip_buzz_approval_asset_entry_from_decoder;
        2, "canvas_grid_node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "request_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_scene_graph_query_behavior_from_decoder;
    variants [
        0, "default";
        1, "containing_page";
        2, "plugin";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_scene_graph_query_mode_from_decoder;
    variants [
        0, "add";
        1, "set";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_scene_graph_query_from_decoder;
    skip_fn skip_scene_graph_query_from_decoder;
    module "Elixir.Figler.Schema.SceneGraphQuery";
    definition "SceneGraphQuery";
    fields [
        1, "starting_node", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "depth", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "behavior", false, decode_sparse_scene_graph_query_behavior_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_changes_metadata_from_decoder;
    skip_fn skip_node_changes_metadata_from_decoder;
    module "Elixir.Figler.Schema.NodeChangesMetadata";
    definition "NodeChangesMetadata";
    fields [
        1, "blobs_field_offset", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cursor_reaction_from_decoder;
    skip_fn skip_cursor_reaction_from_decoder;
    module "Elixir.Figler.Schema.CursorReaction";
    definition "CursorReaction";
    fields [
        1, "image_url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_timer_info_from_decoder;
    skip_fn skip_timer_info_from_decoder;
    module "Elixir.Figler.Schema.TimerInfo";
    definition "TimerInfo";
    fields [
        1, "is_paused", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        2, "time_remaining_ms", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "total_time_ms", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        4, "timer_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        5, "set_by", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        6, "song_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        7, "last_received_song_timestamp_ms", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        8, "song_uuid", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_music_info_from_decoder;
    skip_fn skip_music_info_from_decoder;
    module "Elixir.Figler.Schema.MusicInfo";
    definition "MusicInfo";
    fields [
        1, "is_paused", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        2, "message_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "song_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "last_received_song_timestamp_ms", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        5, "is_stopped", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_presenter_nomination_from_decoder;
    skip_fn skip_presenter_nomination_from_decoder;
    module "Elixir.Figler.Schema.PresenterNomination";
    definition "PresenterNomination";
    fields [
        1, "session_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "is_cancelled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_presenter_info_from_decoder;
    skip_fn skip_presenter_info_from_decoder;
    module "Elixir.Figler.Schema.PresenterInfo";
    definition "PresenterInfo";
    fields [
        1, "session_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "nomination", false, decode_sparse_presenter_nomination_from_decoder, false, false, skip_presenter_nomination_from_decoder;
        3, "is_reconnected", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_client_broadcast_from_decoder;
    skip_fn skip_client_broadcast_from_decoder;
    module "Elixir.Figler.Schema.ClientBroadcast";
    definition "ClientBroadcast";
    fields [
        1, "session_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "cursor_reaction", false, decode_sparse_cursor_reaction_from_decoder, false, false, skip_cursor_reaction_from_decoder;
        3, "timer", false, decode_sparse_timer_info_from_decoder, false, false, skip_timer_info_from_decoder;
        4, "presenter", false, decode_sparse_presenter_info_from_decoder, false, false, skip_presenter_info_from_decoder;
        5, "prototype_presenter", false, decode_sparse_presenter_info_from_decoder, false, false, skip_presenter_info_from_decoder;
        6, "music", false, decode_sparse_music_info_from_decoder, false, false, skip_music_info_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_paste_asset_type_from_decoder;
    variants [
        0, "unknown";
        1, "variable";
        2, "style_properties";
        3, "style_properties_fill";
        4, "style_properties_stroke";
        5, "style_properties_effect";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_message_from_decoder;
    skip_fn skip_message_from_decoder;
    module "Elixir.Figler.Schema.Message";
    definition "Message";
    fields [
        1, "type", false, decode_sparse_message_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "session_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "ack_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        4, "node_changes", true, decode_sparse_node_change_from_decoder, true, false, skip_node_change_from_decoder;
        5, "user_changes", true, decode_sparse_user_change_from_decoder, true, false, skip_user_change_from_decoder;
        6, "blobs", true, decode_sparse_blob_from_decoder, true, false, skip_blob_from_decoder;
        7, "signal_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        8, "access", false, decode_sparse_access_from_decoder, false, false, kiwi_skip_uint_value;
        9, "style_set_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        10, "style_set_type", false, decode_sparse_style_set_type_from_decoder, false, false, kiwi_skip_uint_value;
        11, "style_set_content_type", false, decode_sparse_style_set_content_type_from_decoder, false, false, kiwi_skip_uint_value;
        12, "paste_id", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        13, "paste_offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        14, "paste_file_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        15, "signal_payload", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        16, "scene_graph_queries", true, decode_sparse_scene_graph_query_from_decoder, true, false, skip_scene_graph_query_from_decoder;
        17, "node_changes_metadata", false, decode_sparse_node_changes_metadata_from_decoder, false, false, skip_node_changes_metadata_from_decoder;
        18, "file_version", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        19, "paste_is_partially_outside_enclosing_frame", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        20, "paste_page_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        21, "is_cut", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        22, "local_undo_stack", true, decode_sparse_message_from_decoder, true, false, skip_message_from_decoder;
        23, "local_redo_stack", true, decode_sparse_message_from_decoder, true, false, skip_message_from_decoder;
        24, "broadcasts", true, decode_sparse_client_broadcast_from_decoder, true, false, skip_client_broadcast_from_decoder;
        25, "reconnect_sequence_number", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        26, "paste_branch_source_file_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        27, "paste_editor_type", false, decode_sparse_editor_type_from_decoder, false, false, kiwi_skip_uint_value;
        28, "post_sync_actions", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        29, "published_asset_guids", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
        30, "blob_base_index", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        31, "dirty_from_initial_load", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        32, "interactive_slide_element_change", false, decode_sparse_interactive_slide_element_change_from_decoder, false, false, skip_interactive_slide_element_change_from_decoder;
        33, "clipboard_selection_regions", true, decode_sparse_clipboard_selection_region_from_decoder, true, false, skip_clipboard_selection_region_from_decoder;
        34, "encoded_offsets_index", false, decode_sparse_encoded_offsets_index_from_decoder, false, false, skip_encoded_offsets_index_from_decoder;
        35, "has_repeating_content", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        36, "node_status_change", false, decode_sparse_node_status_change_from_decoder, false, false, skip_node_status_change_from_decoder;
        37, "is_retransmission", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        38, "sent_timestamp", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        39, "annotation_categories", true, decode_sparse_annotation_category_from_decoder, true, false, skip_annotation_category_from_decoder;
        40, "client_rendered_metadata", false, decode_sparse_client_rendered_metadata_from_decoder, false, false, skip_client_rendered_metadata_from_decoder;
        41, "paste_asset_type", false, decode_sparse_paste_asset_type_from_decoder, false, false, kiwi_skip_uint_value;
        42, "stable_session_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        43, "object_animations", false, decode_sparse_object_animation_list_from_decoder, false, false, skip_object_animation_list_from_decoder;
        44, "buzz_approval_change", false, decode_sparse_buzz_approval_change_from_decoder, false, false, skip_buzz_approval_change_from_decoder;
        45, "scene_graph_query_mode", false, decode_sparse_scene_graph_query_mode_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_encoded_offsets_index_from_decoder;
    skip_fn skip_encoded_offsets_index_from_decoder;
    module "Elixir.Figler.Schema.EncodedOffsetsIndex";
    definition "EncodedOffsetsIndex";
    fields [
        1, "node_changes_field_offset", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "node_changes_field_length", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        3, "blobs_field_offset", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        4, "node_change_offsets", true, decode_sparse_guid_and_encoded_offset_from_decoder, true, false, skip_guid_and_encoded_offset_from_decoder;
    ] }

kiwi_sparse_struct_decoder! { 
    fn decode_sparse_guid_and_encoded_offset_from_decoder;
    module "Elixir.Figler.Schema.GUIDAndEncodedOffset";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder;
        2, "offset", false, kiwi_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_rich_media_type_from_decoder;
    variants [
        0, "animated_image";
        1, "video";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_rich_media_data_from_decoder;
    skip_fn skip_rich_media_data_from_decoder;
    module "Elixir.Figler.Schema.RichMediaData";
    definition "RichMediaData";
    fields [
        1, "media_hash", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "rich_media_type", false, decode_sparse_rich_media_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_variable_data_type_from_decoder;
    variants [
        0, "boolean";
        1, "float";
        2, "string";
        3, "alias";
        4, "color";
        5, "expression";
        6, "map";
        7, "symbol_id";
        8, "font_style";
        9, "text_data";
        10, "invalid";
        11, "node_field_alias";
        12, "cms_alias";
        13, "prop_ref";
        14, "image";
        15, "managed_string_alias";
        16, "link";
        17, "js_runtime_alias";
        18, "slot_content_id";
        19, "date";
        20, "keyframe_track_id";
        21, "keyframe_track_parameter_data";
        22, "easing";
        23, "timing";
        24, "vector";
        25, "color_array";
        26, "line";
        27, "circle";
        28, "rotation_3_d";
        29, "circle_point";
        30, "gradient";
        31, "color_point";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_variable_resolved_data_type_from_decoder;
    variants [
        0, "boolean";
        1, "float";
        2, "string";
        4, "color";
        5, "map";
        6, "symbol_id";
        7, "font_style";
        8, "text_data";
        9, "image";
        10, "link";
        11, "js_runtime_alias";
        12, "slot_content_id";
        13, "keyframe_track_id";
        14, "keyframe_track_parameter_data";
        15, "easing";
        16, "timing";
        17, "vector";
        18, "color_array";
        19, "line";
        20, "circle";
        21, "rotation_3_d";
        22, "circle_point";
        23, "gradient";
        24, "color_point";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_any_value_from_decoder;
    skip_fn skip_variable_any_value_from_decoder;
    module "Elixir.Figler.Schema.VariableAnyValue";
    definition "VariableAnyValue";
    fields [
        1, "bool_value", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        2, "text_value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "float_value", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "alias", false, decode_sparse_variable_id_from_decoder, false, false, skip_variable_id_from_decoder;
        5, "color_value", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        6, "expression_value", false, decode_sparse_expression_from_decoder, false, false, skip_expression_from_decoder;
        7, "map_value", false, decode_sparse_variable_map_from_decoder, false, false, skip_variable_map_from_decoder;
        8, "symbol_id_value", false, decode_sparse_symbol_id_from_decoder, false, false, skip_symbol_id_from_decoder;
        9, "font_style_value", false, decode_sparse_variable_font_style_from_decoder, false, false, skip_variable_font_style_from_decoder;
        10, "text_data_value", false, decode_sparse_text_data_from_decoder, false, false, skip_text_data_from_decoder;
        11, "node_field_alias_value", false, decode_sparse_node_field_alias_from_decoder, false, false, skip_node_field_alias_from_decoder;
        12, "cms_alias_value", false, decode_sparse_cms_alias_from_decoder, false, false, skip_cms_alias_from_decoder;
        13, "prop_ref_value", false, decode_sparse_prop_ref_value_from_decoder, false, false, skip_prop_ref_value_from_decoder;
        14, "image_value", false, decode_sparse_image_parameter_value_from_decoder, false, false, skip_image_parameter_value_from_decoder;
        15, "managed_string_alias_value", false, decode_sparse_managed_string_alias_from_decoder, false, false, skip_managed_string_alias_from_decoder;
        16, "link_value", false, decode_sparse_hyperlink_from_decoder, false, false, skip_hyperlink_from_decoder;
        17, "js_runtime_alias_value", false, decode_sparse_js_runtime_alias_from_decoder, false, false, skip_js_runtime_alias_from_decoder;
        18, "slot_content_id_value", false, decode_sparse_slot_content_id_from_decoder, false, false, skip_slot_content_id_from_decoder;
        19, "keyframe_track_id_value", false, decode_sparse_keyframe_track_id_from_decoder, false, false, skip_keyframe_track_id_from_decoder;
        20, "keyframe_track_parameter_value", false, decode_sparse_keyframe_track_parameter_value_from_decoder, false, false, skip_keyframe_track_parameter_value_from_decoder;
        21, "easing_value", false, decode_sparse_easing_data_from_decoder, false, false, skip_easing_data_from_decoder;
        22, "vector_value", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        23, "color_array_value", false, decode_sparse_color_array_from_decoder, false, false, skip_color_array_from_decoder;
        24, "line_value", false, decode_sparse_line_from_decoder, false, false, skip_line_from_decoder;
        25, "circle_value", false, decode_sparse_circle_from_decoder, false, false, skip_circle_from_decoder;
        26, "rotation3_d_value", false, decode_sparse_rotation3_d_from_decoder, false, false, skip_rotation3_d_from_decoder;
        27, "circle_point_value", false, decode_sparse_circle_point_from_decoder, false, false, skip_circle_point_from_decoder;
        28, "gradient_value", false, decode_sparse_gradient_from_decoder, false, false, skip_gradient_from_decoder;
        29, "color_point_value", false, decode_sparse_color_point_from_decoder, false, false, skip_color_point_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_expression_function_from_decoder;
    variants [
        0, "addition";
        1, "subtraction";
        2, "resolve_variant";
        3, "multiply";
        4, "divide";
        5, "equals";
        6, "not_equal";
        7, "less_than";
        8, "less_than_or_equal";
        9, "greater_than";
        10, "greater_than_or_equal";
        11, "and";
        12, "or";
        13, "not";
        14, "stringify";
        15, "ternary";
        16, "var_mode_lookup";
        17, "negate";
        18, "is_truthy";
        19, "keyframe";
        20, "compose_color";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_expression_from_decoder;
    skip_fn skip_expression_from_decoder;
    module "Elixir.Figler.Schema.Expression";
    definition "Expression";
    fields [
        1, "expression_function", false, decode_sparse_expression_function_from_decoder, false, false, kiwi_skip_uint_value;
        2, "expression_arguments", true, decode_sparse_variable_data_from_decoder, true, false, skip_variable_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_map_value_from_decoder;
    skip_fn skip_variable_map_value_from_decoder;
    module "Elixir.Figler.Schema.VariableMapValue";
    definition "VariableMapValue";
    fields [
        1, "key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "value", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        3, "guid_key", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_map_from_decoder;
    skip_fn skip_variable_map_from_decoder;
    module "Elixir.Figler.Schema.VariableMap";
    definition "VariableMap";
    fields [
        1, "values", true, decode_sparse_variable_map_value_from_decoder, true, false, skip_variable_map_value_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_color_array_from_decoder;
    skip_fn skip_color_array_from_decoder;
    module "Elixir.Figler.Schema.ColorArray";
    definition "ColorArray";
    fields [
        1, "colors", true, decode_sparse_variable_data_from_decoder, true, false, skip_variable_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_font_style_from_decoder;
    skip_fn skip_variable_font_style_from_decoder;
    module "Elixir.Figler.Schema.VariableFontStyle";
    definition "VariableFontStyle";
    fields [
        1, "as_string", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        2, "as_float", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        3, "as_variations", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_image_parameter_value_from_decoder;
    skip_fn skip_image_parameter_value_from_decoder;
    module "Elixir.Figler.Schema.ImageParameterValue";
    definition "ImageParameterValue";
    fields [
        1, "image", false, decode_sparse_image_from_decoder, false, false, skip_image_from_decoder;
        2, "image_thumbnail", false, decode_sparse_image_from_decoder, false, false, skip_image_from_decoder;
        3, "alt_text", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "original_image_height", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        5, "original_image_width", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        6, "animated_image", false, decode_sparse_image_from_decoder, false, false, skip_image_from_decoder;
        7, "animation_frame", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_thumbnail_info_from_decoder;
    skip_fn skip_thumbnail_info_from_decoder;
    module "Elixir.Figler.Schema.ThumbnailInfo";
    definition "ThumbnailInfo";
    fields [
        1, "node_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "thumbnail_version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_ai_canvas_prompt_from_decoder;
    skip_fn skip_ai_canvas_prompt_from_decoder;
    module "Elixir.Figler.Schema.AiCanvasPrompt";
    definition "AiCanvasPrompt";
    fields [
        1, "user_prompt", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "author_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "parent_node_ids", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_field_alias_from_decoder;
    skip_fn skip_node_field_alias_from_decoder;
    module "Elixir.Figler.Schema.NodeFieldAlias";
    definition "NodeFieldAlias";
    fields [
        1, "stable_path_to_node", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
        2, "node_field", false, decode_sparse_node_field_alias_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "index_or_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_node_field_alias_type_from_decoder;
    variants [
        0, "missing";
        1, "component_prop_assignments";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cms_alias_from_decoder;
    skip_fn skip_cms_alias_from_decoder;
    module "Elixir.Figler.Schema.CMSAlias";
    definition "CMSAlias";
    fields [
        1, "collection_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "item_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "field_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "type", false, decode_sparse_variable_data_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_js_runtime_alias_from_decoder;
    skip_fn skip_js_runtime_alias_from_decoder;
    module "Elixir.Figler.Schema.JsRuntimeAlias";
    definition "JsRuntimeAlias";
    fields [
        1, "lookup_key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_prop_ref_value_from_decoder;
    skip_fn skip_prop_ref_value_from_decoder;
    module "Elixir.Figler.Schema.PropRefValue";
    definition "PropRefValue";
    fields [
        1, "def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_id_from_decoder;
    skip_fn skip_managed_string_id_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringId";
    definition "ManagedStringId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_placeholder_map_entry_from_decoder;
    skip_fn skip_managed_string_placeholder_map_entry_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringPlaceholderMapEntry";
    definition "ManagedStringPlaceholderMapEntry";
    fields [
        1, "key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_slot_content_id_from_decoder;
    skip_fn skip_slot_content_id_from_decoder;
    module "Elixir.Figler.Schema.SlotContentId";
    definition "SlotContentId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_managed_string_alias_from_decoder;
    skip_fn skip_managed_string_alias_from_decoder;
    module "Elixir.Figler.Schema.ManagedStringAlias";
    definition "ManagedStringAlias";
    fields [
        1, "managed_string_id", false, decode_sparse_managed_string_id_from_decoder, false, false, skip_managed_string_id_from_decoder;
        2, "placeholder_values", true, decode_sparse_managed_string_placeholder_map_entry_from_decoder, true, false, skip_managed_string_placeholder_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_keyframe_track_id_from_decoder;
    skip_fn skip_keyframe_track_id_from_decoder;
    module "Elixir.Figler.Schema.KeyframeTrackId";
    definition "KeyframeTrackId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_animation_preset_id_from_decoder;
    skip_fn skip_animation_preset_id_from_decoder;
    module "Elixir.Figler.Schema.AnimationPresetId";
    definition "AnimationPresetId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_tool_id_from_decoder;
    skip_fn skip_tool_id_from_decoder;
    module "Elixir.Figler.Schema.ToolId";
    definition "ToolId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_custom_effect_id_from_decoder;
    skip_fn skip_custom_effect_id_from_decoder;
    module "Elixir.Figler.Schema.CustomEffectId";
    definition "CustomEffectId";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "asset_ref", false, decode_sparse_asset_ref_from_decoder, false, false, skip_asset_ref_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_trss_transform2_d_from_decoder;
    skip_fn skip_trss_transform2_d_from_decoder;
    module "Elixir.Figler.Schema.TRSSTransform2D";
    definition "TRSSTransform2D";
    fields [
        1, "translation", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        2, "rotation", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "scale", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        4, "shear_x", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_data_from_decoder;
    skip_fn skip_variable_data_from_decoder;
    module "Elixir.Figler.Schema.VariableData";
    definition "VariableData";
    fields [
        1, "value", false, decode_sparse_variable_any_value_from_decoder, false, false, skip_variable_any_value_from_decoder;
        2, "data_type", false, decode_sparse_variable_data_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "resolved_data_type", false, decode_sparse_variable_resolved_data_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_set_mode_from_decoder;
    skip_fn skip_variable_set_mode_from_decoder;
    module "Elixir.Figler.Schema.VariableSetMode";
    definition "VariableSetMode";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "sort_position", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "parent_variable_set_id", false, decode_sparse_variable_set_id_from_decoder, false, false, skip_variable_set_id_from_decoder;
        5, "parent_mode_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_data_values_from_decoder;
    skip_fn skip_variable_data_values_from_decoder;
    module "Elixir.Figler.Schema.VariableDataValues";
    definition "VariableDataValues";
    fields [
        1, "entries", true, decode_sparse_variable_data_values_entry_from_decoder, true, false, skip_variable_data_values_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_data_values_entry_from_decoder;
    skip_fn skip_variable_data_values_entry_from_decoder;
    module "Elixir.Figler.Schema.VariableDataValuesEntry";
    definition "VariableDataValuesEntry";
    fields [
        1, "mode_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "variable_data", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_variable_scope_from_decoder;
    variants [
        0, "all_scopes";
        1, "text_content";
        2, "corner_radius";
        3, "width_height";
        4, "gap";
        5, "all_fills";
        6, "frame_fill";
        7, "shape_fill";
        8, "text_fill";
        9, "stroke";
        10, "stroke_float";
        11, "effect_float";
        12, "effect_color";
        13, "opacity";
        14, "font_style";
        15, "font_family";
        16, "font_size";
        17, "line_height";
        18, "letter_spacing";
        19, "paragraph_spacing";
        20, "paragraph_indent";
        21, "font_variations";
        22, "transform";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_keyframe_any_value_from_decoder;
    skip_fn skip_keyframe_any_value_from_decoder;
    module "Elixir.Figler.Schema.KeyframeAnyValue";
    definition "KeyframeAnyValue";
    fields [
        1, "float_value", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "color_value", false, decode_sparse_color_from_decoder, false, false, skip_color_from_decoder;
        3, "text_data_value", false, decode_sparse_text_data_from_decoder, false, false, skip_text_data_from_decoder;
        4, "vector_value", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_keyframe_value_type_from_decoder;
    variants [
        0, "float";
        1, "invalid";
        2, "color";
        3, "text_data";
        4, "vector";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_keyframe_value_data_from_decoder;
    skip_fn skip_keyframe_value_data_from_decoder;
    module "Elixir.Figler.Schema.KeyframeValueData";
    definition "KeyframeValueData";
    fields [
        1, "value", false, decode_sparse_keyframe_any_value_from_decoder, false, false, skip_keyframe_any_value_from_decoder;
        2, "value_type", false, decode_sparse_keyframe_value_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_keyframe_track_parameter_type_from_decoder;
    variants [
        0, "invalid";
        1, "manual";
        2, "animation_preset";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_manual_keyframe_track_parameter_from_decoder;
    skip_fn skip_manual_keyframe_track_parameter_from_decoder;
    module "Elixir.Figler.Schema.ManualKeyframeTrackParameter";
    definition "ManualKeyframeTrackParameter";
    fields [
        1, "keyframe_track_id", false, decode_sparse_keyframe_track_id_from_decoder, false, false, skip_keyframe_track_id_from_decoder;
        2, "timeline_def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_animation_preset_keyframe_track_parameter_from_decoder;
    skip_fn skip_animation_preset_keyframe_track_parameter_from_decoder;
    module "Elixir.Figler.Schema.AnimationPresetKeyframeTrackParameter";
    definition "AnimationPresetKeyframeTrackParameter";
    fields [
        1, "animation_preset_id", false, decode_sparse_animation_preset_id_from_decoder, false, false, skip_animation_preset_id_from_decoder;
        2, "keyframe_track_id", false, decode_sparse_keyframe_track_id_from_decoder, false, false, skip_keyframe_track_id_from_decoder;
        3, "timeline_def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_keyframe_track_any_parameter_from_decoder;
    skip_fn skip_keyframe_track_any_parameter_from_decoder;
    module "Elixir.Figler.Schema.KeyframeTrackAnyParameter";
    definition "KeyframeTrackAnyParameter";
    fields [
        1, "manual", false, decode_sparse_manual_keyframe_track_parameter_from_decoder, false, false, skip_manual_keyframe_track_parameter_from_decoder;
        2, "animation_preset", false, decode_sparse_animation_preset_keyframe_track_parameter_from_decoder, false, false, skip_animation_preset_keyframe_track_parameter_from_decoder;
        3, "animation_style_binding_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_keyframe_track_parameter_from_decoder;
    skip_fn skip_keyframe_track_parameter_from_decoder;
    module "Elixir.Figler.Schema.KeyframeTrackParameter";
    definition "KeyframeTrackParameter";
    fields [
        1, "value", false, decode_sparse_keyframe_track_any_parameter_from_decoder, false, false, skip_keyframe_track_any_parameter_from_decoder;
        2, "type", false, decode_sparse_keyframe_track_parameter_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_keyframe_track_parameter_value_from_decoder;
    skip_fn skip_keyframe_track_parameter_value_from_decoder;
    module "Elixir.Figler.Schema.KeyframeTrackParameterValue";
    definition "KeyframeTrackParameterValue";
    fields [
        1, "parameters", true, decode_sparse_keyframe_track_parameter_from_decoder, true, false, skip_keyframe_track_parameter_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_animation_presets_from_decoder;
    skip_fn skip_animation_presets_from_decoder;
    module "Elixir.Figler.Schema.AnimationPresets";
    definition "AnimationPresets";
    fields [
        1, "presets", true, decode_sparse_animation_preset_data_from_decoder, true, false, skip_animation_preset_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_animation_preset_data_from_decoder;
    skip_fn skip_animation_preset_data_from_decoder;
    module "Elixir.Figler.Schema.AnimationPresetData";
    definition "AnimationPresetData";
    fields [
        1, "animation_preset_id", false, decode_sparse_animation_preset_id_from_decoder, false, false, skip_animation_preset_id_from_decoder;
        2, "timeline_def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_style_animation_from_decoder;
    skip_fn skip_style_animation_from_decoder;
    module "Elixir.Figler.Schema.StyleAnimation";
    definition "StyleAnimation";
    fields [
        1, "animation_preset_id", false, decode_sparse_animation_preset_id_from_decoder, false, false, skip_animation_preset_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_style_id_for_animation_from_decoder;
    skip_fn skip_style_id_for_animation_from_decoder;
    module "Elixir.Figler.Schema.StyleIdForAnimation";
    definition "StyleIdForAnimation";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "timeline_def_id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "animation_style_id", false, decode_sparse_style_id_from_decoder, false, false, skip_style_id_from_decoder;
        4, "timeline_offset", false, kiwi_int64_value, false, false, kiwi_skip_int64_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_tools_from_decoder;
    skip_fn skip_tools_from_decoder;
    module "Elixir.Figler.Schema.Tools";
    definition "Tools";
    fields [
        1, "tools", true, decode_sparse_tool_data_from_decoder, true, false, skip_tool_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_tool_data_from_decoder;
    skip_fn skip_tool_data_from_decoder;
    module "Elixir.Figler.Schema.ToolData";
    definition "ToolData";
    fields [
        1, "tool_id", false, decode_sparse_tool_id_from_decoder, false, false, skip_tool_id_from_decoder;
        2, "backing_code_component_id", false, decode_sparse_code_component_id_from_decoder, false, false, skip_code_component_id_from_decoder;
        3, "component_prop_assignments", true, decode_sparse_component_prop_assignment_from_decoder, true, false, skip_component_prop_assignment_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_custom_effects_from_decoder;
    skip_fn skip_custom_effects_from_decoder;
    module "Elixir.Figler.Schema.CustomEffects";
    definition "CustomEffects";
    fields [
        1, "custom_effects", true, decode_sparse_custom_effect_data_from_decoder, true, false, skip_custom_effect_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_custom_effect_data_from_decoder;
    skip_fn skip_custom_effect_data_from_decoder;
    module "Elixir.Figler.Schema.CustomEffectData";
    definition "CustomEffectData";
    fields [
        1, "custom_effect_id", false, decode_sparse_custom_effect_id_from_decoder, false, false, skip_custom_effect_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_spring_params_from_decoder;
    skip_fn skip_spring_params_from_decoder;
    module "Elixir.Figler.Schema.SpringParams";
    definition "SpringParams";
    fields [
        1, "stiffness", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "damping", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "mass", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transition_easing_any_value_from_decoder;
    skip_fn skip_transition_easing_any_value_from_decoder;
    module "Elixir.Figler.Schema.TransitionEasingAnyValue";
    definition "TransitionEasingAnyValue";
    fields [
        1, "spring_easing", false, decode_sparse_spring_params_from_decoder, false, false, skip_spring_params_from_decoder;
        2, "bezier_easing", false, decode_sparse_bezier_handles_from_decoder, false, false, skip_bezier_handles_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_easing_data_from_decoder;
    skip_fn skip_easing_data_from_decoder;
    module "Elixir.Figler.Schema.EasingData";
    definition "EasingData";
    fields [
        1, "easing_type", false, decode_sparse_easing_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "easing_value", false, decode_sparse_transition_easing_any_value_from_decoder, false, false, skip_transition_easing_any_value_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transition_override_from_decoder;
    skip_fn skip_transition_override_from_decoder;
    module "Elixir.Figler.Schema.TransitionOverride";
    definition "TransitionOverride";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "duration", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "duration_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        4, "delay", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "delay_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        6, "easing", false, decode_sparse_easing_data_from_decoder, false, false, skip_easing_data_from_decoder;
        7, "easing_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        8, "created_at_ms", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        9, "interaction_i_ds", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
        10, "disabled", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transition_override_data_from_decoder;
    skip_fn skip_transition_override_data_from_decoder;
    module "Elixir.Figler.Schema.TransitionOverrideData";
    definition "TransitionOverrideData";
    fields [
        1, "all", true, decode_sparse_transition_override_from_decoder, true, false, skip_transition_override_from_decoder;
        2, "property_overrides", false, decode_sparse_transition_override_prop_map_from_decoder, false, false, skip_transition_override_prop_map_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_transition_override_prop_from_decoder;
    variants [
        0, "all";
        1, "opacity";
        2, "translation";
        3, "rotation";
        4, "scale";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_transition_override_binding_top_level_field_from_decoder;
    variants [
        0, "missing";
        1, "parameter_consumption_map";
        2, "effect_data";
        3, "fill_paint_data";
        4, "stroke_paint_data";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transition_override_binding_location_from_decoder;
    skip_fn skip_transition_override_binding_location_from_decoder;
    module "Elixir.Figler.Schema.TransitionOverrideBindingLocation";
    definition "TransitionOverrideBindingLocation";
    fields [
        1, "top_level_field", false, decode_sparse_transition_override_binding_top_level_field_from_decoder, false, false, kiwi_skip_uint_value;
        2, "parameter_field_value", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        3, "index", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        4, "effect_parametrized_field_value", false, kiwi_int_value, false, false, kiwi_skip_int_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_keyframe_binding_effect_parametrized_field_from_decoder;
    variants [
        0, "missing";
        1, "offset_x";
        2, "offset_y";
        3, "radius";
        4, "spread";
        5, "color";
        6, "refraction_radius";
        7, "specular_angle";
        8, "specular_intensity";
        9, "chromatic_aberration";
        10, "splay";
        11, "refraction_intensity";
        12, "start_radius";
        13, "start_offset_x";
        14, "start_offset_y";
        15, "end_offset_x";
        16, "end_offset_y";
        17, "noise_size_x";
        18, "noise_size_y";
        19, "density";
        20, "effect_opacity";
        21, "secondary_color";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_contents_keyframe_binding_location_from_decoder;
    skip_fn skip_node_contents_keyframe_binding_location_from_decoder;
    module "Elixir.Figler.Schema.NodeContentsKeyframeBindingLocation";
    definition "NodeContentsKeyframeBindingLocation";
    fields [
        1, "top_level_field", false, decode_sparse_transition_override_binding_top_level_field_from_decoder, false, false, kiwi_skip_uint_value;
        2, "parameter_field_value", false, decode_sparse_variable_field_from_decoder, false, false, kiwi_skip_uint_value;
        3, "index", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        4, "effect_parametrized_field_value", false, decode_sparse_keyframe_binding_effect_parametrized_field_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transition_override_prop_map_from_decoder;
    skip_fn skip_transition_override_prop_map_from_decoder;
    module "Elixir.Figler.Schema.TransitionOverridePropMap";
    definition "TransitionOverridePropMap";
    fields [
        1, "entries", true, decode_sparse_transition_override_prop_map_entry_from_decoder, true, false, skip_transition_override_prop_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_transition_override_prop_map_entry_from_decoder;
    skip_fn skip_transition_override_prop_map_entry_from_decoder;
    module "Elixir.Figler.Schema.TransitionOverridePropMapEntry";
    definition "TransitionOverridePropMapEntry";
    fields [
        1, "prop", false, decode_sparse_transition_override_prop_from_decoder, false, false, kiwi_skip_uint_value;
        2, "overrides", true, decode_sparse_transition_override_from_decoder, true, false, skip_transition_override_from_decoder;
        3, "binding_location", false, decode_sparse_transition_override_binding_location_from_decoder, false, false, skip_transition_override_binding_location_from_decoder;
        4, "node_contents_binding_location", false, decode_sparse_node_contents_keyframe_binding_location_from_decoder, false, false, skip_node_contents_keyframe_binding_location_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_code_syntax_platform_from_decoder;
    variants [
        0, "web";
        1, "android";
        2, "i_os";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_optional_vector_from_decoder;
    skip_fn skip_optional_vector_from_decoder;
    module "Elixir.Figler.Schema.OptionalVector";
    definition "OptionalVector";
    fields [
        1, "value", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_html_tag_from_decoder;
    variants [
        0, "auto";
        1, "article";
        2, "section";
        3, "nav";
        4, "aside";
        5, "h1";
        6, "h2";
        7, "h3";
        8, "h4";
        9, "h5";
        10, "h6";
        11, "hgroup";
        12, "header";
        13, "footer";
        14, "address";
        15, "p";
        16, "hr";
        17, "pre";
        18, "blockquote";
        19, "ol";
        20, "ul";
        21, "menu";
        22, "li";
        23, "dl";
        24, "dt";
        25, "dd";
        26, "figure";
        27, "figcaption";
        28, "main";
        29, "div";
        30, "a";
        31, "em";
        32, "strong";
        33, "small";
        34, "s";
        35, "cite";
        36, "q";
        37, "dfn";
        38, "abbr";
        39, "ruby";
        40, "rt";
        41, "rp";
        42, "data";
        43, "time";
        44, "code";
        45, "var";
        46, "samp";
        47, "kbd";
        48, "sub";
        49, "sup";
        50, "i";
        51, "b";
        52, "u";
        53, "mark";
        54, "bdi";
        55, "bdo";
        56, "span";
        57, "br";
        58, "wbr";
        59, "picture";
        60, "source";
        61, "img";
        62, "form";
        63, "label";
        64, "input";
        65, "button";
        66, "select";
        67, "datalist";
        68, "optgroup";
        69, "option";
        70, "textarea";
        71, "output";
        72, "progress";
        73, "meter";
        74, "fieldset";
        75, "legend";
        76, "video";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_aria_role_from_decoder;
    variants [
        0, "auto";
        1, "button";
        2, "checkbox";
        3, "gridcell";
        4, "link";
        5, "menuitem";
        6, "menuitemcheckbox";
        7, "menuitemradio";
        8, "option";
        9, "progressbar";
        10, "radio";
        11, "scrollbar";
        12, "searchbox";
        13, "separator";
        14, "slider";
        15, "spinbutton";
        16, "switch";
        17, "tab";
        18, "tabpanel";
        19, "textbox";
        20, "treeitem";
        21, "combobox";
        22, "grid";
        23, "listbox";
        24, "menu";
        25, "menubar";
        26, "radiogroup";
        27, "tablist";
        28, "tree";
        29, "treegrid";
        30, "application";
        31, "article";
        32, "blockquote";
        33, "caption";
        34, "cell";
        35, "columnheader";
        36, "definition";
        37, "deletion";
        38, "directory";
        39, "document";
        40, "emphasis";
        41, "feed";
        42, "figure";
        43, "generic";
        44, "group";
        45, "heading";
        46, "img";
        47, "insertion";
        48, "list";
        49, "listitem";
        50, "math";
        51, "meter";
        52, "none";
        53, "note";
        54, "paragraph";
        55, "presentation";
        56, "row";
        57, "rowgroup";
        58, "rowheader";
        59, "strong";
        60, "subscript";
        61, "superscript";
        62, "table";
        63, "term";
        64, "time";
        65, "toolbar";
        66, "tooltip";
        67, "banner";
        68, "complementary";
        69, "contentinfo";
        70, "form";
        71, "main";
        72, "navigation";
        73, "region";
        74, "search";
        75, "alert";
        76, "log";
        77, "marquee";
        78, "status";
        79, "timer";
        80, "alertdialog";
        81, "dialog";
        82, "image";
        83, "heading_1";
        84, "heading_2";
        85, "heading_3";
        86, "heading_4";
        87, "heading_5";
        88, "heading_6";
        89, "header";
        90, "footer";
        91, "sidebar";
        92, "section";
        93, "maincontent";
        94, "table_cell";
        95, "widget";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_migration_status_from_decoder;
    skip_fn skip_migration_status_from_decoder;
    module "Elixir.Figler.Schema.MigrationStatus";
    definition "MigrationStatus";
    fields [
        1, "dsd_cleanup", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_color_profile_from_decoder;
    variants [
        0, "srgb";
        1, "display_p3";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_document_color_profile_from_decoder;
    variants [
        0, "legacy";
        1, "srgb";
        2, "display_p3";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_child_reading_direction_from_decoder;
    variants [
        0, "none";
        1, "left_to_right";
        2, "right_to_left";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_aria_attribute_any_value_from_decoder;
    skip_fn skip_aria_attribute_any_value_from_decoder;
    module "Elixir.Figler.Schema.ARIAAttributeAnyValue";
    definition "ARIAAttributeAnyValue";
    fields [
        1, "bool_value", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        2, "string_value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "float_value", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "int_value", false, kiwi_int_value, false, false, kiwi_skip_int_value;
        5, "string_array_value", true, kiwi_string_value, true, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_aria_attribute_data_type_from_decoder;
    variants [
        0, "boolean";
        1, "string";
        2, "float";
        3, "int";
        4, "string_list";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_aria_attribute_data_from_decoder;
    skip_fn skip_aria_attribute_data_from_decoder;
    module "Elixir.Figler.Schema.ARIAAttributeData";
    definition "ARIAAttributeData";
    fields [
        1, "type", false, decode_sparse_aria_attribute_data_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "value", false, decode_sparse_aria_attribute_any_value_from_decoder, false, false, skip_aria_attribute_any_value_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_aria_attributes_map_from_decoder;
    skip_fn skip_aria_attributes_map_from_decoder;
    module "Elixir.Figler.Schema.ARIAAttributesMap";
    definition "ARIAAttributesMap";
    fields [
        1, "entries", true, decode_sparse_aria_attributes_map_entry_from_decoder, true, false, skip_aria_attributes_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_aria_attributes_map_entry_from_decoder;
    skip_fn skip_aria_attributes_map_entry_from_decoder;
    module "Elixir.Figler.Schema.ARIAAttributesMapEntry";
    definition "ARIAAttributesMapEntry";
    fields [
        1, "attribute", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "value", false, decode_sparse_aria_attribute_data_from_decoder, false, false, skip_aria_attribute_data_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_handoff_status_map_entry_from_decoder;
    skip_fn skip_handoff_status_map_entry_from_decoder;
    module "Elixir.Figler.Schema.HandoffStatusMapEntry";
    definition "HandoffStatusMapEntry";
    fields [
        1, "guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "handoff_status", false, decode_sparse_section_status_info_from_decoder, false, false, skip_section_status_info_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_handoff_status_map_from_decoder;
    skip_fn skip_handoff_status_map_from_decoder;
    module "Elixir.Figler.Schema.HandoffStatusMap";
    definition "HandoffStatusMap";
    fields [
        1, "entries", true, decode_sparse_handoff_status_map_entry_from_decoder, true, false, skip_handoff_status_map_entry_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_edit_scope_info_from_decoder;
    skip_fn skip_edit_scope_info_from_decoder;
    module "Elixir.Figler.Schema.EditScopeInfo";
    definition "EditScopeInfo";
    fields [
        1, "edit_scope_stacks", true, decode_sparse_edit_scope_stack_from_decoder, true, false, skip_edit_scope_stack_from_decoder;
        2, "snapshots", true, decode_sparse_edit_scope_snapshot_from_decoder, true, false, skip_edit_scope_snapshot_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_edit_scope_snapshot_from_decoder;
    skip_fn skip_edit_scope_snapshot_from_decoder;
    module "Elixir.Figler.Schema.EditScopeSnapshot";
    definition "EditScopeSnapshot";
    fields [
        1, "frames", true, decode_sparse_edit_scope_stack_from_decoder, true, false, skip_edit_scope_stack_from_decoder;
        2, "node_change_field_numbers", true, kiwi_uint_value, true, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_edit_scope_stack_from_decoder;
    skip_fn skip_edit_scope_stack_from_decoder;
    module "Elixir.Figler.Schema.EditScopeStack";
    definition "EditScopeStack";
    fields [
        1, "stack", true, decode_sparse_edit_scope_from_decoder, true, false, skip_edit_scope_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_edit_scope_from_decoder;
    skip_fn skip_edit_scope_from_decoder;
    module "Elixir.Figler.Schema.EditScope";
    definition "EditScope";
    fields [
        1, "type", false, decode_sparse_edit_scope_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "label", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "editor_type", false, decode_sparse_editor_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_edit_scope_type_from_decoder;
    variants [
        0, "invalid";
        1, "test_setup";
        2, "user";
        3, "plugin";
        4, "system";
        5, "rest_api";
        6, "onboarding";
        7, "autosave";
        8, "ai";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_section_preset_state_from_decoder;
    variants [
        0, "inserted";
        1, "user_edited";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_emoji_image_set_from_decoder;
    variants [
        0, "apple";
        1, "noto";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_selection_region_focus_type_from_decoder;
    variants [
        0, "none";
        1, "primary";
        2, "secondary";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_section_preset_info_from_decoder;
    skip_fn skip_section_preset_info_from_decoder;
    module "Elixir.Figler.Schema.SectionPresetInfo";
    definition "SectionPresetInfo";
    fields [
        1, "shelf_id", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        2, "template_id", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
        3, "template_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "state", false, decode_sparse_section_preset_state_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_clipboard_selection_region_from_decoder;
    skip_fn skip_clipboard_selection_region_from_decoder;
    module "Elixir.Figler.Schema.ClipboardSelectionRegion";
    definition "ClipboardSelectionRegion";
    fields [
        1, "parent", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "nodes", true, decode_sparse_guid_from_decoder, true, false, skip_guid_from_decoder;
        3, "enclosing_frame_offset", false, decode_sparse_vector_from_decoder, false, false, skip_vector_from_decoder;
        4, "paste_is_partially_outside_enclosing_frame", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        5, "focus_type", false, decode_sparse_selection_region_focus_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_first_draft_kit_type_from_decoder;
    variants [
        0, "local";
        1, "library";
        2, "none";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_first_draft_kit_from_decoder;
    skip_fn skip_first_draft_kit_from_decoder;
    module "Elixir.Figler.Schema.FirstDraftKit";
    definition "FirstDraftKit";
    fields [
        1, "key", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "type", false, decode_sparse_first_draft_kit_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_first_draft_data_from_decoder;
    skip_fn skip_first_draft_data_from_decoder;
    module "Elixir.Figler.Schema.FirstDraftData";
    definition "FirstDraftData";
    fields [
        1, "generation_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "kit", false, decode_sparse_first_draft_kit_from_decoder, false, false, skip_first_draft_kit_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_first_draft_kit_element_type_from_decoder;
    variants [
        0, "none";
        1, "building_block";
        2, "grouped_component";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_first_draft_kit_element_data_from_decoder;
    skip_fn skip_first_draft_kit_element_data_from_decoder;
    module "Elixir.Figler.Schema.FirstDraftKitElementData";
    definition "FirstDraftKitElementData";
    fields [
        1, "type", false, decode_sparse_first_draft_kit_element_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_platform_shape_property_from_decoder;
    variants [
        0, "fill";
        1, "stroke";
        2, "text";
        3, "stroke_color";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_platform_shape_behavior_type_from_decoder;
    variants [
        0, "shape";
        1, "container";
        2, "advanced_container";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_platform_shape_property_map_entry_from_decoder;
    skip_fn skip_platform_shape_property_map_entry_from_decoder;
    module "Elixir.Figler.Schema.PlatformShapePropertyMapEntry";
    definition "PlatformShapePropertyMapEntry";
    fields [
        1, "property", false, decode_sparse_platform_shape_property_from_decoder, false, false, kiwi_skip_uint_value;
        2, "node_paths", true, decode_sparse_guid_path_from_decoder, true, false, skip_guid_path_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_platform_shape_definition_from_decoder;
    skip_fn skip_platform_shape_definition_from_decoder;
    module "Elixir.Figler.Schema.PlatformShapeDefinition";
    definition "PlatformShapeDefinition";
    fields [
        1, "property_map_entries", true, decode_sparse_platform_shape_property_map_entry_from_decoder, true, false, skip_platform_shape_property_map_entry_from_decoder;
        2, "behavior_type", false, decode_sparse_platform_shape_behavior_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "thumbnail_node", false, decode_sparse_guid_path_from_decoder, false, false, skip_guid_path_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_behaviors_from_decoder;
    skip_fn skip_node_behaviors_from_decoder;
    module "Elixir.Figler.Schema.NodeBehaviors";
    definition "NodeBehaviors";
    fields [
        1, "link", false, decode_sparse_link_behavior_from_decoder, false, false, skip_link_behavior_from_decoder;
        2, "appear", false, decode_sparse_appear_behavior_from_decoder, false, false, skip_appear_behavior_from_decoder;
        3, "hover", false, decode_sparse_hover_behavior_from_decoder, false, false, skip_hover_behavior_from_decoder;
        4, "press", false, decode_sparse_press_behavior_from_decoder, false, false, skip_press_behavior_from_decoder;
        5, "focus", false, decode_sparse_focus_behavior_from_decoder, false, false, skip_focus_behavior_from_decoder;
        6, "scroll_parallax", false, decode_sparse_scroll_parallax_behavior_from_decoder, false, false, skip_scroll_parallax_behavior_from_decoder;
        7, "scroll_transform", false, decode_sparse_scroll_transform_behavior_from_decoder, false, false, skip_scroll_transform_behavior_from_decoder;
        8, "cursor", false, decode_sparse_cursor_behavior_from_decoder, false, false, skip_cursor_behavior_from_decoder;
        9, "marquee", false, decode_sparse_marquee_behavior_from_decoder, false, false, skip_marquee_behavior_from_decoder;
        10, "code", true, decode_sparse_code_behavior_from_decoder, true, false, skip_code_behavior_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_behavior_transition_from_decoder;
    skip_fn skip_behavior_transition_from_decoder;
    module "Elixir.Figler.Schema.BehaviorTransition";
    definition "BehaviorTransition";
    fields [
        1, "easing_type", false, decode_sparse_easing_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "easing_function", true, kiwi_float_value, true, false, kiwi_skip_float_value;
        3, "transition_duration", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "delay", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        5, "transition_duration_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        6, "delay_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_appear_behavior_trigger_from_decoder;
    variants [
        1, "page_load";
        2, "this_layer_in_view";
        3, "other_layer_in_view";
        4, "scroll_direction";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_relative_direction_from_decoder;
    variants [
        1, "up";
        2, "down";
        3, "left";
        4, "right";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_appear_behavior_from_decoder;
    skip_fn skip_appear_behavior_from_decoder;
    module "Elixir.Figler.Schema.AppearBehavior";
    definition "AppearBehavior";
    fields [
        1, "trigger", false, decode_sparse_appear_behavior_trigger_from_decoder, false, false, kiwi_skip_uint_value;
        2, "direction", false, decode_sparse_relative_direction_from_decoder, false, false, kiwi_skip_uint_value;
        3, "other_layer", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "enter_transition", false, decode_sparse_behavior_transition_from_decoder, false, false, skip_behavior_transition_from_decoder;
        5, "enter_state", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
        6, "exit_transition", false, decode_sparse_behavior_transition_from_decoder, false, false, skip_behavior_transition_from_decoder;
        7, "exit_state", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
        8, "plays_once", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        9, "plays_once_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        10, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_hover_behavior_from_decoder;
    skip_fn skip_hover_behavior_from_decoder;
    module "Elixir.Figler.Schema.HoverBehavior";
    definition "HoverBehavior";
    fields [
        1, "transition", false, decode_sparse_behavior_transition_from_decoder, false, false, skip_behavior_transition_from_decoder;
        2, "state", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
        3, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_press_behavior_from_decoder;
    skip_fn skip_press_behavior_from_decoder;
    module "Elixir.Figler.Schema.PressBehavior";
    definition "PressBehavior";
    fields [
        1, "transition", false, decode_sparse_behavior_transition_from_decoder, false, false, skip_behavior_transition_from_decoder;
        2, "state", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
        3, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_focus_behavior_from_decoder;
    skip_fn skip_focus_behavior_from_decoder;
    module "Elixir.Figler.Schema.FocusBehavior";
    definition "FocusBehavior";
    fields [
        1, "transition", false, decode_sparse_behavior_transition_from_decoder, false, false, skip_behavior_transition_from_decoder;
        2, "state", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
        3, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_scroll_parallax_behavior_from_decoder;
    skip_fn skip_scroll_parallax_behavior_from_decoder;
    module "Elixir.Figler.Schema.ScrollParallaxBehavior";
    definition "ScrollParallaxBehavior";
    fields [
        1, "axis", false, decode_sparse_scroll_direction_from_decoder, false, false, kiwi_skip_uint_value;
        2, "speed", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "relative_to_page", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        4, "speed_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        5, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_scroll_transform_behavior_trigger_from_decoder;
    variants [
        1, "page_height";
        2, "this_layer_in_view";
        3, "other_layer_in_view";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_scroll_transform_behavior_from_decoder;
    skip_fn skip_scroll_transform_behavior_from_decoder;
    module "Elixir.Figler.Schema.ScrollTransformBehavior";
    definition "ScrollTransformBehavior";
    fields [
        1, "trigger", false, decode_sparse_scroll_transform_behavior_trigger_from_decoder, false, false, kiwi_skip_uint_value;
        2, "other_layer", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        3, "transition", false, decode_sparse_behavior_transition_from_decoder, false, false, skip_behavior_transition_from_decoder;
        4, "from_state", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
        5, "to_state", false, decode_sparse_node_change_from_decoder, false, false, skip_node_change_from_decoder;
        6, "plays_once", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        7, "plays_once_var", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        8, "plays_once_var2", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        9, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cursor_behavior_from_decoder;
    skip_fn skip_cursor_behavior_from_decoder;
    module "Elixir.Figler.Schema.CursorBehavior";
    definition "CursorBehavior";
    fields [
        1, "hotspot_x", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "hotspot_y", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "cursor_guid", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_marquee_behavior_from_decoder;
    skip_fn skip_marquee_behavior_from_decoder;
    module "Elixir.Figler.Schema.MarqueeBehavior";
    definition "MarqueeBehavior";
    fields [
        1, "direction", false, decode_sparse_relative_direction_from_decoder, false, false, kiwi_skip_uint_value;
        2, "speed", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "should_loop_infinitely", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        4, "speed_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        5, "should_loop_infinitely_var", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        6, "pause_on_hover", false, decode_sparse_variable_data_from_decoder, false, false, skip_variable_data_from_decoder;
        7, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_code_behavior_from_decoder;
    skip_fn skip_code_behavior_from_decoder;
    module "Elixir.Figler.Schema.CodeBehavior";
    definition "CodeBehavior";
    fields [
        1, "code_component_id", false, decode_sparse_code_component_id_from_decoder, false, false, skip_code_component_id_from_decoder;
        2, "component_prop_assignments", true, decode_sparse_component_prop_assignment_from_decoder, true, false, skip_component_prop_assignment_from_decoder;
        3, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_client_rendered_metadata_from_decoder;
    skip_fn skip_client_rendered_metadata_from_decoder;
    module "Elixir.Figler.Schema.ClientRenderedMetadata";
    definition "ClientRenderedMetadata";
    fields [
        1, "load_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "tracking_session_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "tracking_session_sequence_id", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        4, "reconnect_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_link_behavior_type_from_decoder;
    variants [
        1, "url";
        2, "page";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_link_behavior_from_decoder;
    skip_fn skip_link_behavior_from_decoder;
    module "Elixir.Figler.Schema.LinkBehavior";
    definition "LinkBehavior";
    fields [
        1, "type", false, decode_sparse_link_behavior_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "url", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "page", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        4, "open_in_new_window", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_variable_id_or_variable_override_id_from_decoder;
    skip_fn skip_variable_id_or_variable_override_id_from_decoder;
    module "Elixir.Figler.Schema.VariableIdOrVariableOverrideId";
    definition "VariableIdOrVariableOverrideId";
    fields [
        1, "variable_id", false, decode_sparse_variable_id_from_decoder, false, false, skip_variable_id_from_decoder;
        2, "variable_override_id", false, decode_sparse_variable_override_id_from_decoder, false, false, skip_variable_override_id_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_slide_theme_data_from_decoder;
    skip_fn skip_slide_theme_data_from_decoder;
    module "Elixir.Figler.Schema.SlideThemeData";
    definition "SlideThemeData";
    fields [
        1, "theme_id", false, decode_sparse_theme_id_from_decoder, false, false, skip_theme_id_from_decoder;
        2, "version", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_slide_number_from_decoder;
    variants [
        0, "none";
        1, "slide";
        2, "section";
        3, "subsection";
        4, "total_within_deck";
        5, "total_within_section";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_node_chat_message_type_from_decoder;
    variants [
        0, "user_message";
        1, "assistant_message";
        2, "tool_message";
        3, "system_message";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_chat_message_from_decoder;
    skip_fn skip_node_chat_message_from_decoder;
    module "Elixir.Figler.Schema.NodeChatMessage";
    definition "NodeChatMessage";
    fields [
        1, "id", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "type", false, decode_sparse_node_chat_message_type_from_decoder, false, false, kiwi_skip_uint_value;
        3, "user_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        4, "text_content", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "sent_at", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        6, "tool_calls", true, decode_sparse_node_chat_tool_call_from_decoder, true, false, skip_node_chat_tool_call_from_decoder;
        7, "tool_results", true, decode_sparse_node_chat_tool_result_from_decoder, true, false, skip_node_chat_tool_result_from_decoder;
        8, "sent_at64", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_chat_tool_call_from_decoder;
    skip_fn skip_node_chat_tool_call_from_decoder;
    module "Elixir.Figler.Schema.NodeChatToolCall";
    definition "NodeChatToolCall";
    fields [
        1, "tool_call_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "tool_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "args_json", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_chat_tool_result_from_decoder;
    skip_fn skip_node_chat_tool_result_from_decoder;
    module "Elixir.Figler.Schema.NodeChatToolResult";
    definition "NodeChatToolResult";
    fields [
        1, "tool_call_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "tool_name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "result_json", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_chat_exchange_from_decoder;
    skip_fn skip_node_chat_exchange_from_decoder;
    module "Elixir.Figler.Schema.NodeChatExchange";
    definition "NodeChatExchange";
    fields [
        1, "node", false, decode_sparse_guid_from_decoder, false, false, skip_guid_from_decoder;
        2, "messages", true, decode_sparse_node_chat_message_from_decoder, true, false, skip_node_chat_message_from_decoder;
        3, "is_typing", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
        4, "file_updates", true, decode_sparse_file_update_from_decoder, true, false, skip_file_update_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_node_chat_compression_state_from_decoder;
    skip_fn skip_node_chat_compression_state_from_decoder;
    module "Elixir.Figler.Schema.NodeChatCompressionState";
    definition "NodeChatCompressionState";
    fields [
        1, "start_index", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "summary", false, kiwi_string_value, false, false, kiwi_skip_string_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_file_update_from_decoder;
    skip_fn skip_file_update_from_decoder;
    module "Elixir.Figler.Schema.FileUpdate";
    definition "FileUpdate";
    fields [
        1, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "contents", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        3, "is_deleted", false, kiwi_bool_value, false, false, kiwi_skip_bool_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_ai_chat_content_part_from_decoder;
    skip_fn skip_ai_chat_content_part_from_decoder;
    module "Elixir.Figler.Schema.AIChatContentPart";
    definition "AIChatContentPart";
    fields [
        1, "type", false, decode_sparse_ai_chat_content_part_type_from_decoder, false, false, kiwi_skip_uint_value;
        2, "value", false, decode_sparse_ai_chat_content_part_any_value_from_decoder, false, false, skip_ai_chat_content_part_any_value_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_ai_chat_content_part_type_from_decoder;
    variants [
        0, "invalid";
        1, "text";
        2, "selected_node_ids";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_ai_chat_content_part_any_value_from_decoder;
    skip_fn skip_ai_chat_content_part_any_value_from_decoder;
    module "Elixir.Figler.Schema.AIChatContentPartAnyValue";
    definition "AIChatContentPartAnyValue";
    fields [
        1, "text_value", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "selected_node_ids", true, kiwi_string_value, true, false, kiwi_skip_string_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_ai_chat_message_role_from_decoder;
    variants [
        0, "user";
        1, "assistant";
        2, "tool";
        3, "system";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_ai_chat_message_from_decoder;
    skip_fn skip_ai_chat_message_from_decoder;
    module "Elixir.Figler.Schema.AIChatMessage";
    definition "AIChatMessage";
    fields [
        1, "created_at_ms", false, kiwi_uint_value, false, false, kiwi_skip_uint_value;
        2, "role", false, decode_sparse_ai_chat_message_role_from_decoder, false, false, kiwi_skip_uint_value;
        3, "content", true, decode_sparse_ai_chat_content_part_from_decoder, true, false, skip_ai_chat_content_part_from_decoder;
        4, "client_id", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        5, "created_at_ms64", false, kiwi_uint64_value, false, false, kiwi_skip_uint64_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_ai_chat_thread_from_decoder;
    skip_fn skip_ai_chat_thread_from_decoder;
    module "Elixir.Figler.Schema.AIChatThread";
    definition "AIChatThread";
    fields [
        1, "messages", true, decode_sparse_ai_chat_message_from_decoder, true, false, skip_ai_chat_message_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_cooper_template_type_from_decoder;
    variants [
        0, "custom";
        1, "twitter_post";
        2, "linkedin_post";
        3, "insta_post_square";
        4, "insta_post_portrait";
        5, "insta_story";
        6, "insta_ad";
        7, "facebook_post";
        8, "facebook_cover_photo";
        9, "facebook_event_cover";
        10, "facebook_ad_portrait";
        11, "facebook_ad_square";
        12, "pinterest_ad_pin";
        13, "twitter_banner";
        15, "linkedin_post_square";
        16, "linkedin_post_portrait";
        17, "linkedin_post_landscape";
        18, "linkedin_profile_banner";
        19, "linkedin_article_banner";
        20, "linkedin_ad_landscape";
        21, "linkedin_ad_square";
        22, "linkedin_ad_vertical";
        23, "youtube_thumbnail";
        24, "youtube_banner";
        25, "youtube_ad";
        26, "twitch_banner";
        27, "google_leaderboard_ad";
        28, "google_large_ad";
        29, "google_med_ad";
        30, "google_mobile_banner_ad";
        31, "google_skyscraper_ad";
        32, "card_horizontal";
        33, "card_vertical";
        34, "print_us_letter";
        35, "poster";
        36, "banner_standard";
        37, "banner_wide";
        38, "banner_ultrawide";
        39, "name_tag_portrait";
        40, "name_tag_landscape";
        41, "insta_reel_cover";
        42, "zoom_background";
        43, "tiktok_post";
        44, "insta_ad_portrait";
        45, "insta_post_tall_portrait";
        46, "twitter_post_square";
        47, "facebook_post_square";
        48, "facebook_post_portrait";
        49, "facebook_story";
        50, "google_square_ad";
        51, "google_small_square_ad";
        52, "google_narrow_skyscraper_ad";
        53, "google_half_page_ad";
        54, "google_large_leaderboard_ad";
        55, "google_billboard_ad";
        56, "google_banner_leaderboard_ad";
        57, "google_top_banner_ad";
        58, "google_mobile_leaderboard_banner_ad";
        59, "google_large_mobile_banner_ad";
        60, "google_mobile_interstitial_ad";
        61, "google_mobile_med_rectangle_ad";
        62, "pinterest_pin_standard";
        63, "pinterest_pin_square";
        64, "pinterest_ad_square";
        65, "print_a4";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_cooper_template_data_from_decoder;
    skip_fn skip_cooper_template_data_from_decoder;
    module "Elixir.Figler.Schema.CooperTemplateData";
    definition "CooperTemplateData";
    fields [
        1, "type", false, decode_sparse_cooper_template_type_from_decoder, false, false, kiwi_skip_uint_value;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_image_import_map_from_decoder;
    skip_fn skip_image_import_map_from_decoder;
    module "Elixir.Figler.Schema.ImageImportMap";
    definition "ImageImportMap";
    fields [
        1, "imports", true, decode_sparse_image_import_from_decoder, true, false, skip_image_import_from_decoder;
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_image_import_from_decoder;
    skip_fn skip_image_import_from_decoder;
    module "Elixir.Figler.Schema.ImageImport";
    definition "ImageImport";
    fields [
        1, "name", false, kiwi_string_value, false, false, kiwi_skip_string_value;
        2, "image", false, decode_sparse_image_from_decoder, false, false, skip_image_from_decoder;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_interpolation_type_from_decoder;
    variants [
        0, "hold";
        1, "bezier";
        2, "spring";
    ] }

kiwi_sparse_skip_message_decoder! { 
    sparse_fn decode_sparse_bezier_handles_from_decoder;
    skip_fn skip_bezier_handles_from_decoder;
    module "Elixir.Figler.Schema.BezierHandles";
    definition "BezierHandles";
    fields [
        1, "p1x", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        2, "p1y", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        3, "p2x", false, kiwi_float_value, false, false, kiwi_skip_float_value;
        4, "p2y", false, kiwi_float_value, false, false, kiwi_skip_float_value;
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_keyframe_operation_from_decoder;
    variants [
        0, "set";
        1, "scale";
        2, "offset";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_timeline_position_type_from_decoder;
    variants [
        0, "absolute";
        1, "relative";
    ] }

kiwi_enum_decoder! { 
    fn decode_sparse_playback_style_from_decoder;
    variants [
        0, "once";
        1, "loop";
        2, "boomerang";
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_guid_from_decoder;
    fields [
        false, false, kiwi_skip_uint_value;
        false, false, kiwi_skip_uint_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_color_from_decoder;
    fields [
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_vector_from_decoder;
    fields [
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_rect_from_decoder;
    fields [
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_color_stop_from_decoder;
    fields [
        false, false, skip_color_from_decoder;
        false, false, kiwi_skip_float_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_matrix_from_decoder;
    fields [
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_parent_index_from_decoder;
    fields [
        false, false, skip_guid_from_decoder;
        false, false, kiwi_skip_string_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_number_from_decoder;
    fields [
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_uint_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_font_name_from_decoder;
    fields [
        false, false, kiwi_skip_string_value;
        false, false, kiwi_skip_string_value;
        false, false, kiwi_skip_string_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_export_constraint_from_decoder;
    fields [
        false, false, kiwi_skip_uint_value;
        false, false, kiwi_skip_float_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_guid_mapping_from_decoder;
    fields [
        false, false, skip_guid_from_decoder;
        false, false, skip_guid_from_decoder;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_blob_from_decoder;
    fields [
        false, true, kiwi_skip_bytes_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_filter_color_adjust_from_decoder;
    fields [
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_index_range_from_decoder;
    fields [
        false, false, kiwi_skip_uint_value;
        false, false, kiwi_skip_uint_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_collaborative_text_op_id_from_decoder;
    fields [
        false, false, kiwi_skip_uint_value;
        false, false, kiwi_skip_uint_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_matrix4f_from_decoder;
    fields [
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
        false, false, kiwi_skip_float_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_number_vector2_d_from_decoder;
    fields [
        false, false, skip_number_from_decoder;
        false, false, skip_number_from_decoder;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_diagram_parent_index_from_decoder;
    fields [
        false, false, skip_guid_from_decoder;
        false, false, kiwi_skip_string_value;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_click_from_decoder;
    fields [
        false, false, kiwi_skip_uint_value;
        false, false, skip_vector_from_decoder;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_scroll_position_from_decoder;
    fields [
        false, false, skip_guid_from_decoder;
        false, false, skip_vector_from_decoder;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_triggered_overlay_from_decoder;
    fields [
        false, false, skip_guid_from_decoder;
        false, false, skip_guid_from_decoder;
        false, false, skip_guid_from_decoder;
    ] }

kiwi_skip_struct_decoder! { 
    fn skip_guid_and_encoded_offset_from_decoder;
    fields [
        false, false, skip_guid_from_decoder;
        false, false, kiwi_skip_uint_value;
    ] }

/// A decoded Kiwi value. Strings, byte arrays, records, and arrays are shared, so cloning a
/// value never copies its contents.
#[derive(Clone, Debug, PartialEq)]
pub enum KiwiValue {
    Bool(bool),
    Byte(u8),
    Int(i32),
    Uint(u32),
    Float(f32),
    String(std::sync::Arc<str>),
    Int64(i64),
    Uint64(u64),
    /// An enum value and the index of the enum's definition.
    Enum(u32, u32),
    Bytes(std::sync::Arc<[u8]>),
    Record(KiwiRecord),
    Array(std::sync::Arc<[KiwiValue]>),
}

/// A decoded Kiwi message or struct: its definition and the fields it sets, sorted by field
/// id. Records are immutable; changing one returns a new record sharing the unchanged values,
/// as an Elixir map does.
#[derive(Clone, Debug, PartialEq)]
pub struct KiwiRecord {
    definition: u32,
    fields: std::sync::Arc<[(u32, KiwiValue)]>,
}

/// A schema definition as generated record code describes it.
pub struct KiwiRecordDefinition {
    pub kind: u8,
    /// The definition's name in the schema.
    pub name: &'static str,
    /// The Elixir module named in a decoded map's `__kiwi_module__`.
    pub module: &'static str,
    /// Fields sorted by id; a struct's ids follow its wire order.
    pub fields: &'static [KiwiRecordField],
    /// Enum variants sorted by value.
    pub variants: &'static [KiwiRecordVariant],
}

pub struct KiwiRecordField {
    pub id: u32,
    /// The field's key in a decoded map.
    pub name: &'static str,
    /// A bitwise-negated primitive index when negative, otherwise a definition index.
    pub type_index: i32,
    pub array: bool,
}

pub struct KiwiRecordVariant {
    pub value: u32,
    /// The variant's atom in a decoded map.
    pub name: &'static str,
}

/// Declares a schema's records from one row per definition, in definition order:
///
///     NodeChange NODE_CHANGE 12 2 "NodeChange" "Elixir.Example.NodeChange"
///         [GUID 1 "guid" 3 false; ...] [];
///
/// names the definition's constants' type and index constant, its index and kind, its name and
/// Elixir module, then its fields (constant, id, key, type index, array) and enum variants
/// (constant, value, atom). It expands to the definition table the runtime reads, and the
/// `kiwi_record_definitions` and `kiwi_records` constants naming each definition, field, and
/// enum value.
macro_rules! kiwi_records {
    ($($type:ident $definition:ident $index:literal $kind:literal $name:literal $module:literal
        [$($field:ident $id:literal $key:literal $type_index:literal $array:literal;)*]
        [$($variant:ident $value:literal $atom:literal;)*];)*) => {
        static KIWI_RECORD_DEFINITIONS: &[KiwiRecordDefinition] = &[$(KiwiRecordDefinition {
            kind: $kind,
            name: $name,
            module: $module,
            fields: &[$(KiwiRecordField {
                id: $id,
                name: $key,
                type_index: $type_index,
                array: $array,
            }),*],
            variants: &[$(KiwiRecordVariant { value: $value, name: $atom }),*],
        }),*];

        pub mod kiwi_record_definitions {
            $(pub const $definition: u32 = $index;)*
        }

        pub mod kiwi_records {
            $(
                pub struct $type {}

                impl $type {
                    $(pub const $field: u32 = $id;)*
                    $(pub const $variant: u32 = $value;)*
                }
            )*
        }
    };
}

const KIWI_RECORD_ENUM: u8 = 0;
const KIWI_RECORD_STRUCT: u8 = 1;
const KIWI_RECORD_BYTE: i32 = !1;
const KIWI_RECORD_MAX_DEPTH: usize = 512;

impl KiwiRecord {
    /// A record of `definition` that sets no fields.
    pub fn new(definition: u32) -> Self {
        Self { definition, fields: std::sync::Arc::from([]) }
    }

    pub fn definition(&self) -> u32 {
        self.definition
    }

    pub fn len(&self) -> usize {
        self.fields.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// The fields the record sets, by id.
    pub fn fields(&self) -> impl Iterator<Item = (u32, &KiwiValue)> {
        self.fields.iter().map(|(id, value)| (*id, value))
    }

    pub fn get(&self, field: u32) -> Option<&KiwiValue> {
        self.position(field).ok().map(|index| &self.fields[index].1)
    }

    pub fn has(&self, field: u32) -> bool {
        self.position(field).is_ok()
    }

    /// The record a message or struct field holds.
    pub fn record(&self, field: u32) -> Option<&KiwiRecord> {
        match self.get(field) {
            Some(KiwiValue::Record(record)) => Some(record),
            _ => None,
        }
    }

    /// The values an array field holds; none when the field is unset.
    pub fn array(&self, field: u32) -> &[KiwiValue] {
        match self.get(field) {
            Some(KiwiValue::Array(values)) => values,
            _ => &[],
        }
    }

    /// The records an array field holds.
    pub fn records(&self, field: u32) -> Vec<&KiwiRecord> {
        self.array(field)
            .iter()
            .filter_map(|value| match value {
                KiwiValue::Record(record) => Some(record),
                _ => None,
            })
            .collect()
    }

    pub fn str(&self, field: u32) -> Option<&str> {
        match self.get(field) {
            Some(KiwiValue::String(value)) => Some(value),
            _ => None,
        }
    }

    pub fn bool(&self, field: u32) -> Option<bool> {
        match self.get(field) {
            Some(KiwiValue::Bool(value)) => Some(*value),
            _ => None,
        }
    }

    pub fn uint(&self, field: u32) -> Option<u32> {
        match self.get(field) {
            Some(KiwiValue::Uint(value)) => Some(*value),
            _ => None,
        }
    }

    pub fn int(&self, field: u32) -> Option<i32> {
        match self.get(field) {
            Some(KiwiValue::Int(value)) => Some(*value),
            _ => None,
        }
    }

    pub fn float(&self, field: u32) -> Option<f32> {
        match self.get(field) {
            Some(KiwiValue::Float(value)) => Some(*value),
            _ => None,
        }
    }

    /// The floats in array `field`; other values are left out.
    pub fn floats(&self, field: u32) -> Vec<f32> {
        self.array(field)
            .iter()
            .filter_map(|value| match value {
                KiwiValue::Float(value) => Some(*value),
                _ => None,
            })
            .collect()
    }

    /// The ids of the fields the record sets, in order.
    pub fn field_ids(&self) -> Vec<u32> {
        self.fields.iter().map(|(id, _)| *id).collect()
    }

    /// An enum field's value.
    pub fn enum_value(&self, field: u32) -> Option<u32> {
        match self.get(field) {
            Some(KiwiValue::Enum(value, _definition)) => Some(*value),
            _ => None,
        }
    }

    /// The record with `field` set to `value`.
    pub fn put(&self, field: u32, value: KiwiValue) -> Self {
        let mut fields = self.fields.to_vec();
        match self.position(field) {
            Ok(index) => fields[index].1 = value,
            Err(index) => fields.insert(index, (field, value)),
        }
        self.with_fields(fields)
    }

    /// The record with `field` holding `value`.
    pub fn put_bool(&self, field: u32, value: bool) -> Self {
        self.put(field, KiwiValue::Bool(value))
    }

    /// The record with `field` holding `value`.
    pub fn put_uint(&self, field: u32, value: u32) -> Self {
        self.put(field, KiwiValue::Uint(value))
    }

    /// The record with `field` holding `value`.
    pub fn put_float(&self, field: u32, value: f32) -> Self {
        self.put(field, KiwiValue::Float(value))
    }

    /// The record with `field` holding `value`.
    pub fn put_str(&self, field: u32, value: &str) -> Self {
        self.put(field, KiwiValue::String(value.into()))
    }

    /// The record with array `field` holding `values`.
    pub fn put_floats(&self, field: u32, values: Vec<f32>) -> Self {
        self.put(field, KiwiValue::Array(values.into_iter().map(KiwiValue::Float).collect()))
    }

    /// The record with `field` holding `record`.
    pub fn put_record(&self, field: u32, record: KiwiRecord) -> Self {
        self.put(field, KiwiValue::Record(record))
    }

    /// The record with `field` holding `value` of the enum defined at `definition`.
    pub fn put_enum(&self, field: u32, value: u32, definition: u32) -> Self {
        self.put(field, KiwiValue::Enum(value, definition))
    }

    /// The record with array `field` holding `records`.
    pub fn put_records(&self, field: u32, records: Vec<KiwiRecord>) -> Self {
        self.put(field, KiwiValue::Array(records.into_iter().map(KiwiValue::Record).collect()))
    }

    /// The record with each record in array `field` replaced by `update` of it. A record that
    /// does not set the field is returned as it is.
    pub fn map_records(&self, field: u32, update: impl Fn(&KiwiRecord) -> KiwiRecord) -> Self {
        match self.get(field) {
            Some(KiwiValue::Array(values)) => {
                let values = values
                    .iter()
                    .map(|value| match value {
                        KiwiValue::Record(record) => KiwiValue::Record(update(record)),
                        other => other.clone(),
                    })
                    .collect();
                self.put(field, KiwiValue::Array(values))
            }
            _ => self.clone(),
        }
    }

    /// The record with the record in `field` replaced by `update` of it, when it has one.
    pub fn map_record(&self, field: u32, update: impl Fn(&KiwiRecord) -> KiwiRecord) -> Self {
        match self.record(field) {
            Some(record) => self.put_record(field, update(record)),
            None => self.clone(),
        }
    }

    /// The record without `field`.
    pub fn delete(&self, field: u32) -> Self {
        match self.position(field) {
            Ok(index) => {
                let mut fields = self.fields.to_vec();
                fields.remove(index);
                self.with_fields(fields)
            }
            Err(_) => self.clone(),
        }
    }

    /// The record with every field `other` sets taken from `other`.
    pub fn merge(&self, other: &Self) -> Self {
        if other.is_empty() {
            return self.clone();
        }
        if self.is_empty() {
            return Self { definition: self.definition, fields: other.fields.clone() };
        }

        let mut fields = Vec::with_capacity(self.len() + other.len());
        let (mut left, mut right) = (self.fields.iter().peekable(), other.fields.iter().peekable());
        loop {
            match (left.peek(), right.peek()) {
                (Some((a, _)), Some((b, _))) if a < b => fields.push(left.next().unwrap().clone()),
                (Some((a, _)), Some((b, _))) if a == b => {
                    left.next();
                    fields.push(right.next().unwrap().clone());
                }
                (_, Some(_)) => fields.push(right.next().unwrap().clone()),
                (Some(_), None) => fields.push(left.next().unwrap().clone()),
                (None, None) => break,
            }
        }
        self.with_fields(fields)
    }

    /// The record keeping only `fields`.
    pub fn take(&self, fields: &[u32]) -> Self {
        self.with_fields(self.fields.iter().filter(|(id, _)| fields.contains(id)).cloned().collect())
    }

    /// The record without `fields`.
    pub fn drop(&self, fields: &[u32]) -> Self {
        if !self.fields.iter().any(|(id, _)| fields.contains(id)) {
            return self.clone();
        }
        self.with_fields(self.fields.iter().filter(|(id, _)| !fields.contains(id)).cloned().collect())
    }

    fn position(&self, field: u32) -> Result<usize, usize> {
        self.fields.binary_search_by_key(&field, |(id, _)| *id)
    }

    fn with_fields(&self, fields: Vec<(u32, KiwiValue)>) -> Self {
        Self { definition: self.definition, fields: fields.into() }
    }
}

/// The id of the field named `name` (its decoded-map key) in `definition`.
pub fn kiwi_record_field(definition: u32, name: &str) -> Option<u32> {
    KIWI_RECORD_DEFINITIONS
        .get(definition as usize)?
        .fields
        .iter()
        .find(|field| field.name == name)
        .map(|field| field.id)
}

/// Decodes a record of `definition`. Message fields the schema does not define are skipped
/// through the decoder's runtime schema, as generated decoders skip them.
pub fn kiwi_decode_record(decoder: &mut Decoder<'_>, definition: u32) -> NifResult<KiwiRecord> {
    kiwi_decode_record_at(decoder, definition, 0)
}

fn kiwi_decode_record_at(decoder: &mut Decoder<'_>, index: u32, depth: usize) -> NifResult<KiwiRecord> {
    if depth > KIWI_RECORD_MAX_DEPTH {
        return Err(Error::BadArg);
    }

    let definition = &KIWI_RECORD_DEFINITIONS[index as usize];
    let mut fields = Vec::new();

    if definition.kind == KIWI_RECORD_STRUCT {
        fields.reserve_exact(definition.fields.len());
        for field in definition.fields {
            fields.push((field.id, kiwi_decode_field(decoder, field, depth)?));
        }
    } else {
        loop {
            let id = decoder.read_var_uint()?;
            if id == 0 {
                break;
            }
            match definition.fields.binary_search_by_key(&id, |field| field.id) {
                Ok(position) => {
                    let value = kiwi_decode_field(decoder, &definition.fields[position], depth)?;
                    fields.push((id, value));
                }
                Err(_) => kiwi_unknown_field(decoder, definition.name, id)?,
            }
        }
        fields.sort_by_key(|(id, _)| *id);
    }

    Ok(KiwiRecord { definition: index, fields: fields.into() })
}

fn kiwi_decode_field(decoder: &mut Decoder<'_>, field: &KiwiRecordField, depth: usize) -> NifResult<KiwiValue> {
    if !field.array {
        return kiwi_decode_value(decoder, field.type_index, depth);
    }

    if field.type_index == KIWI_RECORD_BYTE {
        return Ok(KiwiValue::Bytes(decoder.read_byte_array_value()?.into()));
    }

    let count = decoder.read_var_uint()? as usize;
    let mut values = Vec::with_capacity(count.min(decoder.remaining()));
    for _ in 0..count {
        values.push(kiwi_decode_value(decoder, field.type_index, depth)?);
    }
    Ok(KiwiValue::Array(values.into()))
}

fn kiwi_decode_value(decoder: &mut Decoder<'_>, type_index: i32, depth: usize) -> NifResult<KiwiValue> {
    if type_index < 0 {
        return Ok(match !type_index {
            0 => KiwiValue::Bool(decoder.read_bool()?),
            1 => KiwiValue::Byte(decoder.read_byte()?),
            2 => KiwiValue::Int(decoder.read_var_int()?),
            3 => KiwiValue::Uint(decoder.read_var_uint()?),
            4 => KiwiValue::Float(decoder.read_var_float_value()?),
            5 => KiwiValue::String(decoder.read_string_str()?.into()),
            6 => KiwiValue::Int64(decoder.read_var_int64()?),
            _ => KiwiValue::Uint64(decoder.read_var_uint64()?),
        });
    }

    let index = type_index as u32;
    if KIWI_RECORD_DEFINITIONS[index as usize].kind == KIWI_RECORD_ENUM {
        Ok(KiwiValue::Enum(decoder.read_var_uint()?, index))
    } else {
        kiwi_decode_record_at(decoder, index, depth + 1).map(KiwiValue::Record)
    }
}

/// Encodes a record as the sparse map generated decoders return.
pub fn kiwi_encode_record<'a>(env: Env<'a>, record: &KiwiRecord) -> NifResult<Term<'a>> {
    kiwi_encode_record_fields(env, record, None)
}

/// Encodes a record as a sparse map holding only `only` of its fields, when given.
pub fn kiwi_encode_record_fields<'a>(
    env: Env<'a>,
    record: &KiwiRecord,
    only: Option<&[u32]>,
) -> NifResult<Term<'a>> {
    let definition = &KIWI_RECORD_DEFINITIONS[record.definition as usize];
    let mut keys = Vec::with_capacity(record.len() + 1);
    let mut values = Vec::with_capacity(record.len() + 1);
    keys.push(kiwi_atom(env, "__kiwi_module__").encode(env));
    values.push(kiwi_atom(env, definition.module).encode(env));

    for (id, value) in record.fields() {
        if only.is_some_and(|only| !only.contains(&id)) {
            continue;
        }
        let position = definition
            .fields
            .binary_search_by_key(&id, |field| field.id)
            .map_err(|_| Error::BadArg)?;
        keys.push(kiwi_atom(env, definition.fields[position].name).encode(env));
        values.push(kiwi_encode_value(env, value)?);
    }

    Term::map_from_term_arrays(env, &keys, &values)
}

fn kiwi_encode_value<'a>(env: Env<'a>, value: &KiwiValue) -> NifResult<Term<'a>> {
    Ok(match value {
        KiwiValue::Bool(value) => value.encode(env),
        KiwiValue::Byte(value) => value.encode(env),
        KiwiValue::Int(value) => value.encode(env),
        KiwiValue::Uint(value) => value.encode(env),
        KiwiValue::Float(value) => kiwi_encode_float(env, *value),
        KiwiValue::String(value) => value.as_ref().encode(env),
        KiwiValue::Int64(value) => value.encode(env),
        KiwiValue::Uint64(value) => value.encode(env),
        KiwiValue::Enum(value, definition) => {
            let variants = KIWI_RECORD_DEFINITIONS[*definition as usize].variants;
            match variants.binary_search_by_key(value, |variant| variant.value) {
                Ok(index) => kiwi_atom(env, variants[index].name).encode(env),
                Err(_) => value.encode(env),
            }
        }
        KiwiValue::Bytes(bytes) => {
            let mut binary = rustler::NewBinary::new(env, bytes.len());
            binary.as_mut_slice().copy_from_slice(bytes);
            Term::from(binary)
        }
        KiwiValue::Record(record) => kiwi_encode_record(env, record)?,
        KiwiValue::Array(values) => values
            .iter()
            .map(|value| kiwi_encode_value(env, value))
            .collect::<NifResult<Vec<_>>>()?
            .encode(env),
    })
}

/// Non-finite floats encode as the atoms Kiwi's Elixir decoder uses for them.
fn kiwi_encode_float<'a>(env: Env<'a>, value: f32) -> Term<'a> {
    if value.is_nan() {
        kiwi_atom(env, "nan").encode(env)
    } else if value == f32::INFINITY {
        kiwi_atom(env, "infinity").encode(env)
    } else if value == f32::NEG_INFINITY {
        kiwi_atom(env, "negative_infinity").encode(env)
    } else {
        (value as f64).encode(env)
    }
}

kiwi_records! { 
    MessageType MESSAGE_TYPE 0 0 "MessageType" "Elixir.Figler.Schema.MessageType" [] [
        JOIN_START 0 "join_start";
        NODE_CHANGES 1 "node_changes";
        USER_CHANGES 2 "user_changes";
        JOIN_END 3 "join_end";
        SIGNAL 4 "signal";
        STYLE 5 "style";
        STYLE_SET 6 "style_set";
        JOIN_START_SKIP_RELOAD 7 "join_start_skip_reload";
        NOTIFY_SHOULD_UPGRADE 8 "notify_should_upgrade";
        UPGRADE_DONE 9 "upgrade_done";
        UPGRADE_REFRESH 10 "upgrade_refresh";
        SCENE_GRAPH_QUERY 11 "scene_graph_query";
        SCENE_GRAPH_REPLY 12 "scene_graph_reply";
        DIFF 13 "diff";
        CLIENT_BROADCAST 14 "client_broadcast";
        JOIN_START_JOURNALED 15 "join_start_journaled";
        STREAM_START 16 "stream_start";
        STREAM_END 17 "stream_end";
        INTERACTIVE_SLIDE_CHANGE 18 "interactive_slide_change";
        RECONNECT_SCENE_GRAPH_QUERY 19 "reconnect_scene_graph_query";
        RECONNECT_SCENE_GRAPH_REPLY 20 "reconnect_scene_graph_reply";
        JOIN_END_INCREMENTAL_RECONNECT 21 "join_end_incremental_reconnect";
        NODE_STATUS_CHANGE 22 "node_status_change";
        CLIENT_RENDERED 23 "client_rendered";
        BUZZ_APPROVAL_CHANGE 24 "buzz_approval_change";
    ];
    Axis AXIS 1 0 "Axis" "Elixir.Figler.Schema.Axis" [] [
        X 0 "x";
        Y 1 "y";
    ];
    Access ACCESS 2 0 "Access" "Elixir.Figler.Schema.Access" [] [
        READ_ONLY 0 "read_only";
        READ_WRITE 1 "read_write";
    ];
    NodePhase NODE_PHASE 3 0 "NodePhase" "Elixir.Figler.Schema.NodePhase" [] [
        CREATED 0 "created";
        REMOVED 1 "removed";
    ];
    WindingRule WINDING_RULE 4 0 "WindingRule" "Elixir.Figler.Schema.WindingRule" [] [
        NONZERO 0 "nonzero";
        ODD 1 "odd";
    ];
    NodeType NODE_TYPE 5 0 "NodeType" "Elixir.Figler.Schema.NodeType" [] [
        NONE 0 "none";
        DOCUMENT 1 "document";
        CANVAS 2 "canvas";
        GROUP 3 "group";
        FRAME 4 "frame";
        BOOLEAN_OPERATION 5 "boolean_operation";
        VECTOR 6 "vector";
        STAR 7 "star";
        LINE 8 "line";
        ELLIPSE 9 "ellipse";
        RECTANGLE 10 "rectangle";
        REGULAR_POLYGON 11 "regular_polygon";
        ROUNDED_RECTANGLE 12 "rounded_rectangle";
        TEXT 13 "text";
        SLICE 14 "slice";
        SYMBOL 15 "symbol";
        INSTANCE 16 "instance";
        STICKY 17 "sticky";
        SHAPE_WITH_TEXT 18 "shape_with_text";
        CONNECTOR 19 "connector";
        CODE_BLOCK 20 "code_block";
        WIDGET 21 "widget";
        STAMP 22 "stamp";
        MEDIA 23 "media";
        HIGHLIGHT 24 "highlight";
        SECTION 25 "section";
        SECTION_OVERLAY 26 "section_overlay";
        WASHI_TAPE 27 "washi_tape";
        VARIABLE 28 "variable";
        TABLE 29 "table";
        TABLE_CELL 30 "table_cell";
        VARIABLE_SET 31 "variable_set";
        SLIDE 32 "slide";
        ASSISTED_LAYOUT 33 "assisted_layout";
        INTERACTIVE_SLIDE_ELEMENT 34 "interactive_slide_element";
        VARIABLE_OVERRIDE 35 "variable_override";
        MODULE 36 "module";
        SLIDE_GRID 37 "slide_grid";
        SLIDE_ROW 38 "slide_row";
        RESPONSIVE_SET 39 "responsive_set";
        CODE_COMPONENT 40 "code_component";
        TEXT_PATH 41 "text_path";
        CODE_INSTANCE 42 "code_instance";
        CODE_LIBRARY 43 "code_library";
        CODE_FILE 44 "code_file";
        CODE_LAYER 45 "code_layer";
        BRUSH 46 "brush";
        MANAGED_STRING 47 "managed_string";
        TRANSFORM 48 "transform";
        CMS_RICH_TEXT 49 "cms_rich_text";
        REPEATER 50 "repeater";
        JSX 51 "jsx";
        EMBEDDED_PROTOTYPE 52 "embedded_prototype";
        REACT_FIBER 53 "react_fiber";
        RESPONSIVE_NODE_SET 54 "responsive_node_set";
        WEBPAGE 55 "webpage";
        KEYFRAME 56 "keyframe";
        KEYFRAME_TRACK 57 "keyframe_track";
        ANIMATION_PRESET_INSTANCE 58 "animation_preset_instance";
        CODE_EMBED 59 "code_embed";
        BINARY_FILE 60 "binary_file";
        SPEC_BLOCK 61 "spec_block";
        TOOL_INSTANCE 62 "tool_instance";
        CUSTOM_EFFECT_INSTANCE 63 "custom_effect_instance";
        NATIVE_CODE_LAYER_INSTANCE 64 "native_code_layer_instance";
    ];
    ShapeWithTextType SHAPE_WITH_TEXT_TYPE 6 0 "ShapeWithTextType" "Elixir.Figler.Schema.ShapeWithTextType" [] [
        SQUARE 0 "square";
        ELLIPSE 1 "ellipse";
        DIAMOND 2 "diamond";
        TRIANGLE_UP 3 "triangle_up";
        TRIANGLE_DOWN 4 "triangle_down";
        ROUNDED_RECTANGLE 5 "rounded_rectangle";
        PARALLELOGRAM_RIGHT 6 "parallelogram_right";
        PARALLELOGRAM_LEFT 7 "parallelogram_left";
        ENG_DATABASE 8 "eng_database";
        ENG_QUEUE 9 "eng_queue";
        ENG_FILE 10 "eng_file";
        ENG_FOLDER 11 "eng_folder";
        TRAPEZOID 12 "trapezoid";
        PREDEFINED_PROCESS 13 "predefined_process";
        SHIELD 14 "shield";
        DOCUMENT_SINGLE 15 "document_single";
        DOCUMENT_MULTIPLE 16 "document_multiple";
        MANUAL_INPUT 17 "manual_input";
        HEXAGON 18 "hexagon";
        CHEVRON 19 "chevron";
        PENTAGON 20 "pentagon";
        OCTAGON 21 "octagon";
        STAR 22 "star";
        PLUS 23 "plus";
        ARROW_LEFT 24 "arrow_left";
        ARROW_RIGHT 25 "arrow_right";
        SUMMING_JUNCTION 26 "summing_junction";
        OR 27 "or";
        SPEECH_BUBBLE 28 "speech_bubble";
        INTERNAL_STORAGE 29 "internal_storage";
    ];
    BlendMode BLEND_MODE 7 0 "BlendMode" "Elixir.Figler.Schema.BlendMode" [] [
        PASS_THROUGH 0 "pass_through";
        NORMAL 1 "normal";
        DARKEN 2 "darken";
        MULTIPLY 3 "multiply";
        LINEAR_BURN 4 "linear_burn";
        COLOR_BURN 5 "color_burn";
        LIGHTEN 6 "lighten";
        SCREEN 7 "screen";
        LINEAR_DODGE 8 "linear_dodge";
        COLOR_DODGE 9 "color_dodge";
        OVERLAY 10 "overlay";
        SOFT_LIGHT 11 "soft_light";
        HARD_LIGHT 12 "hard_light";
        DIFFERENCE 13 "difference";
        EXCLUSION 14 "exclusion";
        HUE 15 "hue";
        SATURATION 16 "saturation";
        COLOR 17 "color";
        LUMINOSITY 18 "luminosity";
    ];
    PaintType PAINT_TYPE 8 0 "PaintType" "Elixir.Figler.Schema.PaintType" [] [
        SOLID 0 "solid";
        GRADIENT_LINEAR 1 "gradient_linear";
        GRADIENT_RADIAL 2 "gradient_radial";
        GRADIENT_ANGULAR 3 "gradient_angular";
        GRADIENT_DIAMOND 4 "gradient_diamond";
        IMAGE 5 "image";
        EMOJI 6 "emoji";
        VIDEO 7 "video";
        PATTERN 8 "pattern";
        NOISE 9 "noise";
        CUSTOM 10 "custom";
    ];
    ImageScaleMode IMAGE_SCALE_MODE 9 0 "ImageScaleMode" "Elixir.Figler.Schema.ImageScaleMode" [] [
        STRETCH 0 "stretch";
        FIT 1 "fit";
        FILL 2 "fill";
        TILE 3 "tile";
    ];
    EffectType EFFECT_TYPE 10 0 "EffectType" "Elixir.Figler.Schema.EffectType" [] [
        INNER_SHADOW 0 "inner_shadow";
        DROP_SHADOW 1 "drop_shadow";
        FOREGROUND_BLUR 2 "foreground_blur";
        BACKGROUND_BLUR 3 "background_blur";
        REPEAT 4 "repeat";
        SYMMETRY 5 "symmetry";
        GRAIN 6 "grain";
        NOISE 7 "noise";
        GLASS 8 "glass";
        CUSTOM 9 "custom";
    ];
    TextCase TEXT_CASE 11 0 "TextCase" "Elixir.Figler.Schema.TextCase" [] [
        ORIGINAL 0 "original";
        UPPER 1 "upper";
        LOWER 2 "lower";
        TITLE 3 "title";
        SMALL_CAPS 4 "small_caps";
        SMALL_CAPS_FORCED 5 "small_caps_forced";
    ];
    TextDecoration TEXT_DECORATION 12 0 "TextDecoration" "Elixir.Figler.Schema.TextDecoration" [] [
        NONE 0 "none";
        UNDERLINE 1 "underline";
        STRIKETHROUGH 2 "strikethrough";
    ];
    TextDecorationStyle TEXT_DECORATION_STYLE 13 0 "TextDecorationStyle" "Elixir.Figler.Schema.TextDecorationStyle" [] [
        SOLID 0 "solid";
        DOTTED 1 "dotted";
        WAVY 2 "wavy";
    ];
    LeadingTrim LEADING_TRIM 14 0 "LeadingTrim" "Elixir.Figler.Schema.LeadingTrim" [] [
        NONE 0 "none";
        CAP_HEIGHT 1 "cap_height";
    ];
    NumberUnits NUMBER_UNITS 15 0 "NumberUnits" "Elixir.Figler.Schema.NumberUnits" [] [
        RAW 0 "raw";
        PIXELS 1 "pixels";
        PERCENT 2 "percent";
    ];
    ConstraintType CONSTRAINT_TYPE 16 0 "ConstraintType" "Elixir.Figler.Schema.ConstraintType" [] [
        MIN 0 "min";
        CENTER 1 "center";
        MAX 2 "max";
        STRETCH 3 "stretch";
        SCALE 4 "scale";
        FIXED_MIN 5 "fixed_min";
        FIXED_MAX 6 "fixed_max";
    ];
    StrokeAlign STROKE_ALIGN 17 0 "StrokeAlign" "Elixir.Figler.Schema.StrokeAlign" [] [
        CENTER 0 "center";
        INSIDE 1 "inside";
        OUTSIDE 2 "outside";
        OFFSET 3 "offset";
    ];
    StrokeCap STROKE_CAP 18 0 "StrokeCap" "Elixir.Figler.Schema.StrokeCap" [] [
        NONE 0 "none";
        ROUND 1 "round";
        SQUARE 2 "square";
        ARROW_LINES 3 "arrow_lines";
        ARROW_EQUILATERAL 4 "arrow_equilateral";
        DIAMOND_FILLED 5 "diamond_filled";
        TRIANGLE_FILLED 6 "triangle_filled";
        HIGHLIGHT 7 "highlight";
        WASHI_TAPE_1 8 "washi_tape_1";
        WASHI_TAPE_2 9 "washi_tape_2";
        WASHI_TAPE_3 10 "washi_tape_3";
        WASHI_TAPE_4 11 "washi_tape_4";
        WASHI_TAPE_5 12 "washi_tape_5";
        WASHI_TAPE_6 13 "washi_tape_6";
        CIRCLE_FILLED 14 "circle_filled";
        ERD_ZERO_OR_ONE 15 "erd_zero_or_one";
        ERD_EXACTLY_ONE 16 "erd_exactly_one";
        ERD_ZERO_OR_MORE 17 "erd_zero_or_more";
        ERD_ONE_OR_MORE 18 "erd_one_or_more";
        ERD_ONE 19 "erd_one";
        ERD_MANY 20 "erd_many";
    ];
    StrokeJoin STROKE_JOIN 19 0 "StrokeJoin" "Elixir.Figler.Schema.StrokeJoin" [] [
        MITER 0 "miter";
        BEVEL 1 "bevel";
        ROUND 2 "round";
    ];
    BooleanOperation BOOLEAN_OPERATION 20 0 "BooleanOperation" "Elixir.Figler.Schema.BooleanOperation" [] [
        UNION 0 "union";
        INTERSECT 1 "intersect";
        SUBTRACT 2 "subtract";
        XOR 3 "xor";
    ];
    TextAlignHorizontal TEXT_ALIGN_HORIZONTAL 21 0 "TextAlignHorizontal" "Elixir.Figler.Schema.TextAlignHorizontal" [] [
        LEFT 0 "left";
        CENTER 1 "center";
        RIGHT 2 "right";
        JUSTIFIED 3 "justified";
    ];
    TextAlignVertical TEXT_ALIGN_VERTICAL 22 0 "TextAlignVertical" "Elixir.Figler.Schema.TextAlignVertical" [] [
        TOP 0 "top";
        CENTER 1 "center";
        BOTTOM 2 "bottom";
    ];
    MouseCursor MOUSE_CURSOR 23 0 "MouseCursor" "Elixir.Figler.Schema.MouseCursor" [] [
        DEFAULT 0 "default";
        CROSSHAIR 1 "crosshair";
        EYEDROPPER 2 "eyedropper";
        HAND 3 "hand";
        PAINT_BUCKET 4 "paint_bucket";
        PEN 5 "pen";
        PENCIL 6 "pencil";
        MARKER 7 "marker";
        ERASER 8 "eraser";
        HIGHLIGHTER 9 "highlighter";
        LASSO 10 "lasso";
    ];
    VectorMirror VECTOR_MIRROR 24 0 "VectorMirror" "Elixir.Figler.Schema.VectorMirror" [] [
        NONE 0 "none";
        ANGLE 1 "angle";
        ANGLE_AND_LENGTH 2 "angle_and_length";
    ];
    ImageType IMAGE_TYPE 25 0 "ImageType" "Elixir.Figler.Schema.ImageType" [] [
        PNG 0 "png";
        JPEG 1 "jpeg";
        SVG 2 "svg";
        PDF 3 "pdf";
        MP4 4 "mp4";
        GIF 5 "gif";
    ];
    ExportConstraintType EXPORT_CONSTRAINT_TYPE 26 0 "ExportConstraintType" "Elixir.Figler.Schema.ExportConstraintType" [] [
        CONTENT_SCALE 0 "content_scale";
        CONTENT_WIDTH 1 "content_width";
        CONTENT_HEIGHT 2 "content_height";
    ];
    LayoutGridType LAYOUT_GRID_TYPE 27 0 "LayoutGridType" "Elixir.Figler.Schema.LayoutGridType" [] [
        MIN 0 "min";
        CENTER 1 "center";
        STRETCH 2 "stretch";
        MAX 3 "max";
    ];
    LayoutGridPattern LAYOUT_GRID_PATTERN 28 0 "LayoutGridPattern" "Elixir.Figler.Schema.LayoutGridPattern" [] [
        STRIPES 0 "stripes";
        GRID 1 "grid";
    ];
    TextAutoResize TEXT_AUTO_RESIZE 29 0 "TextAutoResize" "Elixir.Figler.Schema.TextAutoResize" [] [
        NONE 0 "none";
        WIDTH_AND_HEIGHT 1 "width_and_height";
        HEIGHT 2 "height";
    ];
    TextTruncation TEXT_TRUNCATION 30 0 "TextTruncation" "Elixir.Figler.Schema.TextTruncation" [] [
        DISABLED 0 "disabled";
        ENDING 1 "ending";
    ];
    StyleSetType STYLE_SET_TYPE 31 0 "StyleSetType" "Elixir.Figler.Schema.StyleSetType" [] [
        PERSONAL 0 "personal";
        TEAM 1 "team";
        CUSTOM 2 "custom";
        FREQUENCY 3 "frequency";
        TEMPORARY 4 "temporary";
    ];
    StyleSetContentType STYLE_SET_CONTENT_TYPE 32 0 "StyleSetContentType" "Elixir.Figler.Schema.StyleSetContentType" [] [
        SOLID 0 "solid";
        GRADIENT 1 "gradient";
        IMAGE 2 "image";
    ];
    StackMode STACK_MODE 33 0 "StackMode" "Elixir.Figler.Schema.StackMode" [] [
        NONE 0 "none";
        HORIZONTAL 1 "horizontal";
        VERTICAL 2 "vertical";
        GRID 3 "grid";
    ];
    StackAlign STACK_ALIGN 34 0 "StackAlign" "Elixir.Figler.Schema.StackAlign" [] [
        MIN 0 "min";
        CENTER 1 "center";
        MAX 2 "max";
        BASELINE 3 "baseline";
    ];
    StackCounterAlign STACK_COUNTER_ALIGN 35 0 "StackCounterAlign" "Elixir.Figler.Schema.StackCounterAlign" [] [
        MIN 0 "min";
        CENTER 1 "center";
        MAX 2 "max";
        STRETCH 3 "stretch";
        AUTO 4 "auto";
        BASELINE 5 "baseline";
    ];
    StackJustify STACK_JUSTIFY 36 0 "StackJustify" "Elixir.Figler.Schema.StackJustify" [] [
        MIN 0 "min";
        CENTER 1 "center";
        MAX 2 "max";
        SPACE_EVENLY 3 "space_evenly";
        SPACE_BETWEEN 4 "space_between";
    ];
    GridChildAlign GRID_CHILD_ALIGN 37 0 "GridChildAlign" "Elixir.Figler.Schema.GridChildAlign" [] [
        AUTO 0 "auto";
        MIN 1 "min";
        CENTER 2 "center";
        MAX 3 "max";
    ];
    GridAutoTracks GRID_AUTO_TRACKS 38 0 "GridAutoTracks" "Elixir.Figler.Schema.GridAutoTracks" [] [
        NONE 0 "none";
        ROWS 1 "rows";
    ];
    StackSize STACK_SIZE 39 0 "StackSize" "Elixir.Figler.Schema.StackSize" [] [
        FIXED 0 "fixed";
        RESIZE_TO_FIT 1 "resize_to_fit";
        RESIZE_TO_FIT_WITH_IMPLICIT_SIZE 2 "resize_to_fit_with_implicit_size";
    ];
    StackPositioning STACK_POSITIONING 40 0 "StackPositioning" "Elixir.Figler.Schema.StackPositioning" [] [
        AUTO 0 "auto";
        ABSOLUTE 1 "absolute";
    ];
    StackWrap STACK_WRAP 41 0 "StackWrap" "Elixir.Figler.Schema.StackWrap" [] [
        NO_WRAP 0 "no_wrap";
        WRAP 1 "wrap";
    ];
    StackCounterAlignContent STACK_COUNTER_ALIGN_CONTENT 42 0 "StackCounterAlignContent" "Elixir.Figler.Schema.StackCounterAlignContent" [] [
        AUTO 0 "auto";
        SPACE_BETWEEN 1 "space_between";
    ];
    ConnectionType CONNECTION_TYPE 43 0 "ConnectionType" "Elixir.Figler.Schema.ConnectionType" [] [
        NONE 0 "none";
        INTERNAL_NODE 1 "internal_node";
        URL 2 "url";
        BACK 3 "back";
        CLOSE 4 "close";
        SET_VARIABLE 5 "set_variable";
        UPDATE_MEDIA_RUNTIME 6 "update_media_runtime";
        CONDITIONAL 7 "conditional";
        SET_VARIABLE_MODE 8 "set_variable_mode";
        OBJECT_ANIMATION 9 "object_animation";
        UPDATE_ANIMATION_TIMELINE_STATE 10 "update_animation_timeline_state";
    ];
    InteractionType INTERACTION_TYPE 44 0 "InteractionType" "Elixir.Figler.Schema.InteractionType" [] [
        ON_CLICK 0 "on_click";
        AFTER_TIMEOUT 1 "after_timeout";
        MOUSE_IN 2 "mouse_in";
        MOUSE_OUT 3 "mouse_out";
        ON_HOVER 4 "on_hover";
        MOUSE_DOWN 5 "mouse_down";
        MOUSE_UP 6 "mouse_up";
        ON_PRESS 7 "on_press";
        NONE 8 "none";
        DRAG 9 "drag";
        ON_KEY_DOWN 10 "on_key_down";
        ON_VOICE 11 "on_voice";
        ON_MEDIA_HIT 12 "on_media_hit";
        ON_MEDIA_END 13 "on_media_end";
        MOUSE_ENTER 14 "mouse_enter";
        MOUSE_LEAVE 15 "mouse_leave";
    ];
    TransitionType TRANSITION_TYPE 45 0 "TransitionType" "Elixir.Figler.Schema.TransitionType" [] [
        INSTANT_TRANSITION 0 "instant_transition";
        DISSOLVE 1 "dissolve";
        FADE 2 "fade";
        SLIDE_FROM_LEFT 3 "slide_from_left";
        SLIDE_FROM_RIGHT 4 "slide_from_right";
        SLIDE_FROM_TOP 5 "slide_from_top";
        SLIDE_FROM_BOTTOM 6 "slide_from_bottom";
        PUSH_FROM_LEFT 7 "push_from_left";
        PUSH_FROM_RIGHT 8 "push_from_right";
        PUSH_FROM_TOP 9 "push_from_top";
        PUSH_FROM_BOTTOM 10 "push_from_bottom";
        MOVE_FROM_LEFT 11 "move_from_left";
        MOVE_FROM_RIGHT 12 "move_from_right";
        MOVE_FROM_TOP 13 "move_from_top";
        MOVE_FROM_BOTTOM 14 "move_from_bottom";
        SLIDE_OUT_TO_LEFT 15 "slide_out_to_left";
        SLIDE_OUT_TO_RIGHT 16 "slide_out_to_right";
        SLIDE_OUT_TO_TOP 17 "slide_out_to_top";
        SLIDE_OUT_TO_BOTTOM 18 "slide_out_to_bottom";
        MOVE_OUT_TO_LEFT 19 "move_out_to_left";
        MOVE_OUT_TO_RIGHT 20 "move_out_to_right";
        MOVE_OUT_TO_TOP 21 "move_out_to_top";
        MOVE_OUT_TO_BOTTOM 22 "move_out_to_bottom";
        MAGIC_MOVE 23 "magic_move";
        SMART_ANIMATE 24 "smart_animate";
        SCROLL_ANIMATE 25 "scroll_animate";
    ];
    EasingType EASING_TYPE 46 0 "EasingType" "Elixir.Figler.Schema.EasingType" [] [
        IN_CUBIC 0 "in_cubic";
        OUT_CUBIC 1 "out_cubic";
        INOUT_CUBIC 2 "inout_cubic";
        LINEAR 3 "linear";
        IN_BACK_CUBIC 4 "in_back_cubic";
        OUT_BACK_CUBIC 5 "out_back_cubic";
        INOUT_BACK_CUBIC 6 "inout_back_cubic";
        CUSTOM_CUBIC 7 "custom_cubic";
        SPRING 8 "spring";
        GENTLE_SPRING 9 "gentle_spring";
        CUSTOM_SPRING 10 "custom_spring";
        SPRING_PRESET_ONE 11 "spring_preset_one";
        SPRING_PRESET_TWO 12 "spring_preset_two";
        SPRING_PRESET_THREE 13 "spring_preset_three";
        HOLD 14 "hold";
    ];
    ScrollDirection SCROLL_DIRECTION 47 0 "ScrollDirection" "Elixir.Figler.Schema.ScrollDirection" [] [
        NONE 0 "none";
        HORIZONTAL 1 "horizontal";
        VERTICAL 2 "vertical";
        BOTH 3 "both";
    ];
    ScrollContractedState SCROLL_CONTRACTED_STATE 48 0 "ScrollContractedState" "Elixir.Figler.Schema.ScrollContractedState" [] [
        EXPANDED 0 "expanded";
        CONTRACTED 1 "contracted";
    ];
    Guid GUID 49 1 "GUID" "Elixir.Figler.Schema.GUID" [
        SESSION_ID 1 "session_id" -4 false;
        LOCAL_ID 2 "local_id" -4 false;
    ] [];
    Color COLOR 50 1 "Color" "Elixir.Figler.Schema.Color" [
        R 1 "r" -5 false;
        G 2 "g" -5 false;
        B 3 "b" -5 false;
        A 4 "a" -5 false;
    ] [];
    Vector VECTOR 51 1 "Vector" "Elixir.Figler.Schema.Vector" [
        X 1 "x" -5 false;
        Y 2 "y" -5 false;
    ] [];
    Rect RECT 52 1 "Rect" "Elixir.Figler.Schema.Rect" [
        X 1 "x" -5 false;
        Y 2 "y" -5 false;
        W 3 "w" -5 false;
        H 4 "h" -5 false;
    ] [];
    ColorStop COLOR_STOP 53 1 "ColorStop" "Elixir.Figler.Schema.ColorStop" [
        COLOR 1 "color" 50 false;
        POSITION 2 "position" -5 false;
    ] [];
    ColorStopVar COLOR_STOP_VAR 54 2 "ColorStopVar" "Elixir.Figler.Schema.ColorStopVar" [
        COLOR 1 "color" 50 false;
        COLOR_VAR 2 "color_var" 477 false;
        POSITION 3 "position" -5 false;
    ] [];
    Matrix MATRIX 55 1 "Matrix" "Elixir.Figler.Schema.Matrix" [
        M00 1 "m00" -5 false;
        M01 2 "m01" -5 false;
        M02 3 "m02" -5 false;
        M10 4 "m10" -5 false;
        M11 5 "m11" -5 false;
        M12 6 "m12" -5 false;
    ] [];
    ParentIndex PARENT_INDEX 56 1 "ParentIndex" "Elixir.Figler.Schema.ParentIndex" [
        GUID 1 "guid" 49 false;
        POSITION 2 "position" -6 false;
    ] [];
    Number NUMBER 57 1 "Number" "Elixir.Figler.Schema.Number" [
        VALUE 1 "value" -5 false;
        UNITS 2 "units" 15 false;
    ] [];
    FontName FONT_NAME 58 1 "FontName" "Elixir.Figler.Schema.FontName" [
        FAMILY 1 "family" -6 false;
        STYLE 2 "style" -6 false;
        POSTSCRIPT 3 "postscript" -6 false;
    ] [];
    FontVariantNumericFigure FONT_VARIANT_NUMERIC_FIGURE 59 0 "FontVariantNumericFigure" "Elixir.Figler.Schema.FontVariantNumericFigure" [] [
        NORMAL 0 "normal";
        LINING 1 "lining";
        OLDSTYLE 2 "oldstyle";
    ];
    FontVariantNumericSpacing FONT_VARIANT_NUMERIC_SPACING 60 0 "FontVariantNumericSpacing" "Elixir.Figler.Schema.FontVariantNumericSpacing" [] [
        NORMAL 0 "normal";
        PROPORTIONAL 1 "proportional";
        TABULAR 2 "tabular";
    ];
    FontVariantNumericFraction FONT_VARIANT_NUMERIC_FRACTION 61 0 "FontVariantNumericFraction" "Elixir.Figler.Schema.FontVariantNumericFraction" [] [
        NORMAL 0 "normal";
        DIAGONAL 1 "diagonal";
        STACKED 2 "stacked";
    ];
    FontVariantCaps FONT_VARIANT_CAPS 62 0 "FontVariantCaps" "Elixir.Figler.Schema.FontVariantCaps" [] [
        NORMAL 0 "normal";
        SMALL 1 "small";
        ALL_SMALL 2 "all_small";
        PETITE 3 "petite";
        ALL_PETITE 4 "all_petite";
        UNICASE 5 "unicase";
        TITLING 6 "titling";
    ];
    FontVariantPosition FONT_VARIANT_POSITION 63 0 "FontVariantPosition" "Elixir.Figler.Schema.FontVariantPosition" [] [
        NORMAL 0 "normal";
        SUB 1 "sub";
        SUPER 2 "super";
    ];
    FontStyle FONT_STYLE 64 0 "FontStyle" "Elixir.Figler.Schema.FontStyle" [] [
        NORMAL 0 "normal";
        ITALIC 1 "italic";
    ];
    SemanticWeight SEMANTIC_WEIGHT 65 0 "SemanticWeight" "Elixir.Figler.Schema.SemanticWeight" [] [
        NORMAL 0 "normal";
        BOLD 1 "bold";
    ];
    SemanticItalic SEMANTIC_ITALIC 66 0 "SemanticItalic" "Elixir.Figler.Schema.SemanticItalic" [] [
        NORMAL 0 "normal";
        ITALIC 1 "italic";
    ];
    CodeSnapshotState CODE_SNAPSHOT_STATE 67 0 "CodeSnapshotState" "Elixir.Figler.Schema.CodeSnapshotState" [] [
        INITIAL 0 "initial";
        SNAPSHOTTING 1 "snapshotting";
        OK 2 "ok";
        SNAPSHOT_ERROR 3 "snapshot_error";
        LLM_IN_PROGRESS 4 "llm_in_progress";
    ];
    SnapshotCaptureMode SNAPSHOT_CAPTURE_MODE 68 0 "SnapshotCaptureMode" "Elixir.Figler.Schema.SnapshotCaptureMode" [] [
        FULL 0 "full";
        PARTIAL 1 "partial";
    ];
    CodeSourceInfo CODE_SOURCE_INFO 69 2 "CodeSourceInfo" "Elixir.Figler.Schema.CodeSourceInfo" [
        ORIGIN_REFERENCE_ID 1 "origin_reference_id" -6 false;
        ORIGIN_NODE_ID 2 "origin_node_id" 49 false;
        LINKED_SNAPSHOT_ID 3 "linked_snapshot_id" 49 false;
        CAPTURE_MODE 4 "capture_mode" 68 false;
        SOURCE_BLOB_REF 5 "source_blob_ref" -6 false;
        SOURCE_ELEMENT_ID 6 "source_element_id" -6 false;
    ] [];
    CodeObjectType CODE_OBJECT_TYPE 70 0 "CodeObjectType" "Elixir.Figler.Schema.CodeObjectType" [] [
        WEB_LAYER 0 "web_layer";
        WEB_INTERACTION 1 "web_interaction";
        NATIVE_LAYER 2 "native_layer";
        ANIMATION_PRESET 3 "animation_preset";
        TOOL 4 "tool";
        CUSTOM_EFFECT 5 "custom_effect";
        PLUGIN 6 "plugin";
        WEB_LAYER_GENERIC 7 "web_layer_generic";
        CUSTOM_FILL 8 "custom_fill";
    ];
    CustomToolArtifactRef CUSTOM_TOOL_ARTIFACT_REF 71 2 "CustomToolArtifactRef" "Elixir.Figler.Schema.CustomToolArtifactRef" [
        CUSTOM_TOOL_ID 1 "custom_tool_id" -6 false;
        CUSTOM_TOOL_VERSION 2 "custom_tool_version" -6 false;
        PUBLISHED_CUSTOM_TOOL_ID 3 "published_custom_tool_id" -6 false;
        PUBLISHED_CUSTOM_TOOL_VERSION_ID 4 "published_custom_tool_version_id" -6 false;
    ] [];
    LockMode LOCK_MODE 72 0 "LockMode" "Elixir.Figler.Schema.LockMode" [] [
        NONE 0 "none";
        ALL 1 "all";
        BACKGROUND_ONLY 2 "background_only";
    ];
    OpenTypeFeature OPEN_TYPE_FEATURE 73 0 "OpenTypeFeature" "Elixir.Figler.Schema.OpenTypeFeature" [] [
        PCAP 0 "pcap";
        C2_PC 1 "c2_pc";
        CASE 2 "case";
        CPSP 3 "cpsp";
        TITL 4 "titl";
        UNIC 5 "unic";
        ZERO 6 "zero";
        SINF 7 "sinf";
        ORDN 8 "ordn";
        AFRC 9 "afrc";
        DNOM 10 "dnom";
        NUMR 11 "numr";
        LIGA 12 "liga";
        CLIG 13 "clig";
        DLIG 14 "dlig";
        HLIG 15 "hlig";
        RLIG 16 "rlig";
        AALT 17 "aalt";
        CALT 18 "calt";
        RCLT 19 "rclt";
        SALT 20 "salt";
        RVRN 21 "rvrn";
        VERT 22 "vert";
        SWSH 23 "swsh";
        CSWH 24 "cswh";
        NALT 25 "nalt";
        CCMP 26 "ccmp";
        STCH 27 "stch";
        HIST 28 "hist";
        SIZE 29 "size";
        ORNM 30 "ornm";
        ITAL 31 "ital";
        RAND 32 "rand";
        DTLS 33 "dtls";
        FLAC 34 "flac";
        MGRK 35 "mgrk";
        SSTY 36 "ssty";
        KERN 37 "kern";
        FWID 38 "fwid";
        HWID 39 "hwid";
        HALT 40 "halt";
        TWID 41 "twid";
        QWID 42 "qwid";
        PWID 43 "pwid";
        JUST 44 "just";
        LFBD 45 "lfbd";
        OPBD 46 "opbd";
        RTBD 47 "rtbd";
        PALT 48 "palt";
        PKNA 49 "pkna";
        LTRA 50 "ltra";
        LTRM 51 "ltrm";
        RTLA 52 "rtla";
        RTLM 53 "rtlm";
        ABRV 54 "abrv";
        ABVM 55 "abvm";
        ABVS 56 "abvs";
        VALT 57 "valt";
        VHAL 58 "vhal";
        BLWF 59 "blwf";
        BLWM 60 "blwm";
        BLWS 61 "blws";
        AKHN 62 "akhn";
        CJCT 63 "cjct";
        CFAR 64 "cfar";
        CPCT 65 "cpct";
        CURS 66 "curs";
        DIST 67 "dist";
        EXPT 68 "expt";
        FALT 69 "falt";
        FINA 70 "fina";
        FIN2 71 "fin2";
        FIN3 72 "fin3";
        HALF 73 "half";
        HALN 74 "haln";
        HKNA 75 "hkna";
        HNGL 76 "hngl";
        HOJO 77 "hojo";
        INIT 78 "init";
        ISOL 79 "isol";
        JP78 80 "jp78";
        JP83 81 "jp83";
        JP90 82 "jp90";
        JP04 83 "jp04";
        LJMO 84 "ljmo";
        LOCL 85 "locl";
        MARK 86 "mark";
        MEDI 87 "medi";
        MED2 88 "med2";
        MKMK 89 "mkmk";
        NLCK 90 "nlck";
        NUKT 91 "nukt";
        PREF 92 "pref";
        PRES 93 "pres";
        VPAL 94 "vpal";
        PSTF 95 "pstf";
        PSTS 96 "psts";
        RKRF 97 "rkrf";
        RPHF 98 "rphf";
        RUBY 99 "ruby";
        SMPL 100 "smpl";
        TJMO 101 "tjmo";
        TNAM 102 "tnam";
        TRAD 103 "trad";
        VATU 104 "vatu";
        VJMO 105 "vjmo";
        VKNA 106 "vkna";
        VKRN 107 "vkrn";
        VRTR 108 "vrtr";
        VRT2 109 "vrt2";
        SS01 110 "ss01";
        SS02 111 "ss02";
        SS03 112 "ss03";
        SS04 113 "ss04";
        SS05 114 "ss05";
        SS06 115 "ss06";
        SS07 116 "ss07";
        SS08 117 "ss08";
        SS09 118 "ss09";
        SS10 119 "ss10";
        SS11 120 "ss11";
        SS12 121 "ss12";
        SS13 122 "ss13";
        SS14 123 "ss14";
        SS15 124 "ss15";
        SS16 125 "ss16";
        SS17 126 "ss17";
        SS18 127 "ss18";
        SS19 128 "ss19";
        SS20 129 "ss20";
        CV01 130 "cv01";
        CV02 131 "cv02";
        CV03 132 "cv03";
        CV04 133 "cv04";
        CV05 134 "cv05";
        CV06 135 "cv06";
        CV07 136 "cv07";
        CV08 137 "cv08";
        CV09 138 "cv09";
        CV10 139 "cv10";
        CV11 140 "cv11";
        CV12 141 "cv12";
        CV13 142 "cv13";
        CV14 143 "cv14";
        CV15 144 "cv15";
        CV16 145 "cv16";
        CV17 146 "cv17";
        CV18 147 "cv18";
        CV19 148 "cv19";
        CV20 149 "cv20";
        CV21 150 "cv21";
        CV22 151 "cv22";
        CV23 152 "cv23";
        CV24 153 "cv24";
        CV25 154 "cv25";
        CV26 155 "cv26";
        CV27 156 "cv27";
        CV28 157 "cv28";
        CV29 158 "cv29";
        CV30 159 "cv30";
        CV31 160 "cv31";
        CV32 161 "cv32";
        CV33 162 "cv33";
        CV34 163 "cv34";
        CV35 164 "cv35";
        CV36 165 "cv36";
        CV37 166 "cv37";
        CV38 167 "cv38";
        CV39 168 "cv39";
        CV40 169 "cv40";
        CV41 170 "cv41";
        CV42 171 "cv42";
        CV43 172 "cv43";
        CV44 173 "cv44";
        CV45 174 "cv45";
        CV46 175 "cv46";
        CV47 176 "cv47";
        CV48 177 "cv48";
        CV49 178 "cv49";
        CV50 179 "cv50";
        CV51 180 "cv51";
        CV52 181 "cv52";
        CV53 182 "cv53";
        CV54 183 "cv54";
        CV55 184 "cv55";
        CV56 185 "cv56";
        CV57 186 "cv57";
        CV58 187 "cv58";
        CV59 188 "cv59";
        CV60 189 "cv60";
        CV61 190 "cv61";
        CV62 191 "cv62";
        CV63 192 "cv63";
        CV64 193 "cv64";
        CV65 194 "cv65";
        CV66 195 "cv66";
        CV67 196 "cv67";
        CV68 197 "cv68";
        CV69 198 "cv69";
        CV70 199 "cv70";
        CV71 200 "cv71";
        CV72 201 "cv72";
        CV73 202 "cv73";
        CV74 203 "cv74";
        CV75 204 "cv75";
        CV76 205 "cv76";
        CV77 206 "cv77";
        CV78 207 "cv78";
        CV79 208 "cv79";
        CV80 209 "cv80";
        CV81 210 "cv81";
        CV82 211 "cv82";
        CV83 212 "cv83";
        CV84 213 "cv84";
        CV85 214 "cv85";
        CV86 215 "cv86";
        CV87 216 "cv87";
        CV88 217 "cv88";
        CV89 218 "cv89";
        CV90 219 "cv90";
        CV91 220 "cv91";
        CV92 221 "cv92";
        CV93 222 "cv93";
        CV94 223 "cv94";
        CV95 224 "cv95";
        CV96 225 "cv96";
        CV97 226 "cv97";
        CV98 227 "cv98";
        CV99 228 "cv99";
    ];
    ExportConstraint EXPORT_CONSTRAINT 74 1 "ExportConstraint" "Elixir.Figler.Schema.ExportConstraint" [
        TYPE 1 "type" 26 false;
        VALUE 2 "value" -5 false;
    ] [];
    GuidMapping GUID_MAPPING 75 1 "GUIDMapping" "Elixir.Figler.Schema.GUIDMapping" [
        FROM 1 "from" 49 false;
        TO 2 "to" 49 false;
    ] [];
    Blob BLOB 76 1 "Blob" "Elixir.Figler.Schema.Blob" [
        BYTES 1 "bytes" -2 true;
    ] [];
    Image IMAGE 77 2 "Image" "Elixir.Figler.Schema.Image" [
        HASH 1 "hash" -2 true;
        NAME 2 "name" -6 false;
        DATA_BLOB 3 "data_blob" -4 false;
    ] [];
    Video VIDEO 78 2 "Video" "Elixir.Figler.Schema.Video" [
        HASH 1 "hash" -2 true;
        S3_URL 2 "s3_url" -6 false;
    ] [];
    PasteSource PASTE_SOURCE 79 2 "PasteSource" "Elixir.Figler.Schema.PasteSource" [
        SRC_FILE 1 "src_file" -6 false;
        SRC_NODE 2 "src_node" 49 false;
    ] [];
    FilterColorAdjust FILTER_COLOR_ADJUST 80 1 "FilterColorAdjust" "Elixir.Figler.Schema.FilterColorAdjust" [
        TINT 1 "tint" -5 false;
        SHADOWS 2 "shadows" -5 false;
        HIGHLIGHTS 3 "highlights" -5 false;
        DETAIL 4 "detail" -5 false;
        EXPOSURE 5 "exposure" -5 false;
        VIGNETTE 6 "vignette" -5 false;
        TEMPERATURE 7 "temperature" -5 false;
        VIBRANCE 8 "vibrance" -5 false;
    ] [];
    PaintFilterMessage PAINT_FILTER_MESSAGE 81 2 "PaintFilterMessage" "Elixir.Figler.Schema.PaintFilterMessage" [
        TINT 1 "tint" -5 false;
        SHADOWS 2 "shadows" -5 false;
        HIGHLIGHTS 3 "highlights" -5 false;
        DETAIL 4 "detail" -5 false;
        EXPOSURE 5 "exposure" -5 false;
        VIGNETTE 6 "vignette" -5 false;
        TEMPERATURE 7 "temperature" -5 false;
        VIBRANCE 8 "vibrance" -5 false;
        CONTRAST 9 "contrast" -5 false;
        BRIGHTNESS 10 "brightness" -5 false;
    ] [];
    Paint PAINT 82 2 "Paint" "Elixir.Figler.Schema.Paint" [
        TYPE 1 "type" 8 false;
        COLOR 2 "color" 50 false;
        OPACITY 3 "opacity" -5 false;
        VISIBLE 4 "visible" -1 false;
        BLEND_MODE 5 "blend_mode" 7 false;
        STOPS 6 "stops" 53 true;
        TRANSFORM 7 "transform" 55 false;
        IMAGE 8 "image" 77 false;
        IMAGE_THUMBNAIL 9 "image_thumbnail" 77 false;
        IMAGE_SCALE_MODE 10 "image_scale_mode" 9 false;
        ROTATION 11 "rotation" -5 false;
        SCALE 12 "scale" -5 false;
        FILTER_COLOR_ADJUST 13 "filter_color_adjust" 80 false;
        PAINT_FILTER 14 "paint_filter" 81 false;
        EMOJI_CODE_POINTS 15 "emoji_code_points" -4 true;
        ANIMATED_IMAGE 16 "animated_image" 77 false;
        ANIMATION_FRAME 17 "animation_frame" -4 false;
        VIDEO 18 "video" 78 false;
        ORIGINAL_IMAGE_WIDTH 19 "original_image_width" -4 false;
        ORIGINAL_IMAGE_HEIGHT 20 "original_image_height" -4 false;
        COLOR_VAR 21 "color_var" 477 false;
        IMAGE_SHOULD_COLOR_MANAGE 22 "image_should_color_manage" -1 false;
        STOPS_VAR 23 "stops_var" 54 true;
        THUMB_HASH_BASE64 24 "thumb_hash_base64" -6 false;
        THUMB_HASH 25 "thumb_hash" -2 true;
        SOURCE_NODE_ID 26 "source_node_id" 49 false;
        SPACING 27 "spacing" -5 false;
        PATTERN_TILE_TYPE 28 "pattern_tile_type" 84 false;
        VERTICAL_ALIGNMENT 29 "vertical_alignment" 85 false;
        HORIZONTAL_ALIGNMENT 30 "horizontal_alignment" 85 false;
        IMAGE_VAR 31 "image_var" 477 false;
        ID 32 "id" 49 false;
        ALT_TEXT 33 "alt_text" -6 false;
        NOISE_TYPE 34 "noise_type" 83 false;
        DENSITY 35 "density" -5 false;
        NOISE_SIZE 36 "noise_size" 51 false;
        PATTERN_SPACING 37 "pattern_spacing" 51 false;
        OPACITY_VAR 38 "opacity_var" 477 false;
        CUSTOM_EFFECT_ID 39 "custom_effect_id" 121 false;
        COMPONENT_PROP_ASSIGNMENTS 40 "component_prop_assignments" 322 true;
        INTERPOLATION_COLOR_SPACE 41 "interpolation_color_space" 86 false;
        INTERPOLATION_HUE_METHOD 42 "interpolation_hue_method" 87 false;
    ] [];
    NoiseType NOISE_TYPE 83 0 "NoiseType" "Elixir.Figler.Schema.NoiseType" [] [
        MULTITONE 0 "multitone";
        MONOTONE 1 "monotone";
        DUOTONE 2 "duotone";
    ];
    PatternTileType PATTERN_TILE_TYPE 84 0 "PatternTileType" "Elixir.Figler.Schema.PatternTileType" [] [
        RECTANGULAR 0 "rectangular";
        HORIZONTAL_HEXAGONAL 1 "horizontal_hexagonal";
        VERTICAL_HEXAGONAL 2 "vertical_hexagonal";
    ];
    PatternAlignment PATTERN_ALIGNMENT 85 0 "PatternAlignment" "Elixir.Figler.Schema.PatternAlignment" [] [
        START 0 "start";
        CENTER 1 "center";
        END 2 "end";
    ];
    InterpolationColorSpace INTERPOLATION_COLOR_SPACE 86 0 "InterpolationColorSpace" "Elixir.Figler.Schema.InterpolationColorSpace" [] [
        DEFAULT 0 "default";
        OKLAB 1 "oklab";
        OKLCH 2 "oklch";
        HSL 3 "hsl";
        SRGB_LINEAR 4 "srgb_linear";
    ];
    InterpolationHueMethod INTERPOLATION_HUE_METHOD 87 0 "InterpolationHueMethod" "Elixir.Figler.Schema.InterpolationHueMethod" [] [
        SHORTER 0 "shorter";
        LONGER 1 "longer";
        INCREASING 2 "increasing";
        DECREASING 3 "decreasing";
    ];
    FontMetaData FONT_META_DATA 88 2 "FontMetaData" "Elixir.Figler.Schema.FontMetaData" [
        KEY 1 "key" 58 false;
        FONT_LINE_HEIGHT 2 "font_line_height" -5 false;
        FONT_DIGEST 3 "font_digest" -2 true;
        FONT_STYLE 4 "font_style" 64 false;
        FONT_WEIGHT 5 "font_weight" -3 false;
    ] [];
    FontVariation FONT_VARIATION 89 2 "FontVariation" "Elixir.Figler.Schema.FontVariation" [
        AXIS_TAG 1 "axis_tag" -4 false;
        AXIS_NAME 2 "axis_name" -6 false;
        VALUE 3 "value" -5 false;
    ] [];
    TextData TEXT_DATA 90 2 "TextData" "Elixir.Figler.Schema.TextData" [
        CHARACTERS 1 "characters" -6 false;
        CHARACTER_STYLE_I_DS 2 "character_style_i_ds" -4 true;
        STYLE_OVERRIDE_TABLE 3 "style_override_table" 228 true;
        LAYOUT_SIZE 4 "layout_size" 51 false;
        BASELINES 5 "baselines" 94 true;
        GLYPHS 6 "glyphs" 95 true;
        DECORATIONS 7 "decorations" 96 true;
        LAYOUT_VERSION 8 "layout_version" -4 false;
        FONT_META_DATA 9 "font_meta_data" 88 true;
        FALLBACK_FONTS 10 "fallback_fonts" 58 true;
        HYPERLINK_BOXES 11 "hyperlink_boxes" 92 true;
        LINES 12 "lines" 377 true;
        TRUNCATION_START_INDEX 13 "truncation_start_index" -3 false;
        TRUNCATED_HEIGHT 14 "truncated_height" -5 false;
        LOGICAL_INDEX_TO_CHARACTER_OFFSET_MAP 15 "logical_index_to_character_offset_map" -5 true;
        BLOCKQUOTES 16 "blockquotes" 97 true;
        MIN_CONTENT_HEIGHT 17 "min_content_height" -5 false;
        MENTION_BOXES 18 "mention_boxes" 93 true;
        DERIVED_LINES 19 "derived_lines" 378 true;
    ] [];
    DerivedTextData DERIVED_TEXT_DATA 91 2 "DerivedTextData" "Elixir.Figler.Schema.DerivedTextData" [
        LAYOUT_SIZE 1 "layout_size" 51 false;
        BASELINES 2 "baselines" 94 true;
        GLYPHS 3 "glyphs" 95 true;
        DECORATIONS 4 "decorations" 96 true;
        BLOCKQUOTES 5 "blockquotes" 97 true;
        FONT_META_DATA 6 "font_meta_data" 88 true;
        HYPERLINK_BOXES 7 "hyperlink_boxes" 92 true;
        TRUNCATION_START_INDEX 8 "truncation_start_index" -3 false;
        TRUNCATED_HEIGHT 9 "truncated_height" -5 false;
        LOGICAL_INDEX_TO_CHARACTER_OFFSET_MAP 10 "logical_index_to_character_offset_map" -5 true;
        MENTION_BOXES 11 "mention_boxes" 93 true;
        DERIVED_LINES 12 "derived_lines" 378 true;
    ] [];
    HyperlinkBox HYPERLINK_BOX 92 2 "HyperlinkBox" "Elixir.Figler.Schema.HyperlinkBox" [
        BOUNDS 1 "bounds" 52 false;
        URL 2 "url" -6 false;
        GUID 3 "guid" 49 false;
        HYPERLINK_ID 4 "hyperlink_id" -3 false;
        CMS_TARGET 5 "cms_target" 395 false;
        OPEN_IN_NEW_TAB 6 "open_in_new_tab" -1 false;
    ] [];
    MentionBox MENTION_BOX 93 2 "MentionBox" "Elixir.Figler.Schema.MentionBox" [
        BOUNDS 1 "bounds" 52 false;
        START_INDEX 2 "start_index" -4 false;
        END_INDEX 3 "end_index" -4 false;
        IS_VALID 4 "is_valid" -1 false;
        MENTION_KEY 5 "mention_key" -4 false;
    ] [];
    Baseline BASELINE 94 2 "Baseline" "Elixir.Figler.Schema.Baseline" [
        POSITION 1 "position" 51 false;
        WIDTH 2 "width" -5 false;
        LINE_Y 3 "line_y" -5 false;
        LINE_HEIGHT 4 "line_height" -5 false;
        FIRST_CHARACTER 5 "first_character" -4 false;
        END_CHARACTER 6 "end_character" -4 false;
        LINE_ASCENT 7 "line_ascent" -5 false;
        IGNORE_LEADING_TRIM 8 "ignore_leading_trim" -5 false;
    ] [];
    Glyph GLYPH 95 2 "Glyph" "Elixir.Figler.Schema.Glyph" [
        COMMANDS_BLOB 1 "commands_blob" -4 false;
        POSITION 2 "position" 51 false;
        STYLE_ID 3 "style_id" -4 false;
        FONT_SIZE 4 "font_size" -5 false;
        FIRST_CHARACTER 5 "first_character" -4 false;
        ADVANCE 6 "advance" -5 false;
        EMOJI_CODE_POINTS 7 "emoji_code_points" -4 true;
        EMOJI_IMAGE_SET 8 "emoji_image_set" 532 false;
        ROTATION 9 "rotation" -5 false;
    ] [];
    Decoration DECORATION 96 2 "Decoration" "Elixir.Figler.Schema.Decoration" [
        RECTS 1 "rects" 52 true;
        STYLE_ID 2 "style_id" -4 false;
    ] [];
    Blockquote BLOCKQUOTE 97 2 "Blockquote" "Elixir.Figler.Schema.Blockquote" [
        VERTICAL_BAR 1 "vertical_bar" 52 false;
        QUOTE_MARK_BOUNDS 2 "quote_mark_bounds" 52 false;
        STYLE_ID 3 "style_id" -4 false;
    ] [];
    VectorData VECTOR_DATA 98 2 "VectorData" "Elixir.Figler.Schema.VectorData" [
        VECTOR_NETWORK_BLOB 1 "vector_network_blob" -4 false;
        NORMALIZED_SIZE 2 "normalized_size" 51 false;
        STYLE_OVERRIDE_TABLE 3 "style_override_table" 228 true;
    ] [];
    TextPathStart TEXT_PATH_START 99 2 "TextPathStart" "Elixir.Figler.Schema.TextPathStart" [
        T_VALUE 1 "t_value" -5 false;
        FORWARD 2 "forward" -1 false;
    ] [];
    GuidPath GUID_PATH 100 2 "GUIDPath" "Elixir.Figler.Schema.GUIDPath" [
        GUIDS 1 "guids" 49 true;
    ] [];
    SymbolData SYMBOL_DATA 101 2 "SymbolData" "Elixir.Figler.Schema.SymbolData" [
        SYMBOL_ID 1 "symbol_id" 49 false;
        SYMBOL_OVERRIDES 2 "symbol_overrides" 228 true;
        UNIFORM_SCALE_FACTOR 3 "uniform_scale_factor" -5 false;
    ] [];
    GuidPathMapping GUID_PATH_MAPPING 102 2 "GUIDPathMapping" "Elixir.Figler.Schema.GUIDPathMapping" [
        ID 1 "id" 49 false;
        PATH 2 "path" 100 false;
    ] [];
    DerivedBreakpointData DERIVED_BREAKPOINT_DATA 103 2 "DerivedBreakpointData" "Elixir.Figler.Schema.DerivedBreakpointData" [
        OVERRIDES 1 "overrides" 228 true;
    ] [];
    NodeGenerationData NODE_GENERATION_DATA 104 2 "NodeGenerationData" "Elixir.Figler.Schema.NodeGenerationData" [
        OVERRIDES 1 "overrides" 228 true;
        USE_FINE_GRAINED_SYNCING 2 "use_fine_grained_syncing" -1 false;
        DIFF_ONLY_REMOVALS 3 "diff_only_removals" 228 true;
    ] [];
    DerivedImmutableFrameData DERIVED_IMMUTABLE_FRAME_DATA 105 2 "DerivedImmutableFrameData" "Elixir.Figler.Schema.DerivedImmutableFrameData" [
        OVERRIDES 1 "overrides" 228 true;
        VERSION 2 "version" -4 false;
    ] [];
    JsxData JSX_DATA 106 2 "JsxData" "Elixir.Figler.Schema.JsxData" [
        OVERRIDES 1 "overrides" 228 true;
    ] [];
    DerivedJsxData DERIVED_JSX_DATA 107 2 "DerivedJsxData" "Elixir.Figler.Schema.DerivedJsxData" [
        OVERRIDES 1 "overrides" 228 true;
    ] [];
    AssetIdMap ASSET_ID_MAP 108 2 "AssetIdMap" "Elixir.Figler.Schema.AssetIdMap" [
        ENTRIES 1 "entries" 109 true;
    ] [];
    AssetIdEntry ASSET_ID_ENTRY 109 2 "AssetIdEntry" "Elixir.Figler.Schema.AssetIdEntry" [
        ASSET_KEY 1 "asset_key" -6 false;
        ASSET_ID 2 "asset_id" 111 false;
    ] [];
    AssetRef ASSET_REF 110 2 "AssetRef" "Elixir.Figler.Schema.AssetRef" [
        KEY 1 "key" -6 false;
        VERSION 2 "version" -6 false;
    ] [];
    AssetId ASSET_ID 111 2 "AssetId" "Elixir.Figler.Schema.AssetId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
        STATE_GROUP_ID 3 "state_group_id" 112 false;
        STYLE_ID 4 "style_id" 113 false;
        SYMBOL_ID 5 "symbol_id" 114 false;
        VARIABLE_ID 6 "variable_id" 115 false;
        VARIABLE_SET_ID 7 "variable_set_id" 117 false;
    ] [];
    StateGroupId STATE_GROUP_ID 112 2 "StateGroupId" "Elixir.Figler.Schema.StateGroupId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    StyleId STYLE_ID 113 2 "StyleId" "Elixir.Figler.Schema.StyleId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    SymbolId SYMBOL_ID 114 2 "SymbolId" "Elixir.Figler.Schema.SymbolId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    VariableId VARIABLE_ID 115 2 "VariableID" "Elixir.Figler.Schema.VariableID" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    VariableOverrideId VARIABLE_OVERRIDE_ID 116 2 "VariableOverrideId" "Elixir.Figler.Schema.VariableOverrideId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    VariableSetId VARIABLE_SET_ID 117 2 "VariableSetID" "Elixir.Figler.Schema.VariableSetID" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    ThemeId THEME_ID 118 2 "ThemeID" "Elixir.Figler.Schema.ThemeID" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    CodeLibraryId CODE_LIBRARY_ID 119 2 "CodeLibraryId" "Elixir.Figler.Schema.CodeLibraryId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    CodeFileId CODE_FILE_ID 120 2 "CodeFileId" "Elixir.Figler.Schema.CodeFileId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    CodeComponentId CODE_COMPONENT_ID 121 2 "CodeComponentId" "Elixir.Figler.Schema.CodeComponentId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    CanvasNodeId CANVAS_NODE_ID 122 2 "CanvasNodeId" "Elixir.Figler.Schema.CanvasNodeId" [
        GUID 1 "guid" 49 false;
        SYMBOL_ID 2 "symbol_id" 114 false;
        STATE_GROUP_ID 3 "state_group_id" 112 false;
    ] [];
    IndexRange INDEX_RANGE 123 1 "IndexRange" "Elixir.Figler.Schema.IndexRange" [
        START_INDEX 1 "start_index" -4 false;
        END_INDEX_EXCLUSIVE 2 "end_index_exclusive" -4 false;
    ] [];
    CollaborativeTextOpId COLLABORATIVE_TEXT_OP_ID 124 1 "CollaborativeTextOpID" "Elixir.Figler.Schema.CollaborativeTextOpID" [
        SESSION_ID 1 "session_id" -4 false;
        COUNTER_ID 2 "counter_id" -4 false;
    ] [];
    CollaborativeTextOpType COLLABORATIVE_TEXT_OP_TYPE 125 0 "CollaborativeTextOpType" "Elixir.Figler.Schema.CollaborativeTextOpType" [] [
        INSERT 0 "insert";
        DELETE 1 "delete";
    ];
    CollaborativeTextStrippedOpRunWithIDs COLLABORATIVE_TEXT_STRIPPED_OP_RUN_WITH_I_DS 126 2 "CollaborativeTextStrippedOpRunWithIDs" "Elixir.Figler.Schema.CollaborativeTextStrippedOpRunWithIDs" [
        FIRST_ID 1 "first_id" 124 false;
        RUN_LENGTH 2 "run_length" -4 false;
        PARENT_IDS 3 "parent_ids" 124 true;
        REBASED_ON_OP_IDS 4 "rebased_on_op_ids" 124 true;
    ] [];
    CollaborativeTextStrippedOpRunWithLoc COLLABORATIVE_TEXT_STRIPPED_OP_RUN_WITH_LOC 127 2 "CollaborativeTextStrippedOpRunWithLoc" "Elixir.Figler.Schema.CollaborativeTextStrippedOpRunWithLoc" [
        TYPE 1 "type" 125 false;
        RANGE 2 "range" 123 false;
        RANGE_SHOULD_BE_ITERATED_IN_REVERSE 3 "range_should_be_iterated_in_reverse" -1 false;
        CONTENT_BYTES_IN_BUFFER 4 "content_bytes_in_buffer" 123 false;
        REBASED_RANGE 5 "rebased_range" 123 false;
    ] [];
    CollaborativeTextOpRun COLLABORATIVE_TEXT_OP_RUN 128 2 "CollaborativeTextOpRun" "Elixir.Figler.Schema.CollaborativeTextOpRun" [
        ID 1 "id" 124 false;
        PARENT_IDS 2 "parent_ids" 124 true;
        TYPE 3 "type" 125 false;
        RANGE 4 "range" 123 false;
        RANGE_SHOULD_BE_ITERATED_IN_REVERSE 5 "range_should_be_iterated_in_reverse" -1 false;
        CONTENT 6 "content" -6 false;
        REBASED_ON_OP_IDS 7 "rebased_on_op_ids" 124 true;
        REBASED_RANGE 8 "rebased_range" 123 false;
    ] [];
    CollaborativePlainText COLLABORATIVE_PLAIN_TEXT 129 2 "CollaborativePlainText" "Elixir.Figler.Schema.CollaborativePlainText" [
        HISTORY_OPS_WITH_IDS 1 "history_ops_with_ids" 126 true;
        HISTORY_OPS_WITH_LOC 2 "history_ops_with_loc" 127 true;
        HISTORY_STRING_CONTENT_BUFFER 3 "history_string_content_buffer" -2 true;
        CHANGES_TO_APPEND 4 "changes_to_append" 128 true;
    ] [];
    CollaborativeTextSelection COLLABORATIVE_TEXT_SELECTION 130 2 "CollaborativeTextSelection" "Elixir.Figler.Schema.CollaborativeTextSelection" [
        NODE 1 "node" 49 false;
        FIELD 2 "field" -4 false;
        SELECTED_RANGE 3 "selected_range" 123 false;
        CARET_AT_FRONT 4 "caret_at_front" -1 false;
        TEXT_VERSION 5 "text_version" 124 true;
    ] [];
    ResponsiveTextStyleVariant RESPONSIVE_TEXT_STYLE_VARIANT 131 2 "ResponsiveTextStyleVariant" "Elixir.Figler.Schema.ResponsiveTextStyleVariant" [
        MIN_WIDTH 1 "min_width" -5 false;
        FIELDS 2 "fields" 228 false;
        VARIABLE_FONT_SIZE 3 "variable_font_size" 477 false;
        VARIABLE_LINE_HEIGHT 4 "variable_line_height" 477 false;
        VARIABLE_LETTER_SPACING 5 "variable_letter_spacing" 477 false;
        VARIABLE_PARAGRAPH_SPACING 6 "variable_paragraph_spacing" 477 false;
        NAME 7 "name" -6 false;
    ] [];
    FlappType FLAPP_TYPE 132 0 "FlappType" "Elixir.Figler.Schema.FlappType" [] [
        POLL 0 "poll";
        EMBED 1 "embed";
        FACEPILE 2 "facepile";
        ALIGNMENT 3 "alignment";
        YOUTUBE 4 "youtube";
    ];
    SlideThemeProps SLIDE_THEME_PROPS 133 2 "SlideThemeProps" "Elixir.Figler.Schema.SlideThemeProps" [
        THEME_VERSION 1 "theme_version" -6 false;
        VARIABLE_SET_ID 2 "variable_set_id" 117 false;
        TEXT_STYLE_IDS 3 "text_style_ids" 113 true;
        IS_TEXT_COLOR_MANUALLY_SELECTED 4 "is_text_color_manually_selected" -1 false;
        IS_BORDER_COLOR_MANUALLY_SELECTED 5 "is_border_color_manually_selected" -1 false;
        SUBSCRIBED_THEME_REF 6 "subscribed_theme_ref" 110 false;
        SCHEMA_VERSION 7 "schema_version" -4 false;
        IS_GENERATED_FROM_DESIGN 8 "is_generated_from_design" -1 false;
    ] [];
    SlideThemeMap SLIDE_THEME_MAP 134 2 "SlideThemeMap" "Elixir.Figler.Schema.SlideThemeMap" [
        ENTRIES 1 "entries" 135 true;
    ] [];
    SlideThemeMapEntry SLIDE_THEME_MAP_ENTRY 135 2 "SlideThemeMapEntry" "Elixir.Figler.Schema.SlideThemeMapEntry" [
        THEME_ID 1 "theme_id" 118 false;
        THEME_PROPS 2 "theme_props" 133 false;
    ] [];
    SharedSymbolReference SHARED_SYMBOL_REFERENCE 136 2 "SharedSymbolReference" "Elixir.Figler.Schema.SharedSymbolReference" [
        FILE_KEY 1 "file_key" -6 false;
        SYMBOL_ID 2 "symbol_id" 49 false;
        VERSION_HASH 3 "version_hash" -6 false;
        GUID_PATH_MAPPINGS 4 "guid_path_mappings" 102 true;
        BYTES 5 "bytes" -2 true;
        LIBRARY_GUID_TO_SUBSCRIBING_GUID 6 "library_guid_to_subscribing_guid" 75 true;
        COMPONENT_KEY 7 "component_key" -6 false;
        UNFLATTENING_MAPPINGS 8 "unflattening_mappings" 102 true;
        IS_UNFLATTENED 9 "is_unflattened" -1 false;
    ] [];
    SharedComponentMasterData SHARED_COMPONENT_MASTER_DATA 137 2 "SharedComponentMasterData" "Elixir.Figler.Schema.SharedComponentMasterData" [
        COMPONENT_KEY 1 "component_key" -6 false;
        PUBLISHING_GUID_PATH_TO_TEAM_LIBRARY_GUID 2 "publishing_guid_path_to_team_library_guid" 102 true;
        IS_UNFLATTENED 3 "is_unflattened" -1 false;
    ] [];
    InstanceOverrideStash INSTANCE_OVERRIDE_STASH 138 2 "InstanceOverrideStash" "Elixir.Figler.Schema.InstanceOverrideStash" [
        OVERRIDE_PATH_OF_SWAPPED_INSTANCE 1 "override_path_of_swapped_instance" 100 false;
        COMPONENT_KEY 2 "component_key" -6 false;
        OVERRIDES 3 "overrides" 228 true;
    ] [];
    InstanceOverrideStashV2 INSTANCE_OVERRIDE_STASH_V2 139 2 "InstanceOverrideStashV2" "Elixir.Figler.Schema.InstanceOverrideStashV2" [
        OVERRIDE_PATH_OF_SWAPPED_INSTANCE 1 "override_path_of_swapped_instance" 100 false;
        LOCAL_SYMBOL_ID 2 "local_symbol_id" 49 false;
        OVERRIDES 3 "overrides" 228 true;
    ] [];
    ImportedCodeFileEntry IMPORTED_CODE_FILE_ENTRY 140 2 "ImportedCodeFileEntry" "Elixir.Figler.Schema.ImportedCodeFileEntry" [
        CODE_FILE_ID 1 "code_file_id" 120 false;
    ] [];
    ImportedCodeFiles IMPORTED_CODE_FILES 141 2 "ImportedCodeFiles" "Elixir.Figler.Schema.ImportedCodeFiles" [
        ENTRIES 1 "entries" 140 true;
    ] [];
    BlurOpType BLUR_OP_TYPE 142 0 "BlurOpType" "Elixir.Figler.Schema.BlurOpType" [] [
        NORMAL 0 "normal";
        PROGRESSIVE 1 "progressive";
    ];
    RepeatType REPEAT_TYPE 143 0 "RepeatType" "Elixir.Figler.Schema.RepeatType" [] [
        LINEAR 0 "linear";
        RADIAL 1 "radial";
    ];
    UnitType UNIT_TYPE 144 0 "UnitType" "Elixir.Figler.Schema.UnitType" [] [
        PIXELS 0 "pixels";
        RELATIVE 1 "relative";
    ];
    RepeatOrder REPEAT_ORDER 145 0 "RepeatOrder" "Elixir.Figler.Schema.RepeatOrder" [] [
        FORWARD 0 "forward";
        REVERSE 1 "reverse";
    ];
    EffectAxis EFFECT_AXIS 146 0 "EffectAxis" "Elixir.Figler.Schema.EffectAxis" [] [
        X 0 "x";
        Y 1 "y";
        X_AND_Y 2 "x_and_y";
    ];
    Effect EFFECT 147 2 "Effect" "Elixir.Figler.Schema.Effect" [
        TYPE 1 "type" 10 false;
        COLOR 2 "color" 50 false;
        OFFSET 3 "offset" 51 false;
        RADIUS 4 "radius" -5 false;
        VISIBLE 5 "visible" -1 false;
        BLEND_MODE 6 "blend_mode" 7 false;
        SPREAD 7 "spread" -5 false;
        SHOW_SHADOW_BEHIND_NODE 8 "show_shadow_behind_node" -1 false;
        RADIUS_VAR 9 "radius_var" 477 false;
        COLOR_VAR 10 "color_var" 477 false;
        SPREAD_VAR 11 "spread_var" 477 false;
        X_VAR 12 "x_var" 477 false;
        Y_VAR 13 "y_var" 477 false;
        COUNT 14 "count" -4 false;
        REPEAT_TYPE 15 "repeat_type" 143 false;
        AXIS 16 "axis" 146 false;
        UNIT_TYPE 17 "unit_type" 144 false;
        ORDER 18 "order" 145 false;
        BLUR_OP_TYPE 19 "blur_op_type" 142 false;
        START_OFFSET 20 "start_offset" 51 false;
        START_RADIUS 21 "start_radius" -5 false;
        NOISE_SIZE 22 "noise_size" 51 false;
        CLIP_TO_SHAPE 23 "clip_to_shape" -1 false;
        SECONDARY_COLOR 24 "secondary_color" 50 false;
        DENSITY 25 "density" -5 false;
        NOISE_TYPE 26 "noise_type" 83 false;
        OPACITY 27 "opacity" -5 false;
        END_OFFSET 28 "end_offset" 51 false;
        SEED 29 "seed" -4 false;
        REFRACTION_RADIUS 30 "refraction_radius" -5 false;
        SPECULAR_ANGLE 31 "specular_angle" -5 false;
        SPECULAR_INTENSITY 32 "specular_intensity" -5 false;
        BEVEL_SIZE 33 "bevel_size" -5 false;
        CHROMATIC_ABERRATION 34 "chromatic_aberration" -5 false;
        REFLECTION_DISTANCE 35 "reflection_distance" -5 false;
        REFRACTION_INTENSITY 36 "refraction_intensity" -5 false;
        REFRACTION_RADIUS_VAR 37 "refraction_radius_var" 477 false;
        SPECULAR_ANGLE_VAR 38 "specular_angle_var" 477 false;
        SPECULAR_INTENSITY_VAR 39 "specular_intensity_var" 477 false;
        CHROMATIC_ABERRATION_VAR 40 "chromatic_aberration_var" 477 false;
        SPLAY_VAR 41 "splay_var" 477 false;
        REFRACTION_INTENSITY_VAR 42 "refraction_intensity_var" 477 false;
        CUSTOM_EFFECT_ID 43 "custom_effect_id" 121 false;
        COMPONENT_PROP_ASSIGNMENTS 44 "component_prop_assignments" 322 true;
        START_RADIUS_VAR 45 "start_radius_var" 477 false;
        START_OFFSET_X_VAR 46 "start_offset_x_var" 477 false;
        START_OFFSET_Y_VAR 47 "start_offset_y_var" 477 false;
        END_OFFSET_X_VAR 48 "end_offset_x_var" 477 false;
        END_OFFSET_Y_VAR 49 "end_offset_y_var" 477 false;
        NOISE_SIZE_X_VAR 50 "noise_size_x_var" 477 false;
        NOISE_SIZE_Y_VAR 51 "noise_size_y_var" 477 false;
        DENSITY_VAR 52 "density_var" 477 false;
        EFFECT_OPACITY_VAR 53 "effect_opacity_var" 477 false;
        SECONDARY_COLOR_VAR 54 "secondary_color_var" 477 false;
        ID 55 "id" 49 false;
    ] [];
    TransformModifierType TRANSFORM_MODIFIER_TYPE 148 0 "TransformModifierType" "Elixir.Figler.Schema.TransformModifierType" [] [
        REPEAT 0 "repeat";
        SYMMETRY 1 "symmetry";
        SKEW 2 "skew";
    ];
    TransformModifier TRANSFORM_MODIFIER 149 2 "TransformModifier" "Elixir.Figler.Schema.TransformModifier" [
        TYPE 1 "type" 148 false;
        OFFSET 2 "offset" 51 false;
        VISIBLE 3 "visible" -1 false;
        COUNT 4 "count" -4 false;
        REPEAT_TYPE 5 "repeat_type" 143 false;
        AXIS 6 "axis" 146 false;
        UNIT_TYPE 7 "unit_type" 144 false;
        ORDER 8 "order" 145 false;
        SKEW_X 9 "skew_x" -5 false;
        SKEW_Y 10 "skew_y" -5 false;
    ] [];
    TransformSchemaType TRANSFORM_SCHEMA_TYPE 150 0 "TransformSchemaType" "Elixir.Figler.Schema.TransformSchemaType" [] [
        NONE 0 "none";
        FIXED_ORDER 1 "fixed_order";
        FREEFORM 2 "freeform";
    ];
    Matrix4f MATRIX4F 151 1 "Matrix4f" "Elixir.Figler.Schema.Matrix4f" [
        M00 1 "m00" -5 false;
        M01 2 "m01" -5 false;
        M02 3 "m02" -5 false;
        M03 4 "m03" -5 false;
        M10 5 "m10" -5 false;
        M11 6 "m11" -5 false;
        M12 7 "m12" -5 false;
        M13 8 "m13" -5 false;
        M20 9 "m20" -5 false;
        M21 10 "m21" -5 false;
        M22 11 "m22" -5 false;
        M23 12 "m23" -5 false;
        M30 13 "m30" -5 false;
        M31 14 "m31" -5 false;
        M32 15 "m32" -5 false;
        M33 16 "m33" -5 false;
    ] [];
    FixedOrderTransform3d FIXED_ORDER_TRANSFORM3D 152 2 "FixedOrderTransform3d" "Elixir.Figler.Schema.FixedOrderTransform3d" [
        PERSPECTIVE 1 "perspective" -5 false;
        TRANSLATE_Z 2 "translate_z" -5 false;
        ROTATE_X 3 "rotate_x" -5 false;
        ROTATE_Y 4 "rotate_y" -5 false;
        ROTATE_Z 5 "rotate_z" -5 false;
    ] [];
    TransformFnType TRANSFORM_FN_TYPE 153 0 "TransformFnType" "Elixir.Figler.Schema.TransformFnType" [] [
        NONE 0 "none";
        MATRIX_3_D 1 "matrix_3_d";
        PERSPECTIVE 2 "perspective";
        TRANSLATE_Z 3 "translate_z";
        ROTATE_X 4 "rotate_x";
        ROTATE_Y 5 "rotate_y";
        ROTATE_Z 6 "rotate_z";
    ];
    TransformFnValue TRANSFORM_FN_VALUE 154 2 "TransformFnValue" "Elixir.Figler.Schema.TransformFnValue" [
        MATRIX3D 1 "matrix3d" 151 false;
        PERSPECTIVE 2 "perspective" -5 false;
        ROTATE_ANGLE 3 "rotate_angle" -5 false;
        TRANSLATE_VALUE 4 "translate_value" -5 false;
    ] [];
    TransformFn TRANSFORM_FN 155 2 "TransformFn" "Elixir.Figler.Schema.TransformFn" [
        TYPE 1 "type" 153 false;
        VALUE 2 "value" 154 false;
    ] [];
    TransformSchemaValue TRANSFORM_SCHEMA_VALUE 156 2 "TransformSchemaValue" "Elixir.Figler.Schema.TransformSchemaValue" [
        FIXED_ORDER_TRANSFORM3D 1 "fixed_order_transform3d" 152 false;
        TRANSFORM_FUNCTIONS 2 "transform_functions" 155 true;
    ] [];
    Transform3d TRANSFORM3D 157 2 "Transform3d" "Elixir.Figler.Schema.Transform3d" [
        TYPE 1 "type" 150 false;
        VALUE 2 "value" 156 false;
        BACKFACE_HIDDEN 3 "backface_hidden" -1 false;
    ] [];
    NumberVector2D NUMBER_VECTOR2_D 158 1 "NumberVector2D" "Elixir.Figler.Schema.NumberVector2D" [
        X 1 "x" 57 false;
        Y 2 "y" 57 false;
    ] [];
    Scene3d SCENE3D 159 2 "Scene3d" "Elixir.Figler.Schema.Scene3d" [
        PERSPECTIVE 1 "perspective" -5 false;
        PERSPECTIVE_ORIGIN 2 "perspective_origin" 158 false;
        PRESERVE3D 3 "preserve3d" -1 false;
    ] [];
    TransformOrigin TRANSFORM_ORIGIN 160 2 "TransformOrigin" "Elixir.Figler.Schema.TransformOrigin" [
        X 1 "x" 57 false;
        Y 2 "y" 57 false;
    ] [];
    TransitionInfo TRANSITION_INFO 161 2 "TransitionInfo" "Elixir.Figler.Schema.TransitionInfo" [
        TYPE 1 "type" 45 false;
        DURATION 2 "duration" -5 false;
    ] [];
    PrototypeDeviceType PROTOTYPE_DEVICE_TYPE 162 0 "PrototypeDeviceType" "Elixir.Figler.Schema.PrototypeDeviceType" [] [
        NONE 0 "none";
        PRESET 1 "preset";
        CUSTOM 2 "custom";
        PRESENTATION 3 "presentation";
    ];
    DeviceRotation DEVICE_ROTATION 163 0 "DeviceRotation" "Elixir.Figler.Schema.DeviceRotation" [] [
        NONE 0 "none";
        CCW_90 1 "ccw_90";
    ];
    PrototypeDevice PROTOTYPE_DEVICE 164 2 "PrototypeDevice" "Elixir.Figler.Schema.PrototypeDevice" [
        TYPE 1 "type" 162 false;
        SIZE 2 "size" 51 false;
        PRESET_IDENTIFIER 3 "preset_identifier" -6 false;
        ROTATION 4 "rotation" 163 false;
    ] [];
    OverlayPositionType OVERLAY_POSITION_TYPE 165 0 "OverlayPositionType" "Elixir.Figler.Schema.OverlayPositionType" [] [
        CENTER 0 "center";
        TOP_LEFT 1 "top_left";
        TOP_CENTER 2 "top_center";
        TOP_RIGHT 3 "top_right";
        BOTTOM_LEFT 4 "bottom_left";
        BOTTOM_CENTER 5 "bottom_center";
        BOTTOM_RIGHT 6 "bottom_right";
        MANUAL 7 "manual";
    ];
    OverlayBackgroundInteraction OVERLAY_BACKGROUND_INTERACTION 166 0 "OverlayBackgroundInteraction" "Elixir.Figler.Schema.OverlayBackgroundInteraction" [] [
        NONE 0 "none";
        CLOSE_ON_CLICK_OUTSIDE 1 "close_on_click_outside";
    ];
    OverlayBackgroundType OVERLAY_BACKGROUND_TYPE 167 0 "OverlayBackgroundType" "Elixir.Figler.Schema.OverlayBackgroundType" [] [
        NONE 0 "none";
        SOLID_COLOR 1 "solid_color";
    ];
    OverlayBackgroundAppearance OVERLAY_BACKGROUND_APPEARANCE 168 2 "OverlayBackgroundAppearance" "Elixir.Figler.Schema.OverlayBackgroundAppearance" [
        BACKGROUND_TYPE 1 "background_type" 167 false;
        BACKGROUND_COLOR 2 "background_color" 50 false;
    ] [];
    NavigationType NAVIGATION_TYPE 169 0 "NavigationType" "Elixir.Figler.Schema.NavigationType" [] [
        NAVIGATE 0 "navigate";
        OVERLAY 1 "overlay";
        SWAP 2 "swap";
        SWAP_STATE 3 "swap_state";
        SCROLL_TO 4 "scroll_to";
    ];
    ExportColorProfile EXPORT_COLOR_PROFILE 170 0 "ExportColorProfile" "Elixir.Figler.Schema.ExportColorProfile" [] [
        DOCUMENT 0 "document";
        SRGB 1 "srgb";
        DISPLAY_P3_V4 2 "display_p3_v4";
        CMYK 3 "cmyk";
    ];
    ExportBackgroundType EXPORT_BACKGROUND_TYPE 171 0 "ExportBackgroundType" "Elixir.Figler.Schema.ExportBackgroundType" [] [
        SOLID 0 "solid";
        TRANSPARENT 1 "transparent";
        GRID 2 "grid";
    ];
    ExportSettings EXPORT_SETTINGS 172 2 "ExportSettings" "Elixir.Figler.Schema.ExportSettings" [
        SUFFIX 1 "suffix" -6 false;
        IMAGE_TYPE 2 "image_type" 25 false;
        CONSTRAINT 3 "constraint" 74 false;
        SVG_DATA_NAME 4 "svg_data_name" -1 false;
        SVG_ID_MODE 5 "svg_id_mode" 173 false;
        SVG_OUTLINE_TEXT 6 "svg_outline_text" -1 false;
        CONTENTS_ONLY 7 "contents_only" -1 false;
        SVG_FORCE_STROKE_MASKS 8 "svg_force_stroke_masks" -1 false;
        USE_ABSOLUTE_BOUNDS 9 "use_absolute_bounds" -1 false;
        COLOR_PROFILE 10 "color_profile" 170 false;
        QUALITY 11 "quality" -5 false;
        USE_BICUBIC_SAMPLER 12 "use_bicubic_sampler" -1 false;
        FRAME_RATE 13 "frame_rate" -3 false;
        LOOP_COUNT 14 "loop_count" -3 false;
        BACKGROUND_TYPE 15 "background_type" 171 false;
    ] [];
    ExportSvgidMode EXPORT_SVGID_MODE 173 0 "ExportSVGIDMode" "Elixir.Figler.Schema.ExportSVGIDMode" [] [
        IF_NEEDED 0 "if_needed";
        ALWAYS 1 "always";
    ];
    LayoutGrid LAYOUT_GRID 174 2 "LayoutGrid" "Elixir.Figler.Schema.LayoutGrid" [
        TYPE 1 "type" 27 false;
        AXIS 2 "axis" 1 false;
        VISIBLE 3 "visible" -1 false;
        NUM_SECTIONS 4 "num_sections" -3 false;
        OFFSET 5 "offset" -5 false;
        SECTION_SIZE 6 "section_size" -5 false;
        GUTTER_SIZE 7 "gutter_size" -5 false;
        COLOR 8 "color" 50 false;
        PATTERN 9 "pattern" 28 false;
        NUM_SECTIONS_VAR 10 "num_sections_var" 477 false;
        OFFSET_VAR 11 "offset_var" 477 false;
        SECTION_SIZE_VAR 12 "section_size_var" 477 false;
        GUTTER_SIZE_VAR 13 "gutter_size_var" 477 false;
    ] [];
    Guide GUIDE 175 2 "Guide" "Elixir.Figler.Schema.Guide" [
        AXIS 1 "axis" 1 false;
        OFFSET 2 "offset" -5 false;
        GUID 3 "guid" 49 false;
    ] [];
    Path PATH 176 2 "Path" "Elixir.Figler.Schema.Path" [
        WINDING_RULE 1 "winding_rule" 4 false;
        COMMANDS_BLOB 2 "commands_blob" -4 false;
        STYLE_ID 3 "style_id" -4 false;
    ] [];
    StyleType STYLE_TYPE 177 0 "StyleType" "Elixir.Figler.Schema.StyleType" [] [
        NONE 0 "none";
        FILL 1 "fill";
        STROKE 2 "stroke";
        TEXT 3 "text";
        EFFECT 4 "effect";
        EXPORT 5 "export";
        GRID 6 "grid";
        ANIMATION 7 "animation";
    ];
    BrushOrientation BRUSH_ORIENTATION 178 0 "BrushOrientation" "Elixir.Figler.Schema.BrushOrientation" [] [
        FORWARD 0 "forward";
        REVERSE 1 "reverse";
    ];
    BrushType BRUSH_TYPE 179 0 "BrushType" "Elixir.Figler.Schema.BrushType" [] [
        STRETCH 0 "stretch";
        SCATTER 1 "scatter";
    ];
    DynamicStrokeSettings DYNAMIC_STROKE_SETTINGS 180 2 "DynamicStrokeSettings" "Elixir.Figler.Schema.DynamicStrokeSettings" [
        FREQUENCY 1 "frequency" -5 false;
        WIGGLE 2 "wiggle" -5 false;
        SMOOTHEN 3 "smoothen" -5 false;
    ] [];
    ScatterStrokeSettings SCATTER_STROKE_SETTINGS 181 2 "ScatterStrokeSettings" "Elixir.Figler.Schema.ScatterStrokeSettings" [
        GAP 1 "gap" -5 false;
        WIGGLE 2 "wiggle" -5 false;
        ANGULAR_JITTER 3 "angular_jitter" -5 false;
        ROTATION 4 "rotation" -5 false;
        SIZE_JITTER 5 "size_jitter" -5 false;
    ] [];
    StretchStrokeSettings STRETCH_STROKE_SETTINGS 182 2 "StretchStrokeSettings" "Elixir.Figler.Schema.StretchStrokeSettings" [
        ORIENTATION 1 "orientation" 178 false;
    ] [];
    StrokeData STROKE_DATA 183 2 "StrokeData" "Elixir.Figler.Schema.StrokeData" [
        STROKES 1 "strokes" 184 true;
        VERSION 2 "version" -4 false;
    ] [];
    Stroke STROKE 184 2 "Stroke" "Elixir.Figler.Schema.Stroke" [
        STROKE_ID 1 "stroke_id" -3 false;
        STROKE_WEIGHT 2 "stroke_weight" -5 false;
        STROKE_WEIGHT_VAR 3 "stroke_weight_var" 477 false;
        STROKE_PAINT 4 "stroke_paint" 82 true;
        STYLE_ID_FOR_STROKE_FILL 5 "style_id_for_stroke_fill" 113 false;
        STROKE_ALIGN 6 "stroke_align" 17 false;
        STROKE_CAP 7 "stroke_cap" 18 false;
        STROKE_CAP_SIZE 8 "stroke_cap_size" 57 false;
        STROKE_JOIN 9 "stroke_join" 19 false;
        MITER_LIMIT 10 "miter_limit" -5 false;
        DASH_PATTERN 11 "dash_pattern" -5 true;
        PATH_TRIM 12 "path_trim" 512 false;
        STROKE_OFFSET 13 "stroke_offset" -5 false;
        IS_DELETED 14 "is_deleted" -1 false;
    ] [];
    VariableWidthPoint VARIABLE_WIDTH_POINT 185 2 "VariableWidthPoint" "Elixir.Figler.Schema.VariableWidthPoint" [
        POSITION 1 "position" -5 false;
        ASCENT 2 "ascent" -5 false;
        DESCENT 3 "descent" -5 false;
        SEGMENT_ID 4 "segment_id" -3 false;
    ] [];
    SharedStyleReference SHARED_STYLE_REFERENCE 186 2 "SharedStyleReference" "Elixir.Figler.Schema.SharedStyleReference" [
        STYLE_KEY 1 "style_key" -6 false;
        VERSION_HASH 2 "version_hash" -6 false;
    ] [];
    SharedStyleMasterData SHARED_STYLE_MASTER_DATA 187 2 "SharedStyleMasterData" "Elixir.Figler.Schema.SharedStyleMasterData" [
        STYLE_KEY 1 "style_key" -6 false;
        SORT_POSITION 2 "sort_position" -6 false;
        FILE_KEY 3 "file_key" -6 false;
    ] [];
    ScrollBehavior SCROLL_BEHAVIOR 188 0 "ScrollBehavior" "Elixir.Figler.Schema.ScrollBehavior" [] [
        SCROLLS 0 "scrolls";
        FIXED_WHEN_CHILD_OF_SCROLLING_FRAME 1 "fixed_when_child_of_scrolling_frame";
        STICKY_SCROLLS 2 "sticky_scrolls";
    ];
    ArcData ARC_DATA 189 2 "ArcData" "Elixir.Figler.Schema.ArcData" [
        STARTING_ANGLE 1 "starting_angle" -5 false;
        ENDING_ANGLE 2 "ending_angle" -5 false;
        INNER_RADIUS 3 "inner_radius" -5 false;
    ] [];
    SymbolLink SYMBOL_LINK 190 2 "SymbolLink" "Elixir.Figler.Schema.SymbolLink" [
        URI 1 "uri" -6 false;
        DISPLAY_NAME 2 "display_name" -6 false;
        DISPLAY_TEXT 3 "display_text" -6 false;
    ] [];
    PluginData PLUGIN_DATA 191 2 "PluginData" "Elixir.Figler.Schema.PluginData" [
        PLUGIN_ID 1 "plugin_id" -6 false;
        VALUE 2 "value" -6 false;
        KEY 3 "key" -6 false;
    ] [];
    PluginRelaunchData PLUGIN_RELAUNCH_DATA 192 2 "PluginRelaunchData" "Elixir.Figler.Schema.PluginRelaunchData" [
        PLUGIN_ID 1 "plugin_id" -6 false;
        MESSAGE 2 "message" -6 false;
        COMMAND 3 "command" -6 false;
        IS_DELETED 4 "is_deleted" -1 false;
        CUSTOM_TOOL_ID 5 "custom_tool_id" 121 false;
    ] [];
    MultiplayerFieldVersion MULTIPLAYER_FIELD_VERSION 193 2 "MultiplayerFieldVersion" "Elixir.Figler.Schema.MultiplayerFieldVersion" [
        COUNTER 1 "counter" -4 false;
        SESSION_ID 2 "session_id" -4 false;
    ] [];
    ConnectorMagnet CONNECTOR_MAGNET 194 0 "ConnectorMagnet" "Elixir.Figler.Schema.ConnectorMagnet" [] [
        NONE 0 "none";
        AUTO 1 "auto";
        TOP 2 "top";
        LEFT 3 "left";
        BOTTOM 4 "bottom";
        RIGHT 5 "right";
        CENTER 6 "center";
        AUTO_HORIZONTAL 7 "auto_horizontal";
        EDGE 8 "edge";
        ABSOLUTE 9 "absolute";
    ];
    ConnectorEndpoint CONNECTOR_ENDPOINT 195 2 "ConnectorEndpoint" "Elixir.Figler.Schema.ConnectorEndpoint" [
        ENDPOINT_NODE_ID 1 "endpoint_node_id" 49 false;
        POSITION 2 "position" 51 false;
        MAGNET 3 "magnet" 194 false;
        RELATIVE_POSITION 4 "relative_position" 51 false;
    ] [];
    ConnectorControlPoint CONNECTOR_CONTROL_POINT 196 2 "ConnectorControlPoint" "Elixir.Figler.Schema.ConnectorControlPoint" [
        POSITION 1 "position" 51 false;
        AXIS 2 "axis" 51 false;
    ] [];
    ConnectorTextSection CONNECTOR_TEXT_SECTION 197 0 "ConnectorTextSection" "Elixir.Figler.Schema.ConnectorTextSection" [] [
        MIDDLE_TO_START 0 "middle_to_start";
        MIDDLE_TO_END 1 "middle_to_end";
    ];
    ConnectorOffAxisOffset CONNECTOR_OFF_AXIS_OFFSET 198 0 "ConnectorOffAxisOffset" "Elixir.Figler.Schema.ConnectorOffAxisOffset" [] [
        NONE 0 "none";
        ABOVE 1 "above";
        BELOW 2 "below";
    ];
    ConnectorTextMidpoint CONNECTOR_TEXT_MIDPOINT 199 2 "ConnectorTextMidpoint" "Elixir.Figler.Schema.ConnectorTextMidpoint" [
        SECTION 1 "section" 197 false;
        OFFSET 2 "offset" -5 false;
        OFF_AXIS_OFFSET 3 "off_axis_offset" 198 false;
    ] [];
    ConnectorLineStyle CONNECTOR_LINE_STYLE 200 0 "ConnectorLineStyle" "Elixir.Figler.Schema.ConnectorLineStyle" [] [
        ELBOWED 0 "elbowed";
        STRAIGHT 1 "straight";
        CURVED 2 "curved";
    ];
    ConnectorType CONNECTOR_TYPE 201 0 "ConnectorType" "Elixir.Figler.Schema.ConnectorType" [] [
        MANUAL 0 "manual";
        DIAGRAM 1 "diagram";
    ];
    AnnotationPropertyType ANNOTATION_PROPERTY_TYPE 202 0 "AnnotationPropertyType" "Elixir.Figler.Schema.AnnotationPropertyType" [] [
        FILL 0 "fill";
        STROKE 1 "stroke";
        WIDTH 2 "width";
        HEIGHT 3 "height";
        MIN_WIDTH 4 "min_width";
        MIN_HEIGHT 5 "min_height";
        MAX_WIDTH 6 "max_width";
        MAX_HEIGHT 7 "max_height";
        STROKE_WIDTH 8 "stroke_width";
        CORNER_RADIUS 9 "corner_radius";
        EFFECT 10 "effect";
        TEXT_STYLE 11 "text_style";
        TEXT_ALIGN_HORIZONTAL 12 "text_align_horizontal";
        FONT_FAMILY 13 "font_family";
        FONT_SIZE 14 "font_size";
        FONT_WEIGHT 15 "font_weight";
        LINE_HEIGHT 16 "line_height";
        LETTER_SPACING 17 "letter_spacing";
        STACK_SPACING 18 "stack_spacing";
        STACK_PADDING 19 "stack_padding";
        STACK_MODE 20 "stack_mode";
        STACK_ALIGNMENT 21 "stack_alignment";
        OPACITY 22 "opacity";
        COMPONENT 23 "component";
        FONT_STYLE 24 "font_style";
        GRID_ROW_GAP 25 "grid_row_gap";
        GRID_COLUMN_GAP 26 "grid_column_gap";
        GRID_ROW_COUNT 27 "grid_row_count";
        GRID_COLUMN_COUNT 28 "grid_column_count";
        GRID_ROW_ANCHOR_INDEX 29 "grid_row_anchor_index";
        GRID_COLUMN_ANCHOR_INDEX 30 "grid_column_anchor_index";
        GRID_ROW_SPAN 31 "grid_row_span";
        GRID_COLUMN_SPAN 32 "grid_column_span";
    ];
    AnnotationProperty ANNOTATION_PROPERTY 203 2 "AnnotationProperty" "Elixir.Figler.Schema.AnnotationProperty" [
        TYPE 1 "type" 202 false;
    ] [];
    AnnotationCategoryPreset ANNOTATION_CATEGORY_PRESET 204 0 "AnnotationCategoryPreset" "Elixir.Figler.Schema.AnnotationCategoryPreset" [] [
        NONE 0 "none";
        ACCESSIBILITY 1 "accessibility";
        BEHAVIOR 2 "behavior";
        CONTENT 3 "content";
        DEVELOPMENT 4 "development";
        INTERACTION 5 "interaction";
    ];
    AnnotationCategoryColor ANNOTATION_CATEGORY_COLOR 205 0 "AnnotationCategoryColor" "Elixir.Figler.Schema.AnnotationCategoryColor" [] [
        YELLOW 0 "yellow";
        ORANGE 1 "orange";
        RED 2 "red";
        PINK 3 "pink";
        VIOLET 4 "violet";
        BLUE 5 "blue";
        TEAL 6 "teal";
        GREEN 7 "green";
    ];
    AnnotationCategoryCustom ANNOTATION_CATEGORY_CUSTOM 206 2 "AnnotationCategoryCustom" "Elixir.Figler.Schema.AnnotationCategoryCustom" [
        COLOR 1 "color" 205 false;
        CUSTOM_COLOR 2 "custom_color" 50 false;
        LABEL 3 "label" -6 false;
    ] [];
    AnnotationCategory ANNOTATION_CATEGORY 207 2 "AnnotationCategory" "Elixir.Figler.Schema.AnnotationCategory" [
        ID 1 "id" 49 false;
        PRESET 2 "preset" 204 false;
        CUSTOM 3 "custom" 206 false;
    ] [];
    AnnotationCategories ANNOTATION_CATEGORIES 208 2 "AnnotationCategories" "Elixir.Figler.Schema.AnnotationCategories" [
        VERSION 1 "version" -4 false;
        ITEMS 2 "items" 207 true;
    ] [];
    Annotation ANNOTATION 209 2 "Annotation" "Elixir.Figler.Schema.Annotation" [
        LABEL 1 "label" -6 false;
        PROPERTIES 2 "properties" 203 true;
        LABEL_V2 3 "label_v2" -6 false;
        CATEGORY_ID 4 "category_id" 49 false;
    ] [];
    AnnotationMeasurementNodeSide ANNOTATION_MEASUREMENT_NODE_SIDE 210 0 "AnnotationMeasurementNodeSide" "Elixir.Figler.Schema.AnnotationMeasurementNodeSide" [] [
        TOP 0 "top";
        BOTTOM 1 "bottom";
        LEFT 2 "left";
        RIGHT 3 "right";
    ];
    AnnotationMeasurement ANNOTATION_MEASUREMENT 211 2 "AnnotationMeasurement" "Elixir.Figler.Schema.AnnotationMeasurement" [
        ID 1 "id" 49 false;
        FROM_NODE 2 "from_node" 49 false;
        TO_NODE 3 "to_node" 49 false;
        FROM_NODE_SIDE 4 "from_node_side" 210 false;
        TO_SAME_SIDE 5 "to_same_side" -1 false;
        INNER_OFFSET_RELATIVE 6 "inner_offset_relative" -5 false;
        OUTER_OFFSET_FIXED 7 "outer_offset_fixed" -5 false;
        TO_NODE_STABLE_PATH 8 "to_node_stable_path" 100 false;
        FREE_TEXT 9 "free_text" -6 false;
    ] [];
    LibraryMoveInfo LIBRARY_MOVE_INFO 212 2 "LibraryMoveInfo" "Elixir.Figler.Schema.LibraryMoveInfo" [
        OLD_KEY 1 "old_key" -6 false;
        PASTE_FILE_KEY 2 "paste_file_key" -6 false;
    ] [];
    LibraryMoveHistoryItem LIBRARY_MOVE_HISTORY_ITEM 213 2 "LibraryMoveHistoryItem" "Elixir.Figler.Schema.LibraryMoveHistoryItem" [
        SOURCE_NODE_ID 1 "source_node_id" 49 false;
        SOURCE_COMPONENT_KEY 2 "source_component_key" -6 false;
    ] [];
    DeveloperRelatedLink DEVELOPER_RELATED_LINK 214 2 "DeveloperRelatedLink" "Elixir.Figler.Schema.DeveloperRelatedLink" [
        NODE_ID 1 "node_id" -6 false;
        FILE_KEY 2 "file_key" -6 false;
        LINK_NAME 3 "link_name" -6 false;
        LINK_URL 4 "link_url" -6 false;
    ] [];
    WidgetPointer WIDGET_POINTER 215 2 "WidgetPointer" "Elixir.Figler.Schema.WidgetPointer" [
        NODE_ID 1 "node_id" 49 false;
    ] [];
    EditInfo EDIT_INFO 216 2 "EditInfo" "Elixir.Figler.Schema.EditInfo" [
        TIMESTAMP_ISO8601 1 "timestamp_iso8601" -6 false;
        USER_ID 2 "user_id" -6 false;
        LAST_EDITED_AT 3 "last_edited_at" -4 false;
        CREATED_AT 4 "created_at" -4 false;
    ] [];
    EditorType EDITOR_TYPE 217 0 "EditorType" "Elixir.Figler.Schema.EditorType" [] [
        DESIGN 0 "design";
        WHITEBOARD 1 "whiteboard";
        SLIDES 2 "slides";
        DEV_HANDOFF 3 "dev_handoff";
        SITES 4 "sites";
        COOPER 5 "cooper";
        ILLUSTRATION 6 "illustration";
        FIGMAKE 7 "figmake";
        FIGSPEC 8 "figspec";
    ];
    MaskType MASK_TYPE 218 0 "MaskType" "Elixir.Figler.Schema.MaskType" [] [
        ALPHA 0 "alpha";
        OUTLINE 1 "outline";
        LUMINANCE 2 "luminance";
    ];
    ModuleType MODULE_TYPE 219 0 "ModuleType" "Elixir.Figler.Schema.ModuleType" [] [
        NONE 0 "none";
        SINGLE_NODE 1 "single_node";
        MULTI_NODE 2 "multi_node";
    ];
    SectionStatus SECTION_STATUS 220 0 "SectionStatus" "Elixir.Figler.Schema.SectionStatus" [] [
        NONE 0 "none";
        BUILD 1 "build";
        COMPLETED 2 "completed";
    ];
    SectionStatusInfo SECTION_STATUS_INFO 221 2 "SectionStatusInfo" "Elixir.Figler.Schema.SectionStatusInfo" [
        STATUS 1 "status" 220 false;
        LAST_UPDATE_UNIX_TIMESTAMP 2 "last_update_unix_timestamp" -4 false;
        DESCRIPTION 3 "description" -6 false;
        USER_ID 4 "user_id" -6 false;
        PREV_STATUS 5 "prev_status" 220 false;
    ] [];
    BuzzApprovalRequestInfo BUZZ_APPROVAL_REQUEST_INFO 222 2 "BuzzApprovalRequestInfo" "Elixir.Figler.Schema.BuzzApprovalRequestInfo" [
        REQUEST_ID 1 "request_id" -6 false;
        REQUESTER_USER_ID 2 "requester_user_id" -6 false;
        REQUESTED_AT 3 "requested_at" -4 false;
        REVIEWER_USER_IDS 4 "reviewer_user_ids" -6 true;
        TITLE 5 "title" -6 false;
        NOTE 6 "note" -6 false;
        ASSETS_IN_REQUEST 7 "assets_in_request" 49 true;
    ] [];
    BuzzApprovalRequests BUZZ_APPROVAL_REQUESTS 223 2 "BuzzApprovalRequests" "Elixir.Figler.Schema.BuzzApprovalRequests" [
        REQUESTS 1 "requests" 222 true;
    ] [];
    BuzzApprovalNodeStatus BUZZ_APPROVAL_NODE_STATUS 224 0 "BuzzApprovalNodeStatus" "Elixir.Figler.Schema.BuzzApprovalNodeStatus" [] [
        NONE 0 "none";
        IN_REVIEW 1 "in_review";
        APPROVED 2 "approved";
        CHANGES_REQUESTED 3 "changes_requested";
    ];
    BuzzApprovalNodeStatusInfo BUZZ_APPROVAL_NODE_STATUS_INFO 225 2 "BuzzApprovalNodeStatusInfo" "Elixir.Figler.Schema.BuzzApprovalNodeStatusInfo" [
        CURRENT_STATUS 1 "current_status" 224 false;
        WAS_PREVIOUSLY_APPROVED 2 "was_previously_approved" -1 false;
        APPROVAL_REVOKED_AT_HISTORY 3 "approval_revoked_at_history" -4 true;
    ] [];
    CodeEmbedInfo CODE_EMBED_INFO 226 2 "CodeEmbedInfo" "Elixir.Figler.Schema.CodeEmbedInfo" [
        URL 1 "url" -6 false;
        SRC_URL 2 "src_url" -6 false;
        TITLE 3 "title" -6 false;
        THUMBNAIL_IMAGE_HASH 4 "thumbnail_image_hash" -6 false;
        IS_PUBLISHED_SITE 5 "is_published_site" -1 false;
    ] [];
    VariableTimingDisplayUnit VARIABLE_TIMING_DISPLAY_UNIT 227 0 "VariableTimingDisplayUnit" "Elixir.Figler.Schema.VariableTimingDisplayUnit" [] [
        MILLISECONDS 0 "milliseconds";
        SECONDS 1 "seconds";
    ];
    NodeChange NODE_CHANGE 228 2 "NodeChange" "Elixir.Figler.Schema.NodeChange" [
        GUID 1 "guid" 49 false;
        PHASE 2 "phase" 3 false;
        PARENT_INDEX 3 "parent_index" 56 false;
        TYPE 4 "type" 5 false;
        NAME 5 "name" -6 false;
        VISIBLE 6 "visible" -1 false;
        LOCKED 7 "locked" -1 false;
        OPACITY 8 "opacity" -5 false;
        BLEND_MODE 9 "blend_mode" 7 false;
        COUNT 10 "count" -4 false;
        SIZE 11 "size" 51 false;
        TRANSFORM 12 "transform" 55 false;
        DASH_PATTERN 13 "dash_pattern" -5 true;
        AUTO_RENAME 14 "auto_rename" -1 false;
        BACKGROUND_ENABLED 15 "background_enabled" -1 false;
        MASK 16 "mask" -1 false;
        EXPORT_CONTENTS_ONLY 17 "export_contents_only" -1 false;
        MASK_IS_OUTLINE 18 "mask_is_outline" -1 false;
        BACKGROUND_OPACITY 19 "background_opacity" -5 false;
        CORNER_RADIUS 20 "corner_radius" -5 false;
        FONT_SIZE 21 "font_size" -5 false;
        PARAGRAPH_INDENT 22 "paragraph_indent" -5 false;
        PARAGRAPH_SPACING 23 "paragraph_spacing" -5 false;
        STAR_INNER_SCALE 24 "star_inner_scale" -5 false;
        MITER_LIMIT 25 "miter_limit" -5 false;
        STROKE_WEIGHT 26 "stroke_weight" -5 false;
        TEXT_TRACKING 27 "text_tracking" -5 false;
        HORIZONTAL_CONSTRAINT 28 "horizontal_constraint" 16 false;
        STROKE_ALIGN 29 "stroke_align" 17 false;
        STROKE_CAP 30 "stroke_cap" 18 false;
        STROKE_JOIN 31 "stroke_join" 19 false;
        TEXT_ALIGN_HORIZONTAL 32 "text_align_horizontal" 21 false;
        TEXT_ALIGN_VERTICAL 33 "text_align_vertical" 22 false;
        TEXT_CASE 34 "text_case" 11 false;
        TEXT_DECORATION 35 "text_decoration" 12 false;
        BOOLEAN_OPERATION 36 "boolean_operation" 20 false;
        VERTICAL_CONSTRAINT 37 "vertical_constraint" 16 false;
        FILL_PAINTS 38 "fill_paints" 82 true;
        STROKE_PAINTS 39 "stroke_paints" 82 true;
        LINE_HEIGHT 40 "line_height" 57 false;
        FONT_NAME 41 "font_name" 58 false;
        TEXT_DATA 42 "text_data" 90 false;
        EFFECTS 43 "effects" 147 true;
        HANDLE_MIRRORING 44 "handle_mirroring" 24 false;
        EXPORT_SETTINGS 45 "export_settings" 172 true;
        TEXT_AUTO_RESIZE 46 "text_auto_resize" 29 false;
        LAYOUT_GRIDS 47 "layout_grids" 174 true;
        VECTOR_DATA 48 "vector_data" 98 false;
        STYLE_ID 49 "style_id" -4 false;
        BACKGROUND_COLOR 50 "background_color" 50 false;
        FILL_GEOMETRY 51 "fill_geometry" 176 true;
        STROKE_GEOMETRY 52 "stroke_geometry" 176 true;
        GUID_TAG 53 "guid_tag" -4 false;
        PHASE_TAG 54 "phase_tag" -4 false;
        PARENT_INDEX_TAG 55 "parent_index_tag" -4 false;
        TYPE_TAG 56 "type_tag" -4 false;
        NAME_TAG 57 "name_tag" -4 false;
        VISIBLE_TAG 58 "visible_tag" -4 false;
        LOCKED_TAG 59 "locked_tag" -4 false;
        OPACITY_TAG 60 "opacity_tag" -4 false;
        BLEND_MODE_TAG 61 "blend_mode_tag" -4 false;
        COUNT_TAG 62 "count_tag" -4 false;
        SIZE_TAG 63 "size_tag" -4 false;
        TRANSFORM_TAG 64 "transform_tag" -4 false;
        DASH_PATTERN_TAG 65 "dash_pattern_tag" -4 false;
        AUTO_RENAME_TAG 66 "auto_rename_tag" -4 false;
        BACKGROUND_ENABLED_TAG 67 "background_enabled_tag" -4 false;
        MASK_TAG 68 "mask_tag" -4 false;
        EXPORT_CONTENTS_ONLY_TAG 69 "export_contents_only_tag" -4 false;
        MASK_IS_OUTLINE_TAG 70 "mask_is_outline_tag" -4 false;
        BACKGROUND_OPACITY_TAG 71 "background_opacity_tag" -4 false;
        CORNER_RADIUS_TAG 72 "corner_radius_tag" -4 false;
        FONT_SIZE_TAG 73 "font_size_tag" -4 false;
        PARAGRAPH_INDENT_TAG 74 "paragraph_indent_tag" -4 false;
        PARAGRAPH_SPACING_TAG 75 "paragraph_spacing_tag" -4 false;
        STAR_INNER_SCALE_TAG 76 "star_inner_scale_tag" -4 false;
        MITER_LIMIT_TAG 77 "miter_limit_tag" -4 false;
        STROKE_WEIGHT_TAG 78 "stroke_weight_tag" -4 false;
        TEXT_TRACKING_TAG 79 "text_tracking_tag" -4 false;
        HORIZONTAL_CONSTRAINT_TAG 80 "horizontal_constraint_tag" -4 false;
        STROKE_ALIGN_TAG 81 "stroke_align_tag" -4 false;
        STROKE_CAP_TAG 82 "stroke_cap_tag" -4 false;
        STROKE_JOIN_TAG 83 "stroke_join_tag" -4 false;
        TEXT_ALIGN_HORIZONTAL_TAG 84 "text_align_horizontal_tag" -4 false;
        TEXT_ALIGN_VERTICAL_TAG 85 "text_align_vertical_tag" -4 false;
        TEXT_CASE_TAG 86 "text_case_tag" -4 false;
        TEXT_DECORATION_TAG 87 "text_decoration_tag" -4 false;
        BOOLEAN_OPERATION_TAG 88 "boolean_operation_tag" -4 false;
        VERTICAL_CONSTRAINT_TAG 89 "vertical_constraint_tag" -4 false;
        FILL_PAINTS_TAG 90 "fill_paints_tag" -4 false;
        STROKE_PAINTS_TAG 91 "stroke_paints_tag" -4 false;
        LINE_HEIGHT_TAG 92 "line_height_tag" -4 false;
        FONT_NAME_TAG 93 "font_name_tag" -4 false;
        TEXT_DATA_TAG 94 "text_data_tag" -4 false;
        EFFECTS_TAG 95 "effects_tag" -4 false;
        HANDLE_MIRRORING_TAG 96 "handle_mirroring_tag" -4 false;
        EXPORT_SETTINGS_TAG 97 "export_settings_tag" -4 false;
        TEXT_AUTO_RESIZE_TAG 98 "text_auto_resize_tag" -4 false;
        LAYOUT_GRIDS_TAG 99 "layout_grids_tag" -4 false;
        VECTOR_DATA_TAG 100 "vector_data_tag" -4 false;
        STYLE_ID_TAG 101 "style_id_tag" -4 false;
        BACKGROUND_COLOR_TAG 102 "background_color_tag" -4 false;
        FILL_GEOMETRY_TAG 103 "fill_geometry_tag" -4 false;
        STROKE_GEOMETRY_TAG 104 "stroke_geometry_tag" -4 false;
        STACK_MODE 105 "stack_mode" 33 false;
        STACK_MODE_TAG 106 "stack_mode_tag" -4 false;
        STACK_SPACING 107 "stack_spacing" -5 false;
        STACK_SPACING_TAG 108 "stack_spacing_tag" -4 false;
        STACK_PADDING 109 "stack_padding" -5 false;
        STACK_PADDING_TAG 110 "stack_padding_tag" -4 false;
        GUID_PATH 111 "guid_path" 100 false;
        GUID_PATH_TAG 112 "guid_path_tag" -4 false;
        SYMBOL_DATA 113 "symbol_data" 101 false;
        SYMBOL_DATA_TAG 114 "symbol_data_tag" -4 false;
        FRAME_MASK_DISABLED 115 "frame_mask_disabled" -1 false;
        FRAME_MASK_DISABLED_TAG 116 "frame_mask_disabled_tag" -4 false;
        RESIZE_TO_FIT 117 "resize_to_fit" -1 false;
        RESIZE_TO_FIT_TAG 118 "resize_to_fit_tag" -4 false;
        EXPORT_BACKGROUND_DISABLED 119 "export_background_disabled" -1 false;
        STACK_COUNTER_ALIGN 120 "stack_counter_align" 35 false;
        STACK_JUSTIFY 121 "stack_justify" 36 false;
        SHARED_SYMBOL_REFERENCE 122 "shared_symbol_reference" 136 false;
        IS_SYMBOL_PUBLISHABLE 123 "is_symbol_publishable" -1 false;
        SHARED_SYMBOL_MAPPINGS 124 "shared_symbol_mappings" 102 true;
        DERIVED_SYMBOL_DATA 125 "derived_symbol_data" 228 true;
        SHARED_SYMBOL_VERSION 126 "shared_symbol_version" -6 false;
        FONT_VARIANT_COMMON_LIGATURES 127 "font_variant_common_ligatures" -1 false;
        FONT_VARIANT_CONTEXTUAL_LIGATURES 128 "font_variant_contextual_ligatures" -1 false;
        FONT_VARIANT_DISCRETIONARY_LIGATURES 129 "font_variant_discretionary_ligatures" -1 false;
        FONT_VARIANT_HISTORICAL_LIGATURES 130 "font_variant_historical_ligatures" -1 false;
        FONT_VARIANT_ORDINAL 131 "font_variant_ordinal" -1 false;
        FONT_VARIANT_SLASHED_ZERO 132 "font_variant_slashed_zero" -1 false;
        FONT_VARIANT_NUMERIC_FIGURE 133 "font_variant_numeric_figure" 59 false;
        FONT_VARIANT_NUMERIC_SPACING 134 "font_variant_numeric_spacing" 60 false;
        FONT_VARIANT_NUMERIC_FRACTION 135 "font_variant_numeric_fraction" 61 false;
        FONT_VARIANT_CAPS 136 "font_variant_caps" 62 false;
        FONT_VARIANT_POSITION 137 "font_variant_position" 63 false;
        GUIDES 138 "guides" 175 true;
        TRANSITION_NODE_ID 139 "transition_node_id" 49 false;
        PROTOTYPE_START_NODE_ID 140 "prototype_start_node_id" 49 false;
        PROTOTYPE_BACKGROUND_COLOR 141 "prototype_background_color" 50 false;
        INTERNAL_ONLY 142 "internal_only" -1 false;
        OVERRIDDEN_SYMBOL_ID 143 "overridden_symbol_id" 49 false;
        SYMBOL_DESCRIPTION 144 "symbol_description" -6 false;
        RECTANGLE_TOP_LEFT_CORNER_RADIUS 145 "rectangle_top_left_corner_radius" -5 false;
        RECTANGLE_TOP_RIGHT_CORNER_RADIUS 146 "rectangle_top_right_corner_radius" -5 false;
        RECTANGLE_BOTTOM_LEFT_CORNER_RADIUS 147 "rectangle_bottom_left_corner_radius" -5 false;
        RECTANGLE_BOTTOM_RIGHT_CORNER_RADIUS 148 "rectangle_bottom_right_corner_radius" -5 false;
        RECTANGLE_CORNER_RADII_INDEPENDENT 149 "rectangle_corner_radii_independent" -1 false;
        RECTANGLE_CORNER_TOOL_INDEPENDENT 150 "rectangle_corner_tool_independent" -1 false;
        PROPORTIONS_CONSTRAINED 151 "proportions_constrained" -1 false;
        SHARED_COMPONENT_MASTER_DATA 152 "shared_component_master_data" 137 false;
        TRANSITION_INFO 153 "transition_info" 161 false;
        TRANSITION_TYPE 154 "transition_type" 45 false;
        TRANSITION_DURATION 155 "transition_duration" -5 false;
        EASING_TYPE 156 "easing_type" 46 false;
        IS_FILL_STYLE 157 "is_fill_style" -1 false;
        INHERIT_FILL_STYLE_ID 158 "inherit_fill_style_id" 49 false;
        SCROLL_DIRECTION 159 "scroll_direction" 47 false;
        CORNER_SMOOTHING 160 "corner_smoothing" -5 false;
        IS_STROKE_STYLE 161 "is_stroke_style" -1 false;
        INHERIT_STROKE_STYLE_ID 162 "inherit_stroke_style_id" 49 false;
        STYLE_TYPE 163 "style_type" 177 false;
        UNFLATTENING_MAPPINGS 164 "unflattening_mappings" 102 true;
        LETTER_SPACING 165 "letter_spacing" 57 false;
        SCROLL_OFFSET 166 "scroll_offset" 51 false;
        INHERIT_TEXT_STYLE_ID 167 "inherit_text_style_id" 49 false;
        INHERIT_EXPORT_STYLE_ID 168 "inherit_export_style_id" 49 false;
        INHERIT_EFFECT_STYLE_ID 169 "inherit_effect_style_id" 49 false;
        INHERIT_GRID_STYLE_ID 170 "inherit_grid_style_id" 49 false;
        VERSION 171 "version" -6 false;
        SHARED_STYLE_MASTER_DATA 172 "shared_style_master_data" 187 false;
        SHARED_STYLE_REFERENCE 173 "shared_style_reference" 186 false;
        IS_PUBLISHABLE 174 "is_publishable" -1 false;
        EXPORT_TEXT_AS_SVG_TEXT 175 "export_text_as_svg_text" -1 false;
        IS_SOFT_DELETED_STYLE 176 "is_soft_deleted_style" -1 false;
        IS_NON_UPDATEABLE 177 "is_non_updateable" -1 false;
        SCROLL_CONTRACTED_STATE 178 "scroll_contracted_state" 48 false;
        CONTRACTED_SIZE 179 "contracted_size" 51 false;
        FIXED_CHILDREN_DIVIDER 180 "fixed_children_divider" -6 false;
        TRANSITION_PRESERVE_SCROLL 181 "transition_preserve_scroll" -1 false;
        CONNECTION_TYPE 182 "connection_type" 43 false;
        CONNECTION_URL 183 "connection_url" -6 false;
        PROTOTYPE_DEVICE 184 "prototype_device" 164 false;
        INHERIT_FILL_STYLE_ID_FOR_STROKE 185 "inherit_fill_style_id_for_stroke" 49 false;
        SCROLL_BEHAVIOR 186 "scroll_behavior" 188 false;
        INTERACTION_TYPE 187 "interaction_type" 44 false;
        TRANSITION_TIMEOUT 188 "transition_timeout" -5 false;
        INTERACTION_MAINTAINED 189 "interaction_maintained" -1 false;
        INTERACTION_DURATION 190 "interaction_duration" -5 false;
        STYLE_DESCRIPTION 191 "style_description" -6 false;
        DESTINATION_IS_OVERLAY 192 "destination_is_overlay" -1 false;
        BACKGROUND_PAINTS 193 "background_paints" 82 true;
        INHERIT_FILL_STYLE_ID_FOR_BACKGROUND 194 "inherit_fill_style_id_for_background" 49 false;
        ARC_DATA 195 "arc_data" 189 false;
        DERIVED_SYMBOL_DATA_LAYOUT_VERSION 196 "derived_symbol_data_layout_version" -3 false;
        NAVIGATION_TYPE 197 "navigation_type" 169 false;
        OVERLAY_POSITION_TYPE 198 "overlay_position_type" 165 false;
        OVERLAY_RELATIVE_POSITION 199 "overlay_relative_position" 51 false;
        OVERLAY_BACKGROUND_INTERACTION 200 "overlay_background_interaction" 166 false;
        OVERLAY_BACKGROUND_APPEARANCE 201 "overlay_background_appearance" 168 false;
        FONT_VERSION 202 "font_version" -6 false;
        TEXT_USER_LAYOUT_VERSION 203 "text_user_layout_version" -4 false;
        PLUGIN_DATA 204 "plugin_data" 191 true;
        TOGGLED_ON_OT_FEATURES 205 "toggled_on_ot_features" 73 true;
        TOGGLED_OFF_OT_FEATURES 206 "toggled_off_ot_features" 73 true;
        TRANSITION_SHOULD_SMART_ANIMATE 207 "transition_should_smart_animate" -1 false;
        STACK_ALIGN 208 "stack_align" 34 false;
        STACK_HORIZONTAL_PADDING 209 "stack_horizontal_padding" -5 false;
        STACK_VERTICAL_PADDING 210 "stack_vertical_padding" -5 false;
        STACK_WIDTH 211 "stack_width" 39 false;
        STACK_HEIGHT 212 "stack_height" 39 false;
        OVERRIDE_KEY 213 "override_key" 49 false;
        PUBLISH_FILE 214 "publish_file" -6 false;
        PUBLISH_ID 215 "publish_id" 49 false;
        COMPONENT_KEY 216 "component_key" -6 false;
        IS_C2 217 "is_c2" -1 false;
        PUBLISHED_VERSION 218 "published_version" -6 false;
        PLUGIN_RELAUNCH_DATA 219 "plugin_relaunch_data" 192 true;
        CONTAINER_SUPPORTS_FILL_STROKE_AND_CORNERS 220 "container_supports_fill_stroke_and_corners" -1 false;
        STACK_COUNTER_SIZING 221 "stack_counter_sizing" 39 false;
        CONTAINERS_SUPPORT_FILL_STROKE_AND_CORNERS 222 "containers_support_fill_stroke_and_corners" -1 false;
        HYPERLINK 223 "hyperlink" 394 false;
        KEY_TRIGGER 224 "key_trigger" 393 false;
        IS_STATE_GROUP 225 "is_state_group" -1 false;
        PROTOTYPE_INTERACTIONS 226 "prototype_interactions" 383 true;
        VOICE_EVENT_PHRASE 227 "voice_event_phrase" -6 false;
        FORCE_UNFLATTENING_MAPPINGS 228 "force_unflattening_mappings" 102 true;
        STACK_PRIMARY_SIZING 229 "stack_primary_sizing" 39 false;
        STACK_PRIMARY_ALIGN_ITEMS 230 "stack_primary_align_items" 36 false;
        STACK_COUNTER_ALIGN_ITEMS 231 "stack_counter_align_items" 34 false;
        STACK_CHILD_PRIMARY_GROW 232 "stack_child_primary_grow" -5 false;
        STACK_PADDING_RIGHT 233 "stack_padding_right" -5 false;
        STACK_PADDING_BOTTOM 234 "stack_padding_bottom" -5 false;
        ANCESTOR_PATH_BEFORE_DELETION 235 "ancestor_path_before_deletion" 49 true;
        STACK_CHILD_ALIGN_SELF 236 "stack_child_align_self" 35 false;
        SYMBOL_LINKS 237 "symbol_links" 190 true;
        STATE_GROUP_PROPERTY_VALUE_ORDERS 238 "state_group_property_value_orders" 371 true;
        TEXT_LIST_DATA 239 "text_list_data" 375 false;
        NODE_GENERATION_DATA 240 "node_generation_data" 104 false;
        SHAPE_WITH_TEXT_TYPE 241 "shape_with_text_type" 6 false;
        CONNECTOR_START 242 "connector_start" 195 false;
        CONNECTOR_END 243 "connector_end" 195 false;
        CONNECTOR_LINE_STYLE 244 "connector_line_style" 200 false;
        CONNECTOR_START_CAP 245 "connector_start_cap" 18 false;
        CONNECTOR_END_CAP 246 "connector_end_cap" 18 false;
        SHAPE_USER_HEIGHT 247 "shape_user_height" -5 false;
        OVERRIDE_STASH 248 "override_stash" 138 true;
        PROTOTYPE_STARTING_POINT 249 "prototype_starting_point" 391 false;
        OVERRIDE_STASH_V2 250 "override_stash_v2" 139 true;
        INTERNAL_ENUM_FOR_TEST 251 "internal_enum_for_test" 369 false;
        ORIGIN_COMPONENT_KEY 252 "origin_component_key" -6 false;
        CONNECTOR_CONTROL_POINTS 253 "connector_control_points" 196 true;
        DERIVED_IMMUTABLE_FRAME_DATA 254 "derived_immutable_frame_data" 105 false;
        CONNECTOR_TEXT_MIDPOINT 255 "connector_text_midpoint" 199 false;
        LIBRARY_MOVE_INFO 256 "library_move_info" 212 false;
        INTERNAL_DATA_FOR_TEST 257 "internal_data_for_test" 370 false;
        USE_ABSOLUTE_BOUNDS 258 "use_absolute_bounds" -1 false;
        CODE_BLOCK_LANGUAGE 259 "code_block_language" 366 false;
        FONT_VARIATIONS 260 "font_variations" 89 true;
        DETACH_OPTICAL_SIZE_FROM_FONT_SIZE 261 "detach_optical_size_from_font_size" -1 false;
        WIDGET_METADATA 262 "widget_metadata" 361 false;
        WIDGET_EVENTS 263 "widget_events" 359 true;
        LIST_SPACING 264 "list_spacing" -5 false;
        WIDGET_PROPERTY_MENU_ITEMS 265 "widget_property_menu_items" 365 true;
        COMPONENT_PROP_DEFS 266 "component_prop_defs" 323 true;
        COMPONENT_PROP_REFS 267 "component_prop_refs" 320 true;
        COMPONENT_PROP_ASSIGNMENTS 268 "component_prop_assignments" 322 true;
        STACK_POSITIONING 269 "stack_positioning" 40 false;
        EMBED_DATA 270 "embed_data" 398 false;
        STACK_REVERSE_Z_INDEX 271 "stack_reverse_z_index" -1 false;
        RICH_MEDIA_DATA 272 "rich_media_data" 450 false;
        WIDGET_SYNCED_STATE 273 "widget_synced_state" 284 false;
        WIDGET_SYNC_CURSOR 274 "widget_sync_cursor" -4 false;
        WIDGET_DERIVED_SUBTREE_CURSOR 275 "widget_derived_subtree_cursor" 283 false;
        WIDGET_CACHED_ANCESTOR 276 "widget_cached_ancestor" 215 false;
        RENDERED_SYNCED_STATE 277 "rendered_synced_state" 284 false;
        LINK_PREVIEW_DATA 278 "link_preview_data" 400 false;
        TEXT_BIDI_VERSION 279 "text_bidi_version" -4 false;
        TEXT_TRUNCATION 280 "text_truncation" 30 false;
        LIBRARY_MOVE_HISTORY 281 "library_move_history" 213 true;
        SHAPE_TRUNCATES 282 "shape_truncates" -1 false;
        SECTION_CONTENTS_HIDDEN 283 "section_contents_hidden" -1 false;
        SIMPLIFY_INSTANCE_PANELS 284 "simplify_instance_panels" -1 false;
        WIDGET_INPUT_BEHAVIOR 285 "widget_input_behavior" 360 false;
        WIDGET_TOOLTIP 286 "widget_tooltip" -6 false;
        BORDER_TOP_HIDDEN 287 "border_top_hidden" -1 false;
        BORDER_BOTTOM_HIDDEN 288 "border_bottom_hidden" -1 false;
        BORDER_LEFT_HIDDEN 289 "border_left_hidden" -1 false;
        BORDER_RIGHT_HIDDEN 290 "border_right_hidden" -1 false;
        WIDGET_HOVER_STYLE 291 "widget_hover_style" 282 false;
        HAS_HAD_RTL_TEXT 292 "has_had_rtl_text" -1 false;
        IS_WIDGET_STICKABLE 293 "is_widget_stickable" -1 false;
        BORDERS_TAKE_SPACE 294 "borders_take_space" -1 false;
        BORDER_TOP_WEIGHT 295 "border_top_weight" -5 false;
        BORDER_BOTTOM_WEIGHT 296 "border_bottom_weight" -5 false;
        BORDER_LEFT_WEIGHT 297 "border_left_weight" -5 false;
        BORDER_RIGHT_WEIGHT 298 "border_right_weight" -5 false;
        BORDER_STROKE_WEIGHTS_INDEPENDENT 299 "border_stroke_weights_independent" -1 false;
        VIDEO_PLAYBACK 300 "video_playback" 279 false;
        STAMP_DATA 301 "stamp_data" 399 false;
        ACCESSIBLE_HTML_TAG 302 "accessible_html_tag" 513 false;
        ARIA_ROLE 303 "aria_role" 514 false;
        ACCESSIBLE_LABEL 304 "accessible_label" -6 false;
        PROPS_ARE_BUBBLED 305 "props_are_bubbled" -1 false;
        VARIABLE_DATA 306 "variable_data" 477 false;
        VARIABLE_CONSUMPTION_MAP 307 "variable_consumption_map" 286 false;
        TABLE_ROW_POSITIONS 308 "table_row_positions" 295 false;
        TABLE_COLUMN_POSITIONS 309 "table_column_positions" 295 false;
        TABLE_ROW_HEIGHTS 310 "table_row_heights" 306 false;
        TABLE_COLUMN_WIDTHS 311 "table_column_widths" 306 false;
        VARIABLE_SET_MODES 312 "variable_set_modes" 478 true;
        VARIABLE_SET_ID 313 "variable_set_id" 117 false;
        VARIABLE_RESOLVED_TYPE 314 "variable_resolved_type" 452 false;
        VARIABLE_DATA_VALUES 315 "variable_data_values" 479 false;
        VARIABLE_MODE_BY_SET_MAP 316 "variable_mode_by_set_map" 289 false;
        MASK_TYPE 317 "mask_type" 218 false;
        DESCRIPTION 318 "description" -6 false;
        KEY 319 "key" -6 false;
        SORT_POSITION 320 "sort_position" -6 false;
        OVERRIDE_LEVEL 321 "override_level" -3 false;
        LEADING_TRIM 322 "leading_trim" 14 false;
        STACK_WRAP 323 "stack_wrap" 41 false;
        STACK_COUNTER_SPACING 324 "stack_counter_spacing" -5 false;
        MIN_SIZE 325 "min_size" 512 false;
        MAX_SIZE 326 "max_size" 512 false;
        AGENDA_POSITION_MAP 327 "agenda_position_map" 308 false;
        AGENDA_METADATA_MAP 328 "agenda_metadata_map" 311 false;
        MIGRATION_STATUS 329 "migration_status" 515 false;
        IS_SOFT_DELETED 330 "is_soft_deleted" -1 false;
        EDIT_INFO 331 "edit_info" 216 false;
        STYLE_ID_FOR_FILL 332 "style_id_for_fill" 113 false;
        STYLE_ID_FOR_STROKE_FILL 333 "style_id_for_stroke_fill" 113 false;
        STYLE_ID_FOR_TEXT 334 "style_id_for_text" 113 false;
        STYLE_ID_FOR_EFFECT 335 "style_id_for_effect" 113 false;
        STYLE_ID_FOR_GRID 336 "style_id_for_grid" 113 false;
        HANGING_PUNCTUATION 337 "hanging_punctuation" -1 false;
        DERIVED_IMMUTABLE_FRAME_DATA_VERSION 338 "derived_immutable_frame_data_version" 193 false;
        HANGING_LIST 339 "hanging_list" -1 false;
        MENTION 340 "mention" 397 false;
        COLOR_PROFILE 341 "color_profile" 516 false;
        DETACHED_SYMBOL_ID 342 "detached_symbol_id" 114 false;
        STACK_COUNTER_ALIGN_CONTENT 343 "stack_counter_align_content" 42 false;
        IS_SNAKE_GAME_BOARD 344 "is_snake_game_board" -1 false;
        OJANS_SUPER_SECRET_NODE_FIELD 345 "ojans_super_secret_node_field" 187 false;
        CHILD_READING_DIRECTION 346 "child_reading_direction" 518 false;
        READING_INDEX 347 "reading_index" -6 false;
        SEV_MOONLIT_LILY_DATA 348 "sev_moonlit_lily_data" 187 false;
        DOCUMENT_COLOR_PROFILE 349 "document_color_profile" 517 false;
        VARIABLE_TOKEN_NAME 350 "variable_token_name" -6 false;
        MAX_LINES 351 "max_lines" -3 false;
        SECTION_STATUS 352 "section_status" 220 false;
        VARIABLE_SCOPES 353 "variable_scopes" 481 true;
        DEVELOPER_RELATED_LINKS 354 "developer_related_links" 214 true;
        SECTION_STATUS_INFO 355 "section_status_info" 221 false;
        SLIDE_ACTIVE_THEME_LIB_KEY 356 "slide_active_theme_lib_key" -6 false;
        ARIA_ATTRIBUTES 357 "aria_attributes" 522 false;
        CODE_SYNTAX 358 "code_syntax" 291 false;
        DERIVED_TEXT_DATA 359 "derived_text_data" 91 false;
        SHOULD_HIDE_CURSORS_ON_WIDGET_HOVER 360 "should_hide_cursors_on_widget_hover" -1 false;
        HANDOFF_STATUS_MAP 361 "handoff_status_map" 525 false;
        LAYOUT_ROOT 362 "layout_root" 49 false;
        DIAGRAM_PARENT_ID 363 "diagram_parent_id" 49 false;
        LAYOUT_POSITION 364 "layout_position" -6 false;
        EDIT_SCOPE_INFO 365 "edit_scope_info" 526 false;
        DIAGRAM_LAYOUT_RULE_TYPE 366 "diagram_layout_rule_type" 317 false;
        DIAGRAM_PARENT_INDEX 367 "diagram_parent_index" 318 false;
        DIAGRAM_LAYOUT_PAUSED 368 "diagram_layout_paused" 319 false;
        ANNOTATIONS 369 "annotations" 209 true;
        SECTION_PRESET_INFO 370 "section_preset_info" 534 false;
        INTERACTIVE_SLIDE_CONFIG_DATA 371 "interactive_slide_config_data" 284 false;
        INTERACTIVE_SLIDE_PARTICIPANT_DATA 372 "interactive_slide_participant_data" 284 false;
        CONNECTOR_TYPE 373 "connector_type" 201 false;
        SEMANTIC_WEIGHT 374 "semantic_weight" 65 false;
        SEMANTIC_ITALIC 375 "semantic_italic" 66 false;
        IS_OVERRIDE_OVER_TEXT_STYLE 376 "is_override_over_text_style" -1 false;
        BACKING_VARIABLE_SET_ID 377 "backing_variable_set_id" 117 false;
        BACKING_VARIABLE_ID 378 "backing_variable_id" 562 false;
        THEME_ID 379 "theme_id" 118 false;
        IS_PAGE_DIVIDER 380 "is_page_divider" -1 false;
        SLIDE_THEME_DATA 381 "slide_theme_data" 563 false;
        MODULE_TYPE 382 "module_type" 219 false;
        FILE_ASSET_IDS 383 "file_asset_ids" 108 false;
        MEASUREMENTS 384 "measurements" 211 true;
        IS_COLLECTION_EXTENDABLE 385 "is_collection_extendable" -1 false;
        ROOT_VARIABLE_KEY 386 "root_variable_key" -6 false;
        IS_RESPONSIVE_SET 387 "is_responsive_set" -1 false;
        PASTE_SOURCE 388 "paste_source" 79 false;
        SLIDE_SPEAKER_NOTES 389 "slide_speaker_notes" -6 false;
        SLIDE_THEME_MAP 390 "slide_theme_map" 134 false;
        EMOJI_IMAGE_SET 391 "emoji_image_set" 532 false;
        SLIDE_THUMBNAIL_HASH 392 "slide_thumbnail_hash" -6 false;
        SLIDE_TEMPLATE_FILE_KEY 393 "slide_template_file_key" -6 false;
        NESTED_INSTANCE_RESIZE_ENABLED 394 "nested_instance_resize_enabled" -1 false;
        SOURCE_LIBRARY_KEY 395 "source_library_key" -6 false;
        TEXT_EXPLICIT_LAYOUT_VERSION 396 "text_explicit_layout_version" -4 false;
        PAGE_TYPE 397 "page_type" 217 false;
        DEFAULT_RESPONSIVE_SET_ID 398 "default_responsive_set_id" 49 false;
        USER_FACING_VERSION 399 "user_facing_version" -6 false;
        RESPONSIVE_SET_SETTINGS 400 "responsive_set_settings" 244 false;
        WIDGET_INPUT_TEXT_NODE_TYPE 401 "widget_input_text_node_type" 364 false;
        FLAPP_TYPE 402 "flapp_type" 132 false;
        ARE_SLIDES_MANUALLY_INDENTED 403 "are_slides_manually_indented" -1 false;
        BEHAVIORS 404 "behaviors" 545 false;
        AI_EDITED_NODE_CHANGE_FIELD_NUMBERS 405 "ai_edited_node_change_field_numbers" -4 true;
        SORTED_MOVING_CHILD_INDICES 406 "sorted_moving_child_indices" -3 true;
        FIRST_DRAFT_DATA 407 "first_draft_data" 538 false;
        AI_EDIT_SCOPE_LABEL 408 "ai_edit_scope_label" -6 false;
        PLATFORM_SHAPE_DEFINITION 409 "platform_shape_definition" 544 false;
        IS_SKIPPED_SLIDE 410 "is_skipped_slide" -1 false;
        TEXT_DECORATION_FILL_PAINTS 411 "text_decoration_fill_paints" 82 true;
        TEXT_DECORATION_SKIP_INK 412 "text_decoration_skip_ink" -1 false;
        TEXT_UNDERLINE_OFFSET 413 "text_underline_offset" 57 false;
        SOURCE_CODE 414 "source_code" -6 false;
        TEXT_DECORATION_THICKNESS 415 "text_decoration_thickness" 57 false;
        TEXT_DECORATION_STYLE 416 "text_decoration_style" 13 false;
        RESPONSIVE_TEXT_STYLE_VARIANTS 417 "responsive_text_style_variants" 131 true;
        FIRST_DRAFT_KIT_ELEMENT_DATA 418 "first_draft_kit_element_data" 540 false;
        CMS_SELECTOR 419 "cms_selector" 246 false;
        CMS_CONSUMPTION_MAP 420 "cms_consumption_map" 253 false;
        COOPER_REVERT_DATA 421 "cooper_revert_data" 278 false;
        HUB_FILE_ATTRIBUTION 422 "hub_file_attribution" 266 false;
        TARGET_ASPECT_RATIO 423 "target_aspect_ratio" 512 false;
        ROTATION_ORIGIN 424 "rotation_origin" 51 false;
        VECTOR_OPERATION_VERSION 425 "vector_operation_version" -4 false;
        OBJECT_ANIMATIONS 426 "object_animations" 383 true;
        BELONGS_TO_CODE_LIBRARY_ID 427 "belongs_to_code_library_id" 119 false;
        EXPORTED_FROM_CODE_FILE_ID 428 "exported_from_code_file_id" 120 false;
        BACKING_CODE_COMPONENT_ID 429 "backing_code_component_id" 121 false;
        CODE_EXPORT_NAME 430 "code_export_name" -6 false;
        CODE_SNAPSHOT_STATE 431 "code_snapshot_state" 67 false;
        TEXT_PATH_START 432 "text_path_start" 99 false;
        CODE_BLOCK_THEME 433 "code_block_theme" 367 false;
        LOCK_MODE 434 "lock_mode" 72 false;
        GRID_ROWS 435 "grid_rows" 297 false;
        GRID_COLUMNS 436 "grid_columns" 297 false;
        GRID_ROW_GAP 437 "grid_row_gap" -5 false;
        GRID_COLUMN_GAP 438 "grid_column_gap" -5 false;
        GRID_ROW_ANCHOR 439 "grid_row_anchor" 49 false;
        GRID_COLUMN_ANCHOR 440 "grid_column_anchor" 49 false;
        GRID_ROW_SPAN 441 "grid_row_span" -4 false;
        GRID_COLUMN_SPAN 442 "grid_column_span" -4 false;
        SLIDE_NUMBER 443 "slide_number" 564 false;
        COLLABORATIVE_SOURCE_CODE 444 "collaborative_source_code" 129 false;
        PARAMETER_CONSUMPTION_MAP 445 "parameter_consumption_map" 286 false;
        STROKE_BRUSH_GUID 446 "stroke_brush_guid" 49 false;
        VARIABLE_WIDTH_POINTS 447 "variable_width_points" 185 true;
        DYNAMIC_STROKE_SETTINGS 448 "dynamic_stroke_settings" 180 false;
        SCATTER_STROKE_SETTINGS 449 "scatter_stroke_settings" 181 false;
        STRETCH_STROKE_SETTINGS 450 "stretch_stroke_settings" 182 false;
        CHAT_MESSAGES 451 "chat_messages" 566 true;
        BRUSH_TYPE 452 "brush_type" 179 false;
        ANNOTATION_CATEGORIES 453 "annotation_categories" 208 false;
        MANAGED_STRING_DATA 454 "managed_string_data" 267 false;
        TRANSFORM_MODIFIERS 455 "transform_modifiers" 149 true;
        SLIDE_NUMBER_SEPARATOR 456 "slide_number_separator" -6 false;
        PRIMARY_RESPONSIVE_NODE_ID 457 "primary_responsive_node_id" 49 false;
        IS_PRIMARY_BREAKPOINT 458 "is_primary_breakpoint" -1 false;
        CODE_SNAPSHOT 459 "code_snapshot" 232 false;
        CMS_RICH_TEXT_STYLE_MAP 460 "cms_rich_text_style_map" 256 false;
        COOPER_TEMPLATE_DATA 461 "cooper_template_data" 579 false;
        MULTI_EDIT_GLUE_ID 462 "multi_edit_glue_id" 49 false;
        IS_SLOT 463 "is_slot" -1 false;
        OVERRIDDEN_VARIABLE_ID 464 "overridden_variable_id" 115 false;
        IS_CODE_BEHAVIOR 465 "is_code_behavior" -1 false;
        THUMBNAIL_INFO 466 "thumbnail_info" 461 false;
        IMPORTED_CODE_FILES 467 "imported_code_files" 141 false;
        CODE_FILE_CANVAS_NODE_ID 468 "code_file_canvas_node_id" 122 false;
        AUTO_FORK_CODE 469 "auto_fork_code" -1 false;
        HAS_BEEN_MANUALLY_RENAMED 470 "has_been_manually_renamed" -1 false;
        CODE_CREATED_FROM_DESIGN 471 "code_created_from_design" -1 false;
        CODE_FILE_PATH 472 "code_file_path" -6 false;
        IMAGE_IMPORTS 473 "image_imports" 580 false;
        GRID_COLUMNS_SIZING 474 "grid_columns_sizing" 299 false;
        GRID_ROWS_SIZING 475 "grid_rows_sizing" 299 false;
        GRID_CHILD_VERTICAL_ALIGN 476 "grid_child_vertical_align" 37 false;
        GRID_CHILD_HORIZONTAL_ALIGN 477 "grid_child_horizontal_align" 37 false;
        CODE_BEHAVIOR_DATA 478 "code_behavior_data" 235 false;
        CONNECTOR_BEZIER_CONTROL_POINTS 479 "connector_bezier_control_points" 196 true;
        CODE_SNAPSHOT_INVALIDATED_AT 480 "code_snapshot_invalidated_at" -4 false;
        CODE_CREATED_FROM_DESIGN_NODE_ID 481 "code_created_from_design_node_id" 122 false;
        STROKE_SEED 482 "stroke_seed" -8 false;
        VARIANT_PROP_SPECS 483 "variant_prop_specs" 374 true;
        CODE_CHAT_MESSAGES_KEY 484 "code_chat_messages_key" -6 false;
        CHAT_COMPRESSION_STATE 485 "chat_compression_state" 570 false;
        IS_EMBEDDED_PROTOTYPE 486 "is_embedded_prototype" -1 false;
        IS_MAIN_CODE_COMPONENT 487 "is_main_code_component" -1 false;
        SCATTER_BRUSH_TRANSFORMS 488 "scatter_brush_transforms" 55 true;
        JSX_PROPS 489 "jsx_props" 284 false;
        IS_DECORATIVE_IMAGE 490 "is_decorative_image" -1 false;
        JSX_DATA 491 "jsx_data" 106 false;
        DERIVED_JSX_DATA 492 "derived_jsx_data" 107 false;
        STABLE_KEY 493 "stable_key" -6 false;
        AI_CANVAS_PROMPT 494 "ai_canvas_prompt" 462 false;
        IS_SLOT_CONTENT 495 "is_slot_content" -1 false;
        AI_CHAT_THREAD 496 "ai_chat_thread" 577 false;
        STROKE_CAP_SIZE 497 "stroke_cap_size" 57 false;
        IS_ENTRYPOINT_CODE_FILE 498 "is_entrypoint_code_file" -1 false;
        BACKING_NODE_ID 499 "backing_node_id" 122 false;
        DERIVED_BREAKPOINT_DATA 500 "derived_breakpoint_data" 103 false;
        BREAKPOINT_MIN_WIDTH 501 "breakpoint_min_width" -5 false;
        COMPONENT_OR_STATE_GROUP_KEY 502 "component_or_state_group_key" -6 false;
        COMPONENT_OR_STATE_GROUP_VERSION 503 "component_or_state_group_version" -4 false;
        SOURCE_CODE_LIBRARY_KEY 504 "source_code_library_key" -6 false;
        INTERPOLATION_TYPE 505 "interpolation_type" 582 false;
        TIMELINE_POSITION 506 "timeline_position" -7 false;
        KEYFRAME_VALUE 507 "keyframe_value" 484 false;
        BEZIER_HANDLES 508 "bezier_handles" 583 false;
        KEYFRAME_OPERATION 509 "keyframe_operation" 584 false;
        TIMELINE_POSITION_TYPE 510 "timeline_position_type" 585 false;
        CLIP_ID 511 "clip_id" 49 false;
        TIMELINE_DURATION 512 "timeline_duration" -8 false;
        TIMELINE_OFFSET 513 "timeline_offset" -7 false;
        PLAYBACK_STYLE 514 "playback_style" 586 false;
        SOURCE_CODE_LIBRARY_KEYS 515 "source_code_library_keys" -6 true;
        CODE_OBJECT_TYPE 516 "code_object_type" 70 false;
        INHERITED_VARIABLE_IDS 517 "inherited_variable_ids" 264 false;
        MAKE_LIBRARY_COMPONENT_ID 518 "make_library_component_id" -6 false;
        CODE_LIBRARY_FORMAT 519 "code_library_format" -4 false;
        SHOULD_HIDE_PREVIEW_FOR_MAKE_KIT_CREATION 520 "should_hide_preview_for_make_kit_creation" -1 false;
        ANIMATION_PRESETS 521 "animation_presets" 491 false;
        IS_BREAKPOINT_IN_FOCUS 522 "is_breakpoint_in_focus" -1 false;
        MOTION_TRANSFORM 523 "motion_transform" 476 false;
        USED_MAKE_LIBRARIES 524 "used_make_libraries" 237 true;
        CODE_EXAMPLES 525 "code_examples" 236 true;
        TRANSITION_OVERRIDES 526 "transition_overrides" 503 false;
        IS_CODE_PREVIEW_PLAYING_ON_CANVAS 527 "is_code_preview_playing_on_canvas" -1 false;
        BUZZ_APPROVAL_REQUESTS 528 "buzz_approval_requests" 223 false;
        BUZZ_APPROVAL_NODE_STATUS_INFO 529 "buzz_approval_node_status_info" 225 false;
        IS_STROKE_PAINT_DERIVED 530 "is_stroke_paint_derived" -1 false;
        CODE_PREVIEW_SETTINGS 531 "code_preview_settings" 164 false;
        CODE_EMBED_INFO 532 "code_embed_info" 226 false;
        CONNECTOR_VERSION 533 "connector_version" -3 false;
        SOURCE_CODE_COLLABORATIVE_TEXT_VERSION 534 "source_code_collaborative_text_version" 124 true;
        EASING_DATA 535 "easing_data" 501 false;
        MIME_TYPE 536 "mime_type" -6 false;
        BLOB_REF 537 "blob_ref" -2 true;
        TABLE_MERGED_CELLS 538 "table_merged_cells" 293 false;
        REPEATER_SYMBOL_ID 539 "repeater_symbol_id" 114 false;
        REPEATER_CMS_OVERRIDE_DATA 540 "repeater_cms_override_data" 260 false;
        REPEATER_OVERRIDE_DATA 541 "repeater_override_data" 261 false;
        PATH_TRIM 542 "path_trim" 512 false;
        TIMELINE_DISABLED 543 "timeline_disabled" -1 false;
        USE_LEGACY_SMART_ANIMATE 544 "use_legacy_smart_animate" -1 false;
        IS_CLIP 545 "is_clip" -1 false;
        IS_EMBED_CODE_LAYER 546 "is_embed_code_layer" -1 false;
        CODE_COMPONENT_DESCRIPTION 547 "code_component_description" -6 false;
        PAGE_STATUS 548 "page_status" -6 false;
        REPEATER_SYMBOL_OVERRIDE_DATA 549 "repeater_symbol_override_data" 262 false;
        FALLBACK_GLYPHS 550 "fallback_glyphs" -1 false;
        IS_MAKE_KIT 551 "is_make_kit" -1 false;
        TIMELINE_DEFINITIONS 552 "timeline_definitions" 326 false;
        TIMELINE_ASSIGNMENTS 553 "timeline_assignments" 330 false;
        STROKE_OFFSET 554 "stroke_offset" -5 false;
        GRID_AUTO_TRACKS 555 "grid_auto_tracks" 38 false;
        GRID_REFLOW_ENABLED 556 "grid_reflow_enabled" -1 false;
        SOURCE_CONTROL_CONFIG 557 "source_control_config" 231 false;
        CODE_SOURCE_INFO 558 "code_source_info" 69 false;
        SPEC_BLOCK_TYPE 559 "spec_block_type" 368 false;
        SPEC_BLOCK_CONTENT 560 "spec_block_content" 129 false;
        SPEC_CODE_BLOCK_LANGUAGE 561 "spec_code_block_language" -6 false;
        SPEC_BLOCK_TABLE_ALIGNMENT 562 "spec_block_table_alignment" -6 false;
        SPEC_BLOCK_INDENT_LEVEL 563 "spec_block_indent_level" -3 false;
        OFFSET_FILL_MASK_GEOMETRY 564 "offset_fill_mask_geometry" 176 true;
        PLACEHOLDER 565 "placeholder" -1 false;
        TIMING_DISPLAY_UNIT 566 "timing_display_unit" 227 false;
        DISABLE_JIT_DST 567 "disable_jit_dst" -1 false;
        TOOLS 568 "tools" 495 false;
        CUSTOM_EFFECTS 569 "custom_effects" 497 false;
        TRANSFORM3D 570 "transform3d" 157 false;
        STROKE_DATA 571 "stroke_data" 183 false;
        SCENE3D 572 "scene3d" 159 false;
        PRESENTATION_OUTLINES 573 "presentation_outlines" 284 false;
        STACK_LAYOUT_VERSION 574 "stack_layout_version" -4 false;
        SPEC_IMAGE_HASH 575 "spec_image_hash" -6 false;
        SPEC_WIDTH 576 "spec_width" -3 false;
        SPEC_HEIGHT 577 "spec_height" -3 false;
        SPEC_BLOCK_TABLE_ROW_HEIGHTS 578 "spec_block_table_row_heights" 306 false;
        SPEC_BLOCK_TABLE_COLUMN_WIDTHS 579 "spec_block_table_column_widths" 306 false;
        STYLE_ANIMATIONS 580 "style_animations" 493 true;
        PARTIAL_PASTE_ANNOTATION 581 "partial_paste_annotation" 373 false;
        STYLE_IDS_FOR_ANIMATION 582 "style_ids_for_animation" 494 true;
        BACKING_ANIMATION_PRESET_ID 583 "backing_animation_preset_id" 473 false;
        PLACEHOLDER_CLIENT_LIFECYCLE_ID 584 "placeholder_client_lifecycle_id" -6 false;
        PLACEHOLDER_INVALIDATE_AT 585 "placeholder_invalidate_at" -3 false;
        KEYFRAME_VALUE_REF 586 "keyframe_value_ref" 477 false;
        TRANSFORM_ORIGIN 587 "transform_origin" 160 false;
        CUSTOM_TOOL_ARTIFACT_REF 588 "custom_tool_artifact_ref" 71 false;
        CODE_SNAPSHOT_LAYERS 589 "code_snapshot_layers" 234 false;
        SPEC_EMBED_URL 590 "spec_embed_url" -6 false;
    ] [];
    GitRepoRefProvider GIT_REPO_REF_PROVIDER 229 0 "GitRepoRefProvider" "Elixir.Figler.Schema.GitRepoRefProvider" [] [
        UGIT 0 "ugit";
        GITHUB 1 "github";
        OTHER 2 "other";
    ];
    GitRepoRef GIT_REPO_REF 230 2 "GitRepoRef" "Elixir.Figler.Schema.GitRepoRef" [
        PROVIDER 1 "provider" 229 false;
        GIT_REPO 2 "git_repo" -6 false;
        GIT_REF 3 "git_ref" -6 false;
    ] [];
    SourceControlConfig SOURCE_CONTROL_CONFIG 231 2 "SourceControlConfig" "Elixir.Figler.Schema.SourceControlConfig" [
        ORIGIN 1 "origin" 230 false;
        UPSTREAM 2 "upstream" 230 false;
    ] [];
    CodeSnapshot CODE_SNAPSHOT 232 2 "CodeSnapshot" "Elixir.Figler.Schema.CodeSnapshot" [
        PAINTS 1 "paints" 82 true;
        OFFSET 2 "offset" 51 false;
        LAYOUT_SIZE 3 "layout_size" 51 false;
        DEVICE_PIXEL_RATIO 4 "device_pixel_ratio" -4 false;
        CANVAS_SIZE 5 "canvas_size" 51 false;
        STATE 6 "state" 67 false;
        INVALIDATED_AT 7 "invalidated_at" -4 false;
    ] [];
    CodeOutputLayer CODE_OUTPUT_LAYER 233 2 "CodeOutputLayer" "Elixir.Figler.Schema.CodeOutputLayer" [
        NODE 1 "node" 228 false;
    ] [];
    CodeSnapshotLayers CODE_SNAPSHOT_LAYERS 234 2 "CodeSnapshotLayers" "Elixir.Figler.Schema.CodeSnapshotLayers" [
        STATE 1 "state" 67 false;
        INVALIDATED_AT 2 "invalidated_at" -4 false;
        LAYERS 3 "layers" 233 true;
    ] [];
    CodeBehaviorData CODE_BEHAVIOR_DATA 235 2 "CodeBehaviorData" "Elixir.Figler.Schema.CodeBehaviorData" [
        NAME 1 "name" -6 false;
        ICON 2 "icon" -6 false;
        NODE_TYPES 3 "node_types" -6 true;
        CATEGORY 4 "category" -6 false;
        API_VERSION 5 "api_version" -4 false;
    ] [];
    CodeExample CODE_EXAMPLE 236 2 "CodeExample" "Elixir.Figler.Schema.CodeExample" [
        EXAMPLE_NAME 1 "example_name" -6 false;
        CODE_EXPORT_NAME 2 "code_export_name" -6 false;
    ] [];
    UsedMakeLibrary USED_MAKE_LIBRARY 237 2 "UsedMakeLibrary" "Elixir.Figler.Schema.UsedMakeLibrary" [
        MAKE_LIBRARY_ID 1 "make_library_id" -6 false;
    ] [];
    CookieBannerText COOKIE_BANNER_TEXT 238 2 "CookieBannerText" "Elixir.Figler.Schema.CookieBannerText" [
        BANNER_HEADER 1 "banner_header" -6 false;
        BANNER_DISCLAIMER_EXPLICIT 2 "banner_disclaimer_explicit" -6 false;
        BANNER_DISCLAIMER_IMPLICIT 3 "banner_disclaimer_implicit" -6 false;
        POLICY_LABEL 4 "policy_label" -6 false;
        ACCEPT_TEXT 5 "accept_text" -6 false;
        ACKNOWLEDGE_TEXT 6 "acknowledge_text" -6 false;
        MANAGE_TEXT 7 "manage_text" -6 false;
        REJECT_TEXT 8 "reject_text" -6 false;
        NECESSARY_TEXT 9 "necessary_text" -6 false;
        NECESSARY_DESCRIPTION 10 "necessary_description" -6 false;
        ANALYTICS_TEXT 11 "analytics_text" -6 false;
        ANALYTICS_DESCRIPTION 12 "analytics_description" -6 false;
        PREFERENCES_TEXT 13 "preferences_text" -6 false;
        PREFERENCES_DESCRIPTION 14 "preferences_description" -6 false;
        MARKETING_TEXT 15 "marketing_text" -6 false;
        MARKETING_DESCRIPTION 16 "marketing_description" -6 false;
        SAVE_LABEL 17 "save_label" -6 false;
        TRIGGER_LABEL 18 "trigger_label" -6 false;
    ] [];
    CookieBannerSettings COOKIE_BANNER_SETTINGS 239 2 "CookieBannerSettings" "Elixir.Figler.Schema.CookieBannerSettings" [
        ENABLED 1 "enabled" -1 false;
        COMPONENT_TYPE 2 "component_type" 240 false;
        X_ALIGNMENT 3 "x_alignment" 242 false;
        Y_ALIGNMENT 4 "y_alignment" 243 false;
        TRIGGER_X_ALIGNMENT 5 "trigger_x_alignment" 242 false;
        TRIGGER_Y_ALIGNMENT 6 "trigger_y_alignment" 243 false;
        TRIGGER_COMPONENT_TYPE 7 "trigger_component_type" 241 false;
        POLICY_URL 8 "policy_url" -6 false;
        TEXT 9 "text" 238 false;
        POLICY_LINK 10 "policy_link" 49 false;
        LOCALE 11 "locale" -6 false;
    ] [];
    CookieBannerComponentType COOKIE_BANNER_COMPONENT_TYPE 240 0 "CookieBannerComponentType" "Elixir.Figler.Schema.CookieBannerComponentType" [] [
        BANNER 0 "banner";
        MODAL 1 "modal";
    ];
    TriggerComponentType TRIGGER_COMPONENT_TYPE 241 0 "TriggerComponentType" "Elixir.Figler.Schema.TriggerComponentType" [] [
        BANNER 0 "banner";
        TAG 1 "tag";
    ];
    CookieXAlignment COOKIE_X_ALIGNMENT 242 0 "CookieXAlignment" "Elixir.Figler.Schema.CookieXAlignment" [] [
        LEFT 0 "left";
        CENTER 1 "center";
        RIGHT 2 "right";
    ];
    CookieYAlignment COOKIE_Y_ALIGNMENT 243 0 "CookieYAlignment" "Elixir.Figler.Schema.CookieYAlignment" [] [
        TOP 0 "top";
        CENTER 1 "center";
        BOTTOM 2 "bottom";
    ];
    ResponsiveSetSettings RESPONSIVE_SET_SETTINGS 244 2 "ResponsiveSetSettings" "Elixir.Figler.Schema.ResponsiveSetSettings" [
        TITLE 1 "title" -6 false;
        DESCRIPTION 2 "description" -6 false;
        SCALING_MODE 3 "scaling_mode" 245 false;
        SCALING_MIN_FONT_SIZE 4 "scaling_min_font_size" -5 false;
        SCALING_MAX_FONT_SIZE 5 "scaling_max_font_size" -5 false;
        SCALING_MIN_LAYOUT_WIDTH 6 "scaling_min_layout_width" -5 false;
        SCALING_MAX_LAYOUT_WIDTH 7 "scaling_max_layout_width" -5 false;
        LANG 8 "lang" -6 false;
        FAVICON_HASH 9 "favicon_hash" -6 false;
        SOCIAL_IMAGE_HASH 10 "social_image_hash" -6 false;
        GOOGLE_ANALYTICS_ID 11 "google_analytics_id" -6 false;
        BLOCK_SEARCH_INDEXING 12 "block_search_indexing" -1 false;
        CUSTOM_CODE_HEAD_START 13 "custom_code_head_start" -6 false;
        CUSTOM_CODE_HEAD_END 14 "custom_code_head_end" -6 false;
        CUSTOM_CODE_BODY_START 15 "custom_code_body_start" -6 false;
        CUSTOM_CODE_BODY_END 16 "custom_code_body_end" -6 false;
        FAVICON_ID 17 "favicon_id" 49 false;
        SOCIAL_IMAGE_ID 18 "social_image_id" 49 false;
        ADD_BYPASS_LINKS 19 "add_bypass_links" -1 false;
        IGNORE_REDUCED_MOTION 20 "ignore_reduced_motion" -1 false;
        COOKIE_BANNER 21 "cookie_banner" 239 false;
    ] [];
    ResponsiveScalingMode RESPONSIVE_SCALING_MODE 245 0 "ResponsiveScalingMode" "Elixir.Figler.Schema.ResponsiveScalingMode" [] [
        REFLOW 0 "reflow";
        SCALE 1 "scale";
    ];
    CmsSelector CMS_SELECTOR 246 2 "CMSSelector" "Elixir.Figler.Schema.CMSSelector" [
        CMS_COLLECTION_ID 1 "cms_collection_id" -6 false;
        FILTER_CRITERIA 2 "filter_criteria" 247 false;
        SORTS 3 "sorts" 251 true;
        LIMIT 4 "limit" -4 false;
    ] [];
    CmsFilterCritera CMS_FILTER_CRITERA 247 2 "CMSFilterCritera" "Elixir.Figler.Schema.CMSFilterCritera" [
        MATCH_TYPE 1 "match_type" 248 false;
        FILTERS 2 "filters" 249 true;
    ] [];
    CmsFilterCriteriaMatchType CMS_FILTER_CRITERIA_MATCH_TYPE 248 0 "CMSFilterCriteriaMatchType" "Elixir.Figler.Schema.CMSFilterCriteriaMatchType" [] [
        MATCH_ALL 0 "match_all";
        MATCH_ANY 1 "match_any";
    ];
    CmsSelectorFilter CMS_SELECTOR_FILTER 249 2 "CMSSelectorFilter" "Elixir.Figler.Schema.CMSSelectorFilter" [
        CMS_FIELD_ID 1 "cms_field_id" -6 false;
        OP 2 "op" 250 false;
        COMPARISON_VALUE 3 "comparison_value" -6 false;
    ] [];
    CmsSelectorFilterOperator CMS_SELECTOR_FILTER_OPERATOR 250 0 "CMSSelectorFilterOperator" "Elixir.Figler.Schema.CMSSelectorFilterOperator" [] [
        EQUALS 0 "equals";
    ];
    CmsSelectorSort CMS_SELECTOR_SORT 251 2 "CMSSelectorSort" "Elixir.Figler.Schema.CMSSelectorSort" [
        CMS_FIELD_ID 1 "cms_field_id" -6 false;
        ORDER_BY 2 "order_by" 252 false;
    ] [];
    CmsFieldOrderBy CMS_FIELD_ORDER_BY 252 0 "CMSFieldOrderBy" "Elixir.Figler.Schema.CMSFieldOrderBy" [] [
        ASCENDING 0 "ascending";
        DESCENDING 1 "descending";
    ];
    CmsConsumptionMap CMS_CONSUMPTION_MAP 253 2 "CMSConsumptionMap" "Elixir.Figler.Schema.CMSConsumptionMap" [
        ENTRIES 1 "entries" 254 true;
    ] [];
    CmsConsumptionMapEntry CMS_CONSUMPTION_MAP_ENTRY 254 2 "CMSConsumptionMapEntry" "Elixir.Figler.Schema.CMSConsumptionMapEntry" [
        CONSUMPTION_FIELD 1 "consumption_field" 255 false;
        CMS_FIELD_ID 2 "cms_field_id" -6 false;
    ] [];
    CmsConsumptionField CMS_CONSUMPTION_FIELD 255 0 "CMSConsumptionField" "Elixir.Figler.Schema.CMSConsumptionField" [] [
        MISSING 0 "missing";
        TEXT_DATA 1 "text_data";
    ];
    CmsRichTextStyleMap CMS_RICH_TEXT_STYLE_MAP 256 2 "CMSRichTextStyleMap" "Elixir.Figler.Schema.CMSRichTextStyleMap" [
        ENTRIES 1 "entries" 257 true;
    ] [];
    CmsRichTextStyleEntry CMS_RICH_TEXT_STYLE_ENTRY 257 2 "CMSRichTextStyleEntry" "Elixir.Figler.Schema.CMSRichTextStyleEntry" [
        STYLE_CLASS 1 "style_class" 258 false;
        TEXT_DESCRIPTOR 2 "text_descriptor" 259 false;
    ] [];
    CmsRichTextStyleClass CMS_RICH_TEXT_STYLE_CLASS 258 0 "CMSRichTextStyleClass" "Elixir.Figler.Schema.CMSRichTextStyleClass" [] [
        HEADING1 0 "heading1";
        HEADING2 1 "heading2";
        HEADING3 2 "heading3";
        HEADING4 3 "heading4";
        HEADING5 4 "heading5";
        HEADING6 5 "heading6";
        PARAGRAPH 6 "paragraph";
        LINK 7 "link";
        BLOCKQUOTE 8 "blockquote";
    ];
    CmsRichTextDescriptor CMS_RICH_TEXT_DESCRIPTOR 259 2 "CMSRichTextDescriptor" "Elixir.Figler.Schema.CMSRichTextDescriptor" [
        TEXT_STYLE_ID 1 "text_style_id" 113 false;
        FONT_NAME_VARIANTS 2 "font_name_variants" 58 true;
    ] [];
    RepeaterCmsOverrideData REPEATER_CMS_OVERRIDE_DATA 260 2 "RepeaterCmsOverrideData" "Elixir.Figler.Schema.RepeaterCmsOverrideData" [
        OVERRIDES 1 "overrides" 228 true;
    ] [];
    RepeaterOverrideData REPEATER_OVERRIDE_DATA 261 2 "RepeaterOverrideData" "Elixir.Figler.Schema.RepeaterOverrideData" [
        PARENT_INDEX_OVERRIDES 1 "parent_index_overrides" 228 true;
    ] [];
    RepeaterSymbolOverrideData REPEATER_SYMBOL_OVERRIDE_DATA 262 2 "RepeaterSymbolOverrideData" "Elixir.Figler.Schema.RepeaterSymbolOverrideData" [
        OVERRIDES_BY_POSITION 1 "overrides_by_position" 263 true;
    ] [];
    RepeaterPositionOverrides REPEATER_POSITION_OVERRIDES 263 2 "RepeaterPositionOverrides" "Elixir.Figler.Schema.RepeaterPositionOverrides" [
        POSITION 1 "position" 56 false;
        OVERRIDES 2 "overrides" 228 true;
    ] [];
    InheritedVariablesData INHERITED_VARIABLES_DATA 264 2 "InheritedVariablesData" "Elixir.Figler.Schema.InheritedVariablesData" [
        VARIABLE_IDS 1 "variable_ids" 265 true;
    ] [];
    InheritedVariableEntry INHERITED_VARIABLE_ENTRY 265 2 "InheritedVariableEntry" "Elixir.Figler.Schema.InheritedVariableEntry" [
        VARIABLE_ID 1 "variable_id" 115 false;
    ] [];
    HubFileAttribution HUB_FILE_ATTRIBUTION 266 2 "HubFileAttribution" "Elixir.Figler.Schema.HubFileAttribution" [
        HUB_FILE_ID 1 "hub_file_id" -6 false;
        HUB_FILE_NAME 2 "hub_file_name" -6 false;
    ] [];
    ManagedStringData MANAGED_STRING_DATA 267 2 "ManagedStringData" "Elixir.Figler.Schema.ManagedStringData" [
        KEY 1 "key" -6 false;
        CONTEXT 2 "context" -6 false;
        LOCALE 3 "locale" -6 false;
        CONTENT 4 "content" 270 false;
        CONTENT_SCHEMA 5 "content_schema" 268 false;
    ] [];
    ManagedStringContentSchema MANAGED_STRING_CONTENT_SCHEMA 268 0 "ManagedStringContentSchema" "Elixir.Figler.Schema.ManagedStringContentSchema" [] [
        V0 0 "v0";
    ];
    ManagedStringNodeType MANAGED_STRING_NODE_TYPE 269 0 "ManagedStringNodeType" "Elixir.Figler.Schema.ManagedStringNodeType" [] [
        TEXT 0 "text";
        CONCATENATE 1 "concatenate";
        PLURAL 2 "plural";
        PLACEHOLDER 3 "placeholder";
    ];
    ManagedStringNode MANAGED_STRING_NODE 270 2 "ManagedStringNode" "Elixir.Figler.Schema.ManagedStringNode" [
        TYPE 1 "type" 269 false;
        TEXT_NODE_DATA 2 "text_node_data" 271 false;
        CONCATENATE_NODE_DATA 3 "concatenate_node_data" 272 false;
        PLURAL_NODE_DATA 4 "plural_node_data" 274 false;
        PLACEHOLDER_NODE_DATA 5 "placeholder_node_data" 277 false;
    ] [];
    ManagedStringTextNodeData MANAGED_STRING_TEXT_NODE_DATA 271 2 "ManagedStringTextNodeData" "Elixir.Figler.Schema.ManagedStringTextNodeData" [
        VALUE 1 "value" -6 false;
    ] [];
    ManagedStringConcatenateAstNodeData MANAGED_STRING_CONCATENATE_AST_NODE_DATA 272 2 "ManagedStringConcatenateAstNodeData" "Elixir.Figler.Schema.ManagedStringConcatenateAstNodeData" [
        VALUES 1 "values" 270 true;
    ] [];
    ManagedStringPluralType MANAGED_STRING_PLURAL_TYPE 273 0 "ManagedStringPluralType" "Elixir.Figler.Schema.ManagedStringPluralType" [] [
        ZERO 0 "zero";
        ONE 1 "one";
        TWO 2 "two";
        FEW 3 "few";
        MANY 4 "many";
        OTHER 5 "other";
    ];
    ManagedStringPluralAstNodeData MANAGED_STRING_PLURAL_AST_NODE_DATA 274 2 "ManagedStringPluralAstNodeData" "Elixir.Figler.Schema.ManagedStringPluralAstNodeData" [
        IDENTIFIER 1 "identifier" -6 false;
        CONDITIONS 2 "conditions" 275 true;
    ] [];
    ManagedStringPluralTypeMapEntry MANAGED_STRING_PLURAL_TYPE_MAP_ENTRY 275 2 "ManagedStringPluralTypeMapEntry" "Elixir.Figler.Schema.ManagedStringPluralTypeMapEntry" [
        KEY 1 "key" 273 false;
        VALUE 2 "value" 270 false;
    ] [];
    ManagedStringFormatType MANAGED_STRING_FORMAT_TYPE 276 0 "ManagedStringFormatType" "Elixir.Figler.Schema.ManagedStringFormatType" [] [
        TEXT 0 "text";
        DATE 1 "date";
        TIME 2 "time";
        NUMBER 3 "number";
    ];
    ManagedStringPlaceholderAstNodeData MANAGED_STRING_PLACEHOLDER_AST_NODE_DATA 277 2 "ManagedStringPlaceholderAstNodeData" "Elixir.Figler.Schema.ManagedStringPlaceholderAstNodeData" [
        IDENTIFIER 1 "identifier" -6 false;
        FORMAT_TYPE 2 "format_type" 276 false;
        FORMAT_PATTERN 3 "format_pattern" -6 false;
    ] [];
    CooperRevertData COOPER_REVERT_DATA 278 2 "CooperRevertData" "Elixir.Figler.Schema.CooperRevertData" [
        ORIGINAL_VALUES 1 "original_values" 228 false;
    ] [];
    VideoPlayback VIDEO_PLAYBACK 279 2 "VideoPlayback" "Elixir.Figler.Schema.VideoPlayback" [
        AUTOPLAY 1 "autoplay" -1 false;
        MEDIA_LOOP 2 "media_loop" -1 false;
        MUTED 3 "muted" -1 false;
        SHOW_CONTROLS 4 "show_controls" -1 false;
        START_TIME_MS 5 "start_time_ms" -4 false;
        END_TIME_MS 6 "end_time_ms" -4 false;
    ] [];
    MediaAction MEDIA_ACTION 280 0 "MediaAction" "Elixir.Figler.Schema.MediaAction" [] [
        PLAY 0 "play";
        PAUSE 1 "pause";
        TOGGLE_PLAY_PAUSE 2 "toggle_play_pause";
        MUTE 3 "mute";
        UNMUTE 4 "unmute";
        TOGGLE_MUTE_UNMUTE 5 "toggle_mute_unmute";
        SKIP_FORWARD 6 "skip_forward";
        SKIP_BACKWARD 7 "skip_backward";
        SKIP_TO 8 "skip_to";
        SET_PLAYBACK_RATE 9 "set_playback_rate";
    ];
    AnimationTimelineAction ANIMATION_TIMELINE_ACTION 281 0 "AnimationTimelineAction" "Elixir.Figler.Schema.AnimationTimelineAction" [] [
        PLAY 0 "play";
        PAUSE 1 "pause";
        TOGGLE_PLAY_PAUSE 2 "toggle_play_pause";
        SET_PLAYHEAD 3 "set_playhead";
    ];
    WidgetHoverStyle WIDGET_HOVER_STYLE 282 2 "WidgetHoverStyle" "Elixir.Figler.Schema.WidgetHoverStyle" [
        FILL_PAINTS 1 "fill_paints" 82 true;
        STROKE_PAINTS 2 "stroke_paints" 82 true;
        OPACITY 3 "opacity" -5 false;
        ARE_FILL_PAINTS_SET 4 "are_fill_paints_set" -1 false;
        ARE_STROKE_PAINTS_SET 5 "are_stroke_paints_set" -1 false;
        IS_OPACITY_SET 6 "is_opacity_set" -1 false;
    ] [];
    WidgetDerivedSubtreeCursor WIDGET_DERIVED_SUBTREE_CURSOR 283 2 "WidgetDerivedSubtreeCursor" "Elixir.Figler.Schema.WidgetDerivedSubtreeCursor" [
        SESSION_ID 1 "session_id" -4 false;
        COUNTER 2 "counter" -4 false;
    ] [];
    MultiplayerMap MULTIPLAYER_MAP 284 2 "MultiplayerMap" "Elixir.Figler.Schema.MultiplayerMap" [
        ENTRIES 1 "entries" 285 true;
    ] [];
    MultiplayerMapEntry MULTIPLAYER_MAP_ENTRY 285 2 "MultiplayerMapEntry" "Elixir.Figler.Schema.MultiplayerMapEntry" [
        KEY 1 "key" -6 false;
        VALUE 2 "value" -6 false;
    ] [];
    VariableDataMap VARIABLE_DATA_MAP 286 2 "VariableDataMap" "Elixir.Figler.Schema.VariableDataMap" [
        ENTRIES 1 "entries" 287 true;
    ] [];
    VariableDataMapEntry VARIABLE_DATA_MAP_ENTRY 287 2 "VariableDataMapEntry" "Elixir.Figler.Schema.VariableDataMapEntry" [
        NODE_FIELD 1 "node_field" -4 false;
        VARIABLE_DATA 2 "variable_data" 477 false;
        VARIABLE_FIELD 3 "variable_field" 288 false;
    ] [];
    VariableField VARIABLE_FIELD 288 0 "VariableField" "Elixir.Figler.Schema.VariableField" [] [
        MISSING 0 "missing";
        CORNER_RADIUS 1 "corner_radius";
        PARAGRAPH_SPACING 2 "paragraph_spacing";
        PARAGRAPH_INDENT 3 "paragraph_indent";
        STROKE_WEIGHT 4 "stroke_weight";
        STACK_SPACING 5 "stack_spacing";
        STACK_PADDING_LEFT 6 "stack_padding_left";
        STACK_PADDING_TOP 7 "stack_padding_top";
        STACK_PADDING_RIGHT 8 "stack_padding_right";
        STACK_PADDING_BOTTOM 9 "stack_padding_bottom";
        VISIBLE 10 "visible";
        TEXT_DATA 11 "text_data";
        WIDTH 12 "width";
        HEIGHT 13 "height";
        RECTANGLE_TOP_LEFT_CORNER_RADIUS 14 "rectangle_top_left_corner_radius";
        RECTANGLE_TOP_RIGHT_CORNER_RADIUS 15 "rectangle_top_right_corner_radius";
        RECTANGLE_BOTTOM_LEFT_CORNER_RADIUS 16 "rectangle_bottom_left_corner_radius";
        RECTANGLE_BOTTOM_RIGHT_CORNER_RADIUS 17 "rectangle_bottom_right_corner_radius";
        BORDER_TOP_WEIGHT 18 "border_top_weight";
        BORDER_BOTTOM_WEIGHT 19 "border_bottom_weight";
        BORDER_LEFT_WEIGHT 20 "border_left_weight";
        BORDER_RIGHT_WEIGHT 21 "border_right_weight";
        VARIANT_PROPERTIES 22 "variant_properties";
        STACK_COUNTER_SPACING 23 "stack_counter_spacing";
        MIN_WIDTH 24 "min_width";
        MAX_WIDTH 25 "max_width";
        MIN_HEIGHT 26 "min_height";
        MAX_HEIGHT 27 "max_height";
        FONT_FAMILY 28 "font_family";
        FONT_STYLE 29 "font_style";
        FONT_VARIATIONS 30 "font_variations";
        OPACITY 31 "opacity";
        FONT_SIZE 32 "font_size";
        LETTER_SPACING 34 "letter_spacing";
        LINE_HEIGHT 36 "line_height";
        OVERRIDDEN_SYMBOL_ID 37 "overridden_symbol_id";
        HYPERLINK 38 "hyperlink";
        CMS_SERIALIZED_RICH_TEXT_DATA 39 "cms_serialized_rich_text_data";
        SLOT_CONTENT_ID 40 "slot_content_id";
        GRID_ROW_GAP 41 "grid_row_gap";
        GRID_COLUMN_GAP 42 "grid_column_gap";
        X_POSITION 43 "x_position";
        Y_POSITION 44 "y_position";
        ROTATION 45 "rotation";
        MOTION_TRANSLATION_X 46 "motion_translation_x";
        MOTION_TRANSLATION_Y 47 "motion_translation_y";
        MOTION_ROTATION 48 "motion_rotation";
        MOTION_SCALE_X 49 "motion_scale_x";
        MOTION_SCALE_Y 50 "motion_scale_y";
        MOTION_SHEAR 51 "motion_shear";
        SCROLL_OFFSET_X 52 "scroll_offset_x";
        SCROLL_OFFSET_Y 53 "scroll_offset_y";
        PATH_TRIM_START 54 "path_trim_start";
        PATH_TRIM_END 55 "path_trim_end";
        DISSOLVE_PROGRESS 56 "dissolve_progress";
        EASING_DATA 57 "easing_data";
        MEDIA_CURRENT_TIME 58 "media_current_time";
        TRANSFORM_3_D_PERSPECTIVE 59 "transform_3_d_perspective";
        TRANSFORM_3_D_TRANSLATION_Z 60 "transform_3_d_translation_z";
        TRANSFORM_3_D_ROTATION_X 61 "transform_3_d_rotation_x";
        TRANSFORM_3_D_ROTATION_Y 62 "transform_3_d_rotation_y";
        TRANSFORM_3_D_ROTATION_Z 63 "transform_3_d_rotation_z";
        POLYGON_COUNT 64 "polygon_count";
        ARC_DATA_STARTING_ANGLE 65 "arc_data_starting_angle";
        ARC_DATA_ENDING_ANGLE 66 "arc_data_ending_angle";
        ARC_DATA_INNER_RADIUS 67 "arc_data_inner_radius";
    ];
    VariableModeBySetMap VARIABLE_MODE_BY_SET_MAP 289 2 "VariableModeBySetMap" "Elixir.Figler.Schema.VariableModeBySetMap" [
        ENTRIES 1 "entries" 290 true;
    ] [];
    VariableModeBySetMapEntry VARIABLE_MODE_BY_SET_MAP_ENTRY 290 2 "VariableModeBySetMapEntry" "Elixir.Figler.Schema.VariableModeBySetMapEntry" [
        VARIABLE_SET_ID 1 "variable_set_id" 117 false;
        VARIABLE_MODE_ID 2 "variable_mode_id" 49 false;
        VARIABLE_SET_EXTENSION_ID 3 "variable_set_extension_id" 117 false;
    ] [];
    CodeSyntaxMap CODE_SYNTAX_MAP 291 2 "CodeSyntaxMap" "Elixir.Figler.Schema.CodeSyntaxMap" [
        ENTRIES 1 "entries" 292 true;
    ] [];
    CodeSyntaxMapEntry CODE_SYNTAX_MAP_ENTRY 292 2 "CodeSyntaxMapEntry" "Elixir.Figler.Schema.CodeSyntaxMapEntry" [
        PLATFORM 1 "platform" 511 false;
        VALUE 2 "value" -6 false;
    ] [];
    TableMergedCellMap TABLE_MERGED_CELL_MAP 293 2 "TableMergedCellMap" "Elixir.Figler.Schema.TableMergedCellMap" [
        ENTRIES 1 "entries" 294 true;
    ] [];
    TableMergedCellMapEntry TABLE_MERGED_CELL_MAP_ENTRY 294 2 "TableMergedCellMapEntry" "Elixir.Figler.Schema.TableMergedCellMapEntry" [
        ROW_ID 1 "row_id" 49 false;
        COL_ID 2 "col_id" 49 false;
        ROW_SPAN 3 "row_span" -3 false;
        COL_SPAN 4 "col_span" -3 false;
    ] [];
    TableRowColumnPositionMap TABLE_ROW_COLUMN_POSITION_MAP 295 2 "TableRowColumnPositionMap" "Elixir.Figler.Schema.TableRowColumnPositionMap" [
        ENTRIES 1 "entries" 296 true;
    ] [];
    TableRowColumnPositionMapEntry TABLE_ROW_COLUMN_POSITION_MAP_ENTRY 296 2 "TableRowColumnPositionMapEntry" "Elixir.Figler.Schema.TableRowColumnPositionMapEntry" [
        ID 1 "id" 49 false;
        POSITION 2 "position" -6 false;
    ] [];
    GuidPositionMap GUID_POSITION_MAP 297 2 "GUIDPositionMap" "Elixir.Figler.Schema.GUIDPositionMap" [
        ENTRIES 1 "entries" 298 true;
    ] [];
    GuidPositionMapEntry GUID_POSITION_MAP_ENTRY 298 2 "GUIDPositionMapEntry" "Elixir.Figler.Schema.GUIDPositionMapEntry" [
        ID 1 "id" 49 false;
        POSITION 2 "position" -6 false;
    ] [];
    GuidGridTrackSizeMap GUID_GRID_TRACK_SIZE_MAP 299 2 "GUIDGridTrackSizeMap" "Elixir.Figler.Schema.GUIDGridTrackSizeMap" [
        ENTRIES 1 "entries" 300 true;
    ] [];
    GuidGridTrackSizeMapEntry GUID_GRID_TRACK_SIZE_MAP_ENTRY 300 2 "GUIDGridTrackSizeMapEntry" "Elixir.Figler.Schema.GUIDGridTrackSizeMapEntry" [
        ID 1 "id" 49 false;
        TRACK_SIZE 2 "track_size" 303 false;
    ] [];
    ObjectAnimationList OBJECT_ANIMATION_LIST 301 2 "ObjectAnimationList" "Elixir.Figler.Schema.ObjectAnimationList" [
        ENTRIES 1 "entries" 302 true;
    ] [];
    ObjectAnimationListItem OBJECT_ANIMATION_LIST_ITEM 302 2 "ObjectAnimationListItem" "Elixir.Figler.Schema.ObjectAnimationListItem" [
        TARGET_NODE_ID 1 "target_node_id" 49 false;
        ANIMATION 2 "animation" 387 false;
    ] [];
    GridTrackSize GRID_TRACK_SIZE 303 2 "GridTrackSize" "Elixir.Figler.Schema.GridTrackSize" [
        MIN_SIZING 1 "min_sizing" 304 false;
        MAX_SIZING 2 "max_sizing" 304 false;
    ] [];
    GridTrackSizingFunction GRID_TRACK_SIZING_FUNCTION 304 2 "GridTrackSizingFunction" "Elixir.Figler.Schema.GridTrackSizingFunction" [
        TYPE 1 "type" 305 false;
        VALUE 2 "value" -5 false;
    ] [];
    GridTrackSizingType GRID_TRACK_SIZING_TYPE 305 0 "GridTrackSizingType" "Elixir.Figler.Schema.GridTrackSizingType" [] [
        FLEX 0 "flex";
        FIXED 1 "fixed";
        HUG 2 "hug";
    ];
    TableRowColumnSizeMap TABLE_ROW_COLUMN_SIZE_MAP 306 2 "TableRowColumnSizeMap" "Elixir.Figler.Schema.TableRowColumnSizeMap" [
        ENTRIES 1 "entries" 307 true;
    ] [];
    TableRowColumnSizeMapEntry TABLE_ROW_COLUMN_SIZE_MAP_ENTRY 307 2 "TableRowColumnSizeMapEntry" "Elixir.Figler.Schema.TableRowColumnSizeMapEntry" [
        ID 1 "id" 49 false;
        SIZE 2 "size" -5 false;
    ] [];
    AgendaPositionMap AGENDA_POSITION_MAP 308 2 "AgendaPositionMap" "Elixir.Figler.Schema.AgendaPositionMap" [
        ENTRIES 1 "entries" 309 true;
    ] [];
    AgendaPositionMapEntry AGENDA_POSITION_MAP_ENTRY 309 2 "AgendaPositionMapEntry" "Elixir.Figler.Schema.AgendaPositionMapEntry" [
        ID 1 "id" 49 false;
        POSITION 2 "position" -6 false;
    ] [];
    AgendaItemType AGENDA_ITEM_TYPE 310 0 "AgendaItemType" "Elixir.Figler.Schema.AgendaItemType" [] [
        NODE 0 "node";
        BLOCK 1 "block";
    ];
    AgendaMetadataMap AGENDA_METADATA_MAP 311 2 "AgendaMetadataMap" "Elixir.Figler.Schema.AgendaMetadataMap" [
        ENTRIES 1 "entries" 312 true;
    ] [];
    AgendaMetadataMapEntry AGENDA_METADATA_MAP_ENTRY 312 2 "AgendaMetadataMapEntry" "Elixir.Figler.Schema.AgendaMetadataMapEntry" [
        ID 1 "id" 49 false;
        DATA 2 "data" 313 false;
    ] [];
    AgendaMetadata AGENDA_METADATA 313 2 "AgendaMetadata" "Elixir.Figler.Schema.AgendaMetadata" [
        NAME 1 "name" -6 false;
        TYPE 2 "type" 310 false;
        TARGET_NODE_ID 3 "target_node_id" 49 false;
        TIMER_INFO 4 "timer_info" 314 false;
        VOTE_INFO 5 "vote_info" 315 false;
        MUSIC_INFO 6 "music_info" 316 false;
    ] [];
    AgendaTimerInfo AGENDA_TIMER_INFO 314 2 "AgendaTimerInfo" "Elixir.Figler.Schema.AgendaTimerInfo" [
        TIMER_LENGTH 1 "timer_length" -4 false;
    ] [];
    AgendaVoteInfo AGENDA_VOTE_INFO 315 2 "AgendaVoteInfo" "Elixir.Figler.Schema.AgendaVoteInfo" [
        VOTE_COUNT 1 "vote_count" -4 false;
    ] [];
    AgendaMusicInfo AGENDA_MUSIC_INFO 316 2 "AgendaMusicInfo" "Elixir.Figler.Schema.AgendaMusicInfo" [
        SONG_ID 1 "song_id" -6 false;
        START_TIME_MS 2 "start_time_ms" -4 false;
    ] [];
    DiagramLayoutRuleType DIAGRAM_LAYOUT_RULE_TYPE 317 0 "DiagramLayoutRuleType" "Elixir.Figler.Schema.DiagramLayoutRuleType" [] [
        NONE 0 "none";
        TREE 1 "tree";
    ];
    DiagramParentIndex DIAGRAM_PARENT_INDEX 318 1 "DiagramParentIndex" "Elixir.Figler.Schema.DiagramParentIndex" [
        GUID 1 "guid" 49 false;
        POSITION 2 "position" -6 false;
    ] [];
    DiagramLayoutPaused DIAGRAM_LAYOUT_PAUSED 319 0 "DiagramLayoutPaused" "Elixir.Figler.Schema.DiagramLayoutPaused" [] [
        NO 0 "no";
        YES 1 "yes";
    ];
    ComponentPropRef COMPONENT_PROP_REF 320 2 "ComponentPropRef" "Elixir.Figler.Schema.ComponentPropRef" [
        NODE_FIELD 1 "node_field" -4 false;
        DEF_ID 2 "def_id" 49 false;
        ZOMBIE_FALLBACK_NAME 3 "zombie_fallback_name" -6 false;
        COMPONENT_PROP_NODE_FIELD 4 "component_prop_node_field" 321 false;
        IS_DELETED 5 "is_deleted" -1 false;
    ] [];
    ComponentPropNodeField COMPONENT_PROP_NODE_FIELD 321 0 "ComponentPropNodeField" "Elixir.Figler.Schema.ComponentPropNodeField" [] [
        VISIBLE 0 "visible";
        TEXT_DATA 1 "text_data";
        OVERRIDDEN_SYMBOL_ID 2 "overridden_symbol_id";
        INHERIT_FILL_STYLE_ID 3 "inherit_fill_style_id";
        SLOT_CONTENT_ID 4 "slot_content_id";
    ];
    ComponentPropAssignment COMPONENT_PROP_ASSIGNMENT 322 2 "ComponentPropAssignment" "Elixir.Figler.Schema.ComponentPropAssignment" [
        DEF_ID 1 "def_id" 49 false;
        VALUE 2 "value" 324 false;
        VAR_VALUE 3 "var_value" 477 false;
        LEGACY_DERIVED_TEXT_DATA 4 "legacy_derived_text_data" 91 false;
    ] [];
    ComponentPropDef COMPONENT_PROP_DEF 323 2 "ComponentPropDef" "Elixir.Figler.Schema.ComponentPropDef" [
        ID 1 "id" 49 false;
        NAME 2 "name" -6 false;
        INITIAL_VALUE 3 "initial_value" 324 false;
        SORT_POSITION 4 "sort_position" -6 false;
        PARENT_PROP_DEF_ID 5 "parent_prop_def_id" 49 false;
        TYPE 6 "type" 332 false;
        IS_DELETED 7 "is_deleted" -1 false;
        PREFERRED_VALUES 8 "preferred_values" 333 false;
        VAR_VALUE 9 "var_value" 477 false;
        PARAMETER_CONFIG 10 "parameter_config" 334 false;
        DESCRIPTION 11 "description" -6 false;
        SLOT_PROP_CONFIG 12 "slot_prop_config" 355 false;
        COLOR_ARRAY_CONFIG 13 "color_array_config" 354 false;
    ] [];
    ComponentPropValue COMPONENT_PROP_VALUE 324 2 "ComponentPropValue" "Elixir.Figler.Schema.ComponentPropValue" [
        BOOL_VALUE 1 "bool_value" -1 false;
        TEXT_VALUE 2 "text_value" 90 false;
        GUID_VALUE 3 "guid_value" 49 false;
        FLOAT_VALUE 4 "float_value" -5 false;
        EASING_DATA 5 "easing_data" 501 false;
        VECTOR_VALUE 6 "vector_value" 51 false;
        LINE_VALUE 7 "line_value" 340 false;
        CIRCLE_VALUE 8 "circle_value" 342 false;
        ROTATION3_D_VALUE 9 "rotation3_d_value" 344 false;
        CIRCLE_POINT_VALUE 10 "circle_point_value" 346 false;
        GRADIENT_VALUE 11 "gradient_value" 350 false;
        COLOR_POINT_VALUE 12 "color_point_value" 348 false;
    ] [];
    TimelineData TIMELINE_DATA 325 2 "TimelineData" "Elixir.Figler.Schema.TimelineData" [
        DURATION_US 1 "duration_us" -8 false;
        DEFAULT_TIMELINE 2 "default_timeline" -1 false;
        PARENT_TIMELINE_DEF_ID 3 "parent_timeline_def_id" 49 false;
        PLAYBACK_STYLE 4 "playback_style" 586 false;
    ] [];
    TimelineDefinitionsMap TIMELINE_DEFINITIONS_MAP 326 2 "TimelineDefinitionsMap" "Elixir.Figler.Schema.TimelineDefinitionsMap" [
        ENTRIES 1 "entries" 327 true;
    ] [];
    TimelineDefinitionsMapEntry TIMELINE_DEFINITIONS_MAP_ENTRY 327 2 "TimelineDefinitionsMapEntry" "Elixir.Figler.Schema.TimelineDefinitionsMapEntry" [
        ID 1 "id" 49 false;
        DATA 2 "data" 325 false;
    ] [];
    TimelineAssignmentKey TIMELINE_ASSIGNMENT_KEY 328 2 "TimelineAssignmentKey" "Elixir.Figler.Schema.TimelineAssignmentKey" [
        ASSIGNED_TIMELINE_ID 1 "assigned_timeline_id" 49 false;
        CONTAINING_TIMELINE_ID 2 "containing_timeline_id" 49 false;
    ] [];
    TimelineBindingData TIMELINE_BINDING_DATA 329 2 "TimelineBindingData" "Elixir.Figler.Schema.TimelineBindingData" [
        OFFSET_US 1 "offset_us" -7 false;
        DISABLED 2 "disabled" -1 false;
    ] [];
    TimelineAssignmentsMap TIMELINE_ASSIGNMENTS_MAP 330 2 "TimelineAssignmentsMap" "Elixir.Figler.Schema.TimelineAssignmentsMap" [
        ENTRIES 1 "entries" 331 true;
    ] [];
    TimelineAssignmentsMapEntry TIMELINE_ASSIGNMENTS_MAP_ENTRY 331 2 "TimelineAssignmentsMapEntry" "Elixir.Figler.Schema.TimelineAssignmentsMapEntry" [
        KEY 1 "key" 328 false;
        VALUE 2 "value" 329 false;
    ] [];
    ComponentPropType COMPONENT_PROP_TYPE 332 0 "ComponentPropType" "Elixir.Figler.Schema.ComponentPropType" [] [
        BOOL 0 "bool";
        TEXT 1 "text";
        COLOR 2 "color";
        INSTANCE_SWAP 3 "instance_swap";
        VARIANT 4 "variant";
        NUMBER 5 "number";
        IMAGE 6 "image";
        SLOT 7 "slot";
        EASING 8 "easing";
        COLOR_ARRAY 9 "color_array";
        VECTOR 10 "vector";
        LINE 11 "line";
        CIRCLE 12 "circle";
        ROTATION_3_D 13 "rotation_3_d";
        CIRCLE_POINT 14 "circle_point";
        GRADIENT 15 "gradient";
        COLOR_POINT 16 "color_point";
    ];
    ComponentPropPreferredValues COMPONENT_PROP_PREFERRED_VALUES 333 2 "ComponentPropPreferredValues" "Elixir.Figler.Schema.ComponentPropPreferredValues" [
        STRING_VALUES 1 "string_values" -6 true;
        INSTANCE_SWAP_VALUES 2 "instance_swap_values" 357 true;
    ] [];
    ParameterConfig PARAMETER_CONFIG 334 2 "ParameterConfig" "Elixir.Figler.Schema.ParameterConfig" [
        NUMBER_PROP_CONFIG 1 "number_prop_config" 356 false;
        CONTROL 2 "control" 335 false;
        SLIDER_CONFIG 3 "slider_config" 337 false;
        LABEL 4 "label" 477 false;
        INPUT_CONFIG 5 "input_config" 336 false;
        SELECT_CONFIG 6 "select_config" 353 false;
        POINT_CONFIG 7 "point_config" 339 false;
        LINE_CONFIG 8 "line_config" 341 false;
        POINT_RADIUS_CONFIG 9 "point_radius_config" 343 false;
        ROTATION3_D_CONFIG 10 "rotation3_d_config" 345 false;
        CIRCLE_POINT_CONFIG 11 "circle_point_config" 347 false;
        COLOR_POINT_CONFIG 12 "color_point_config" 349 false;
        SHOW_DIVIDER_ABOVE 13 "show_divider_above" -1 false;
    ] [];
    ParameterConfigControl PARAMETER_CONFIG_CONTROL 335 0 "ParameterConfigControl" "Elixir.Figler.Schema.ParameterConfigControl" [] [
        DEFAULT 0 "default";
        SLIDER 1 "slider";
        INPUT 2 "input";
        SELECT 3 "select";
    ];
    InputConfig INPUT_CONFIG 336 2 "InputConfig" "Elixir.Figler.Schema.InputConfig" [
        UNIT 1 "unit" 477 false;
        MIN 2 "min" 477 false;
        MAX 3 "max" 477 false;
    ] [];
    SliderConfig SLIDER_CONFIG 337 2 "SliderConfig" "Elixir.Figler.Schema.SliderConfig" [
        MIN 1 "min" 477 false;
        MAX 2 "max" 477 false;
        STEP 3 "step" 477 false;
        UNIT 4 "unit" 477 false;
    ] [];
    PointMode POINT_MODE 338 0 "PointMode" "Elixir.Figler.Schema.PointMode" [] [
        CANVAS_AND_UI 0 "canvas_and_ui";
        CANVAS 1 "canvas";
        UI 2 "ui";
    ];
    PointConfig POINT_CONFIG 339 2 "PointConfig" "Elixir.Figler.Schema.PointConfig" [
        MODE 1 "mode" 338 false;
        UNIT 2 "unit" 15 false;
    ] [];
    Line LINE 340 2 "Line" "Elixir.Figler.Schema.Line" [
        A 1 "a" 51 false;
        B 2 "b" 51 false;
    ] [];
    LineConfig LINE_CONFIG 341 2 "LineConfig" "Elixir.Figler.Schema.LineConfig" [
        MODE 1 "mode" 338 false;
        UNIT 2 "unit" 15 false;
    ] [];
    Circle CIRCLE 342 2 "Circle" "Elixir.Figler.Schema.Circle" [
        CENTER 1 "center" 51 false;
        RADIUS 2 "radius" -5 false;
    ] [];
    PointRadiusConfig POINT_RADIUS_CONFIG 343 2 "PointRadiusConfig" "Elixir.Figler.Schema.PointRadiusConfig" [
        MODE 1 "mode" 338 false;
        POSITION_UNIT 2 "position_unit" 15 false;
        RADIUS_UNIT 3 "radius_unit" 15 false;
        MIN_RADIUS 4 "min_radius" -5 false;
        MAX_RADIUS 5 "max_radius" -5 false;
    ] [];
    Rotation3D ROTATION3_D 344 2 "Rotation3D" "Elixir.Figler.Schema.Rotation3D" [
        X 1 "x" -5 false;
        Y 2 "y" -5 false;
        Z 3 "z" -5 false;
        TRANSLATE_Z 4 "translate_z" -5 false;
    ] [];
    Rotation3DConfig ROTATION3_D_CONFIG 345 2 "Rotation3DConfig" "Elixir.Figler.Schema.Rotation3DConfig" [
        MODE 1 "mode" 338 false;
    ] [];
    CirclePoint CIRCLE_POINT 346 2 "CirclePoint" "Elixir.Figler.Schema.CirclePoint" [
        CENTER 1 "center" 51 false;
        RADIUS 2 "radius" -5 false;
        ANGLE 3 "angle" -5 false;
    ] [];
    CirclePointConfig CIRCLE_POINT_CONFIG 347 2 "CirclePointConfig" "Elixir.Figler.Schema.CirclePointConfig" [
        MODE 1 "mode" 338 false;
        POSITION_UNIT 2 "position_unit" 15 false;
        RADIUS_UNIT 3 "radius_unit" 15 false;
        MIN_RADIUS 4 "min_radius" -5 false;
        MAX_RADIUS 5 "max_radius" -5 false;
    ] [];
    ColorPoint COLOR_POINT 348 2 "ColorPoint" "Elixir.Figler.Schema.ColorPoint" [
        POINT 1 "point" 51 false;
        COLOR 2 "color" 477 false;
    ] [];
    ColorPointConfig COLOR_POINT_CONFIG 349 2 "ColorPointConfig" "Elixir.Figler.Schema.ColorPointConfig" [
        MODE 1 "mode" 338 false;
        UNIT 2 "unit" 15 false;
    ] [];
    Gradient GRADIENT 350 2 "Gradient" "Elixir.Figler.Schema.Gradient" [
        STOPS 1 "stops" 351 true;
    ] [];
    GradientStop GRADIENT_STOP 351 2 "GradientStop" "Elixir.Figler.Schema.GradientStop" [
        POSITION 1 "position" -5 false;
        COLOR 2 "color" 477 false;
    ] [];
    SelectOption SELECT_OPTION 352 2 "SelectOption" "Elixir.Figler.Schema.SelectOption" [
        VALUE 1 "value" 477 false;
        LABEL 2 "label" -6 false;
    ] [];
    SelectConfig SELECT_CONFIG 353 2 "SelectConfig" "Elixir.Figler.Schema.SelectConfig" [
        OPTIONS 1 "options" 352 true;
    ] [];
    ColorArrayConfig COLOR_ARRAY_CONFIG 354 2 "ColorArrayConfig" "Elixir.Figler.Schema.ColorArrayConfig" [
        MIN_LENGTH 1 "min_length" -4 false;
        MAX_LENGTH 2 "max_length" -4 false;
    ] [];
    SlotPropConfig SLOT_PROP_CONFIG 355 2 "SlotPropConfig" "Elixir.Figler.Schema.SlotPropConfig" [
        STRETCH_CHILD_ON_INSERT 1 "stretch_child_on_insert" -1 false;
        DISPLAY_BY_DEFAULT 2 "display_by_default" -1 false;
        MIN_CHILDREN 3 "min_children" -4 false;
        MAX_CHILDREN 4 "max_children" -4 false;
        ALLOW_PREFERRED_VALUES_ONLY 5 "allow_preferred_values_only" -1 false;
    ] [];
    NumberPropConfig NUMBER_PROP_CONFIG 356 2 "NumberPropConfig" "Elixir.Figler.Schema.NumberPropConfig" [
        CONTROL 1 "control" 335 false;
        MIN 2 "min" 477 false;
        MAX 3 "max" 477 false;
        STEP 4 "step" 477 false;
    ] [];
    InstanceSwapPreferredValue INSTANCE_SWAP_PREFERRED_VALUE 357 2 "InstanceSwapPreferredValue" "Elixir.Figler.Schema.InstanceSwapPreferredValue" [
        TYPE 1 "type" 358 false;
        KEY 2 "key" -6 false;
    ] [];
    InstanceSwapPreferredValueType INSTANCE_SWAP_PREFERRED_VALUE_TYPE 358 0 "InstanceSwapPreferredValueType" "Elixir.Figler.Schema.InstanceSwapPreferredValueType" [] [
        COMPONENT 0 "component";
        STATE_GROUP 1 "state_group";
    ];
    WidgetEvent WIDGET_EVENT 359 0 "WidgetEvent" "Elixir.Figler.Schema.WidgetEvent" [] [
        MOUSE_DOWN 0 "mouse_down";
        CLICK 1 "click";
        TEXT_EDIT_END 2 "text_edit_end";
        ATTACHED_STICKABLES_CHANGED 3 "attached_stickables_changed";
        STUCK_STATUS_CHANGED 4 "stuck_status_changed";
    ];
    WidgetInputBehavior WIDGET_INPUT_BEHAVIOR 360 0 "WidgetInputBehavior" "Elixir.Figler.Schema.WidgetInputBehavior" [] [
        WRAP 0 "wrap";
        TRUNCATE 1 "truncate";
        MULTILINE 2 "multiline";
    ];
    WidgetMetadata WIDGET_METADATA 361 2 "WidgetMetadata" "Elixir.Figler.Schema.WidgetMetadata" [
        PLUGIN_ID 1 "plugin_id" -6 false;
        PLUGIN_VERSION_ID 2 "plugin_version_id" -6 false;
        WIDGET_NAME 3 "widget_name" -6 false;
        IS_RESIZABLE 4 "is_resizable" -1 false;
        IS_ROTATABLE 5 "is_rotatable" -1 false;
    ] [];
    WidgetPropertyMenuItemType WIDGET_PROPERTY_MENU_ITEM_TYPE 362 0 "WidgetPropertyMenuItemType" "Elixir.Figler.Schema.WidgetPropertyMenuItemType" [] [
        ACTION 0 "action";
        SEPARATOR 1 "separator";
        COLOR 2 "color";
        DROPDOWN 3 "dropdown";
        COLOR_SELECTOR 4 "color_selector";
        TOGGLE 5 "toggle";
        LINK 6 "link";
    ];
    WidgetPropertyMenuSelectorOption WIDGET_PROPERTY_MENU_SELECTOR_OPTION 363 2 "WidgetPropertyMenuSelectorOption" "Elixir.Figler.Schema.WidgetPropertyMenuSelectorOption" [
        OPTION 1 "option" -6 false;
        TOOLTIP 2 "tooltip" -6 false;
    ] [];
    WidgetInputTextNodeType WIDGET_INPUT_TEXT_NODE_TYPE 364 0 "WidgetInputTextNodeType" "Elixir.Figler.Schema.WidgetInputTextNodeType" [] [
        WIDGET_CONTROLLED 0 "widget_controlled";
        RICH_TEXT 1 "rich_text";
    ];
    WidgetPropertyMenuItem WIDGET_PROPERTY_MENU_ITEM 365 2 "WidgetPropertyMenuItem" "Elixir.Figler.Schema.WidgetPropertyMenuItem" [
        PROPERTY_NAME 1 "property_name" -6 false;
        TOOLTIP 2 "tooltip" -6 false;
        ITEM_TYPE 3 "item_type" 362 false;
        ICON 4 "icon" -6 false;
        OPTIONS 5 "options" 363 true;
        SELECTED_OPTION 6 "selected_option" -6 false;
        IS_TOGGLED 7 "is_toggled" -1 false;
        HREF 8 "href" -6 false;
        ALLOW_CUSTOM_COLOR 9 "allow_custom_color" -1 false;
    ] [];
    CodeBlockLanguage CODE_BLOCK_LANGUAGE 366 0 "CodeBlockLanguage" "Elixir.Figler.Schema.CodeBlockLanguage" [] [
        TYPESCRIPT 0 "typescript";
        CPP 1 "cpp";
        RUBY 2 "ruby";
        CSS 3 "css";
        JAVASCRIPT 4 "javascript";
        HTML 5 "html";
        JSON 6 "json";
        GRAPHQL 7 "graphql";
        PYTHON 8 "python";
        GO 9 "go";
        SQL 10 "sql";
        SWIFT 11 "swift";
        KOTLIN 12 "kotlin";
        RUST 13 "rust";
        BASH 14 "bash";
        PLAINTEXT 15 "plaintext";
        MARKDOWN 16 "markdown";
    ];
    CodeBlockTheme CODE_BLOCK_THEME 367 0 "CodeBlockTheme" "Elixir.Figler.Schema.CodeBlockTheme" [] [
        FIGJAM_DARK 0 "figjam_dark";
        DRACULA 1 "dracula";
        DUOTONE_SEA 2 "duotone_sea";
        DUOTONE_SPACE 3 "duotone_space";
        DUOTONE_EARTH 4 "duotone_earth";
        DUOTONE_FOREST 5 "duotone_forest";
        DUOTONE_LIGHT 6 "duotone_light";
    ];
    SpecBlockType SPEC_BLOCK_TYPE 368 0 "SpecBlockType" "Elixir.Figler.Schema.SpecBlockType" [] [
        DEFAULT 0 "default";
        PARAGRAPH 1 "paragraph";
        HEADING_1 2 "heading_1";
        HEADING_2 3 "heading_2";
        HEADING_3 4 "heading_3";
        HEADING_4 5 "heading_4";
        HEADING_5 6 "heading_5";
        HEADING_6 7 "heading_6";
        CODE_BLOCK 8 "code_block";
        BLOCK_QUOTE 9 "block_quote";
        HORIZONTAL_RULE 10 "horizontal_rule";
        ORDERED_LIST_ITEM 11 "ordered_list_item";
        UNORDERED_LIST_ITEM 12 "unordered_list_item";
        DOCUMENT 13 "document";
        TABLE 14 "table";
        TABLE_ROW 15 "table_row";
        TABLE_CELL 16 "table_cell";
        TODO_LIST_ITEM_UNCHECKED 17 "todo_list_item_unchecked";
        TODO_LIST_ITEM_CHECKED 18 "todo_list_item_checked";
        IMAGE 19 "image";
        EMBED 20 "embed";
    ];
    InternalEnumForTest INTERNAL_ENUM_FOR_TEST 369 0 "InternalEnumForTest" "Elixir.Figler.Schema.InternalEnumForTest" [] [
        OLD 1 "old";
    ];
    InternalDataForTest INTERNAL_DATA_FOR_TEST 370 2 "InternalDataForTest" "Elixir.Figler.Schema.InternalDataForTest" [
        TEST_FIELD_A 1 "test_field_a" -3 false;
    ] [];
    StateGroupPropertyValueOrder STATE_GROUP_PROPERTY_VALUE_ORDER 371 2 "StateGroupPropertyValueOrder" "Elixir.Figler.Schema.StateGroupPropertyValueOrder" [
        PROPERTY 1 "property" -6 false;
        VALUES 2 "values" -6 true;
    ] [];
    BackfillError BACKFILL_ERROR 372 0 "BackfillError" "Elixir.Figler.Schema.BackfillError" [] [
        NONE 0 "none";
        TRANSIENT_RETRYING 1 "transient_retrying";
        PERMANENTLY_FAILED 2 "permanently_failed";
        PASTE_FAILED 3 "paste_failed";
    ];
    PartialPasteAnnotation PARTIAL_PASTE_ANNOTATION 373 2 "PartialPasteAnnotation" "Elixir.Figler.Schema.PartialPasteAnnotation" [
        IS_PARTIAL 1 "is_partial" -1 false;
        ANNOTATED_AT 2 "annotated_at" -8 false;
        ERROR_STATE 3 "error_state" 372 false;
    ] [];
    VariantPropSpec VARIANT_PROP_SPEC 374 2 "VariantPropSpec" "Elixir.Figler.Schema.VariantPropSpec" [
        PROP_DEF_ID 1 "prop_def_id" 49 false;
        VALUE 2 "value" -6 false;
    ] [];
    TextListData TEXT_LIST_DATA 375 2 "TextListData" "Elixir.Figler.Schema.TextListData" [
        LIST_ID 1 "list_id" -3 false;
        BULLET_TYPE 2 "bullet_type" 376 false;
        INDENTATION_LEVEL 3 "indentation_level" -3 false;
        LINE_NUMBER 4 "line_number" -3 false;
    ] [];
    BulletType BULLET_TYPE 376 0 "BulletType" "Elixir.Figler.Schema.BulletType" [] [
        ORDERED 0 "ordered";
        UNORDERED 1 "unordered";
        INDENT 2 "indent";
        NO_LIST 3 "no_list";
    ];
    TextLineData TEXT_LINE_DATA 377 2 "TextLineData" "Elixir.Figler.Schema.TextLineData" [
        LINE_TYPE 1 "line_type" 379 false;
        INDENTATION_LEVEL 2 "indentation_level" -3 false;
        DIRECTIONALITY 3 "directionality" 381 false;
        DIRECTIONALITY_INTENT 4 "directionality_intent" 382 false;
        DOWNGRADE_STYLE_ID 5 "downgrade_style_id" -3 false;
        CONSISTENCY_STYLE_ID 6 "consistency_style_id" -3 false;
        LIST_START_OFFSET 7 "list_start_offset" -3 false;
        IS_FIRST_LINE_OF_LIST 8 "is_first_line_of_list" -1 false;
        SOURCE_DIRECTIONALITY 9 "source_directionality" 380 false;
        STYLE_ID 10 "style_id" -3 false;
    ] [];
    DerivedTextLineData DERIVED_TEXT_LINE_DATA 378 2 "DerivedTextLineData" "Elixir.Figler.Schema.DerivedTextLineData" [
        DIRECTIONALITY 1 "directionality" 381 false;
    ] [];
    LineType LINE_TYPE 379 0 "LineType" "Elixir.Figler.Schema.LineType" [] [
        PLAIN 0 "plain";
        ORDERED_LIST 1 "ordered_list";
        UNORDERED_LIST 2 "unordered_list";
        BLOCKQUOTE 3 "blockquote";
        HEADER 4 "header";
    ];
    SourceDirectionality SOURCE_DIRECTIONALITY 380 0 "SourceDirectionality" "Elixir.Figler.Schema.SourceDirectionality" [] [
        AUTO 0 "auto";
        LTR 1 "ltr";
        RTL 2 "rtl";
    ];
    Directionality DIRECTIONALITY 381 0 "Directionality" "Elixir.Figler.Schema.Directionality" [] [
        LTR 0 "ltr";
        RTL 1 "rtl";
    ];
    DirectionalityIntent DIRECTIONALITY_INTENT 382 0 "DirectionalityIntent" "Elixir.Figler.Schema.DirectionalityIntent" [] [
        IMPLICIT 0 "implicit";
        EXPLICIT 1 "explicit";
    ];
    PrototypeInteraction PROTOTYPE_INTERACTION 383 2 "PrototypeInteraction" "Elixir.Figler.Schema.PrototypeInteraction" [
        ID 1 "id" 49 false;
        EVENT 2 "event" 384 false;
        ACTIONS 3 "actions" 387 true;
        IS_DELETED 4 "is_deleted" -1 false;
        STATE_MANAGEMENT_VERSION 5 "state_management_version" -3 false;
    ] [];
    PrototypeEvent PROTOTYPE_EVENT 384 2 "PrototypeEvent" "Elixir.Figler.Schema.PrototypeEvent" [
        INTERACTION_TYPE 1 "interaction_type" 44 false;
        INTERACTION_MAINTAINED 2 "interaction_maintained" -1 false;
        INTERACTION_DURATION 3 "interaction_duration" -5 false;
        KEY_TRIGGER 4 "key_trigger" 393 false;
        VOICE_EVENT_PHRASE 5 "voice_event_phrase" -6 false;
        TRANSITION_TIMEOUT 6 "transition_timeout" -5 false;
        MEDIA_HIT_TIME 7 "media_hit_time" -5 false;
    ] [];
    PrototypeVariableTarget PROTOTYPE_VARIABLE_TARGET 385 2 "PrototypeVariableTarget" "Elixir.Figler.Schema.PrototypeVariableTarget" [
        ID 1 "id" 115 false;
        NODE_FIELD_ALIAS 2 "node_field_alias" 463 false;
    ] [];
    ConditionalActions CONDITIONAL_ACTIONS 386 2 "ConditionalActions" "Elixir.Figler.Schema.ConditionalActions" [
        ACTIONS 1 "actions" 387 true;
        CONDITION 2 "condition" 477 false;
    ] [];
    PrototypeAction PROTOTYPE_ACTION 387 2 "PrototypeAction" "Elixir.Figler.Schema.PrototypeAction" [
        TRANSITION_NODE_ID 1 "transition_node_id" 49 false;
        TRANSITION_TYPE 2 "transition_type" 45 false;
        TRANSITION_DURATION 3 "transition_duration" -5 false;
        EASING_TYPE 4 "easing_type" 46 false;
        TRANSITION_TIMEOUT 5 "transition_timeout" -5 false;
        TRANSITION_SHOULD_SMART_ANIMATE 6 "transition_should_smart_animate" -1 false;
        CONNECTION_TYPE 7 "connection_type" 43 false;
        CONNECTION_URL 8 "connection_url" -6 false;
        OVERLAY_RELATIVE_POSITION 9 "overlay_relative_position" 51 false;
        NAVIGATION_TYPE 10 "navigation_type" 169 false;
        TRANSITION_PRESERVE_SCROLL 11 "transition_preserve_scroll" -1 false;
        EASING_FUNCTION 12 "easing_function" -5 true;
        EXTRA_SCROLL_OFFSET 13 "extra_scroll_offset" 51 false;
        TARGET_VARIABLE_ID 14 "target_variable_id" 49 false;
        TARGET_VARIABLE_VALUE 15 "target_variable_value" 453 false;
        MEDIA_ACTION 16 "media_action" 280 false;
        TRANSITION_RESET_VIDEO_POSITION 17 "transition_reset_video_position" -1 false;
        OPEN_URL_IN_NEW_TAB 18 "open_url_in_new_tab" -1 false;
        TARGET_VARIABLE 19 "target_variable" 385 false;
        TARGET_VARIABLE_DATA 20 "target_variable_data" 477 false;
        MEDIA_SKIP_TO_TIME 21 "media_skip_to_time" -5 false;
        MEDIA_SKIP_BY_AMOUNT 22 "media_skip_by_amount" -5 false;
        CONDITIONS 23 "conditions" 477 true;
        CONDITIONAL_ACTIONS 24 "conditional_actions" 386 true;
        TRANSITION_RESET_SCROLL_POSITION 25 "transition_reset_scroll_position" -1 false;
        TRANSITION_RESET_INTERACTIVE_COMPONENTS 26 "transition_reset_interactive_components" -1 false;
        TARGET_VARIABLE_SET_ID 27 "target_variable_set_id" 117 false;
        TARGET_VARIABLE_MODE_ID 28 "target_variable_mode_id" 49 false;
        TARGET_VARIABLE_SET_KEY 29 "target_variable_set_key" -6 false;
        ANIMATION_TYPE 30 "animation_type" 389 false;
        ANIMATION_TARGET_ID 31 "animation_target_id" 49 false;
        ANIMATION_PHASE 32 "animation_phase" 388 false;
        ANIMATION_STATE 33 "animation_state" 390 false;
        LINK_PARAM 34 "link_param" 477 false;
        CMS_TARGET 35 "cms_target" 395 false;
        MEDIA_PLAYBACK_RATE 36 "media_playback_rate" -5 false;
        SIMPLE_LINK 37 "simple_link" -1 false;
        VARIABLE_SET_TARGET_EXTENSION_ID 38 "variable_set_target_extension_id" 117 false;
        ANIMATION_TIMELINE_ACTION 39 "animation_timeline_action" 281 false;
        ANIMATION_SKIP_TO_TIME 40 "animation_skip_to_time" -5 false;
        ANIMATION_TIMELINE_DEF_ID 41 "animation_timeline_def_id" 49 false;
        TRANSITION_OVERRIDES_ENABLED 42 "transition_overrides_enabled" -1 false;
    ] [];
    AnimationPhase ANIMATION_PHASE 388 0 "AnimationPhase" "Elixir.Figler.Schema.AnimationPhase" [] [
        IN 0 "in";
        OUT 1 "out";
    ];
    AnimationType ANIMATION_TYPE 389 0 "AnimationType" "Elixir.Figler.Schema.AnimationType" [] [
        NONE 0 "none";
        FADE 1 "fade";
        SLIDE_FROM_LEFT 2 "slide_from_left";
        SLIDE_FROM_RIGHT 3 "slide_from_right";
        SLIDE_FROM_TOP 4 "slide_from_top";
        SLIDE_FROM_BOTTOM 5 "slide_from_bottom";
    ];
    AnimationState ANIMATION_STATE 390 2 "AnimationState" "Elixir.Figler.Schema.AnimationState" [
        OPACITY 1 "opacity" -5 false;
        TRANSFORM 2 "transform" 55 false;
    ] [];
    PrototypeStartingPoint PROTOTYPE_STARTING_POINT 391 2 "PrototypeStartingPoint" "Elixir.Figler.Schema.PrototypeStartingPoint" [
        NAME 1 "name" -6 false;
        DESCRIPTION 2 "description" -6 false;
        POSITION 3 "position" -6 false;
    ] [];
    TriggerDevice TRIGGER_DEVICE 392 0 "TriggerDevice" "Elixir.Figler.Schema.TriggerDevice" [] [
        KEYBOARD 0 "keyboard";
        UNKNOWN_CONTROLLER 1 "unknown_controller";
        XBOX_ONE 2 "xbox_one";
        PS4 3 "ps4";
        SWITCH_PRO 4 "switch_pro";
    ];
    KeyTrigger KEY_TRIGGER 393 2 "KeyTrigger" "Elixir.Figler.Schema.KeyTrigger" [
        KEY_CODES 1 "key_codes" -3 true;
        TRIGGER_DEVICE 2 "trigger_device" 392 false;
    ] [];
    Hyperlink HYPERLINK 394 2 "Hyperlink" "Elixir.Figler.Schema.Hyperlink" [
        URL 1 "url" -6 false;
        GUID 2 "guid" 49 false;
        OPEN_IN_NEW_TAB 3 "open_in_new_tab" -1 false;
        CMS_TARGET 4 "cms_target" 395 false;
    ] [];
    CmsItemPageTarget CMS_ITEM_PAGE_TARGET 395 2 "CMSItemPageTarget" "Elixir.Figler.Schema.CMSItemPageTarget" [
        NODE_ID 1 "node_id" 49 false;
        CMS_ITEM_ID 2 "cms_item_id" -6 false;
        FIELD_SCHEMA_ID 3 "field_schema_id" -6 false;
    ] [];
    MentionSource MENTION_SOURCE 396 0 "MentionSource" "Elixir.Figler.Schema.MentionSource" [] [
        DEFAULT 0 "default";
        COPY_DUPLICATE 1 "copy_duplicate";
        SILENT_INSERT 2 "silent_insert";
    ];
    Mention MENTION 397 2 "Mention" "Elixir.Figler.Schema.Mention" [
        ID 1 "id" 49 false;
        MENTIONED_USER_ID 2 "mentioned_user_id" -6 false;
        MENTIONED_BY_USER_ID 3 "mentioned_by_user_id" -6 false;
        FILE_KEY 4 "file_key" -6 false;
        SOURCE 5 "source" 396 false;
        MENTIONED_USER_ID_INT 6 "mentioned_user_id_int" -8 false;
        MENTIONED_BY_USER_ID_INT 7 "mentioned_by_user_id_int" -8 false;
        MENTIONED_USER_GROUP_ID 8 "mentioned_user_group_id" -6 false;
    ] [];
    EmbedData EMBED_DATA 398 2 "EmbedData" "Elixir.Figler.Schema.EmbedData" [
        URL 1 "url" -6 false;
        SRC_URL 2 "src_url" -6 false;
        TITLE 3 "title" -6 false;
        THUMBNAIL_URL 4 "thumbnail_url" -6 false;
        WIDTH 5 "width" -5 false;
        HEIGHT 6 "height" -5 false;
        EMBED_TYPE 7 "embed_type" -6 false;
        THUMBNAIL_IMAGE_HASH 8 "thumbnail_image_hash" -6 false;
        FAVICON_IMAGE_HASH 9 "favicon_image_hash" -6 false;
        PROVIDER 10 "provider" -6 false;
        ORIGINAL_TEXT 11 "original_text" -6 false;
        DESCRIPTION 12 "description" -6 false;
        EMBED_VERSION_ID 13 "embed_version_id" -6 false;
        IS_PUBLISHED_SITE 14 "is_published_site" -1 false;
    ] [];
    StampData STAMP_DATA 399 2 "StampData" "Elixir.Figler.Schema.StampData" [
        USER_ID 1 "user_id" -6 false;
        VOTING_SESSION_ID 2 "voting_session_id" -6 false;
        STAMPED_BY_USER_ID 3 "stamped_by_user_id" -6 false;
    ] [];
    LinkPreviewData LINK_PREVIEW_DATA 400 2 "LinkPreviewData" "Elixir.Figler.Schema.LinkPreviewData" [
        URL 1 "url" -6 false;
        TITLE 2 "title" -6 false;
        PROVIDER 3 "provider" -6 false;
        DESCRIPTION 4 "description" -6 false;
        THUMBNAIL_IMAGE_HASH 5 "thumbnail_image_hash" -6 false;
        FAVICON_IMAGE_HASH 6 "favicon_image_hash" -6 false;
        THUMBNAIL_IMAGE_WIDTH 7 "thumbnail_image_width" -5 false;
        THUMBNAIL_IMAGE_HEIGHT 8 "thumbnail_image_height" -5 false;
    ] [];
    Viewport VIEWPORT 401 2 "Viewport" "Elixir.Figler.Schema.Viewport" [
        CANVAS_SPACE_BOUNDS 1 "canvas_space_bounds" 52 false;
        PIXEL_PREVIEW 2 "pixel_preview" -1 false;
        PIXEL_DENSITY 3 "pixel_density" -5 false;
        CANVAS_GUID 4 "canvas_guid" 49 false;
    ] [];
    Mouse MOUSE 402 2 "Mouse" "Elixir.Figler.Schema.Mouse" [
        CURSOR 1 "cursor" 23 false;
        CANVAS_SPACE_LOCATION 2 "canvas_space_location" 51 false;
        CANVAS_SPACE_SELECTION_BOX 3 "canvas_space_selection_box" 52 false;
        CANVAS_GUID 4 "canvas_guid" 49 false;
        CURSOR_HIDDEN_REASON 5 "cursor_hidden_reason" -4 false;
    ] [];
    Click CLICK 403 1 "Click" "Elixir.Figler.Schema.Click" [
        ID 1 "id" -4 false;
        POINT 2 "point" 51 false;
    ] [];
    ScrollPosition SCROLL_POSITION 404 1 "ScrollPosition" "Elixir.Figler.Schema.ScrollPosition" [
        NODE 1 "node" 49 false;
        SCROLL_OFFSET 2 "scroll_offset" 51 false;
    ] [];
    TriggeredOverlay TRIGGERED_OVERLAY 405 1 "TriggeredOverlay" "Elixir.Figler.Schema.TriggeredOverlay" [
        OVERLAY_GUID 1 "overlay_guid" 49 false;
        HOTSPOT_GUID 2 "hotspot_guid" 49 false;
        SWAP_GUID 3 "swap_guid" 49 false;
    ] [];
    TriggeredOverlayData TRIGGERED_OVERLAY_DATA 406 2 "TriggeredOverlayData" "Elixir.Figler.Schema.TriggeredOverlayData" [
        OVERLAY_GUID 1 "overlay_guid" 49 false;
        HOTSPOT_GUID 2 "hotspot_guid" 49 false;
        SWAP_GUID 3 "swap_guid" 49 false;
        PROTOTYPE_INTERACTION_GUID 4 "prototype_interaction_guid" 49 false;
        HOTSPOT_BLUEPRINT_ID 5 "hotspot_blueprint_id" 100 false;
    ] [];
    TriggeredSetVariableActionData TRIGGERED_SET_VARIABLE_ACTION_DATA 407 2 "TriggeredSetVariableActionData" "Elixir.Figler.Schema.TriggeredSetVariableActionData" [
        NODE_FOR_FINDING_TOPMOST_SCREEN_ID 1 "node_for_finding_topmost_screen_id" 49 false;
        TARGET_VARIABLE_ID 2 "target_variable_id" -6 false;
        TARGET_VARIABLE_DATA 3 "target_variable_data" -6 false;
        RESOLVED_VARIABLE_MODES 4 "resolved_variable_modes" -6 false;
    ] [];
    TriggeredSetVariableModeActionData TRIGGERED_SET_VARIABLE_MODE_ACTION_DATA 408 2 "TriggeredSetVariableModeActionData" "Elixir.Figler.Schema.TriggeredSetVariableModeActionData" [
        NODE_FOR_FINDING_TOPMOST_SCREEN_ID 1 "node_for_finding_topmost_screen_id" 49 false;
        TARGET_VARIABLE_SET_KEY 2 "target_variable_set_key" -6 false;
        TARGET_VARIABLE_MODE_ID 3 "target_variable_mode_id" -6 false;
        TARGET_VARIABLE_SET_ID 4 "target_variable_set_id" 117 false;
    ] [];
    VideoStateChangeData VIDEO_STATE_CHANGE_DATA 409 2 "VideoStateChangeData" "Elixir.Figler.Schema.VideoStateChangeData" [
        TARGET_NODE_ID 1 "target_node_id" 49 false;
        IS_PLAYING 2 "is_playing" -1 false;
        IS_PLAYING_SOUND 3 "is_playing_sound" -1 false;
        CURRENT_TIMES 4 "current_times" -4 true;
        ACTION_TAKEN_TIMESTAMP 5 "action_taken_timestamp" -4 false;
    ] [];
    EmbeddedPrototypeData EMBEDDED_PROTOTYPE_DATA 410 2 "EmbeddedPrototypeData" "Elixir.Figler.Schema.EmbeddedPrototypeData" [
        NODE_ID 1 "node_id" 49 false;
        SESSION_ID 2 "session_id" -4 false;
    ] [];
    PresentedState PRESENTED_STATE 411 2 "PresentedState" "Elixir.Figler.Schema.PresentedState" [
        BASE_SCREEN_ID 1 "base_screen_id" 49 false;
        OVERLAYS 2 "overlays" 406 true;
    ] [];
    TransitionDirection TRANSITION_DIRECTION 412 0 "TransitionDirection" "Elixir.Figler.Schema.TransitionDirection" [] [
        FORWARD 0 "forward";
        REVERSE 1 "reverse";
    ];
    TopLevelPlaybackChange TOP_LEVEL_PLAYBACK_CHANGE 413 2 "TopLevelPlaybackChange" "Elixir.Figler.Schema.TopLevelPlaybackChange" [
        OLD_STATE 1 "old_state" 411 false;
        NEW_STATE 2 "new_state" 411 false;
        HOTSPOT_BLUEPRINT_ID 3 "hotspot_blueprint_id" 100 false;
        INTERACTION_ID 4 "interaction_id" 49 false;
        IS_HOTSPOT_IN_NEW_PRESENTED_STATE 5 "is_hotspot_in_new_presented_state" -1 false;
        DIRECTION 6 "direction" 412 false;
        INSTANCE_STABLE_PATH 7 "instance_stable_path" 100 false;
    ] [];
    InstanceStateChange INSTANCE_STATE_CHANGE 414 2 "InstanceStateChange" "Elixir.Figler.Schema.InstanceStateChange" [
        STATE_ID 1 "state_id" 49 false;
        INTERACTION_ID 2 "interaction_id" 49 false;
        HOTSPOT_STABLE_PATH 3 "hotspot_stable_path" 100 false;
        INSTANCE_STABLE_PATH 4 "instance_stable_path" 100 false;
        PHASE 5 "phase" 417 false;
    ] [];
    TextCursor TEXT_CURSOR 415 2 "TextCursor" "Elixir.Figler.Schema.TextCursor" [
        SELECTION_BOX 1 "selection_box" 52 false;
        CANVAS_GUID 2 "canvas_guid" 49 false;
        TEXT_NODE_GUID 3 "text_node_guid" 49 false;
    ] [];
    TextSelection TEXT_SELECTION 416 2 "TextSelection" "Elixir.Figler.Schema.TextSelection" [
        SELECTION_BOXES 1 "selection_boxes" 52 true;
        CANVAS_GUID 2 "canvas_guid" 49 false;
        TEXT_NODE_GUID 3 "text_node_guid" 49 false;
        TEXT_SELECTION_RANGE 4 "text_selection_range" 51 false;
        TEXT_NODE_OR_CONTAINING_IF_GUID 5 "text_node_or_containing_if_guid" 49 false;
        TABLE_CELL_ROW_ID 6 "table_cell_row_id" 49 false;
        TABLE_CELL_COL_ID 7 "table_cell_col_id" 49 false;
    ] [];
    PlaybackChangePhase PLAYBACK_CHANGE_PHASE 417 0 "PlaybackChangePhase" "Elixir.Figler.Schema.PlaybackChangePhase" [] [
        INITIATED 0 "initiated";
        ABORTED 1 "aborted";
        COMMITTED 2 "committed";
    ];
    PlaybackChangeKeyframe PLAYBACK_CHANGE_KEYFRAME 418 2 "PlaybackChangeKeyframe" "Elixir.Figler.Schema.PlaybackChangeKeyframe" [
        PHASE 1 "phase" 417 false;
        PROGRESS 2 "progress" -5 false;
        TIMESTAMP 3 "timestamp" -5 false;
    ] [];
    StateMapping STATE_MAPPING 419 2 "StateMapping" "Elixir.Figler.Schema.StateMapping" [
        STABLE_PATH 1 "stable_path" 100 false;
        LAST_TOP_LEVEL_CHANGE 2 "last_top_level_change" 413 false;
        LAST_TOP_LEVEL_CHANGE_STATUS 3 "last_top_level_change_status" 418 false;
        TIMESTAMP 4 "timestamp" -5 false;
    ] [];
    ScrollMapping SCROLL_MAPPING 420 2 "ScrollMapping" "Elixir.Figler.Schema.ScrollMapping" [
        BLUEPRINT_ID 1 "blueprint_id" 100 false;
        OVERLAY_INDEX 2 "overlay_index" -4 false;
        SCROLL_OFFSET 3 "scroll_offset" 51 false;
    ] [];
    PlaybackUpdate PLAYBACK_UPDATE 421 2 "PlaybackUpdate" "Elixir.Figler.Schema.PlaybackUpdate" [
        LAST_TOP_LEVEL_CHANGE 1 "last_top_level_change" 413 false;
        LAST_TOP_LEVEL_CHANGE_STATUS 2 "last_top_level_change_status" 418 false;
        SCROLL_MAPPINGS 3 "scroll_mappings" 420 true;
        TIMESTAMP 4 "timestamp" -5 false;
        POINTER_LOCATION 5 "pointer_location" 51 false;
        IS_TOP_LEVEL_FRAME_CHANGE 6 "is_top_level_frame_change" -1 false;
        STATE_MAPPINGS 7 "state_mappings" 419 true;
    ] [];
    ChatMessage CHAT_MESSAGE 422 2 "ChatMessage" "Elixir.Figler.Schema.ChatMessage" [
        TEXT 1 "text" -6 false;
        PREVIOUS_TEXT 2 "previous_text" -6 false;
    ] [];
    VoiceMetadata VOICE_METADATA 423 2 "VoiceMetadata" "Elixir.Figler.Schema.VoiceMetadata" [
        CONNECTED_CALL_ID 1 "connected_call_id" -6 false;
    ] [];
    AprilFunCursor APRIL_FUN_CURSOR 424 2 "AprilFunCursor" "Elixir.Figler.Schema.AprilFunCursor" [
        ID 1 "id" -6 false;
        TRAIL_ENABLED 2 "trail_enabled" -1 false;
    ] [];
    AprilFunFigPal APRIL_FUN_FIG_PAL 425 2 "AprilFunFigPal" "Elixir.Figler.Schema.AprilFunFigPal" [
        CUSTOMIZATION 1 "customization" -6 false;
        NAME 2 "name" -6 false;
    ] [];
    Heartbeat HEARTBEAT 426 0 "Heartbeat" "Elixir.Figler.Schema.Heartbeat" [] [
        FOREGROUND 0 "foreground";
        BACKGROUND 1 "background";
    ];
    SitesViewState SITES_VIEW_STATE 427 0 "SitesViewState" "Elixir.Figler.Schema.SitesViewState" [] [
        FILE 0 "file";
        CODE 1 "code";
        DAKOTA 2 "dakota";
        SETTINGS 3 "settings";
        INSERT 4 "insert";
        VARIABLES 5 "variables";
    ];
    DesignFullPageViewState DESIGN_FULL_PAGE_VIEW_STATE 428 0 "DesignFullPageViewState" "Elixir.Figler.Schema.DesignFullPageViewState" [] [
        NONE 0 "none";
        DESIGN_SYSTEM 1 "design_system";
        VARIABLES 2 "variables";
    ];
    AgentInfo AGENT_INFO 429 2 "AgentInfo" "Elixir.Figler.Schema.AgentInfo" [
        NAME 1 "name" -6 false;
        LOGO 2 "logo" -6 false;
        OAUTH_CLIENT_ID 3 "oauth_client_id" -6 false;
    ] [];
    UserChange USER_CHANGE 430 2 "UserChange" "Elixir.Figler.Schema.UserChange" [
        SESSION_ID 1 "session_id" -4 false;
        CONNECTED 2 "connected" -1 false;
        NAME 3 "name" -6 false;
        COLOR 4 "color" 50 false;
        IMAGE_URL 5 "image_url" -6 false;
        VIEWPORT 6 "viewport" 401 false;
        MOUSE 7 "mouse" 402 false;
        SELECTION 8 "selection" 49 true;
        OBSERVING 9 "observing" -4 true;
        DEVICE_NAME 10 "device_name" -6 false;
        RECENT_CLICKS 11 "recent_clicks" 403 true;
        SCROLL_POSITIONS 12 "scroll_positions" 404 true;
        TRIGGERED_OVERLAYS 13 "triggered_overlays" 405 true;
        USER_ID 14 "user_id" -6 false;
        LAST_TRIGGERED_HOTSPOT 15 "last_triggered_hotspot" 49 false;
        LAST_TRIGGERED_PROTOTYPE_INTERACTION_ID 16 "last_triggered_prototype_interaction_id" 49 false;
        TRIGGERED_OVERLAYS_DATA 17 "triggered_overlays_data" 406 true;
        PLAYBACK_UPDATES 18 "playback_updates" 421 true;
        CHAT_MESSAGE 19 "chat_message" 422 false;
        VOICE_METADATA 20 "voice_metadata" 423 false;
        CAN_WRITE 21 "can_write" -1 false;
        HIGH_FIVE_STATUS 22 "high_five_status" -1 false;
        INSTANCE_STATE_CHANGES 23 "instance_state_changes" 414 true;
        TEXT_CURSOR 24 "text_cursor" 415 false;
        TEXT_SELECTION 25 "text_selection" 416 false;
        CONNECTED_AT_TIME_S 26 "connected_at_time_s" -4 false;
        FOCUS_ON_TEXT_CURSOR 27 "focus_on_text_cursor" -1 false;
        HEARTBEAT 28 "heartbeat" 426 false;
        TRIGGERED_SET_VARIABLE_ACTION_DATA 29 "triggered_set_variable_action_data" 407 true;
        VIDEO_STATE_CHANGE_DATA 30 "video_state_change_data" 409 true;
        CLIENT_ID 31 "client_id" -6 false;
        FOCUSED_SLIDE_ID 32 "focused_slide_id" 49 false;
        TRIGGERED_SET_VARIABLE_MODE_ACTION_DATA 33 "triggered_set_variable_mode_action_data" 408 true;
        APRIL_FUN_CURSOR 34 "april_fun_cursor" 424 false;
        EMBEDDED_PROTOTYPE_DATA 35 "embedded_prototype_data" 410 true;
        ACTIVE_SLIDES_EMBEDDABLE_PROTOTYPE 36 "active_slides_embeddable_prototype" 49 false;
        ACTIVE_CODE_COMPONENT_ID 37 "active_code_component_id" 49 false;
        LAST_TRIGGERED_OBJECT_ANIMATION_INDEX 38 "last_triggered_object_animation_index" -4 false;
        APRIL_FUN_FIG_PAL 39 "april_fun_fig_pal" 425 false;
        COLLABORATIVE_TEXT_SELECTION 40 "collaborative_text_selection" 130 false;
        SITES_VIEW_STATE 41 "sites_view_state" 427 false;
        NODE_CHAT_EXCHANGES 42 "node_chat_exchanges" 569 true;
        ACTIVE_EMBEDDED_PROTOTYPES 43 "active_embedded_prototypes" 49 true;
        STABLE_SESSION_ID 44 "stable_session_id" -6 false;
        DESIGN_FULL_PAGE_VIEW_STATE 45 "design_full_page_view_state" 428 false;
        AGENT_INFO 46 "agent_info" 429 false;
    ] [];
    InteractiveSlideElementChange INTERACTIVE_SLIDE_ELEMENT_CHANGE 431 2 "InteractiveSlideElementChange" "Elixir.Figler.Schema.InteractiveSlideElementChange" [
        USER_ID 1 "user_id" -6 false;
        ANONYMOUS_USER_ID 2 "anonymous_user_id" -6 false;
        NODE_ID 3 "node_id" 49 false;
        RESPONSE_DATA 4 "response_data" -6 false;
    ] [];
    NodeStatusChange NODE_STATUS_CHANGE 432 2 "NodeStatusChange" "Elixir.Figler.Schema.NodeStatusChange" [
        NODE_IDS 1 "node_ids" 49 true;
        STATUS_INFO 2 "status_info" 221 false;
    ] [];
    BuzzApprovalAssetEntry BUZZ_APPROVAL_ASSET_ENTRY 433 2 "BuzzApprovalAssetEntry" "Elixir.Figler.Schema.BuzzApprovalAssetEntry" [
        ASSET_NODE_ID 1 "asset_node_id" 49 false;
        APPROVED 2 "approved" -1 false;
    ] [];
    BuzzApprovalChange BUZZ_APPROVAL_CHANGE 434 2 "BuzzApprovalChange" "Elixir.Figler.Schema.BuzzApprovalChange" [
        ASSET_ENTRIES 1 "asset_entries" 433 true;
        CANVAS_GRID_NODE_ID 2 "canvas_grid_node_id" 49 false;
        REQUEST_ID 3 "request_id" -6 false;
    ] [];
    SceneGraphQueryBehavior SCENE_GRAPH_QUERY_BEHAVIOR 435 0 "SceneGraphQueryBehavior" "Elixir.Figler.Schema.SceneGraphQueryBehavior" [] [
        DEFAULT 0 "default";
        CONTAINING_PAGE 1 "containing_page";
        PLUGIN 2 "plugin";
    ];
    SceneGraphQueryMode SCENE_GRAPH_QUERY_MODE 436 0 "SceneGraphQueryMode" "Elixir.Figler.Schema.SceneGraphQueryMode" [] [
        ADD 0 "add";
        SET 1 "set";
    ];
    SceneGraphQuery SCENE_GRAPH_QUERY 437 2 "SceneGraphQuery" "Elixir.Figler.Schema.SceneGraphQuery" [
        STARTING_NODE 1 "starting_node" 49 false;
        DEPTH 2 "depth" -4 false;
        BEHAVIOR 3 "behavior" 435 false;
    ] [];
    NodeChangesMetadata NODE_CHANGES_METADATA 438 2 "NodeChangesMetadata" "Elixir.Figler.Schema.NodeChangesMetadata" [
        BLOBS_FIELD_OFFSET 1 "blobs_field_offset" -4 false;
    ] [];
    CursorReaction CURSOR_REACTION 439 2 "CursorReaction" "Elixir.Figler.Schema.CursorReaction" [
        IMAGE_URL 1 "image_url" -6 false;
    ] [];
    TimerInfo TIMER_INFO 440 2 "TimerInfo" "Elixir.Figler.Schema.TimerInfo" [
        IS_PAUSED 1 "is_paused" -1 false;
        TIME_REMAINING_MS 2 "time_remaining_ms" -4 false;
        TOTAL_TIME_MS 3 "total_time_ms" -4 false;
        TIMER_ID 4 "timer_id" -4 false;
        SET_BY 5 "set_by" -6 false;
        SONG_ID 6 "song_id" -4 false;
        LAST_RECEIVED_SONG_TIMESTAMP_MS 7 "last_received_song_timestamp_ms" -4 false;
        SONG_UUID 8 "song_uuid" -6 false;
    ] [];
    MusicInfo MUSIC_INFO 441 2 "MusicInfo" "Elixir.Figler.Schema.MusicInfo" [
        IS_PAUSED 1 "is_paused" -1 false;
        MESSAGE_ID 2 "message_id" -4 false;
        SONG_ID 3 "song_id" -6 false;
        LAST_RECEIVED_SONG_TIMESTAMP_MS 4 "last_received_song_timestamp_ms" -4 false;
        IS_STOPPED 5 "is_stopped" -1 false;
    ] [];
    PresenterNomination PRESENTER_NOMINATION 442 2 "PresenterNomination" "Elixir.Figler.Schema.PresenterNomination" [
        SESSION_ID 1 "session_id" -4 false;
        IS_CANCELLED 2 "is_cancelled" -1 false;
    ] [];
    PresenterInfo PRESENTER_INFO 443 2 "PresenterInfo" "Elixir.Figler.Schema.PresenterInfo" [
        SESSION_ID 1 "session_id" -4 false;
        NOMINATION 2 "nomination" 442 false;
        IS_RECONNECTED 3 "is_reconnected" -1 false;
    ] [];
    ClientBroadcast CLIENT_BROADCAST 444 2 "ClientBroadcast" "Elixir.Figler.Schema.ClientBroadcast" [
        SESSION_ID 1 "session_id" -4 false;
        CURSOR_REACTION 2 "cursor_reaction" 439 false;
        TIMER 3 "timer" 440 false;
        PRESENTER 4 "presenter" 443 false;
        PROTOTYPE_PRESENTER 5 "prototype_presenter" 443 false;
        MUSIC 6 "music" 441 false;
    ] [];
    PasteAssetType PASTE_ASSET_TYPE 445 0 "PasteAssetType" "Elixir.Figler.Schema.PasteAssetType" [] [
        UNKNOWN 0 "unknown";
        VARIABLE 1 "variable";
        STYLE_PROPERTIES 2 "style_properties";
        STYLE_PROPERTIES_FILL 3 "style_properties_fill";
        STYLE_PROPERTIES_STROKE 4 "style_properties_stroke";
        STYLE_PROPERTIES_EFFECT 5 "style_properties_effect";
    ];
    Message MESSAGE 446 2 "Message" "Elixir.Figler.Schema.Message" [
        TYPE 1 "type" 0 false;
        SESSION_ID 2 "session_id" -4 false;
        ACK_ID 3 "ack_id" -4 false;
        NODE_CHANGES 4 "node_changes" 228 true;
        USER_CHANGES 5 "user_changes" 430 true;
        BLOBS 6 "blobs" 76 true;
        SIGNAL_NAME 7 "signal_name" -6 false;
        ACCESS 8 "access" 2 false;
        STYLE_SET_NAME 9 "style_set_name" -6 false;
        STYLE_SET_TYPE 10 "style_set_type" 31 false;
        STYLE_SET_CONTENT_TYPE 11 "style_set_content_type" 32 false;
        PASTE_ID 12 "paste_id" -3 false;
        PASTE_OFFSET 13 "paste_offset" 51 false;
        PASTE_FILE_KEY 14 "paste_file_key" -6 false;
        SIGNAL_PAYLOAD 15 "signal_payload" -6 false;
        SCENE_GRAPH_QUERIES 16 "scene_graph_queries" 437 true;
        NODE_CHANGES_METADATA 17 "node_changes_metadata" 438 false;
        FILE_VERSION 18 "file_version" -4 false;
        PASTE_IS_PARTIALLY_OUTSIDE_ENCLOSING_FRAME 19 "paste_is_partially_outside_enclosing_frame" -1 false;
        PASTE_PAGE_ID 20 "paste_page_id" 49 false;
        IS_CUT 21 "is_cut" -1 false;
        LOCAL_UNDO_STACK 22 "local_undo_stack" 446 true;
        LOCAL_REDO_STACK 23 "local_redo_stack" 446 true;
        BROADCASTS 24 "broadcasts" 444 true;
        RECONNECT_SEQUENCE_NUMBER 25 "reconnect_sequence_number" -4 false;
        PASTE_BRANCH_SOURCE_FILE_KEY 26 "paste_branch_source_file_key" -6 false;
        PASTE_EDITOR_TYPE 27 "paste_editor_type" 217 false;
        POST_SYNC_ACTIONS 28 "post_sync_actions" -6 false;
        PUBLISHED_ASSET_GUIDS 29 "published_asset_guids" 49 true;
        BLOB_BASE_INDEX 30 "blob_base_index" -4 false;
        DIRTY_FROM_INITIAL_LOAD 31 "dirty_from_initial_load" -1 false;
        INTERACTIVE_SLIDE_ELEMENT_CHANGE 32 "interactive_slide_element_change" 431 false;
        CLIPBOARD_SELECTION_REGIONS 33 "clipboard_selection_regions" 535 true;
        ENCODED_OFFSETS_INDEX 34 "encoded_offsets_index" 447 false;
        HAS_REPEATING_CONTENT 35 "has_repeating_content" -1 false;
        NODE_STATUS_CHANGE 36 "node_status_change" 432 false;
        IS_RETRANSMISSION 37 "is_retransmission" -1 false;
        SENT_TIMESTAMP 38 "sent_timestamp" -8 false;
        ANNOTATION_CATEGORIES 39 "annotation_categories" 207 true;
        CLIENT_RENDERED_METADATA 40 "client_rendered_metadata" 559 false;
        PASTE_ASSET_TYPE 41 "paste_asset_type" 445 false;
        STABLE_SESSION_ID 42 "stable_session_id" -6 false;
        OBJECT_ANIMATIONS 43 "object_animations" 301 false;
        BUZZ_APPROVAL_CHANGE 44 "buzz_approval_change" 434 false;
        SCENE_GRAPH_QUERY_MODE 45 "scene_graph_query_mode" 436 false;
    ] [];
    EncodedOffsetsIndex ENCODED_OFFSETS_INDEX 447 2 "EncodedOffsetsIndex" "Elixir.Figler.Schema.EncodedOffsetsIndex" [
        NODE_CHANGES_FIELD_OFFSET 1 "node_changes_field_offset" -4 false;
        NODE_CHANGES_FIELD_LENGTH 2 "node_changes_field_length" -4 false;
        BLOBS_FIELD_OFFSET 3 "blobs_field_offset" -4 false;
        NODE_CHANGE_OFFSETS 4 "node_change_offsets" 448 true;
    ] [];
    GuidAndEncodedOffset GUID_AND_ENCODED_OFFSET 448 1 "GUIDAndEncodedOffset" "Elixir.Figler.Schema.GUIDAndEncodedOffset" [
        GUID 1 "guid" 49 false;
        OFFSET 2 "offset" -4 false;
    ] [];
    RichMediaType RICH_MEDIA_TYPE 449 0 "RichMediaType" "Elixir.Figler.Schema.RichMediaType" [] [
        ANIMATED_IMAGE 0 "animated_image";
        VIDEO 1 "video";
    ];
    RichMediaData RICH_MEDIA_DATA 450 2 "RichMediaData" "Elixir.Figler.Schema.RichMediaData" [
        MEDIA_HASH 1 "media_hash" -6 false;
        RICH_MEDIA_TYPE 2 "rich_media_type" 449 false;
    ] [];
    VariableDataType VARIABLE_DATA_TYPE 451 0 "VariableDataType" "Elixir.Figler.Schema.VariableDataType" [] [
        BOOLEAN 0 "boolean";
        FLOAT 1 "float";
        STRING 2 "string";
        ALIAS 3 "alias";
        COLOR 4 "color";
        EXPRESSION 5 "expression";
        MAP 6 "map";
        SYMBOL_ID 7 "symbol_id";
        FONT_STYLE 8 "font_style";
        TEXT_DATA 9 "text_data";
        INVALID 10 "invalid";
        NODE_FIELD_ALIAS 11 "node_field_alias";
        CMS_ALIAS 12 "cms_alias";
        PROP_REF 13 "prop_ref";
        IMAGE 14 "image";
        MANAGED_STRING_ALIAS 15 "managed_string_alias";
        LINK 16 "link";
        JS_RUNTIME_ALIAS 17 "js_runtime_alias";
        SLOT_CONTENT_ID 18 "slot_content_id";
        DATE 19 "date";
        KEYFRAME_TRACK_ID 20 "keyframe_track_id";
        KEYFRAME_TRACK_PARAMETER_DATA 21 "keyframe_track_parameter_data";
        EASING 22 "easing";
        TIMING 23 "timing";
        VECTOR 24 "vector";
        COLOR_ARRAY 25 "color_array";
        LINE 26 "line";
        CIRCLE 27 "circle";
        ROTATION_3_D 28 "rotation_3_d";
        CIRCLE_POINT 29 "circle_point";
        GRADIENT 30 "gradient";
        COLOR_POINT 31 "color_point";
    ];
    VariableResolvedDataType VARIABLE_RESOLVED_DATA_TYPE 452 0 "VariableResolvedDataType" "Elixir.Figler.Schema.VariableResolvedDataType" [] [
        BOOLEAN 0 "boolean";
        FLOAT 1 "float";
        STRING 2 "string";
        COLOR 4 "color";
        MAP 5 "map";
        SYMBOL_ID 6 "symbol_id";
        FONT_STYLE 7 "font_style";
        TEXT_DATA 8 "text_data";
        IMAGE 9 "image";
        LINK 10 "link";
        JS_RUNTIME_ALIAS 11 "js_runtime_alias";
        SLOT_CONTENT_ID 12 "slot_content_id";
        KEYFRAME_TRACK_ID 13 "keyframe_track_id";
        KEYFRAME_TRACK_PARAMETER_DATA 14 "keyframe_track_parameter_data";
        EASING 15 "easing";
        TIMING 16 "timing";
        VECTOR 17 "vector";
        COLOR_ARRAY 18 "color_array";
        LINE 19 "line";
        CIRCLE 20 "circle";
        ROTATION_3_D 21 "rotation_3_d";
        CIRCLE_POINT 22 "circle_point";
        GRADIENT 23 "gradient";
        COLOR_POINT 24 "color_point";
    ];
    VariableAnyValue VARIABLE_ANY_VALUE 453 2 "VariableAnyValue" "Elixir.Figler.Schema.VariableAnyValue" [
        BOOL_VALUE 1 "bool_value" -1 false;
        TEXT_VALUE 2 "text_value" -6 false;
        FLOAT_VALUE 3 "float_value" -5 false;
        ALIAS 4 "alias" 115 false;
        COLOR_VALUE 5 "color_value" 50 false;
        EXPRESSION_VALUE 6 "expression_value" 455 false;
        MAP_VALUE 7 "map_value" 457 false;
        SYMBOL_ID_VALUE 8 "symbol_id_value" 114 false;
        FONT_STYLE_VALUE 9 "font_style_value" 459 false;
        TEXT_DATA_VALUE 10 "text_data_value" 90 false;
        NODE_FIELD_ALIAS_VALUE 11 "node_field_alias_value" 463 false;
        CMS_ALIAS_VALUE 12 "cms_alias_value" 465 false;
        PROP_REF_VALUE 13 "prop_ref_value" 467 false;
        IMAGE_VALUE 14 "image_value" 460 false;
        MANAGED_STRING_ALIAS_VALUE 15 "managed_string_alias_value" 471 false;
        LINK_VALUE 16 "link_value" 394 false;
        JS_RUNTIME_ALIAS_VALUE 17 "js_runtime_alias_value" 466 false;
        SLOT_CONTENT_ID_VALUE 18 "slot_content_id_value" 470 false;
        KEYFRAME_TRACK_ID_VALUE 19 "keyframe_track_id_value" 472 false;
        KEYFRAME_TRACK_PARAMETER_VALUE 20 "keyframe_track_parameter_value" 490 false;
        EASING_VALUE 21 "easing_value" 501 false;
        VECTOR_VALUE 22 "vector_value" 51 false;
        COLOR_ARRAY_VALUE 23 "color_array_value" 458 false;
        LINE_VALUE 24 "line_value" 340 false;
        CIRCLE_VALUE 25 "circle_value" 342 false;
        ROTATION3_D_VALUE 26 "rotation3_d_value" 344 false;
        CIRCLE_POINT_VALUE 27 "circle_point_value" 346 false;
        GRADIENT_VALUE 28 "gradient_value" 350 false;
        COLOR_POINT_VALUE 29 "color_point_value" 348 false;
    ] [];
    ExpressionFunction EXPRESSION_FUNCTION 454 0 "ExpressionFunction" "Elixir.Figler.Schema.ExpressionFunction" [] [
        ADDITION 0 "addition";
        SUBTRACTION 1 "subtraction";
        RESOLVE_VARIANT 2 "resolve_variant";
        MULTIPLY 3 "multiply";
        DIVIDE 4 "divide";
        EQUALS 5 "equals";
        NOT_EQUAL 6 "not_equal";
        LESS_THAN 7 "less_than";
        LESS_THAN_OR_EQUAL 8 "less_than_or_equal";
        GREATER_THAN 9 "greater_than";
        GREATER_THAN_OR_EQUAL 10 "greater_than_or_equal";
        AND 11 "and";
        OR 12 "or";
        NOT 13 "not";
        STRINGIFY 14 "stringify";
        TERNARY 15 "ternary";
        VAR_MODE_LOOKUP 16 "var_mode_lookup";
        NEGATE 17 "negate";
        IS_TRUTHY 18 "is_truthy";
        KEYFRAME 19 "keyframe";
        COMPOSE_COLOR 20 "compose_color";
    ];
    Expression EXPRESSION 455 2 "Expression" "Elixir.Figler.Schema.Expression" [
        EXPRESSION_FUNCTION 1 "expression_function" 454 false;
        EXPRESSION_ARGUMENTS 2 "expression_arguments" 477 true;
    ] [];
    VariableMapValue VARIABLE_MAP_VALUE 456 2 "VariableMapValue" "Elixir.Figler.Schema.VariableMapValue" [
        KEY 1 "key" -6 false;
        VALUE 2 "value" 477 false;
        GUID_KEY 3 "guid_key" 49 false;
    ] [];
    VariableMap VARIABLE_MAP 457 2 "VariableMap" "Elixir.Figler.Schema.VariableMap" [
        VALUES 1 "values" 456 true;
    ] [];
    ColorArray COLOR_ARRAY 458 2 "ColorArray" "Elixir.Figler.Schema.ColorArray" [
        COLORS 1 "colors" 477 true;
    ] [];
    VariableFontStyle VARIABLE_FONT_STYLE 459 2 "VariableFontStyle" "Elixir.Figler.Schema.VariableFontStyle" [
        AS_STRING 1 "as_string" 477 false;
        AS_FLOAT 2 "as_float" 477 false;
        AS_VARIATIONS 3 "as_variations" 477 false;
    ] [];
    ImageParameterValue IMAGE_PARAMETER_VALUE 460 2 "ImageParameterValue" "Elixir.Figler.Schema.ImageParameterValue" [
        IMAGE 1 "image" 77 false;
        IMAGE_THUMBNAIL 2 "image_thumbnail" 77 false;
        ALT_TEXT 3 "alt_text" -6 false;
        ORIGINAL_IMAGE_HEIGHT 4 "original_image_height" -4 false;
        ORIGINAL_IMAGE_WIDTH 5 "original_image_width" -4 false;
        ANIMATED_IMAGE 6 "animated_image" 77 false;
        ANIMATION_FRAME 7 "animation_frame" -4 false;
    ] [];
    ThumbnailInfo THUMBNAIL_INFO 461 2 "ThumbnailInfo" "Elixir.Figler.Schema.ThumbnailInfo" [
        NODE_ID 1 "node_id" 49 false;
        THUMBNAIL_VERSION 2 "thumbnail_version" -6 false;
    ] [];
    AiCanvasPrompt AI_CANVAS_PROMPT 462 2 "AiCanvasPrompt" "Elixir.Figler.Schema.AiCanvasPrompt" [
        USER_PROMPT 1 "user_prompt" -6 false;
        AUTHOR_ID 2 "author_id" -6 false;
        PARENT_NODE_IDS 3 "parent_node_ids" 49 true;
    ] [];
    NodeFieldAlias NODE_FIELD_ALIAS 463 2 "NodeFieldAlias" "Elixir.Figler.Schema.NodeFieldAlias" [
        STABLE_PATH_TO_NODE 1 "stable_path_to_node" 100 false;
        NODE_FIELD 2 "node_field" 464 false;
        INDEX_OR_KEY 3 "index_or_key" -6 false;
    ] [];
    NodeFieldAliasType NODE_FIELD_ALIAS_TYPE 464 0 "NodeFieldAliasType" "Elixir.Figler.Schema.NodeFieldAliasType" [] [
        MISSING 0 "missing";
        COMPONENT_PROP_ASSIGNMENTS 1 "component_prop_assignments";
    ];
    CmsAlias CMS_ALIAS 465 2 "CMSAlias" "Elixir.Figler.Schema.CMSAlias" [
        COLLECTION_ID 1 "collection_id" -6 false;
        ITEM_ID 2 "item_id" -6 false;
        FIELD_ID 3 "field_id" -6 false;
        TYPE 4 "type" 451 false;
    ] [];
    JsRuntimeAlias JS_RUNTIME_ALIAS 466 2 "JsRuntimeAlias" "Elixir.Figler.Schema.JsRuntimeAlias" [
        LOOKUP_KEY 1 "lookup_key" -6 false;
    ] [];
    PropRefValue PROP_REF_VALUE 467 2 "PropRefValue" "Elixir.Figler.Schema.PropRefValue" [
        DEF_ID 1 "def_id" 49 false;
    ] [];
    ManagedStringId MANAGED_STRING_ID 468 2 "ManagedStringId" "Elixir.Figler.Schema.ManagedStringId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    ManagedStringPlaceholderMapEntry MANAGED_STRING_PLACEHOLDER_MAP_ENTRY 469 2 "ManagedStringPlaceholderMapEntry" "Elixir.Figler.Schema.ManagedStringPlaceholderMapEntry" [
        KEY 1 "key" -6 false;
        VALUE 2 "value" -6 false;
    ] [];
    SlotContentId SLOT_CONTENT_ID 470 2 "SlotContentId" "Elixir.Figler.Schema.SlotContentId" [
        GUID 1 "guid" 49 false;
    ] [];
    ManagedStringAlias MANAGED_STRING_ALIAS 471 2 "ManagedStringAlias" "Elixir.Figler.Schema.ManagedStringAlias" [
        MANAGED_STRING_ID 1 "managed_string_id" 468 false;
        PLACEHOLDER_VALUES 2 "placeholder_values" 469 true;
    ] [];
    KeyframeTrackId KEYFRAME_TRACK_ID 472 2 "KeyframeTrackId" "Elixir.Figler.Schema.KeyframeTrackId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    AnimationPresetId ANIMATION_PRESET_ID 473 2 "AnimationPresetId" "Elixir.Figler.Schema.AnimationPresetId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    ToolId TOOL_ID 474 2 "ToolId" "Elixir.Figler.Schema.ToolId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    CustomEffectId CUSTOM_EFFECT_ID 475 2 "CustomEffectId" "Elixir.Figler.Schema.CustomEffectId" [
        GUID 1 "guid" 49 false;
        ASSET_REF 2 "asset_ref" 110 false;
    ] [];
    TrssTransform2D TRSS_TRANSFORM2_D 476 2 "TRSSTransform2D" "Elixir.Figler.Schema.TRSSTransform2D" [
        TRANSLATION 1 "translation" 51 false;
        ROTATION 2 "rotation" -5 false;
        SCALE 3 "scale" 51 false;
        SHEAR_X 4 "shear_x" -5 false;
    ] [];
    VariableData VARIABLE_DATA 477 2 "VariableData" "Elixir.Figler.Schema.VariableData" [
        VALUE 1 "value" 453 false;
        DATA_TYPE 2 "data_type" 451 false;
        RESOLVED_DATA_TYPE 3 "resolved_data_type" 452 false;
    ] [];
    VariableSetMode VARIABLE_SET_MODE 478 2 "VariableSetMode" "Elixir.Figler.Schema.VariableSetMode" [
        ID 1 "id" 49 false;
        NAME 2 "name" -6 false;
        SORT_POSITION 3 "sort_position" -6 false;
        PARENT_VARIABLE_SET_ID 4 "parent_variable_set_id" 117 false;
        PARENT_MODE_ID 5 "parent_mode_id" 49 false;
    ] [];
    VariableDataValues VARIABLE_DATA_VALUES 479 2 "VariableDataValues" "Elixir.Figler.Schema.VariableDataValues" [
        ENTRIES 1 "entries" 480 true;
    ] [];
    VariableDataValuesEntry VARIABLE_DATA_VALUES_ENTRY 480 2 "VariableDataValuesEntry" "Elixir.Figler.Schema.VariableDataValuesEntry" [
        MODE_ID 1 "mode_id" 49 false;
        VARIABLE_DATA 2 "variable_data" 477 false;
    ] [];
    VariableScope VARIABLE_SCOPE 481 0 "VariableScope" "Elixir.Figler.Schema.VariableScope" [] [
        ALL_SCOPES 0 "all_scopes";
        TEXT_CONTENT 1 "text_content";
        CORNER_RADIUS 2 "corner_radius";
        WIDTH_HEIGHT 3 "width_height";
        GAP 4 "gap";
        ALL_FILLS 5 "all_fills";
        FRAME_FILL 6 "frame_fill";
        SHAPE_FILL 7 "shape_fill";
        TEXT_FILL 8 "text_fill";
        STROKE 9 "stroke";
        STROKE_FLOAT 10 "stroke_float";
        EFFECT_FLOAT 11 "effect_float";
        EFFECT_COLOR 12 "effect_color";
        OPACITY 13 "opacity";
        FONT_STYLE 14 "font_style";
        FONT_FAMILY 15 "font_family";
        FONT_SIZE 16 "font_size";
        LINE_HEIGHT 17 "line_height";
        LETTER_SPACING 18 "letter_spacing";
        PARAGRAPH_SPACING 19 "paragraph_spacing";
        PARAGRAPH_INDENT 20 "paragraph_indent";
        FONT_VARIATIONS 21 "font_variations";
        TRANSFORM 22 "transform";
    ];
    KeyframeAnyValue KEYFRAME_ANY_VALUE 482 2 "KeyframeAnyValue" "Elixir.Figler.Schema.KeyframeAnyValue" [
        FLOAT_VALUE 1 "float_value" -5 false;
        COLOR_VALUE 2 "color_value" 50 false;
        TEXT_DATA_VALUE 3 "text_data_value" 90 false;
        VECTOR_VALUE 4 "vector_value" 51 false;
    ] [];
    KeyframeValueType KEYFRAME_VALUE_TYPE 483 0 "KeyframeValueType" "Elixir.Figler.Schema.KeyframeValueType" [] [
        FLOAT 0 "float";
        INVALID 1 "invalid";
        COLOR 2 "color";
        TEXT_DATA 3 "text_data";
        VECTOR 4 "vector";
    ];
    KeyframeValueData KEYFRAME_VALUE_DATA 484 2 "KeyframeValueData" "Elixir.Figler.Schema.KeyframeValueData" [
        VALUE 1 "value" 482 false;
        VALUE_TYPE 2 "value_type" 483 false;
    ] [];
    KeyframeTrackParameterType KEYFRAME_TRACK_PARAMETER_TYPE 485 0 "KeyframeTrackParameterType" "Elixir.Figler.Schema.KeyframeTrackParameterType" [] [
        INVALID 0 "invalid";
        MANUAL 1 "manual";
        ANIMATION_PRESET 2 "animation_preset";
    ];
    ManualKeyframeTrackParameter MANUAL_KEYFRAME_TRACK_PARAMETER 486 2 "ManualKeyframeTrackParameter" "Elixir.Figler.Schema.ManualKeyframeTrackParameter" [
        KEYFRAME_TRACK_ID 1 "keyframe_track_id" 472 false;
        TIMELINE_DEF_ID 2 "timeline_def_id" 49 false;
    ] [];
    AnimationPresetKeyframeTrackParameter ANIMATION_PRESET_KEYFRAME_TRACK_PARAMETER 487 2 "AnimationPresetKeyframeTrackParameter" "Elixir.Figler.Schema.AnimationPresetKeyframeTrackParameter" [
        ANIMATION_PRESET_ID 1 "animation_preset_id" 473 false;
        KEYFRAME_TRACK_ID 2 "keyframe_track_id" 472 false;
        TIMELINE_DEF_ID 3 "timeline_def_id" 49 false;
    ] [];
    KeyframeTrackAnyParameter KEYFRAME_TRACK_ANY_PARAMETER 488 2 "KeyframeTrackAnyParameter" "Elixir.Figler.Schema.KeyframeTrackAnyParameter" [
        MANUAL 1 "manual" 486 false;
        ANIMATION_PRESET 2 "animation_preset" 487 false;
        ANIMATION_STYLE_BINDING_ID 3 "animation_style_binding_id" 49 false;
    ] [];
    KeyframeTrackParameter KEYFRAME_TRACK_PARAMETER 489 2 "KeyframeTrackParameter" "Elixir.Figler.Schema.KeyframeTrackParameter" [
        VALUE 1 "value" 488 false;
        TYPE 2 "type" 485 false;
    ] [];
    KeyframeTrackParameterValue KEYFRAME_TRACK_PARAMETER_VALUE 490 2 "KeyframeTrackParameterValue" "Elixir.Figler.Schema.KeyframeTrackParameterValue" [
        PARAMETERS 1 "parameters" 489 true;
    ] [];
    AnimationPresets ANIMATION_PRESETS 491 2 "AnimationPresets" "Elixir.Figler.Schema.AnimationPresets" [
        PRESETS 1 "presets" 492 true;
    ] [];
    AnimationPresetData ANIMATION_PRESET_DATA 492 2 "AnimationPresetData" "Elixir.Figler.Schema.AnimationPresetData" [
        ANIMATION_PRESET_ID 1 "animation_preset_id" 473 false;
        TIMELINE_DEF_ID 2 "timeline_def_id" 49 false;
    ] [];
    StyleAnimation STYLE_ANIMATION 493 2 "StyleAnimation" "Elixir.Figler.Schema.StyleAnimation" [
        ANIMATION_PRESET_ID 1 "animation_preset_id" 473 false;
    ] [];
    StyleIdForAnimation STYLE_ID_FOR_ANIMATION 494 2 "StyleIdForAnimation" "Elixir.Figler.Schema.StyleIdForAnimation" [
        ID 1 "id" 49 false;
        TIMELINE_DEF_ID 2 "timeline_def_id" 49 false;
        ANIMATION_STYLE_ID 3 "animation_style_id" 113 false;
        TIMELINE_OFFSET 4 "timeline_offset" -7 false;
    ] [];
    Tools TOOLS 495 2 "Tools" "Elixir.Figler.Schema.Tools" [
        TOOLS 1 "tools" 496 true;
    ] [];
    ToolData TOOL_DATA 496 2 "ToolData" "Elixir.Figler.Schema.ToolData" [
        TOOL_ID 1 "tool_id" 474 false;
        BACKING_CODE_COMPONENT_ID 2 "backing_code_component_id" 121 false;
        COMPONENT_PROP_ASSIGNMENTS 3 "component_prop_assignments" 322 true;
    ] [];
    CustomEffects CUSTOM_EFFECTS 497 2 "CustomEffects" "Elixir.Figler.Schema.CustomEffects" [
        CUSTOM_EFFECTS 1 "custom_effects" 498 true;
    ] [];
    CustomEffectData CUSTOM_EFFECT_DATA 498 2 "CustomEffectData" "Elixir.Figler.Schema.CustomEffectData" [
        CUSTOM_EFFECT_ID 1 "custom_effect_id" 475 false;
    ] [];
    SpringParams SPRING_PARAMS 499 2 "SpringParams" "Elixir.Figler.Schema.SpringParams" [
        STIFFNESS 1 "stiffness" -5 false;
        DAMPING 2 "damping" -5 false;
        MASS 3 "mass" -5 false;
    ] [];
    TransitionEasingAnyValue TRANSITION_EASING_ANY_VALUE 500 2 "TransitionEasingAnyValue" "Elixir.Figler.Schema.TransitionEasingAnyValue" [
        SPRING_EASING 1 "spring_easing" 499 false;
        BEZIER_EASING 2 "bezier_easing" 583 false;
    ] [];
    EasingData EASING_DATA 501 2 "EasingData" "Elixir.Figler.Schema.EasingData" [
        EASING_TYPE 1 "easing_type" 46 false;
        EASING_VALUE 2 "easing_value" 500 false;
    ] [];
    TransitionOverride TRANSITION_OVERRIDE 502 2 "TransitionOverride" "Elixir.Figler.Schema.TransitionOverride" [
        ID 1 "id" 49 false;
        DURATION 2 "duration" -5 false;
        DURATION_VAR 3 "duration_var" 477 false;
        DELAY 4 "delay" -5 false;
        DELAY_VAR 5 "delay_var" 477 false;
        EASING 6 "easing" 501 false;
        EASING_VAR 7 "easing_var" 477 false;
        CREATED_AT_MS 8 "created_at_ms" -8 false;
        INTERACTION_I_DS 9 "interaction_i_ds" 49 true;
        DISABLED 10 "disabled" -1 false;
    ] [];
    TransitionOverrideData TRANSITION_OVERRIDE_DATA 503 2 "TransitionOverrideData" "Elixir.Figler.Schema.TransitionOverrideData" [
        ALL 1 "all" 502 true;
        PROPERTY_OVERRIDES 2 "property_overrides" 509 false;
    ] [];
    TransitionOverrideProp TRANSITION_OVERRIDE_PROP 504 0 "TransitionOverrideProp" "Elixir.Figler.Schema.TransitionOverrideProp" [] [
        ALL 0 "all";
        OPACITY 1 "opacity";
        TRANSLATION 2 "translation";
        ROTATION 3 "rotation";
        SCALE 4 "scale";
    ];
    TransitionOverrideBindingTopLevelField TRANSITION_OVERRIDE_BINDING_TOP_LEVEL_FIELD 505 0 "TransitionOverrideBindingTopLevelField" "Elixir.Figler.Schema.TransitionOverrideBindingTopLevelField" [] [
        MISSING 0 "missing";
        PARAMETER_CONSUMPTION_MAP 1 "parameter_consumption_map";
        EFFECT_DATA 2 "effect_data";
        FILL_PAINT_DATA 3 "fill_paint_data";
        STROKE_PAINT_DATA 4 "stroke_paint_data";
    ];
    TransitionOverrideBindingLocation TRANSITION_OVERRIDE_BINDING_LOCATION 506 2 "TransitionOverrideBindingLocation" "Elixir.Figler.Schema.TransitionOverrideBindingLocation" [
        TOP_LEVEL_FIELD 1 "top_level_field" 505 false;
        PARAMETER_FIELD_VALUE 2 "parameter_field_value" -3 false;
        INDEX 3 "index" -3 false;
        EFFECT_PARAMETRIZED_FIELD_VALUE 4 "effect_parametrized_field_value" -3 false;
    ] [];
    KeyframeBindingEffectParametrizedField KEYFRAME_BINDING_EFFECT_PARAMETRIZED_FIELD 507 0 "KeyframeBindingEffectParametrizedField" "Elixir.Figler.Schema.KeyframeBindingEffectParametrizedField" [] [
        MISSING 0 "missing";
        OFFSET_X 1 "offset_x";
        OFFSET_Y 2 "offset_y";
        RADIUS 3 "radius";
        SPREAD 4 "spread";
        COLOR 5 "color";
        REFRACTION_RADIUS 6 "refraction_radius";
        SPECULAR_ANGLE 7 "specular_angle";
        SPECULAR_INTENSITY 8 "specular_intensity";
        CHROMATIC_ABERRATION 9 "chromatic_aberration";
        SPLAY 10 "splay";
        REFRACTION_INTENSITY 11 "refraction_intensity";
        START_RADIUS 12 "start_radius";
        START_OFFSET_X 13 "start_offset_x";
        START_OFFSET_Y 14 "start_offset_y";
        END_OFFSET_X 15 "end_offset_x";
        END_OFFSET_Y 16 "end_offset_y";
        NOISE_SIZE_X 17 "noise_size_x";
        NOISE_SIZE_Y 18 "noise_size_y";
        DENSITY 19 "density";
        EFFECT_OPACITY 20 "effect_opacity";
        SECONDARY_COLOR 21 "secondary_color";
    ];
    NodeContentsKeyframeBindingLocation NODE_CONTENTS_KEYFRAME_BINDING_LOCATION 508 2 "NodeContentsKeyframeBindingLocation" "Elixir.Figler.Schema.NodeContentsKeyframeBindingLocation" [
        TOP_LEVEL_FIELD 1 "top_level_field" 505 false;
        PARAMETER_FIELD_VALUE 2 "parameter_field_value" 288 false;
        INDEX 3 "index" -3 false;
        EFFECT_PARAMETRIZED_FIELD_VALUE 4 "effect_parametrized_field_value" 507 false;
    ] [];
    TransitionOverridePropMap TRANSITION_OVERRIDE_PROP_MAP 509 2 "TransitionOverridePropMap" "Elixir.Figler.Schema.TransitionOverridePropMap" [
        ENTRIES 1 "entries" 510 true;
    ] [];
    TransitionOverridePropMapEntry TRANSITION_OVERRIDE_PROP_MAP_ENTRY 510 2 "TransitionOverridePropMapEntry" "Elixir.Figler.Schema.TransitionOverridePropMapEntry" [
        PROP 1 "prop" 504 false;
        OVERRIDES 2 "overrides" 502 true;
        BINDING_LOCATION 3 "binding_location" 506 false;
        NODE_CONTENTS_BINDING_LOCATION 4 "node_contents_binding_location" 508 false;
    ] [];
    CodeSyntaxPlatform CODE_SYNTAX_PLATFORM 511 0 "CodeSyntaxPlatform" "Elixir.Figler.Schema.CodeSyntaxPlatform" [] [
        WEB 0 "web";
        ANDROID 1 "android";
        I_OS 2 "i_os";
    ];
    OptionalVector OPTIONAL_VECTOR 512 2 "OptionalVector" "Elixir.Figler.Schema.OptionalVector" [
        VALUE 1 "value" 51 false;
    ] [];
    HtmlTag HTML_TAG 513 0 "HTMLTag" "Elixir.Figler.Schema.HTMLTag" [] [
        AUTO 0 "auto";
        ARTICLE 1 "article";
        SECTION 2 "section";
        NAV 3 "nav";
        ASIDE 4 "aside";
        H1 5 "h1";
        H2 6 "h2";
        H3 7 "h3";
        H4 8 "h4";
        H5 9 "h5";
        H6 10 "h6";
        HGROUP 11 "hgroup";
        HEADER 12 "header";
        FOOTER 13 "footer";
        ADDRESS 14 "address";
        P 15 "p";
        HR 16 "hr";
        PRE 17 "pre";
        BLOCKQUOTE 18 "blockquote";
        OL 19 "ol";
        UL 20 "ul";
        MENU 21 "menu";
        LI 22 "li";
        DL 23 "dl";
        DT 24 "dt";
        DD 25 "dd";
        FIGURE 26 "figure";
        FIGCAPTION 27 "figcaption";
        MAIN 28 "main";
        DIV 29 "div";
        A 30 "a";
        EM 31 "em";
        STRONG 32 "strong";
        SMALL 33 "small";
        S 34 "s";
        CITE 35 "cite";
        Q 36 "q";
        DFN 37 "dfn";
        ABBR 38 "abbr";
        RUBY 39 "ruby";
        RT 40 "rt";
        RP 41 "rp";
        DATA 42 "data";
        TIME 43 "time";
        CODE 44 "code";
        VAR 45 "var";
        SAMP 46 "samp";
        KBD 47 "kbd";
        SUB 48 "sub";
        SUP 49 "sup";
        I 50 "i";
        B 51 "b";
        U 52 "u";
        MARK 53 "mark";
        BDI 54 "bdi";
        BDO 55 "bdo";
        SPAN 56 "span";
        BR 57 "br";
        WBR 58 "wbr";
        PICTURE 59 "picture";
        SOURCE 60 "source";
        IMG 61 "img";
        FORM 62 "form";
        LABEL 63 "label";
        INPUT 64 "input";
        BUTTON 65 "button";
        SELECT 66 "select";
        DATALIST 67 "datalist";
        OPTGROUP 68 "optgroup";
        OPTION 69 "option";
        TEXTAREA 70 "textarea";
        OUTPUT 71 "output";
        PROGRESS 72 "progress";
        METER 73 "meter";
        FIELDSET 74 "fieldset";
        LEGEND 75 "legend";
        VIDEO 76 "video";
    ];
    AriaRole ARIA_ROLE 514 0 "ARIARole" "Elixir.Figler.Schema.ARIARole" [] [
        AUTO 0 "auto";
        BUTTON 1 "button";
        CHECKBOX 2 "checkbox";
        GRIDCELL 3 "gridcell";
        LINK 4 "link";
        MENUITEM 5 "menuitem";
        MENUITEMCHECKBOX 6 "menuitemcheckbox";
        MENUITEMRADIO 7 "menuitemradio";
        OPTION 8 "option";
        PROGRESSBAR 9 "progressbar";
        RADIO 10 "radio";
        SCROLLBAR 11 "scrollbar";
        SEARCHBOX 12 "searchbox";
        SEPARATOR 13 "separator";
        SLIDER 14 "slider";
        SPINBUTTON 15 "spinbutton";
        SWITCH 16 "switch";
        TAB 17 "tab";
        TABPANEL 18 "tabpanel";
        TEXTBOX 19 "textbox";
        TREEITEM 20 "treeitem";
        COMBOBOX 21 "combobox";
        GRID 22 "grid";
        LISTBOX 23 "listbox";
        MENU 24 "menu";
        MENUBAR 25 "menubar";
        RADIOGROUP 26 "radiogroup";
        TABLIST 27 "tablist";
        TREE 28 "tree";
        TREEGRID 29 "treegrid";
        APPLICATION 30 "application";
        ARTICLE 31 "article";
        BLOCKQUOTE 32 "blockquote";
        CAPTION 33 "caption";
        CELL 34 "cell";
        COLUMNHEADER 35 "columnheader";
        DEFINITION 36 "definition";
        DELETION 37 "deletion";
        DIRECTORY 38 "directory";
        DOCUMENT 39 "document";
        EMPHASIS 40 "emphasis";
        FEED 41 "feed";
        FIGURE 42 "figure";
        GENERIC 43 "generic";
        GROUP 44 "group";
        HEADING 45 "heading";
        IMG 46 "img";
        INSERTION 47 "insertion";
        LIST 48 "list";
        LISTITEM 49 "listitem";
        MATH 50 "math";
        METER 51 "meter";
        NONE 52 "none";
        NOTE 53 "note";
        PARAGRAPH 54 "paragraph";
        PRESENTATION 55 "presentation";
        ROW 56 "row";
        ROWGROUP 57 "rowgroup";
        ROWHEADER 58 "rowheader";
        STRONG 59 "strong";
        SUBSCRIPT 60 "subscript";
        SUPERSCRIPT 61 "superscript";
        TABLE 62 "table";
        TERM 63 "term";
        TIME 64 "time";
        TOOLBAR 65 "toolbar";
        TOOLTIP 66 "tooltip";
        BANNER 67 "banner";
        COMPLEMENTARY 68 "complementary";
        CONTENTINFO 69 "contentinfo";
        FORM 70 "form";
        MAIN 71 "main";
        NAVIGATION 72 "navigation";
        REGION 73 "region";
        SEARCH 74 "search";
        ALERT 75 "alert";
        LOG 76 "log";
        MARQUEE 77 "marquee";
        STATUS 78 "status";
        TIMER 79 "timer";
        ALERTDIALOG 80 "alertdialog";
        DIALOG 81 "dialog";
        IMAGE 82 "image";
        HEADING_1 83 "heading_1";
        HEADING_2 84 "heading_2";
        HEADING_3 85 "heading_3";
        HEADING_4 86 "heading_4";
        HEADING_5 87 "heading_5";
        HEADING_6 88 "heading_6";
        HEADER 89 "header";
        FOOTER 90 "footer";
        SIDEBAR 91 "sidebar";
        SECTION 92 "section";
        MAINCONTENT 93 "maincontent";
        TABLE_CELL 94 "table_cell";
        WIDGET 95 "widget";
    ];
    MigrationStatus MIGRATION_STATUS 515 2 "MigrationStatus" "Elixir.Figler.Schema.MigrationStatus" [
        DSD_CLEANUP 1 "dsd_cleanup" -1 false;
    ] [];
    ColorProfile COLOR_PROFILE 516 0 "ColorProfile" "Elixir.Figler.Schema.ColorProfile" [] [
        SRGB 0 "srgb";
        DISPLAY_P3 1 "display_p3";
    ];
    DocumentColorProfile DOCUMENT_COLOR_PROFILE 517 0 "DocumentColorProfile" "Elixir.Figler.Schema.DocumentColorProfile" [] [
        LEGACY 0 "legacy";
        SRGB 1 "srgb";
        DISPLAY_P3 2 "display_p3";
    ];
    ChildReadingDirection CHILD_READING_DIRECTION 518 0 "ChildReadingDirection" "Elixir.Figler.Schema.ChildReadingDirection" [] [
        NONE 0 "none";
        LEFT_TO_RIGHT 1 "left_to_right";
        RIGHT_TO_LEFT 2 "right_to_left";
    ];
    AriaAttributeAnyValue ARIA_ATTRIBUTE_ANY_VALUE 519 2 "ARIAAttributeAnyValue" "Elixir.Figler.Schema.ARIAAttributeAnyValue" [
        BOOL_VALUE 1 "bool_value" -1 false;
        STRING_VALUE 2 "string_value" -6 false;
        FLOAT_VALUE 3 "float_value" -5 false;
        INT_VALUE 4 "int_value" -3 false;
        STRING_ARRAY_VALUE 5 "string_array_value" -6 true;
    ] [];
    AriaAttributeDataType ARIA_ATTRIBUTE_DATA_TYPE 520 0 "ARIAAttributeDataType" "Elixir.Figler.Schema.ARIAAttributeDataType" [] [
        BOOLEAN 0 "boolean";
        STRING 1 "string";
        FLOAT 2 "float";
        INT 3 "int";
        STRING_LIST 4 "string_list";
    ];
    AriaAttributeData ARIA_ATTRIBUTE_DATA 521 2 "ARIAAttributeData" "Elixir.Figler.Schema.ARIAAttributeData" [
        TYPE 1 "type" 520 false;
        VALUE 2 "value" 519 false;
    ] [];
    AriaAttributesMap ARIA_ATTRIBUTES_MAP 522 2 "ARIAAttributesMap" "Elixir.Figler.Schema.ARIAAttributesMap" [
        ENTRIES 1 "entries" 523 true;
    ] [];
    AriaAttributesMapEntry ARIA_ATTRIBUTES_MAP_ENTRY 523 2 "ARIAAttributesMapEntry" "Elixir.Figler.Schema.ARIAAttributesMapEntry" [
        ATTRIBUTE 1 "attribute" -6 false;
        VALUE 2 "value" 521 false;
    ] [];
    HandoffStatusMapEntry HANDOFF_STATUS_MAP_ENTRY 524 2 "HandoffStatusMapEntry" "Elixir.Figler.Schema.HandoffStatusMapEntry" [
        GUID 1 "guid" 49 false;
        HANDOFF_STATUS 2 "handoff_status" 221 false;
    ] [];
    HandoffStatusMap HANDOFF_STATUS_MAP 525 2 "HandoffStatusMap" "Elixir.Figler.Schema.HandoffStatusMap" [
        ENTRIES 1 "entries" 524 true;
    ] [];
    EditScopeInfo EDIT_SCOPE_INFO 526 2 "EditScopeInfo" "Elixir.Figler.Schema.EditScopeInfo" [
        EDIT_SCOPE_STACKS 1 "edit_scope_stacks" 528 true;
        SNAPSHOTS 2 "snapshots" 527 true;
    ] [];
    EditScopeSnapshot EDIT_SCOPE_SNAPSHOT 527 2 "EditScopeSnapshot" "Elixir.Figler.Schema.EditScopeSnapshot" [
        FRAMES 1 "frames" 528 true;
        NODE_CHANGE_FIELD_NUMBERS 2 "node_change_field_numbers" -4 true;
    ] [];
    EditScopeStack EDIT_SCOPE_STACK 528 2 "EditScopeStack" "Elixir.Figler.Schema.EditScopeStack" [
        STACK 1 "stack" 529 true;
    ] [];
    EditScope EDIT_SCOPE 529 2 "EditScope" "Elixir.Figler.Schema.EditScope" [
        TYPE 1 "type" 530 false;
        LABEL 2 "label" -6 false;
        EDITOR_TYPE 3 "editor_type" 217 false;
    ] [];
    EditScopeType EDIT_SCOPE_TYPE 530 0 "EditScopeType" "Elixir.Figler.Schema.EditScopeType" [] [
        INVALID 0 "invalid";
        TEST_SETUP 1 "test_setup";
        USER 2 "user";
        PLUGIN 3 "plugin";
        SYSTEM 4 "system";
        REST_API 5 "rest_api";
        ONBOARDING 6 "onboarding";
        AUTOSAVE 7 "autosave";
        AI 8 "ai";
    ];
    SectionPresetState SECTION_PRESET_STATE 531 0 "SectionPresetState" "Elixir.Figler.Schema.SectionPresetState" [] [
        INSERTED 0 "inserted";
        USER_EDITED 1 "user_edited";
    ];
    EmojiImageSet EMOJI_IMAGE_SET 532 0 "EmojiImageSet" "Elixir.Figler.Schema.EmojiImageSet" [] [
        APPLE 0 "apple";
        NOTO 1 "noto";
    ];
    SelectionRegionFocusType SELECTION_REGION_FOCUS_TYPE 533 0 "SelectionRegionFocusType" "Elixir.Figler.Schema.SelectionRegionFocusType" [] [
        NONE 0 "none";
        PRIMARY 1 "primary";
        SECONDARY 2 "secondary";
    ];
    SectionPresetInfo SECTION_PRESET_INFO 534 2 "SectionPresetInfo" "Elixir.Figler.Schema.SectionPresetInfo" [
        SHELF_ID 1 "shelf_id" -8 false;
        TEMPLATE_ID 2 "template_id" -8 false;
        TEMPLATE_NAME 3 "template_name" -6 false;
        STATE 4 "state" 531 false;
    ] [];
    ClipboardSelectionRegion CLIPBOARD_SELECTION_REGION 535 2 "ClipboardSelectionRegion" "Elixir.Figler.Schema.ClipboardSelectionRegion" [
        PARENT 1 "parent" 49 false;
        NODES 2 "nodes" 49 true;
        ENCLOSING_FRAME_OFFSET 3 "enclosing_frame_offset" 51 false;
        PASTE_IS_PARTIALLY_OUTSIDE_ENCLOSING_FRAME 4 "paste_is_partially_outside_enclosing_frame" -1 false;
        FOCUS_TYPE 5 "focus_type" 533 false;
    ] [];
    FirstDraftKitType FIRST_DRAFT_KIT_TYPE 536 0 "FirstDraftKitType" "Elixir.Figler.Schema.FirstDraftKitType" [] [
        LOCAL 0 "local";
        LIBRARY 1 "library";
        NONE 2 "none";
    ];
    FirstDraftKit FIRST_DRAFT_KIT 537 2 "FirstDraftKit" "Elixir.Figler.Schema.FirstDraftKit" [
        KEY 1 "key" -6 false;
        TYPE 2 "type" 536 false;
    ] [];
    FirstDraftData FIRST_DRAFT_DATA 538 2 "FirstDraftData" "Elixir.Figler.Schema.FirstDraftData" [
        GENERATION_ID 1 "generation_id" -6 false;
        KIT 2 "kit" 537 false;
    ] [];
    FirstDraftKitElementType FIRST_DRAFT_KIT_ELEMENT_TYPE 539 0 "FirstDraftKitElementType" "Elixir.Figler.Schema.FirstDraftKitElementType" [] [
        NONE 0 "none";
        BUILDING_BLOCK 1 "building_block";
        GROUPED_COMPONENT 2 "grouped_component";
    ];
    FirstDraftKitElementData FIRST_DRAFT_KIT_ELEMENT_DATA 540 2 "FirstDraftKitElementData" "Elixir.Figler.Schema.FirstDraftKitElementData" [
        TYPE 1 "type" 539 false;
    ] [];
    PlatformShapeProperty PLATFORM_SHAPE_PROPERTY 541 0 "PlatformShapeProperty" "Elixir.Figler.Schema.PlatformShapeProperty" [] [
        FILL 0 "fill";
        STROKE 1 "stroke";
        TEXT 2 "text";
        STROKE_COLOR 3 "stroke_color";
    ];
    PlatformShapeBehaviorType PLATFORM_SHAPE_BEHAVIOR_TYPE 542 0 "PlatformShapeBehaviorType" "Elixir.Figler.Schema.PlatformShapeBehaviorType" [] [
        SHAPE 0 "shape";
        CONTAINER 1 "container";
        ADVANCED_CONTAINER 2 "advanced_container";
    ];
    PlatformShapePropertyMapEntry PLATFORM_SHAPE_PROPERTY_MAP_ENTRY 543 2 "PlatformShapePropertyMapEntry" "Elixir.Figler.Schema.PlatformShapePropertyMapEntry" [
        PROPERTY 1 "property" 541 false;
        NODE_PATHS 2 "node_paths" 100 true;
    ] [];
    PlatformShapeDefinition PLATFORM_SHAPE_DEFINITION 544 2 "PlatformShapeDefinition" "Elixir.Figler.Schema.PlatformShapeDefinition" [
        PROPERTY_MAP_ENTRIES 1 "property_map_entries" 543 true;
        BEHAVIOR_TYPE 2 "behavior_type" 542 false;
        THUMBNAIL_NODE 3 "thumbnail_node" 100 false;
    ] [];
    NodeBehaviors NODE_BEHAVIORS 545 2 "NodeBehaviors" "Elixir.Figler.Schema.NodeBehaviors" [
        LINK 1 "link" 561 false;
        APPEAR 2 "appear" 549 false;
        HOVER 3 "hover" 550 false;
        PRESS 4 "press" 551 false;
        FOCUS 5 "focus" 552 false;
        SCROLL_PARALLAX 6 "scroll_parallax" 553 false;
        SCROLL_TRANSFORM 7 "scroll_transform" 555 false;
        CURSOR 8 "cursor" 556 false;
        MARQUEE 9 "marquee" 557 false;
        CODE 10 "code" 558 true;
    ] [];
    BehaviorTransition BEHAVIOR_TRANSITION 546 2 "BehaviorTransition" "Elixir.Figler.Schema.BehaviorTransition" [
        EASING_TYPE 1 "easing_type" 46 false;
        EASING_FUNCTION 2 "easing_function" -5 true;
        TRANSITION_DURATION 3 "transition_duration" -5 false;
        DELAY 4 "delay" -5 false;
        TRANSITION_DURATION_VAR 5 "transition_duration_var" 477 false;
        DELAY_VAR 6 "delay_var" 477 false;
    ] [];
    AppearBehaviorTrigger APPEAR_BEHAVIOR_TRIGGER 547 0 "AppearBehaviorTrigger" "Elixir.Figler.Schema.AppearBehaviorTrigger" [] [
        PAGE_LOAD 1 "page_load";
        THIS_LAYER_IN_VIEW 2 "this_layer_in_view";
        OTHER_LAYER_IN_VIEW 3 "other_layer_in_view";
        SCROLL_DIRECTION 4 "scroll_direction";
    ];
    RelativeDirection RELATIVE_DIRECTION 548 0 "RelativeDirection" "Elixir.Figler.Schema.RelativeDirection" [] [
        UP 1 "up";
        DOWN 2 "down";
        LEFT 3 "left";
        RIGHT 4 "right";
    ];
    AppearBehavior APPEAR_BEHAVIOR 549 2 "AppearBehavior" "Elixir.Figler.Schema.AppearBehavior" [
        TRIGGER 1 "trigger" 547 false;
        DIRECTION 2 "direction" 548 false;
        OTHER_LAYER 3 "other_layer" 49 false;
        ENTER_TRANSITION 4 "enter_transition" 546 false;
        ENTER_STATE 5 "enter_state" 228 false;
        EXIT_TRANSITION 6 "exit_transition" 546 false;
        EXIT_STATE 7 "exit_state" 228 false;
        PLAYS_ONCE 8 "plays_once" -1 false;
        PLAYS_ONCE_VAR 9 "plays_once_var" 477 false;
        IS_DELETED 10 "is_deleted" -1 false;
    ] [];
    HoverBehavior HOVER_BEHAVIOR 550 2 "HoverBehavior" "Elixir.Figler.Schema.HoverBehavior" [
        TRANSITION 1 "transition" 546 false;
        STATE 2 "state" 228 false;
        IS_DELETED 3 "is_deleted" -1 false;
    ] [];
    PressBehavior PRESS_BEHAVIOR 551 2 "PressBehavior" "Elixir.Figler.Schema.PressBehavior" [
        TRANSITION 1 "transition" 546 false;
        STATE 2 "state" 228 false;
        IS_DELETED 3 "is_deleted" -1 false;
    ] [];
    FocusBehavior FOCUS_BEHAVIOR 552 2 "FocusBehavior" "Elixir.Figler.Schema.FocusBehavior" [
        TRANSITION 1 "transition" 546 false;
        STATE 2 "state" 228 false;
        IS_DELETED 3 "is_deleted" -1 false;
    ] [];
    ScrollParallaxBehavior SCROLL_PARALLAX_BEHAVIOR 553 2 "ScrollParallaxBehavior" "Elixir.Figler.Schema.ScrollParallaxBehavior" [
        AXIS 1 "axis" 47 false;
        SPEED 2 "speed" -5 false;
        RELATIVE_TO_PAGE 3 "relative_to_page" -1 false;
        SPEED_VAR 4 "speed_var" 477 false;
        IS_DELETED 5 "is_deleted" -1 false;
    ] [];
    ScrollTransformBehaviorTrigger SCROLL_TRANSFORM_BEHAVIOR_TRIGGER 554 0 "ScrollTransformBehaviorTrigger" "Elixir.Figler.Schema.ScrollTransformBehaviorTrigger" [] [
        PAGE_HEIGHT 1 "page_height";
        THIS_LAYER_IN_VIEW 2 "this_layer_in_view";
        OTHER_LAYER_IN_VIEW 3 "other_layer_in_view";
    ];
    ScrollTransformBehavior SCROLL_TRANSFORM_BEHAVIOR 555 2 "ScrollTransformBehavior" "Elixir.Figler.Schema.ScrollTransformBehavior" [
        TRIGGER 1 "trigger" 554 false;
        OTHER_LAYER 2 "other_layer" 49 false;
        TRANSITION 3 "transition" 546 false;
        FROM_STATE 4 "from_state" 228 false;
        TO_STATE 5 "to_state" 228 false;
        PLAYS_ONCE 6 "plays_once" -1 false;
        PLAYS_ONCE_VAR 7 "plays_once_var" -1 false;
        PLAYS_ONCE_VAR2 8 "plays_once_var2" 477 false;
        IS_DELETED 9 "is_deleted" -1 false;
    ] [];
    CursorBehavior CURSOR_BEHAVIOR 556 2 "CursorBehavior" "Elixir.Figler.Schema.CursorBehavior" [
        HOTSPOT_X 1 "hotspot_x" -5 false;
        HOTSPOT_Y 2 "hotspot_y" -5 false;
        CURSOR_GUID 3 "cursor_guid" 49 false;
        IS_DELETED 4 "is_deleted" -1 false;
    ] [];
    MarqueeBehavior MARQUEE_BEHAVIOR 557 2 "MarqueeBehavior" "Elixir.Figler.Schema.MarqueeBehavior" [
        DIRECTION 1 "direction" 548 false;
        SPEED 2 "speed" -5 false;
        SHOULD_LOOP_INFINITELY 3 "should_loop_infinitely" -1 false;
        SPEED_VAR 4 "speed_var" 477 false;
        SHOULD_LOOP_INFINITELY_VAR 5 "should_loop_infinitely_var" 477 false;
        PAUSE_ON_HOVER 6 "pause_on_hover" 477 false;
        IS_DELETED 7 "is_deleted" -1 false;
    ] [];
    CodeBehavior CODE_BEHAVIOR 558 2 "CodeBehavior" "Elixir.Figler.Schema.CodeBehavior" [
        CODE_COMPONENT_ID 1 "code_component_id" 121 false;
        COMPONENT_PROP_ASSIGNMENTS 2 "component_prop_assignments" 322 true;
        IS_DELETED 3 "is_deleted" -1 false;
    ] [];
    ClientRenderedMetadata CLIENT_RENDERED_METADATA 559 2 "ClientRenderedMetadata" "Elixir.Figler.Schema.ClientRenderedMetadata" [
        LOAD_ID 1 "load_id" -6 false;
        TRACKING_SESSION_ID 2 "tracking_session_id" -6 false;
        TRACKING_SESSION_SEQUENCE_ID 3 "tracking_session_sequence_id" -4 false;
        RECONNECT_ID 4 "reconnect_id" -6 false;
    ] [];
    LinkBehaviorType LINK_BEHAVIOR_TYPE 560 0 "LinkBehaviorType" "Elixir.Figler.Schema.LinkBehaviorType" [] [
        URL 1 "url";
        PAGE 2 "page";
    ];
    LinkBehavior LINK_BEHAVIOR 561 2 "LinkBehavior" "Elixir.Figler.Schema.LinkBehavior" [
        TYPE 1 "type" 560 false;
        URL 2 "url" -6 false;
        PAGE 3 "page" 49 false;
        OPEN_IN_NEW_WINDOW 4 "open_in_new_window" -1 false;
    ] [];
    VariableIdOrVariableOverrideId VARIABLE_ID_OR_VARIABLE_OVERRIDE_ID 562 2 "VariableIdOrVariableOverrideId" "Elixir.Figler.Schema.VariableIdOrVariableOverrideId" [
        VARIABLE_ID 1 "variable_id" 115 false;
        VARIABLE_OVERRIDE_ID 2 "variable_override_id" 116 false;
    ] [];
    SlideThemeData SLIDE_THEME_DATA 563 2 "SlideThemeData" "Elixir.Figler.Schema.SlideThemeData" [
        THEME_ID 1 "theme_id" 118 false;
        VERSION 2 "version" -6 false;
    ] [];
    SlideNumber SLIDE_NUMBER 564 0 "SlideNumber" "Elixir.Figler.Schema.SlideNumber" [] [
        NONE 0 "none";
        SLIDE 1 "slide";
        SECTION 2 "section";
        SUBSECTION 3 "subsection";
        TOTAL_WITHIN_DECK 4 "total_within_deck";
        TOTAL_WITHIN_SECTION 5 "total_within_section";
    ];
    NodeChatMessageType NODE_CHAT_MESSAGE_TYPE 565 0 "NodeChatMessageType" "Elixir.Figler.Schema.NodeChatMessageType" [] [
        USER_MESSAGE 0 "user_message";
        ASSISTANT_MESSAGE 1 "assistant_message";
        TOOL_MESSAGE 2 "tool_message";
        SYSTEM_MESSAGE 3 "system_message";
    ];
    NodeChatMessage NODE_CHAT_MESSAGE 566 2 "NodeChatMessage" "Elixir.Figler.Schema.NodeChatMessage" [
        ID 1 "id" 49 false;
        TYPE 2 "type" 565 false;
        USER_ID 3 "user_id" -6 false;
        TEXT_CONTENT 4 "text_content" -6 false;
        SENT_AT 5 "sent_at" -4 false;
        TOOL_CALLS 6 "tool_calls" 567 true;
        TOOL_RESULTS 7 "tool_results" 568 true;
        SENT_AT64 8 "sent_at64" -8 false;
    ] [];
    NodeChatToolCall NODE_CHAT_TOOL_CALL 567 2 "NodeChatToolCall" "Elixir.Figler.Schema.NodeChatToolCall" [
        TOOL_CALL_ID 1 "tool_call_id" -6 false;
        TOOL_NAME 2 "tool_name" -6 false;
        ARGS_JSON 3 "args_json" -6 false;
    ] [];
    NodeChatToolResult NODE_CHAT_TOOL_RESULT 568 2 "NodeChatToolResult" "Elixir.Figler.Schema.NodeChatToolResult" [
        TOOL_CALL_ID 1 "tool_call_id" -6 false;
        TOOL_NAME 2 "tool_name" -6 false;
        RESULT_JSON 3 "result_json" -6 false;
    ] [];
    NodeChatExchange NODE_CHAT_EXCHANGE 569 2 "NodeChatExchange" "Elixir.Figler.Schema.NodeChatExchange" [
        NODE 1 "node" 49 false;
        MESSAGES 2 "messages" 566 true;
        IS_TYPING 3 "is_typing" -1 false;
        FILE_UPDATES 4 "file_updates" 571 true;
    ] [];
    NodeChatCompressionState NODE_CHAT_COMPRESSION_STATE 570 2 "NodeChatCompressionState" "Elixir.Figler.Schema.NodeChatCompressionState" [
        START_INDEX 1 "start_index" -4 false;
        SUMMARY 2 "summary" -6 false;
    ] [];
    FileUpdate FILE_UPDATE 571 2 "FileUpdate" "Elixir.Figler.Schema.FileUpdate" [
        NAME 1 "name" -6 false;
        CONTENTS 2 "contents" -6 false;
        IS_DELETED 3 "is_deleted" -1 false;
    ] [];
    AiChatContentPart AI_CHAT_CONTENT_PART 572 2 "AIChatContentPart" "Elixir.Figler.Schema.AIChatContentPart" [
        TYPE 1 "type" 573 false;
        VALUE 2 "value" 574 false;
    ] [];
    AiChatContentPartType AI_CHAT_CONTENT_PART_TYPE 573 0 "AIChatContentPartType" "Elixir.Figler.Schema.AIChatContentPartType" [] [
        INVALID 0 "invalid";
        TEXT 1 "text";
        SELECTED_NODE_IDS 2 "selected_node_ids";
    ];
    AiChatContentPartAnyValue AI_CHAT_CONTENT_PART_ANY_VALUE 574 2 "AIChatContentPartAnyValue" "Elixir.Figler.Schema.AIChatContentPartAnyValue" [
        TEXT_VALUE 1 "text_value" -6 false;
        SELECTED_NODE_IDS 2 "selected_node_ids" -6 true;
    ] [];
    AiChatMessageRole AI_CHAT_MESSAGE_ROLE 575 0 "AIChatMessageRole" "Elixir.Figler.Schema.AIChatMessageRole" [] [
        USER 0 "user";
        ASSISTANT 1 "assistant";
        TOOL 2 "tool";
        SYSTEM 3 "system";
    ];
    AiChatMessage AI_CHAT_MESSAGE 576 2 "AIChatMessage" "Elixir.Figler.Schema.AIChatMessage" [
        CREATED_AT_MS 1 "created_at_ms" -4 false;
        ROLE 2 "role" 575 false;
        CONTENT 3 "content" 572 true;
        CLIENT_ID 4 "client_id" -6 false;
        CREATED_AT_MS64 5 "created_at_ms64" -8 false;
    ] [];
    AiChatThread AI_CHAT_THREAD 577 2 "AIChatThread" "Elixir.Figler.Schema.AIChatThread" [
        MESSAGES 1 "messages" 576 true;
    ] [];
    CooperTemplateType COOPER_TEMPLATE_TYPE 578 0 "CooperTemplateType" "Elixir.Figler.Schema.CooperTemplateType" [] [
        CUSTOM 0 "custom";
        TWITTER_POST 1 "twitter_post";
        LINKEDIN_POST 2 "linkedin_post";
        INSTA_POST_SQUARE 3 "insta_post_square";
        INSTA_POST_PORTRAIT 4 "insta_post_portrait";
        INSTA_STORY 5 "insta_story";
        INSTA_AD 6 "insta_ad";
        FACEBOOK_POST 7 "facebook_post";
        FACEBOOK_COVER_PHOTO 8 "facebook_cover_photo";
        FACEBOOK_EVENT_COVER 9 "facebook_event_cover";
        FACEBOOK_AD_PORTRAIT 10 "facebook_ad_portrait";
        FACEBOOK_AD_SQUARE 11 "facebook_ad_square";
        PINTEREST_AD_PIN 12 "pinterest_ad_pin";
        TWITTER_BANNER 13 "twitter_banner";
        LINKEDIN_POST_SQUARE 15 "linkedin_post_square";
        LINKEDIN_POST_PORTRAIT 16 "linkedin_post_portrait";
        LINKEDIN_POST_LANDSCAPE 17 "linkedin_post_landscape";
        LINKEDIN_PROFILE_BANNER 18 "linkedin_profile_banner";
        LINKEDIN_ARTICLE_BANNER 19 "linkedin_article_banner";
        LINKEDIN_AD_LANDSCAPE 20 "linkedin_ad_landscape";
        LINKEDIN_AD_SQUARE 21 "linkedin_ad_square";
        LINKEDIN_AD_VERTICAL 22 "linkedin_ad_vertical";
        YOUTUBE_THUMBNAIL 23 "youtube_thumbnail";
        YOUTUBE_BANNER 24 "youtube_banner";
        YOUTUBE_AD 25 "youtube_ad";
        TWITCH_BANNER 26 "twitch_banner";
        GOOGLE_LEADERBOARD_AD 27 "google_leaderboard_ad";
        GOOGLE_LARGE_AD 28 "google_large_ad";
        GOOGLE_MED_AD 29 "google_med_ad";
        GOOGLE_MOBILE_BANNER_AD 30 "google_mobile_banner_ad";
        GOOGLE_SKYSCRAPER_AD 31 "google_skyscraper_ad";
        CARD_HORIZONTAL 32 "card_horizontal";
        CARD_VERTICAL 33 "card_vertical";
        PRINT_US_LETTER 34 "print_us_letter";
        POSTER 35 "poster";
        BANNER_STANDARD 36 "banner_standard";
        BANNER_WIDE 37 "banner_wide";
        BANNER_ULTRAWIDE 38 "banner_ultrawide";
        NAME_TAG_PORTRAIT 39 "name_tag_portrait";
        NAME_TAG_LANDSCAPE 40 "name_tag_landscape";
        INSTA_REEL_COVER 41 "insta_reel_cover";
        ZOOM_BACKGROUND 42 "zoom_background";
        TIKTOK_POST 43 "tiktok_post";
        INSTA_AD_PORTRAIT 44 "insta_ad_portrait";
        INSTA_POST_TALL_PORTRAIT 45 "insta_post_tall_portrait";
        TWITTER_POST_SQUARE 46 "twitter_post_square";
        FACEBOOK_POST_SQUARE 47 "facebook_post_square";
        FACEBOOK_POST_PORTRAIT 48 "facebook_post_portrait";
        FACEBOOK_STORY 49 "facebook_story";
        GOOGLE_SQUARE_AD 50 "google_square_ad";
        GOOGLE_SMALL_SQUARE_AD 51 "google_small_square_ad";
        GOOGLE_NARROW_SKYSCRAPER_AD 52 "google_narrow_skyscraper_ad";
        GOOGLE_HALF_PAGE_AD 53 "google_half_page_ad";
        GOOGLE_LARGE_LEADERBOARD_AD 54 "google_large_leaderboard_ad";
        GOOGLE_BILLBOARD_AD 55 "google_billboard_ad";
        GOOGLE_BANNER_LEADERBOARD_AD 56 "google_banner_leaderboard_ad";
        GOOGLE_TOP_BANNER_AD 57 "google_top_banner_ad";
        GOOGLE_MOBILE_LEADERBOARD_BANNER_AD 58 "google_mobile_leaderboard_banner_ad";
        GOOGLE_LARGE_MOBILE_BANNER_AD 59 "google_large_mobile_banner_ad";
        GOOGLE_MOBILE_INTERSTITIAL_AD 60 "google_mobile_interstitial_ad";
        GOOGLE_MOBILE_MED_RECTANGLE_AD 61 "google_mobile_med_rectangle_ad";
        PINTEREST_PIN_STANDARD 62 "pinterest_pin_standard";
        PINTEREST_PIN_SQUARE 63 "pinterest_pin_square";
        PINTEREST_AD_SQUARE 64 "pinterest_ad_square";
        PRINT_A4 65 "print_a4";
    ];
    CooperTemplateData COOPER_TEMPLATE_DATA 579 2 "CooperTemplateData" "Elixir.Figler.Schema.CooperTemplateData" [
        TYPE 1 "type" 578 false;
    ] [];
    ImageImportMap IMAGE_IMPORT_MAP 580 2 "ImageImportMap" "Elixir.Figler.Schema.ImageImportMap" [
        IMPORTS 1 "imports" 581 true;
    ] [];
    ImageImport IMAGE_IMPORT 581 2 "ImageImport" "Elixir.Figler.Schema.ImageImport" [
        NAME 1 "name" -6 false;
        IMAGE 2 "image" 77 false;
    ] [];
    InterpolationType INTERPOLATION_TYPE 582 0 "InterpolationType" "Elixir.Figler.Schema.InterpolationType" [] [
        HOLD 0 "hold";
        BEZIER 1 "bezier";
        SPRING 2 "spring";
    ];
    BezierHandles BEZIER_HANDLES 583 2 "BezierHandles" "Elixir.Figler.Schema.BezierHandles" [
        P1X 1 "p1x" -5 false;
        P1Y 2 "p1y" -5 false;
        P2X 3 "p2x" -5 false;
        P2Y 4 "p2y" -5 false;
    ] [];
    KeyframeOperation KEYFRAME_OPERATION 584 0 "KeyframeOperation" "Elixir.Figler.Schema.KeyframeOperation" [] [
        SET 0 "set";
        SCALE 1 "scale";
        OFFSET 2 "offset";
    ];
    TimelinePositionType TIMELINE_POSITION_TYPE 585 0 "TimelinePositionType" "Elixir.Figler.Schema.TimelinePositionType" [] [
        ABSOLUTE 0 "absolute";
        RELATIVE 1 "relative";
    ];
    PlaybackStyle PLAYBACK_STYLE 586 0 "PlaybackStyle" "Elixir.Figler.Schema.PlaybackStyle" [] [
        ONCE 0 "once";
        LOOP 1 "loop";
        BOOMERANG 2 "boomerang";
    ];
 }
#[derive(rustler::NifMap)]
pub struct SceneSummary {
    node_count: usize,
    parented_count: usize,
    root_count: usize,
    type_counts: Vec<(String, usize)>,
}
#[derive(Clone, Debug, rustler::NifMap)]
pub struct SceneSize {
    x: f64,
    y: f64,
}
#[derive(Clone, Debug, rustler::NifMap)]
pub struct SceneTransform {
    m00: f64,
    m01: f64,
    m02: f64,
    m10: f64,
    m11: f64,
    m12: f64,
}
#[derive(rustler::NifMap)]
pub struct SceneQueryNode {
    guid: String,
    node_type: String,
    name: Option<String>,
    parent_guid: Option<String>,
    position: Option<String>,
    size: Option<SceneSize>,
    transform: Option<SceneTransform>,
    visible: Option<bool>,
    locked: Option<bool>,
    opacity: Option<f32>,
    text: Option<String>,
    font_family: Option<String>,
    font_style: Option<String>,
    font_postscript: Option<String>,
    font_size: Option<f32>,
    text_style_guid: Option<String>,
    component_key: Option<String>,
    origin_component_key: Option<String>,
    fill_style_guid: Option<String>,
    stroke_style_guid: Option<String>,
    effect_style_guid: Option<String>,
    grid_style_guid: Option<String>,
    fill_count: Option<usize>,
    stroke_count: Option<usize>,
}
fn scene_node_type_name(value: u32) -> &'static str {
    match value {
        0 => "none",
        1 => "document",
        2 => "canvas",
        3 => "group",
        4 => "frame",
        5 => "boolean_operation",
        6 => "vector",
        7 => "star",
        8 => "line",
        9 => "ellipse",
        10 => "rectangle",
        11 => "regular_polygon",
        12 => "rounded_rectangle",
        13 => "text",
        14 => "slice",
        15 => "symbol",
        16 => "instance",
        17 => "sticky",
        18 => "shape_with_text",
        19 => "connector",
        20 => "code_block",
        21 => "widget",
        22 => "stamp",
        23 => "media",
        24 => "highlight",
        25 => "section",
        26 => "section_overlay",
        27 => "washi_tape",
        28 => "variable",
        29 => "table",
        30 => "table_cell",
        31 => "variable_set",
        32 => "slide",
        33 => "assisted_layout",
        34 => "interactive_slide_element",
        35 => "variable_override",
        36 => "module",
        37 => "slide_grid",
        38 => "slide_row",
        39 => "responsive_set",
        40 => "code_component",
        41 => "text_path",
        42 => "code_instance",
        43 => "code_library",
        44 => "code_file",
        45 => "code_layer",
        46 => "brush",
        47 => "managed_string",
        48 => "transform",
        49 => "cms_rich_text",
        50 => "repeater",
        51 => "jsx",
        52 => "embedded_prototype",
        53 => "react_fiber",
        54 => "responsive_node_set",
        55 => "webpage",
        56 => "keyframe",
        57 => "keyframe_track",
        58 => "animation_preset_instance",
        59 => "code_embed",
        60 => "binary_file",
        61 => "spec_block",
        62 => "tool_instance",
        63 => "custom_effect_instance",
        64 => "native_code_layer_instance",
        _ => "unknown",
    }
}
static KIWI_SCHEMA_NAMES: &[(&str, &[(&str, u32)])] = &[
    ("AIChatContentPart", &[("type", 1), ("value", 2)]),
    ("AIChatContentPartAnyValue", &[("selectedNodeIds", 2), ("textValue", 1)]),
    ("AIChatContentPartType", &[("INVALID", 0), ("SELECTED_NODE_IDS", 2), ("TEXT", 1)]),
    (
        "AIChatMessage",
        &[
            ("clientId", 4),
            ("content", 3),
            ("createdAtMs", 1),
            ("createdAtMs64", 5),
            ("role", 2),
        ],
    ),
    ("AIChatMessageRole", &[("ASSISTANT", 1), ("SYSTEM", 3), ("TOOL", 2), ("USER", 0)]),
    ("AIChatThread", &[("messages", 1)]),
    (
        "ARIAAttributeAnyValue",
        &[
            ("boolValue", 1),
            ("floatValue", 3),
            ("intValue", 4),
            ("stringArrayValue", 5),
            ("stringValue", 2),
        ],
    ),
    ("ARIAAttributeData", &[("type", 1), ("value", 2)]),
    (
        "ARIAAttributeDataType",
        &[("BOOLEAN", 0), ("FLOAT", 2), ("INT", 3), ("STRING", 1), ("STRING_LIST", 4)],
    ),
    ("ARIAAttributesMap", &[("entries", 1)]),
    ("ARIAAttributesMapEntry", &[("attribute", 1), ("value", 2)]),
    (
        "ARIARole",
        &[
            ("ALERT", 75),
            ("ALERTDIALOG", 80),
            ("APPLICATION", 30),
            ("ARTICLE", 31),
            ("AUTO", 0),
            ("BANNER", 67),
            ("BLOCKQUOTE", 32),
            ("BUTTON", 1),
            ("CAPTION", 33),
            ("CELL", 34),
            ("CHECKBOX", 2),
            ("COLUMNHEADER", 35),
            ("COMBOBOX", 21),
            ("COMPLEMENTARY", 68),
            ("CONTENTINFO", 69),
            ("DEFINITION", 36),
            ("DELETION", 37),
            ("DIALOG", 81),
            ("DIRECTORY", 38),
            ("DOCUMENT", 39),
            ("EMPHASIS", 40),
            ("FEED", 41),
            ("FIGURE", 42),
            ("FOOTER", 90),
            ("FORM", 70),
            ("GENERIC", 43),
            ("GRID", 22),
            ("GRIDCELL", 3),
            ("GROUP", 44),
            ("HEADER", 89),
            ("HEADING", 45),
            ("HEADING_1", 83),
            ("HEADING_2", 84),
            ("HEADING_3", 85),
            ("HEADING_4", 86),
            ("HEADING_5", 87),
            ("HEADING_6", 88),
            ("IMAGE", 82),
            ("IMG", 46),
            ("INSERTION", 47),
            ("LINK", 4),
            ("LIST", 48),
            ("LISTBOX", 23),
            ("LISTITEM", 49),
            ("LOG", 76),
            ("MAIN", 71),
            ("MAINCONTENT", 93),
            ("MARQUEE", 77),
            ("MATH", 50),
            ("MENU", 24),
            ("MENUBAR", 25),
            ("MENUITEM", 5),
            ("MENUITEMCHECKBOX", 6),
            ("MENUITEMRADIO", 7),
            ("METER", 51),
            ("NAVIGATION", 72),
            ("NONE", 52),
            ("NOTE", 53),
            ("OPTION", 8),
            ("PARAGRAPH", 54),
            ("PRESENTATION", 55),
            ("PROGRESSBAR", 9),
            ("RADIO", 10),
            ("RADIOGROUP", 26),
            ("REGION", 73),
            ("ROW", 56),
            ("ROWGROUP", 57),
            ("ROWHEADER", 58),
            ("SCROLLBAR", 11),
            ("SEARCH", 74),
            ("SEARCHBOX", 12),
            ("SECTION", 92),
            ("SEPARATOR", 13),
            ("SIDEBAR", 91),
            ("SLIDER", 14),
            ("SPINBUTTON", 15),
            ("STATUS", 78),
            ("STRONG", 59),
            ("SUBSCRIPT", 60),
            ("SUPERSCRIPT", 61),
            ("SWITCH", 16),
            ("TAB", 17),
            ("TABLE", 62),
            ("TABLE_CELL", 94),
            ("TABLIST", 27),
            ("TABPANEL", 18),
            ("TERM", 63),
            ("TEXTBOX", 19),
            ("TIME", 64),
            ("TIMER", 79),
            ("TOOLBAR", 65),
            ("TOOLTIP", 66),
            ("TREE", 28),
            ("TREEGRID", 29),
            ("TREEITEM", 20),
            ("WIDGET", 95),
        ],
    ),
    ("Access", &[("READ_ONLY", 0), ("READ_WRITE", 1)]),
    ("AgendaItemType", &[("BLOCK", 1), ("NODE", 0)]),
    (
        "AgendaMetadata",
        &[
            ("musicInfo", 6),
            ("name", 1),
            ("targetNodeID", 3),
            ("timerInfo", 4),
            ("type", 2),
            ("voteInfo", 5),
        ],
    ),
    ("AgendaMetadataMap", &[("entries", 1)]),
    ("AgendaMetadataMapEntry", &[("data", 2), ("id", 1)]),
    ("AgendaMusicInfo", &[("songID", 1), ("startTimeMs", 2)]),
    ("AgendaPositionMap", &[("entries", 1)]),
    ("AgendaPositionMapEntry", &[("id", 1), ("position", 2)]),
    ("AgendaTimerInfo", &[("timerLength", 1)]),
    ("AgendaVoteInfo", &[("voteCount", 1)]),
    ("AgentInfo", &[("logo", 2), ("name", 1), ("oauthClientId", 3)]),
    ("AiCanvasPrompt", &[("authorId", 2), ("parentNodeIds", 3), ("userPrompt", 1)]),
    ("AnimationPhase", &[("IN", 0), ("OUT", 1)]),
    ("AnimationPresetData", &[("animationPresetId", 1), ("timelineDefId", 2)]),
    ("AnimationPresetId", &[("assetRef", 2), ("guid", 1)]),
    (
        "AnimationPresetKeyframeTrackParameter",
        &[("animationPresetId", 1), ("keyframeTrackId", 2), ("timelineDefId", 3)],
    ),
    ("AnimationPresets", &[("presets", 1)]),
    ("AnimationState", &[("opacity", 1), ("transform", 2)]),
    (
        "AnimationTimelineAction",
        &[("PAUSE", 1), ("PLAY", 0), ("SET_PLAYHEAD", 3), ("TOGGLE_PLAY_PAUSE", 2)],
    ),
    (
        "AnimationType",
        &[
            ("FADE", 1),
            ("NONE", 0),
            ("SLIDE_FROM_BOTTOM", 5),
            ("SLIDE_FROM_LEFT", 2),
            ("SLIDE_FROM_RIGHT", 3),
            ("SLIDE_FROM_TOP", 4),
        ],
    ),
    (
        "Annotation",
        &[("categoryId", 4), ("label", 1), ("labelV2", 3), ("properties", 2)],
    ),
    ("AnnotationCategories", &[("items", 2), ("version", 1)]),
    ("AnnotationCategory", &[("custom", 3), ("id", 1), ("preset", 2)]),
    (
        "AnnotationCategoryColor",
        &[
            ("BLUE", 5),
            ("GREEN", 7),
            ("ORANGE", 1),
            ("PINK", 3),
            ("RED", 2),
            ("TEAL", 6),
            ("VIOLET", 4),
            ("YELLOW", 0),
        ],
    ),
    ("AnnotationCategoryCustom", &[("color", 1), ("customColor", 2), ("label", 3)]),
    (
        "AnnotationCategoryPreset",
        &[
            ("ACCESSIBILITY", 1),
            ("BEHAVIOR", 2),
            ("CONTENT", 3),
            ("DEVELOPMENT", 4),
            ("INTERACTION", 5),
            ("NONE", 0),
        ],
    ),
    (
        "AnnotationMeasurement",
        &[
            ("freeText", 9),
            ("fromNode", 2),
            ("fromNodeSide", 4),
            ("id", 1),
            ("innerOffsetRelative", 6),
            ("outerOffsetFixed", 7),
            ("toNode", 3),
            ("toNodeStablePath", 8),
            ("toSameSide", 5),
        ],
    ),
    (
        "AnnotationMeasurementNodeSide",
        &[("BOTTOM", 1), ("LEFT", 2), ("RIGHT", 3), ("TOP", 0)],
    ),
    ("AnnotationProperty", &[("type", 1)]),
    (
        "AnnotationPropertyType",
        &[
            ("COMPONENT", 23),
            ("CORNER_RADIUS", 9),
            ("EFFECT", 10),
            ("FILL", 0),
            ("FONT_FAMILY", 13),
            ("FONT_SIZE", 14),
            ("FONT_STYLE", 24),
            ("FONT_WEIGHT", 15),
            ("GRID_COLUMN_ANCHOR_INDEX", 30),
            ("GRID_COLUMN_COUNT", 28),
            ("GRID_COLUMN_GAP", 26),
            ("GRID_COLUMN_SPAN", 32),
            ("GRID_ROW_ANCHOR_INDEX", 29),
            ("GRID_ROW_COUNT", 27),
            ("GRID_ROW_GAP", 25),
            ("GRID_ROW_SPAN", 31),
            ("HEIGHT", 3),
            ("LETTER_SPACING", 17),
            ("LINE_HEIGHT", 16),
            ("MAX_HEIGHT", 7),
            ("MAX_WIDTH", 6),
            ("MIN_HEIGHT", 5),
            ("MIN_WIDTH", 4),
            ("OPACITY", 22),
            ("STACK_ALIGNMENT", 21),
            ("STACK_MODE", 20),
            ("STACK_PADDING", 19),
            ("STACK_SPACING", 18),
            ("STROKE", 1),
            ("STROKE_WIDTH", 8),
            ("TEXT_ALIGN_HORIZONTAL", 12),
            ("TEXT_STYLE", 11),
            ("WIDTH", 2),
        ],
    ),
    (
        "AppearBehavior",
        &[
            ("direction", 2),
            ("enterState", 5),
            ("enterTransition", 4),
            ("exitState", 7),
            ("exitTransition", 6),
            ("isDeleted", 10),
            ("otherLayer", 3),
            ("playsOnce", 8),
            ("playsOnceVar", 9),
            ("trigger", 1),
        ],
    ),
    (
        "AppearBehaviorTrigger",
        &[
            ("OTHER_LAYER_IN_VIEW", 3),
            ("PAGE_LOAD", 1),
            ("SCROLL_DIRECTION", 4),
            ("THIS_LAYER_IN_VIEW", 2),
        ],
    ),
    ("AprilFunCursor", &[("id", 1), ("trailEnabled", 2)]),
    ("AprilFunFigPal", &[("customization", 1), ("name", 2)]),
    ("ArcData", &[("endingAngle", 2), ("innerRadius", 3), ("startingAngle", 1)]),
    (
        "AssetId",
        &[
            ("assetRef", 2),
            ("guid", 1),
            ("stateGroupId", 3),
            ("styleId", 4),
            ("symbolId", 5),
            ("variableId", 6),
            ("variableSetId", 7),
        ],
    ),
    ("AssetIdEntry", &[("assetId", 2), ("assetKey", 1)]),
    ("AssetIdMap", &[("entries", 1)]),
    ("AssetRef", &[("key", 1), ("version", 2)]),
    ("Axis", &[("X", 0), ("Y", 1)]),
    (
        "BackfillError",
        &[
            ("NONE", 0),
            ("PASTE_FAILED", 3),
            ("PERMANENTLY_FAILED", 2),
            ("TRANSIENT_RETRYING", 1),
        ],
    ),
    (
        "Baseline",
        &[
            ("endCharacter", 6),
            ("firstCharacter", 5),
            ("ignoreLeadingTrim", 8),
            ("lineAscent", 7),
            ("lineHeight", 4),
            ("lineY", 3),
            ("position", 1),
            ("width", 2),
        ],
    ),
    (
        "BehaviorTransition",
        &[
            ("delay", 4),
            ("delayVar", 6),
            ("easingFunction", 2),
            ("easingType", 1),
            ("transitionDuration", 3),
            ("transitionDurationVar", 5),
        ],
    ),
    ("BezierHandles", &[("p1x", 1), ("p1y", 2), ("p2x", 3), ("p2y", 4)]),
    (
        "BlendMode",
        &[
            ("COLOR", 17),
            ("COLOR_BURN", 5),
            ("COLOR_DODGE", 9),
            ("DARKEN", 2),
            ("DIFFERENCE", 13),
            ("EXCLUSION", 14),
            ("HARD_LIGHT", 12),
            ("HUE", 15),
            ("LIGHTEN", 6),
            ("LINEAR_BURN", 4),
            ("LINEAR_DODGE", 8),
            ("LUMINOSITY", 18),
            ("MULTIPLY", 3),
            ("NORMAL", 1),
            ("OVERLAY", 10),
            ("PASS_THROUGH", 0),
            ("SATURATION", 16),
            ("SCREEN", 7),
            ("SOFT_LIGHT", 11),
        ],
    ),
    ("Blob", &[("bytes", 1)]),
    ("Blockquote", &[("quoteMarkBounds", 2), ("styleID", 3), ("verticalBar", 1)]),
    ("BlurOpType", &[("NORMAL", 0), ("PROGRESSIVE", 1)]),
    ("BooleanOperation", &[("INTERSECT", 1), ("SUBTRACT", 2), ("UNION", 0), ("XOR", 3)]),
    ("BrushOrientation", &[("FORWARD", 0), ("REVERSE", 1)]),
    ("BrushType", &[("SCATTER", 1), ("STRETCH", 0)]),
    ("BulletType", &[("INDENT", 2), ("NO_LIST", 3), ("ORDERED", 0), ("UNORDERED", 1)]),
    ("BuzzApprovalAssetEntry", &[("approved", 2), ("assetNodeId", 1)]),
    (
        "BuzzApprovalChange",
        &[("assetEntries", 1), ("canvasGridNodeId", 2), ("requestId", 3)],
    ),
    (
        "BuzzApprovalNodeStatus",
        &[("APPROVED", 2), ("CHANGES_REQUESTED", 3), ("IN_REVIEW", 1), ("NONE", 0)],
    ),
    (
        "BuzzApprovalNodeStatusInfo",
        &[
            ("approvalRevokedAtHistory", 3),
            ("currentStatus", 1),
            ("wasPreviouslyApproved", 2),
        ],
    ),
    (
        "BuzzApprovalRequestInfo",
        &[
            ("assetsInRequest", 7),
            ("note", 6),
            ("requestId", 1),
            ("requestedAt", 3),
            ("requesterUserId", 2),
            ("reviewerUserIds", 4),
            ("title", 5),
        ],
    ),
    ("BuzzApprovalRequests", &[("requests", 1)]),
    ("CMSAlias", &[("collectionId", 1), ("fieldId", 3), ("itemId", 2), ("type", 4)]),
    ("CMSConsumptionField", &[("MISSING", 0), ("TEXT_DATA", 1)]),
    ("CMSConsumptionMap", &[("entries", 1)]),
    ("CMSConsumptionMapEntry", &[("cmsFieldId", 2), ("consumptionField", 1)]),
    ("CMSFieldOrderBy", &[("ASCENDING", 0), ("DESCENDING", 1)]),
    ("CMSFilterCritera", &[("filters", 2), ("matchType", 1)]),
    ("CMSFilterCriteriaMatchType", &[("MATCH_ALL", 0), ("MATCH_ANY", 1)]),
    ("CMSItemPageTarget", &[("cmsItemId", 2), ("fieldSchemaId", 3), ("nodeId", 1)]),
    ("CMSRichTextDescriptor", &[("fontNameVariants", 2), ("textStyleId", 1)]),
    (
        "CMSRichTextStyleClass",
        &[
            ("BLOCKQUOTE", 8),
            ("HEADING1", 0),
            ("HEADING2", 1),
            ("HEADING3", 2),
            ("HEADING4", 3),
            ("HEADING5", 4),
            ("HEADING6", 5),
            ("LINK", 7),
            ("PARAGRAPH", 6),
        ],
    ),
    ("CMSRichTextStyleEntry", &[("styleClass", 1), ("textDescriptor", 2)]),
    ("CMSRichTextStyleMap", &[("entries", 1)]),
    (
        "CMSSelector",
        &[("cmsCollectionId", 1), ("filterCriteria", 2), ("limit", 4), ("sorts", 3)],
    ),
    ("CMSSelectorFilter", &[("cmsFieldId", 1), ("comparisonValue", 3), ("op", 2)]),
    ("CMSSelectorFilterOperator", &[("EQUALS", 0)]),
    ("CMSSelectorSort", &[("cmsFieldId", 1), ("orderBy", 2)]),
    ("CanvasNodeId", &[("guid", 1), ("stateGroupId", 3), ("symbolId", 2)]),
    ("ChatMessage", &[("previousText", 2), ("text", 1)]),
    (
        "ChildReadingDirection",
        &[("LEFT_TO_RIGHT", 1), ("NONE", 0), ("RIGHT_TO_LEFT", 2)],
    ),
    ("Circle", &[("center", 1), ("radius", 2)]),
    ("CirclePoint", &[("angle", 3), ("center", 1), ("radius", 2)]),
    (
        "CirclePointConfig",
        &[
            ("maxRadius", 5),
            ("minRadius", 4),
            ("mode", 1),
            ("positionUnit", 2),
            ("radiusUnit", 3),
        ],
    ),
    ("Click", &[("id", 1), ("point", 2)]),
    (
        "ClientBroadcast",
        &[
            ("cursorReaction", 2),
            ("music", 6),
            ("presenter", 4),
            ("prototypePresenter", 5),
            ("sessionID", 1),
            ("timer", 3),
        ],
    ),
    (
        "ClientRenderedMetadata",
        &[
            ("loadID", 1),
            ("reconnectID", 4),
            ("trackingSessionId", 2),
            ("trackingSessionSequenceId", 3),
        ],
    ),
    (
        "ClipboardSelectionRegion",
        &[
            ("enclosingFrameOffset", 3),
            ("focusType", 5),
            ("nodes", 2),
            ("parent", 1),
            ("pasteIsPartiallyOutsideEnclosingFrame", 4),
        ],
    ),
    (
        "CodeBehavior",
        &[("codeComponentId", 1), ("componentPropAssignments", 2), ("isDeleted", 3)],
    ),
    (
        "CodeBehaviorData",
        &[("apiVersion", 5), ("category", 4), ("icon", 2), ("name", 1), ("nodeTypes", 3)],
    ),
    (
        "CodeBlockLanguage",
        &[
            ("BASH", 14),
            ("CPP", 1),
            ("CSS", 3),
            ("GO", 9),
            ("GRAPHQL", 7),
            ("HTML", 5),
            ("JAVASCRIPT", 4),
            ("JSON", 6),
            ("KOTLIN", 12),
            ("MARKDOWN", 16),
            ("PLAINTEXT", 15),
            ("PYTHON", 8),
            ("RUBY", 2),
            ("RUST", 13),
            ("SQL", 10),
            ("SWIFT", 11),
            ("TYPESCRIPT", 0),
        ],
    ),
    (
        "CodeBlockTheme",
        &[
            ("DRACULA", 1),
            ("DUOTONE_EARTH", 4),
            ("DUOTONE_FOREST", 5),
            ("DUOTONE_LIGHT", 6),
            ("DUOTONE_SEA", 2),
            ("DUOTONE_SPACE", 3),
            ("FIGJAM_DARK", 0),
        ],
    ),
    ("CodeComponentId", &[("assetRef", 2), ("guid", 1)]),
    (
        "CodeEmbedInfo",
        &[
            ("isPublishedSite", 5),
            ("srcUrl", 2),
            ("thumbnailImageHash", 4),
            ("title", 3),
            ("url", 1),
        ],
    ),
    ("CodeExample", &[("codeExportName", 2), ("exampleName", 1)]),
    ("CodeFileId", &[("assetRef", 2), ("guid", 1)]),
    ("CodeLibraryId", &[("assetRef", 2), ("guid", 1)]),
    (
        "CodeObjectType",
        &[
            ("ANIMATION_PRESET", 3),
            ("CUSTOM_EFFECT", 5),
            ("CUSTOM_FILL", 8),
            ("NATIVE_LAYER", 2),
            ("PLUGIN", 6),
            ("TOOL", 4),
            ("WEB_INTERACTION", 1),
            ("WEB_LAYER", 0),
            ("WEB_LAYER_GENERIC", 7),
        ],
    ),
    ("CodeOutputLayer", &[("node", 1)]),
    (
        "CodeSnapshot",
        &[
            ("canvasSize", 5),
            ("devicePixelRatio", 4),
            ("invalidatedAt", 7),
            ("layoutSize", 3),
            ("offset", 2),
            ("paints", 1),
            ("state", 6),
        ],
    ),
    ("CodeSnapshotLayers", &[("invalidatedAt", 2), ("layers", 3), ("state", 1)]),
    (
        "CodeSnapshotState",
        &[
            ("INITIAL", 0),
            ("LLM_IN_PROGRESS", 4),
            ("OK", 2),
            ("SNAPSHOTTING", 1),
            ("SNAPSHOT_ERROR", 3),
        ],
    ),
    (
        "CodeSourceInfo",
        &[
            ("captureMode", 4),
            ("linkedSnapshotId", 3),
            ("originNodeId", 2),
            ("originReferenceId", 1),
            ("sourceBlobRef", 5),
            ("sourceElementId", 6),
        ],
    ),
    ("CodeSyntaxMap", &[("entries", 1)]),
    ("CodeSyntaxMapEntry", &[("platform", 1), ("value", 2)]),
    ("CodeSyntaxPlatform", &[("ANDROID", 1), ("WEB", 0), ("iOS", 2)]),
    (
        "CollaborativePlainText",
        &[
            ("changesToAppend", 4),
            ("historyOpsWithIds", 1),
            ("historyOpsWithLoc", 2),
            ("historyStringContentBuffer", 3),
        ],
    ),
    ("CollaborativeTextOpID", &[("counterID", 2), ("sessionID", 1)]),
    (
        "CollaborativeTextOpRun",
        &[
            ("content", 6),
            ("id", 1),
            ("parentIds", 2),
            ("range", 4),
            ("rangeShouldBeIteratedInReverse", 5),
            ("rebasedOnOpIds", 7),
            ("rebasedRange", 8),
            ("type", 3),
        ],
    ),
    ("CollaborativeTextOpType", &[("DELETE", 1), ("INSERT", 0)]),
    (
        "CollaborativeTextSelection",
        &[
            ("caretAtFront", 4),
            ("field", 2),
            ("node", 1),
            ("selectedRange", 3),
            ("textVersion", 5),
        ],
    ),
    (
        "CollaborativeTextStrippedOpRunWithIDs",
        &[("firstId", 1), ("parentIds", 3), ("rebasedOnOpIds", 4), ("runLength", 2)],
    ),
    (
        "CollaborativeTextStrippedOpRunWithLoc",
        &[
            ("contentBytesInBuffer", 4),
            ("range", 2),
            ("rangeShouldBeIteratedInReverse", 3),
            ("rebasedRange", 5),
            ("type", 1),
        ],
    ),
    ("Color", &[("a", 4), ("b", 3), ("g", 2), ("r", 1)]),
    ("ColorArray", &[("colors", 1)]),
    ("ColorArrayConfig", &[("maxLength", 2), ("minLength", 1)]),
    ("ColorPoint", &[("color", 2), ("point", 1)]),
    ("ColorPointConfig", &[("mode", 1), ("unit", 2)]),
    ("ColorProfile", &[("DISPLAY_P3", 1), ("SRGB", 0)]),
    ("ColorStop", &[("color", 1), ("position", 2)]),
    ("ColorStopVar", &[("color", 1), ("colorVar", 2), ("position", 3)]),
    (
        "ComponentPropAssignment",
        &[("defID", 1), ("legacyDerivedTextData", 4), ("value", 2), ("varValue", 3)],
    ),
    (
        "ComponentPropDef",
        &[
            ("colorArrayConfig", 13),
            ("description", 11),
            ("id", 1),
            ("initialValue", 3),
            ("isDeleted", 7),
            ("name", 2),
            ("parameterConfig", 10),
            ("parentPropDefId", 5),
            ("preferredValues", 8),
            ("slotPropConfig", 12),
            ("sortPosition", 4),
            ("type", 6),
            ("varValue", 9),
        ],
    ),
    (
        "ComponentPropNodeField",
        &[
            ("INHERIT_FILL_STYLE_ID", 3),
            ("OVERRIDDEN_SYMBOL_ID", 2),
            ("SLOT_CONTENT_ID", 4),
            ("TEXT_DATA", 1),
            ("VISIBLE", 0),
        ],
    ),
    ("ComponentPropPreferredValues", &[("instanceSwapValues", 2), ("stringValues", 1)]),
    (
        "ComponentPropRef",
        &[
            ("componentPropNodeField", 4),
            ("defID", 2),
            ("isDeleted", 5),
            ("nodeField", 1),
            ("zombieFallbackName", 3),
        ],
    ),
    (
        "ComponentPropType",
        &[
            ("BOOL", 0),
            ("CIRCLE", 12),
            ("CIRCLE_POINT", 14),
            ("COLOR", 2),
            ("COLOR_ARRAY", 9),
            ("COLOR_POINT", 16),
            ("EASING", 8),
            ("GRADIENT", 15),
            ("IMAGE", 6),
            ("INSTANCE_SWAP", 3),
            ("LINE", 11),
            ("NUMBER", 5),
            ("ROTATION_3D", 13),
            ("SLOT", 7),
            ("TEXT", 1),
            ("VARIANT", 4),
            ("VECTOR", 10),
        ],
    ),
    (
        "ComponentPropValue",
        &[
            ("boolValue", 1),
            ("circlePointValue", 10),
            ("circleValue", 8),
            ("colorPointValue", 12),
            ("easingData", 5),
            ("floatValue", 4),
            ("gradientValue", 11),
            ("guidValue", 3),
            ("lineValue", 7),
            ("rotation3DValue", 9),
            ("textValue", 2),
            ("vectorValue", 6),
        ],
    ),
    ("ConditionalActions", &[("actions", 1), ("condition", 2)]),
    (
        "ConnectionType",
        &[
            ("BACK", 3),
            ("CLOSE", 4),
            ("CONDITIONAL", 7),
            ("INTERNAL_NODE", 1),
            ("NONE", 0),
            ("OBJECT_ANIMATION", 9),
            ("SET_VARIABLE", 5),
            ("SET_VARIABLE_MODE", 8),
            ("UPDATE_ANIMATION_TIMELINE_STATE", 10),
            ("UPDATE_MEDIA_RUNTIME", 6),
            ("URL", 2),
        ],
    ),
    ("ConnectorControlPoint", &[("axis", 2), ("position", 1)]),
    (
        "ConnectorEndpoint",
        &[("endpointNodeID", 1), ("magnet", 3), ("position", 2), ("relativePosition", 4)],
    ),
    ("ConnectorLineStyle", &[("CURVED", 2), ("ELBOWED", 0), ("STRAIGHT", 1)]),
    (
        "ConnectorMagnet",
        &[
            ("ABSOLUTE", 9),
            ("AUTO", 1),
            ("AUTO_HORIZONTAL", 7),
            ("BOTTOM", 4),
            ("CENTER", 6),
            ("EDGE", 8),
            ("LEFT", 3),
            ("NONE", 0),
            ("RIGHT", 5),
            ("TOP", 2),
        ],
    ),
    ("ConnectorOffAxisOffset", &[("ABOVE", 1), ("BELOW", 2), ("NONE", 0)]),
    ("ConnectorTextMidpoint", &[("offAxisOffset", 3), ("offset", 2), ("section", 1)]),
    ("ConnectorTextSection", &[("MIDDLE_TO_END", 1), ("MIDDLE_TO_START", 0)]),
    ("ConnectorType", &[("DIAGRAM", 1), ("MANUAL", 0)]),
    (
        "ConstraintType",
        &[
            ("CENTER", 1),
            ("FIXED_MAX", 6),
            ("FIXED_MIN", 5),
            ("MAX", 2),
            ("MIN", 0),
            ("SCALE", 4),
            ("STRETCH", 3),
        ],
    ),
    ("CookieBannerComponentType", &[("BANNER", 0), ("MODAL", 1)]),
    (
        "CookieBannerSettings",
        &[
            ("componentType", 2),
            ("enabled", 1),
            ("locale", 11),
            ("policyLink", 10),
            ("policyUrl", 8),
            ("text", 9),
            ("triggerComponentType", 7),
            ("triggerXAlignment", 5),
            ("triggerYAlignment", 6),
            ("xAlignment", 3),
            ("yAlignment", 4),
        ],
    ),
    (
        "CookieBannerText",
        &[
            ("acceptText", 5),
            ("acknowledgeText", 6),
            ("analyticsDescription", 12),
            ("analyticsText", 11),
            ("bannerDisclaimerExplicit", 2),
            ("bannerDisclaimerImplicit", 3),
            ("bannerHeader", 1),
            ("manageText", 7),
            ("marketingDescription", 16),
            ("marketingText", 15),
            ("necessaryDescription", 10),
            ("necessaryText", 9),
            ("policyLabel", 4),
            ("preferencesDescription", 14),
            ("preferencesText", 13),
            ("rejectText", 8),
            ("saveLabel", 17),
            ("triggerLabel", 18),
        ],
    ),
    ("CookieXAlignment", &[("CENTER", 1), ("LEFT", 0), ("RIGHT", 2)]),
    ("CookieYAlignment", &[("BOTTOM", 2), ("CENTER", 1), ("TOP", 0)]),
    ("CooperRevertData", &[("originalValues", 1)]),
    ("CooperTemplateData", &[("type", 1)]),
    (
        "CooperTemplateType",
        &[
            ("BANNER_STANDARD", 36),
            ("BANNER_ULTRAWIDE", 38),
            ("BANNER_WIDE", 37),
            ("CARD_HORIZONTAL", 32),
            ("CARD_VERTICAL", 33),
            ("CUSTOM", 0),
            ("FACEBOOK_AD_PORTRAIT", 10),
            ("FACEBOOK_AD_SQUARE", 11),
            ("FACEBOOK_COVER_PHOTO", 8),
            ("FACEBOOK_EVENT_COVER", 9),
            ("FACEBOOK_POST", 7),
            ("FACEBOOK_POST_PORTRAIT", 48),
            ("FACEBOOK_POST_SQUARE", 47),
            ("FACEBOOK_STORY", 49),
            ("GOOGLE_BANNER_LEADERBOARD_AD", 56),
            ("GOOGLE_BILLBOARD_AD", 55),
            ("GOOGLE_HALF_PAGE_AD", 53),
            ("GOOGLE_LARGE_AD", 28),
            ("GOOGLE_LARGE_LEADERBOARD_AD", 54),
            ("GOOGLE_LARGE_MOBILE_BANNER_AD", 59),
            ("GOOGLE_LEADERBOARD_AD", 27),
            ("GOOGLE_MED_AD", 29),
            ("GOOGLE_MOBILE_BANNER_AD", 30),
            ("GOOGLE_MOBILE_INTERSTITIAL_AD", 60),
            ("GOOGLE_MOBILE_LEADERBOARD_BANNER_AD", 58),
            ("GOOGLE_MOBILE_MED_RECTANGLE_AD", 61),
            ("GOOGLE_NARROW_SKYSCRAPER_AD", 52),
            ("GOOGLE_SKYSCRAPER_AD", 31),
            ("GOOGLE_SMALL_SQUARE_AD", 51),
            ("GOOGLE_SQUARE_AD", 50),
            ("GOOGLE_TOP_BANNER_AD", 57),
            ("INSTA_AD", 6),
            ("INSTA_AD_PORTRAIT", 44),
            ("INSTA_POST_PORTRAIT", 4),
            ("INSTA_POST_SQUARE", 3),
            ("INSTA_POST_TALL_PORTRAIT", 45),
            ("INSTA_REEL_COVER", 41),
            ("INSTA_STORY", 5),
            ("LINKEDIN_AD_LANDSCAPE", 20),
            ("LINKEDIN_AD_SQUARE", 21),
            ("LINKEDIN_AD_VERTICAL", 22),
            ("LINKEDIN_ARTICLE_BANNER", 19),
            ("LINKEDIN_POST", 2),
            ("LINKEDIN_POST_LANDSCAPE", 17),
            ("LINKEDIN_POST_PORTRAIT", 16),
            ("LINKEDIN_POST_SQUARE", 15),
            ("LINKEDIN_PROFILE_BANNER", 18),
            ("NAME_TAG_LANDSCAPE", 40),
            ("NAME_TAG_PORTRAIT", 39),
            ("PINTEREST_AD_PIN", 12),
            ("PINTEREST_AD_SQUARE", 64),
            ("PINTEREST_PIN_SQUARE", 63),
            ("PINTEREST_PIN_STANDARD", 62),
            ("POSTER", 35),
            ("PRINT_A4", 65),
            ("PRINT_US_LETTER", 34),
            ("TIKTOK_POST", 43),
            ("TWITCH_BANNER", 26),
            ("TWITTER_BANNER", 13),
            ("TWITTER_POST", 1),
            ("TWITTER_POST_SQUARE", 46),
            ("YOUTUBE_AD", 25),
            ("YOUTUBE_BANNER", 24),
            ("YOUTUBE_THUMBNAIL", 23),
            ("ZOOM_BACKGROUND", 42),
        ],
    ),
    (
        "CursorBehavior",
        &[("cursorGuid", 3), ("hotspotX", 1), ("hotspotY", 2), ("isDeleted", 4)],
    ),
    ("CursorReaction", &[("imageUrl", 1)]),
    ("CustomEffectData", &[("customEffectId", 1)]),
    ("CustomEffectId", &[("assetRef", 2), ("guid", 1)]),
    ("CustomEffects", &[("customEffects", 1)]),
    (
        "CustomToolArtifactRef",
        &[
            ("customToolId", 1),
            ("customToolVersion", 2),
            ("publishedCustomToolId", 3),
            ("publishedCustomToolVersionId", 4),
        ],
    ),
    ("DashMode", &[("CLIP", 0), ("STRETCH", 1)]),
    ("Decoration", &[("rects", 1), ("styleID", 2)]),
    ("DerivedBreakpointData", &[("overrides", 1)]),
    ("DerivedImmutableFrameData", &[("overrides", 1), ("version", 2)]),
    ("DerivedJsxData", &[("overrides", 1)]),
    (
        "DerivedTextData",
        &[
            ("baselines", 2),
            ("blockquotes", 5),
            ("decorations", 4),
            ("derivedLines", 12),
            ("fontMetaData", 6),
            ("glyphs", 3),
            ("hyperlinkBoxes", 7),
            ("layoutSize", 1),
            ("logicalIndexToCharacterOffsetMap", 10),
            ("mentionBoxes", 11),
            ("truncatedHeight", 9),
            ("truncationStartIndex", 8),
        ],
    ),
    ("DerivedTextLineData", &[("directionality", 1)]),
    ("DesignFullPageViewState", &[("DESIGN_SYSTEM", 1), ("NONE", 0), ("VARIABLES", 2)]),
    (
        "DeveloperRelatedLink",
        &[("fileKey", 2), ("linkName", 3), ("linkUrl", 4), ("nodeId", 1)],
    ),
    ("DeviceRotation", &[("CCW_90", 1), ("NONE", 0)]),
    ("DiagramLayoutPaused", &[("NO", 0), ("YES", 1)]),
    ("DiagramLayoutRuleType", &[("NONE", 0), ("TREE", 1)]),
    ("DiagramParentIndex", &[("guid", 1), ("position", 2)]),
    (
        "DiffChunk",
        &[
            ("basisParentHierarchy", 8),
            ("basisParentHierarchyGuids", 10),
            ("canvasId", 4),
            ("canvasIsInternal", 6),
            ("canvasName", 5),
            ("chunksAffectingThisChunk", 7),
            ("displayNode", 3),
            ("nodeChanges", 1),
            ("parentHierarchy", 9),
            ("parentHierarchyGuids", 11),
            ("phase", 2),
        ],
    ),
    (
        "DiffPayload",
        &[
            ("basisParentNodeChanges", 5),
            ("blobs", 2),
            ("diffBasis", 4),
            ("diffChunks", 3),
            ("diffType", 7),
            ("nodeChanges", 1),
            ("parentNodeChanges", 6),
        ],
    ),
    ("DiffType", &[("BRANCHING", 0), ("NODE_CHANGES_ONLY", 1)]),
    ("Directionality", &[("LTR", 0), ("RTL", 1)]),
    ("DirectionalityIntent", &[("EXPLICIT", 1), ("IMPLICIT", 0)]),
    ("DocumentColorProfile", &[("DISPLAY_P3", 2), ("LEGACY", 0), ("SRGB", 1)]),
    ("DynamicStrokeSettings", &[("frequency", 1), ("smoothen", 3), ("wiggle", 2)]),
    ("EasingData", &[("easingType", 1), ("easingValue", 2)]),
    (
        "EasingType",
        &[
            ("CUSTOM_CUBIC", 7),
            ("CUSTOM_SPRING", 10),
            ("GENTLE_SPRING", 9),
            ("HOLD", 14),
            ("INOUT_BACK_CUBIC", 6),
            ("INOUT_CUBIC", 2),
            ("IN_BACK_CUBIC", 4),
            ("IN_CUBIC", 0),
            ("LINEAR", 3),
            ("OUT_BACK_CUBIC", 5),
            ("OUT_CUBIC", 1),
            ("SPRING", 8),
            ("SPRING_PRESET_ONE", 11),
            ("SPRING_PRESET_THREE", 13),
            ("SPRING_PRESET_TWO", 12),
        ],
    ),
    (
        "EditInfo",
        &[("createdAt", 4), ("lastEditedAt", 3), ("timestampIso8601", 1), ("userId", 2)],
    ),
    ("EditScope", &[("editorType", 3), ("label", 2), ("type", 1)]),
    ("EditScopeInfo", &[("editScopeStacks", 1), ("snapshots", 2)]),
    ("EditScopeSnapshot", &[("frames", 1), ("nodeChangeFieldNumbers", 2)]),
    ("EditScopeStack", &[("stack", 1)]),
    (
        "EditScopeType",
        &[
            ("AI", 8),
            ("AUTOSAVE", 7),
            ("INVALID", 0),
            ("ONBOARDING", 6),
            ("PLUGIN", 3),
            ("REST_API", 5),
            ("SYSTEM", 4),
            ("TEST_SETUP", 1),
            ("USER", 2),
        ],
    ),
    (
        "EditorType",
        &[
            ("COOPER", 5),
            ("DESIGN", 0),
            ("DEV_HANDOFF", 3),
            ("FIGMAKE", 7),
            ("FIGSPEC", 8),
            ("ILLUSTRATION", 6),
            ("SITES", 4),
            ("SLIDES", 2),
            ("WHITEBOARD", 1),
        ],
    ),
    (
        "Effect",
        &[
            ("axis", 16),
            ("bevelSize", 33),
            ("blendMode", 6),
            ("blurOpType", 19),
            ("chromaticAberration", 34),
            ("chromaticAberrationVar", 40),
            ("clipToShape", 23),
            ("color", 2),
            ("colorVar", 10),
            ("componentPropAssignments", 44),
            ("count", 14),
            ("customEffectId", 43),
            ("density", 25),
            ("densityVar", 52),
            ("effectOpacityVar", 53),
            ("endOffset", 28),
            ("endOffsetXVar", 48),
            ("endOffsetYVar", 49),
            ("id", 55),
            ("noiseSize", 22),
            ("noiseSizeXVar", 50),
            ("noiseSizeYVar", 51),
            ("noiseType", 26),
            ("offset", 3),
            ("opacity", 27),
            ("order", 18),
            ("radius", 4),
            ("radiusVar", 9),
            ("reflectionDistance", 35),
            ("refractionIntensity", 36),
            ("refractionIntensityVar", 42),
            ("refractionRadius", 30),
            ("refractionRadiusVar", 37),
            ("repeatType", 15),
            ("secondaryColor", 24),
            ("secondaryColorVar", 54),
            ("seed", 29),
            ("showShadowBehindNode", 8),
            ("specularAngle", 31),
            ("specularAngleVar", 38),
            ("specularIntensity", 32),
            ("specularIntensityVar", 39),
            ("splayVar", 41),
            ("spread", 7),
            ("spreadVar", 11),
            ("startOffset", 20),
            ("startOffsetXVar", 46),
            ("startOffsetYVar", 47),
            ("startRadius", 21),
            ("startRadiusVar", 45),
            ("type", 1),
            ("unitType", 17),
            ("visible", 5),
            ("xVar", 12),
            ("yVar", 13),
        ],
    ),
    ("EffectAxis", &[("X", 0), ("X_AND_Y", 2), ("Y", 1)]),
    (
        "EffectType",
        &[
            ("BACKGROUND_BLUR", 3),
            ("CUSTOM", 9),
            ("DROP_SHADOW", 1),
            ("FOREGROUND_BLUR", 2),
            ("GLASS", 8),
            ("GRAIN", 6),
            ("INNER_SHADOW", 0),
            ("NOISE", 7),
            ("REPEAT", 4),
            ("SYMMETRY", 5),
        ],
    ),
    (
        "EmbedData",
        &[
            ("description", 12),
            ("embedType", 7),
            ("embedVersionId", 13),
            ("faviconImageHash", 9),
            ("height", 6),
            ("isPublishedSite", 14),
            ("originalText", 11),
            ("provider", 10),
            ("srcUrl", 2),
            ("thumbnailImageHash", 8),
            ("thumbnailUrl", 4),
            ("title", 3),
            ("url", 1),
            ("width", 5),
        ],
    ),
    ("EmbeddedPrototypeData", &[("nodeId", 1), ("sessionId", 2)]),
    ("EmojiImageSet", &[("APPLE", 0), ("NOTO", 1)]),
    (
        "EncodedOffsetsIndex",
        &[
            ("blobsFieldOffset", 3),
            ("nodeChangeOffsets", 4),
            ("nodeChangesFieldLength", 2),
            ("nodeChangesFieldOffset", 1),
        ],
    ),
    ("ExportBackgroundType", &[("GRID", 2), ("SOLID", 0), ("TRANSPARENT", 1)]),
    (
        "ExportColorProfile",
        &[("CMYK", 3), ("DISPLAY_P3_V4", 2), ("DOCUMENT", 0), ("SRGB", 1)],
    ),
    ("ExportConstraint", &[("type", 1), ("value", 2)]),
    (
        "ExportConstraintType",
        &[("CONTENT_HEIGHT", 2), ("CONTENT_SCALE", 0), ("CONTENT_WIDTH", 1)],
    ),
    ("ExportSVGIDMode", &[("ALWAYS", 1), ("IF_NEEDED", 0)]),
    (
        "ExportSettings",
        &[
            ("backgroundType", 15),
            ("colorProfile", 10),
            ("constraint", 3),
            ("contentsOnly", 7),
            ("frameRate", 13),
            ("imageType", 2),
            ("loopCount", 14),
            ("quality", 11),
            ("suffix", 1),
            ("svgDataName", 4),
            ("svgForceStrokeMasks", 8),
            ("svgIDMode", 5),
            ("svgOutlineText", 6),
            ("useAbsoluteBounds", 9),
            ("useBicubicSampler", 12),
        ],
    ),
    ("Expression", &[("expressionArguments", 2), ("expressionFunction", 1)]),
    (
        "ExpressionFunction",
        &[
            ("ADDITION", 0),
            ("AND", 11),
            ("COMPOSE_COLOR", 20),
            ("DIVIDE", 4),
            ("EQUALS", 5),
            ("GREATER_THAN", 9),
            ("GREATER_THAN_OR_EQUAL", 10),
            ("IS_TRUTHY", 18),
            ("KEYFRAME", 19),
            ("LESS_THAN", 7),
            ("LESS_THAN_OR_EQUAL", 8),
            ("MULTIPLY", 3),
            ("NEGATE", 17),
            ("NOT", 13),
            ("NOT_EQUAL", 6),
            ("OR", 12),
            ("RESOLVE_VARIANT", 2),
            ("STRINGIFY", 14),
            ("SUBTRACTION", 1),
            ("TERNARY", 15),
            ("VAR_MODE_LOOKUP", 16),
        ],
    ),
    ("FileUpdate", &[("contents", 2), ("isDeleted", 3), ("name", 1)]),
    (
        "FilterColorAdjust",
        &[
            ("detail", 4),
            ("exposure", 5),
            ("highlights", 3),
            ("shadows", 2),
            ("temperature", 7),
            ("tint", 1),
            ("vibrance", 8),
            ("vignette", 6),
        ],
    ),
    ("FirstDraftData", &[("generationId", 1), ("kit", 2)]),
    ("FirstDraftKit", &[("key", 1), ("type", 2)]),
    ("FirstDraftKitElementData", &[("type", 1)]),
    (
        "FirstDraftKitElementType",
        &[("BUILDING_BLOCK", 1), ("GROUPED_COMPONENT", 2), ("NONE", 0)],
    ),
    ("FirstDraftKitType", &[("LIBRARY", 1), ("LOCAL", 0), ("NONE", 2)]),
    (
        "FixedOrderTransform3d",
        &[
            ("perspective", 1),
            ("rotateX", 3),
            ("rotateY", 4),
            ("rotateZ", 5),
            ("translateZ", 2),
        ],
    ),
    (
        "FlappType",
        &[("ALIGNMENT", 3), ("EMBED", 1), ("FACEPILE", 2), ("POLL", 0), ("YOUTUBE", 4)],
    ),
    ("FocusBehavior", &[("isDeleted", 3), ("state", 2), ("transition", 1)]),
    ("FontIndex", &[("emojis", 4), ("files", 2), ("renames", 3), ("schemaVersion", 1)]),
    (
        "FontMetaData",
        &[
            ("fontDigest", 3),
            ("fontLineHeight", 2),
            ("fontStyle", 4),
            ("fontWeight", 5),
            ("key", 1),
        ],
    ),
    ("FontName", &[("family", 1), ("postscript", 3), ("style", 2)]),
    ("FontStyle", &[("ITALIC", 1), ("NORMAL", 0)]),
    (
        "FontVariantCaps",
        &[
            ("ALL_PETITE", 4),
            ("ALL_SMALL", 2),
            ("NORMAL", 0),
            ("PETITE", 3),
            ("SMALL", 1),
            ("TITLING", 6),
            ("UNICASE", 5),
        ],
    ),
    ("FontVariantNumericFigure", &[("LINING", 1), ("NORMAL", 0), ("OLDSTYLE", 2)]),
    ("FontVariantNumericFraction", &[("DIAGONAL", 1), ("NORMAL", 0), ("STACKED", 2)]),
    ("FontVariantNumericSpacing", &[("NORMAL", 0), ("PROPORTIONAL", 1), ("TABULAR", 2)]),
    ("FontVariantPosition", &[("NORMAL", 0), ("SUB", 1), ("SUPER", 2)]),
    ("FontVariation", &[("axisName", 2), ("axisTag", 1), ("value", 3)]),
    ("GUID", &[("localID", 2), ("sessionID", 1)]),
    ("GUIDAndEncodedOffset", &[("guid", 1), ("offset", 2)]),
    ("GUIDGridTrackSizeMap", &[("entries", 1)]),
    ("GUIDGridTrackSizeMapEntry", &[("id", 1), ("trackSize", 2)]),
    ("GUIDMapping", &[("from", 1), ("to", 2)]),
    ("GUIDPath", &[("guids", 1)]),
    ("GUIDPathMapping", &[("id", 1), ("path", 2)]),
    ("GUIDPositionMap", &[("entries", 1)]),
    ("GUIDPositionMapEntry", &[("id", 1), ("position", 2)]),
    ("GitRepoRef", &[("gitRef", 3), ("gitRepo", 2), ("provider", 1)]),
    ("GitRepoRefProvider", &[("GITHUB", 1), ("OTHER", 2), ("UGIT", 0)]),
    (
        "Glyph",
        &[
            ("advance", 6),
            ("commandsBlob", 1),
            ("emojiCodePoints", 7),
            ("emojiImageSet", 8),
            ("firstCharacter", 5),
            ("fontSize", 4),
            ("position", 2),
            ("rotation", 9),
            ("styleID", 3),
        ],
    ),
    ("Gradient", &[("stops", 1)]),
    ("GradientStop", &[("color", 2), ("position", 1)]),
    ("GridAutoTracks", &[("NONE", 0), ("ROWS", 1)]),
    ("GridChildAlign", &[("AUTO", 0), ("CENTER", 2), ("MAX", 3), ("MIN", 1)]),
    ("GridTrackSize", &[("maxSizing", 2), ("minSizing", 1)]),
    ("GridTrackSizingFunction", &[("type", 1), ("value", 2)]),
    ("GridTrackSizingType", &[("FIXED", 1), ("FLEX", 0), ("HUG", 2)]),
    ("Guide", &[("axis", 1), ("guid", 3), ("offset", 2)]),
    (
        "HTMLTag",
        &[
            ("A", 30),
            ("ABBR", 38),
            ("ADDRESS", 14),
            ("ARTICLE", 1),
            ("ASIDE", 4),
            ("AUTO", 0),
            ("B", 51),
            ("BDI", 54),
            ("BDO", 55),
            ("BLOCKQUOTE", 18),
            ("BR", 57),
            ("BUTTON", 65),
            ("CITE", 35),
            ("CODE", 44),
            ("DATA", 42),
            ("DATALIST", 67),
            ("DD", 25),
            ("DFN", 37),
            ("DIV", 29),
            ("DL", 23),
            ("DT", 24),
            ("EM", 31),
            ("FIELDSET", 74),
            ("FIGCAPTION", 27),
            ("FIGURE", 26),
            ("FOOTER", 13),
            ("FORM", 62),
            ("H1", 5),
            ("H2", 6),
            ("H3", 7),
            ("H4", 8),
            ("H5", 9),
            ("H6", 10),
            ("HEADER", 12),
            ("HGROUP", 11),
            ("HR", 16),
            ("I", 50),
            ("IMG", 61),
            ("INPUT", 64),
            ("KBD", 47),
            ("LABEL", 63),
            ("LEGEND", 75),
            ("LI", 22),
            ("MAIN", 28),
            ("MARK", 53),
            ("MENU", 21),
            ("METER", 73),
            ("NAV", 3),
            ("OL", 19),
            ("OPTGROUP", 68),
            ("OPTION", 69),
            ("OUTPUT", 71),
            ("P", 15),
            ("PICTURE", 59),
            ("PRE", 17),
            ("PROGRESS", 72),
            ("Q", 36),
            ("RP", 41),
            ("RT", 40),
            ("RUBY", 39),
            ("S", 34),
            ("SAMP", 46),
            ("SECTION", 2),
            ("SELECT", 66),
            ("SMALL", 33),
            ("SOURCE", 60),
            ("SPAN", 56),
            ("STRONG", 32),
            ("SUB", 48),
            ("SUP", 49),
            ("TEXTAREA", 70),
            ("TIME", 43),
            ("U", 52),
            ("UL", 20),
            ("VAR", 45),
            ("VIDEO", 76),
            ("WBR", 58),
        ],
    ),
    ("HandoffStatusMap", &[("entries", 1)]),
    ("HandoffStatusMapEntry", &[("guid", 1), ("handoffStatus", 2)]),
    ("Heartbeat", &[("BACKGROUND", 1), ("FOREGROUND", 0)]),
    ("HoverBehavior", &[("isDeleted", 3), ("state", 2), ("transition", 1)]),
    ("HubFileAttribution", &[("hubFileId", 1), ("hubFileName", 2)]),
    ("Hyperlink", &[("cmsTarget", 4), ("guid", 2), ("openInNewTab", 3), ("url", 1)]),
    (
        "HyperlinkBox",
        &[
            ("bounds", 1),
            ("cmsTarget", 5),
            ("guid", 3),
            ("hyperlinkID", 4),
            ("openInNewTab", 6),
            ("url", 2),
        ],
    ),
    ("Image", &[("dataBlob", 3), ("hash", 1), ("name", 2)]),
    ("ImageImport", &[("image", 2), ("name", 1)]),
    ("ImageImportMap", &[("imports", 1)]),
    (
        "ImageParameterValue",
        &[
            ("altText", 3),
            ("animatedImage", 6),
            ("animationFrame", 7),
            ("image", 1),
            ("imageThumbnail", 2),
            ("originalImageHeight", 4),
            ("originalImageWidth", 5),
        ],
    ),
    ("ImageScaleMode", &[("FILL", 2), ("FIT", 1), ("STRETCH", 0), ("TILE", 3)]),
    (
        "ImageType",
        &[("GIF", 5), ("JPEG", 1), ("MP4", 4), ("PDF", 3), ("PNG", 0), ("SVG", 2)],
    ),
    ("ImportedCodeFileEntry", &[("codeFileId", 1)]),
    ("ImportedCodeFiles", &[("entries", 1)]),
    ("IndexEmojiSequence", &[("codepoints", 1)]),
    ("IndexEmojis", &[("revision", 1), ("sequences", 3), ("sizes", 2)]),
    ("IndexFamilyRename", &[("newFamily", 2), ("oldFamily", 1)]),
    ("IndexFamilyStylesRename", &[("familyName", 1), ("styleRenames", 2)]),
    (
        "IndexFontFile",
        &[
            ("family", 3),
            ("filename", 1),
            ("styles", 4),
            ("useFontOpticalSize", 6),
            ("variationAxes", 5),
            ("version", 2),
        ],
    ),
    (
        "IndexFontStyle",
        &[
            ("italic", 4),
            ("name", 1),
            ("postscript", 2),
            ("stretch", 5),
            ("variationAxisValues", 6),
            ("weight", 3),
        ],
    ),
    (
        "IndexFontVariationAxis",
        &[("defaultValue", 5), ("max", 4), ("min", 3), ("name", 2), ("tag", 1)],
    ),
    ("IndexFontVariationAxisValue", &[("tag", 1), ("value", 2)]),
    ("IndexRange", &[("endIndexExclusive", 2), ("startIndex", 1)]),
    ("IndexRenames", &[("family", 1), ("style", 2)]),
    ("IndexStyleRename", &[("newStyle", 2), ("oldStyle", 1)]),
    ("InheritedVariableEntry", &[("variableId", 1)]),
    ("InheritedVariablesData", &[("variableIds", 1)]),
    ("InputConfig", &[("max", 3), ("min", 2), ("unit", 1)]),
    (
        "InstanceOverrideStash",
        &[("componentKey", 2), ("overridePathOfSwappedInstance", 1), ("overrides", 3)],
    ),
    (
        "InstanceOverrideStashV2",
        &[("localSymbolID", 2), ("overridePathOfSwappedInstance", 1), ("overrides", 3)],
    ),
    (
        "InstanceStateChange",
        &[
            ("hotspotStablePath", 3),
            ("instanceStablePath", 4),
            ("interactionID", 2),
            ("phase", 5),
            ("stateID", 1),
        ],
    ),
    ("InstanceSwapPreferredValue", &[("key", 2), ("type", 1)]),
    ("InstanceSwapPreferredValueType", &[("COMPONENT", 0), ("STATE_GROUP", 1)]),
    (
        "InteractionType",
        &[
            ("AFTER_TIMEOUT", 1),
            ("DRAG", 9),
            ("MOUSE_DOWN", 5),
            ("MOUSE_ENTER", 14),
            ("MOUSE_IN", 2),
            ("MOUSE_LEAVE", 15),
            ("MOUSE_OUT", 3),
            ("MOUSE_UP", 6),
            ("NONE", 8),
            ("ON_CLICK", 0),
            ("ON_HOVER", 4),
            ("ON_KEY_DOWN", 10),
            ("ON_MEDIA_END", 13),
            ("ON_MEDIA_HIT", 12),
            ("ON_PRESS", 7),
            ("ON_VOICE", 11),
        ],
    ),
    (
        "InteractiveSlideElementChange",
        &[("anonymousUserID", 2), ("nodeID", 3), ("responseData", 4), ("userID", 1)],
    ),
    ("InternalDataForTest", &[("testFieldA", 1)]),
    ("InternalEnumForTest", &[("OLD", 1)]),
    (
        "InterpolationColorSpace",
        &[("DEFAULT", 0), ("HSL", 3), ("OKLAB", 1), ("OKLCH", 2), ("SRGB_LINEAR", 4)],
    ),
    (
        "InterpolationHueMethod",
        &[("DECREASING", 3), ("INCREASING", 2), ("LONGER", 1), ("SHORTER", 0)],
    ),
    ("InterpolationType", &[("BEZIER", 1), ("HOLD", 0), ("SPRING", 2)]),
    ("JsRuntimeAlias", &[("lookupKey", 1)]),
    ("JsxData", &[("overrides", 1)]),
    ("KeyTrigger", &[("keyCodes", 1), ("triggerDevice", 2)]),
    (
        "KeyframeAnyValue",
        &[("colorValue", 2), ("floatValue", 1), ("textDataValue", 3), ("vectorValue", 4)],
    ),
    (
        "KeyframeBindingEffectParametrizedField",
        &[
            ("CHROMATIC_ABERRATION", 9),
            ("COLOR", 5),
            ("DENSITY", 19),
            ("EFFECT_OPACITY", 20),
            ("END_OFFSET_X", 15),
            ("END_OFFSET_Y", 16),
            ("MISSING", 0),
            ("NOISE_SIZE_X", 17),
            ("NOISE_SIZE_Y", 18),
            ("OFFSET_X", 1),
            ("OFFSET_Y", 2),
            ("RADIUS", 3),
            ("REFRACTION_INTENSITY", 11),
            ("REFRACTION_RADIUS", 6),
            ("SECONDARY_COLOR", 21),
            ("SPECULAR_ANGLE", 7),
            ("SPECULAR_INTENSITY", 8),
            ("SPLAY", 10),
            ("SPREAD", 4),
            ("START_OFFSET_X", 13),
            ("START_OFFSET_Y", 14),
            ("START_RADIUS", 12),
        ],
    ),
    ("KeyframeOperation", &[("OFFSET", 2), ("SCALE", 1), ("SET", 0)]),
    (
        "KeyframeTrackAnyParameter",
        &[("animationPreset", 2), ("animationStyleBindingId", 3), ("manual", 1)],
    ),
    ("KeyframeTrackId", &[("assetRef", 2), ("guid", 1)]),
    ("KeyframeTrackParameter", &[("type", 2), ("value", 1)]),
    (
        "KeyframeTrackParameterType",
        &[("ANIMATION_PRESET", 2), ("INVALID", 0), ("MANUAL", 1)],
    ),
    ("KeyframeTrackParameterValue", &[("parameters", 1)]),
    ("KeyframeValueData", &[("value", 1), ("valueType", 2)]),
    (
        "KeyframeValueType",
        &[("COLOR", 2), ("FLOAT", 0), ("INVALID", 1), ("TEXT_DATA", 3), ("VECTOR", 4)],
    ),
    (
        "LayoutGrid",
        &[
            ("axis", 2),
            ("color", 8),
            ("gutterSize", 7),
            ("gutterSizeVar", 13),
            ("numSections", 4),
            ("numSectionsVar", 10),
            ("offset", 5),
            ("offsetVar", 11),
            ("pattern", 9),
            ("sectionSize", 6),
            ("sectionSizeVar", 12),
            ("type", 1),
            ("visible", 3),
        ],
    ),
    ("LayoutGridPattern", &[("GRID", 1), ("STRIPES", 0)]),
    ("LayoutGridType", &[("CENTER", 1), ("MAX", 3), ("MIN", 0), ("STRETCH", 2)]),
    ("LeadingTrim", &[("CAP_HEIGHT", 1), ("NONE", 0)]),
    ("LibraryMoveHistoryItem", &[("sourceComponentKey", 2), ("sourceNodeId", 1)]),
    ("LibraryMoveInfo", &[("oldKey", 1), ("pasteFileKey", 2)]),
    ("Line", &[("a", 1), ("b", 2)]),
    ("LineConfig", &[("mode", 1), ("unit", 2)]),
    (
        "LineType",
        &[
            ("BLOCKQUOTE", 3),
            ("HEADER", 4),
            ("ORDERED_LIST", 1),
            ("PLAIN", 0),
            ("UNORDERED_LIST", 2),
        ],
    ),
    ("LinkBehavior", &[("openInNewWindow", 4), ("page", 3), ("type", 1), ("url", 2)]),
    ("LinkBehaviorType", &[("PAGE", 2), ("URL", 1)]),
    (
        "LinkPreviewData",
        &[
            ("description", 4),
            ("faviconImageHash", 6),
            ("provider", 3),
            ("thumbnailImageHash", 5),
            ("thumbnailImageHeight", 8),
            ("thumbnailImageWidth", 7),
            ("title", 2),
            ("url", 1),
        ],
    ),
    ("LockMode", &[("ALL", 1), ("BACKGROUND_ONLY", 2), ("NONE", 0)]),
    ("ManagedStringAlias", &[("managedStringId", 1), ("placeholderValues", 2)]),
    ("ManagedStringConcatenateAstNodeData", &[("values", 1)]),
    ("ManagedStringContentSchema", &[("V0", 0)]),
    (
        "ManagedStringData",
        &[
            ("content", 4),
            ("contentSchema", 5),
            ("context", 2),
            ("key", 1),
            ("locale", 3),
        ],
    ),
    ("ManagedStringFormatType", &[("DATE", 1), ("NUMBER", 3), ("TEXT", 0), ("TIME", 2)]),
    ("ManagedStringId", &[("assetRef", 2), ("guid", 1)]),
    (
        "ManagedStringNode",
        &[
            ("concatenateNodeData", 3),
            ("placeholderNodeData", 5),
            ("pluralNodeData", 4),
            ("textNodeData", 2),
            ("type", 1),
        ],
    ),
    (
        "ManagedStringNodeType",
        &[("CONCATENATE", 1), ("PLACEHOLDER", 3), ("PLURAL", 2), ("TEXT", 0)],
    ),
    (
        "ManagedStringPlaceholderAstNodeData",
        &[("formatPattern", 3), ("formatType", 2), ("identifier", 1)],
    ),
    ("ManagedStringPlaceholderMapEntry", &[("key", 1), ("value", 2)]),
    ("ManagedStringPluralAstNodeData", &[("conditions", 2), ("identifier", 1)]),
    (
        "ManagedStringPluralType",
        &[("FEW", 3), ("MANY", 4), ("ONE", 1), ("OTHER", 5), ("TWO", 2), ("ZERO", 0)],
    ),
    ("ManagedStringPluralTypeMapEntry", &[("key", 1), ("value", 2)]),
    ("ManagedStringTextNodeData", &[("value", 1)]),
    ("ManualKeyframeTrackParameter", &[("keyframeTrackId", 1), ("timelineDefId", 2)]),
    (
        "MarqueeBehavior",
        &[
            ("direction", 1),
            ("isDeleted", 7),
            ("pauseOnHover", 6),
            ("shouldLoopInfinitely", 3),
            ("shouldLoopInfinitelyVar", 5),
            ("speed", 2),
            ("speedVar", 4),
        ],
    ),
    ("MaskType", &[("ALPHA", 0), ("LUMINANCE", 2), ("OUTLINE", 1)]),
    (
        "Matrix",
        &[("m00", 1), ("m01", 2), ("m02", 3), ("m10", 4), ("m11", 5), ("m12", 6)],
    ),
    (
        "Matrix4f",
        &[
            ("m00", 1),
            ("m01", 2),
            ("m02", 3),
            ("m03", 4),
            ("m10", 5),
            ("m11", 6),
            ("m12", 7),
            ("m13", 8),
            ("m20", 9),
            ("m21", 10),
            ("m22", 11),
            ("m23", 12),
            ("m30", 13),
            ("m31", 14),
            ("m32", 15),
            ("m33", 16),
        ],
    ),
    (
        "MediaAction",
        &[
            ("MUTE", 3),
            ("PAUSE", 1),
            ("PLAY", 0),
            ("SET_PLAYBACK_RATE", 9),
            ("SKIP_BACKWARD", 7),
            ("SKIP_FORWARD", 6),
            ("SKIP_TO", 8),
            ("TOGGLE_MUTE_UNMUTE", 5),
            ("TOGGLE_PLAY_PAUSE", 2),
            ("UNMUTE", 4),
        ],
    ),
    (
        "Mention",
        &[
            ("fileKey", 4),
            ("id", 1),
            ("mentionedByUserId", 3),
            ("mentionedByUserIdInt", 7),
            ("mentionedUserGroupId", 8),
            ("mentionedUserId", 2),
            ("mentionedUserIdInt", 6),
            ("source", 5),
        ],
    ),
    (
        "MentionBox",
        &[
            ("bounds", 1),
            ("endIndex", 3),
            ("isValid", 4),
            ("mentionKey", 5),
            ("startIndex", 2),
        ],
    ),
    ("MentionSource", &[("COPY_DUPLICATE", 1), ("DEFAULT", 0), ("SILENT_INSERT", 2)]),
    (
        "Message",
        &[
            ("access", 8),
            ("ackID", 3),
            ("annotationCategories", 39),
            ("blobBaseIndex", 30),
            ("blobs", 6),
            ("broadcasts", 24),
            ("buzzApprovalChange", 44),
            ("clientRenderedMetadata", 40),
            ("clipboardSelectionRegions", 33),
            ("dirtyFromInitialLoad", 31),
            ("encodedOffsetsIndex", 34),
            ("fileVersion", 18),
            ("hasRepeatingContent", 35),
            ("interactiveSlideElementChange", 32),
            ("isCut", 21),
            ("isRetransmission", 37),
            ("localRedoStack", 23),
            ("localUndoStack", 22),
            ("nodeChanges", 4),
            ("nodeChangesMetadata", 17),
            ("nodeStatusChange", 36),
            ("objectAnimations", 43),
            ("pasteAssetType", 41),
            ("pasteBranchSourceFileKey", 26),
            ("pasteEditorType", 27),
            ("pasteFileKey", 14),
            ("pasteID", 12),
            ("pasteIsPartiallyOutsideEnclosingFrame", 19),
            ("pasteOffset", 13),
            ("pastePageId", 20),
            ("postSyncActions", 28),
            ("publishedAssetGuids", 29),
            ("reconnectSequenceNumber", 25),
            ("sceneGraphQueries", 16),
            ("sceneGraphQueryMode", 45),
            ("sentTimestamp", 38),
            ("sessionID", 2),
            ("signalName", 7),
            ("signalPayload", 15),
            ("stableSessionID", 42),
            ("styleSetContentType", 11),
            ("styleSetName", 9),
            ("styleSetType", 10),
            ("type", 1),
            ("userChanges", 5),
        ],
    ),
    (
        "MessageType",
        &[
            ("BUZZ_APPROVAL_CHANGE", 24),
            ("CLIENT_BROADCAST", 14),
            ("CLIENT_RENDERED", 23),
            ("DIFF", 13),
            ("INTERACTIVE_SLIDE_CHANGE", 18),
            ("JOIN_END", 3),
            ("JOIN_END_INCREMENTAL_RECONNECT", 21),
            ("JOIN_START", 0),
            ("JOIN_START_JOURNALED", 15),
            ("JOIN_START_SKIP_RELOAD", 7),
            ("NODE_CHANGES", 1),
            ("NODE_STATUS_CHANGE", 22),
            ("NOTIFY_SHOULD_UPGRADE", 8),
            ("RECONNECT_SCENE_GRAPH_QUERY", 19),
            ("RECONNECT_SCENE_GRAPH_REPLY", 20),
            ("SCENE_GRAPH_QUERY", 11),
            ("SCENE_GRAPH_REPLY", 12),
            ("SIGNAL", 4),
            ("STREAM_END", 17),
            ("STREAM_START", 16),
            ("STYLE", 5),
            ("STYLE_SET", 6),
            ("UPGRADE_DONE", 9),
            ("UPGRADE_REFRESH", 10),
            ("USER_CHANGES", 2),
        ],
    ),
    ("MigrationStatus", &[("dsdCleanup", 1)]),
    ("ModuleId", &[("assetRef", 2), ("guid", 1)]),
    ("ModuleType", &[("MULTI_NODE", 2), ("NONE", 0), ("SINGLE_NODE", 1)]),
    (
        "Mouse",
        &[
            ("canvasGuid", 4),
            ("canvasSpaceLocation", 2),
            ("canvasSpaceSelectionBox", 3),
            ("cursor", 1),
            ("cursorHiddenReason", 5),
        ],
    ),
    (
        "MouseCursor",
        &[
            ("CROSSHAIR", 1),
            ("DEFAULT", 0),
            ("ERASER", 8),
            ("EYEDROPPER", 2),
            ("HAND", 3),
            ("HIGHLIGHTER", 9),
            ("LASSO", 10),
            ("MARKER", 7),
            ("PAINT_BUCKET", 4),
            ("PEN", 5),
            ("PENCIL", 6),
        ],
    ),
    ("MultiplayerFieldVersion", &[("counter", 1), ("sessionID", 2)]),
    ("MultiplayerMap", &[("entries", 1)]),
    ("MultiplayerMapEntry", &[("key", 1), ("value", 2)]),
    (
        "MusicInfo",
        &[
            ("isPaused", 1),
            ("isStopped", 5),
            ("lastReceivedSongTimestampMs", 4),
            ("messageID", 2),
            ("songID", 3),
        ],
    ),
    (
        "NavigationType",
        &[
            ("NAVIGATE", 0),
            ("OVERLAY", 1),
            ("SCROLL_TO", 4),
            ("SWAP", 2),
            ("SWAP_STATE", 3),
        ],
    ),
    (
        "NodeBehaviors",
        &[
            ("appear", 2),
            ("code", 10),
            ("cursor", 8),
            ("focus", 5),
            ("hover", 3),
            ("link", 1),
            ("marquee", 9),
            ("press", 4),
            ("scrollParallax", 6),
            ("scrollTransform", 7),
        ],
    ),
    (
        "NodeChange",
        &[
            ("accessibleHTMLTag", 302),
            ("accessibleLabel", 304),
            ("agendaMetadataMap", 328),
            ("agendaPositionMap", 327),
            ("aiCanvasPrompt", 494),
            ("aiChatThread", 496),
            ("aiEditScopeLabel", 408),
            ("aiEditedNodeChangeFieldNumbers", 405),
            ("ancestorPathBeforeDeletion", 235),
            ("animationPresets", 521),
            ("annotationCategories", 453),
            ("annotations", 369),
            ("arcData", 195),
            ("areSlidesManuallyIndented", 403),
            ("ariaAttributes", 357),
            ("ariaRole", 303),
            ("autoForkCode", 469),
            ("autoRename", 14),
            ("autoRenameTag", 66),
            ("backgroundColor", 50),
            ("backgroundColorTag", 102),
            ("backgroundEnabled", 15),
            ("backgroundEnabledTag", 67),
            ("backgroundOpacity", 19),
            ("backgroundOpacityTag", 71),
            ("backgroundPaints", 193),
            ("backingAnimationPresetId", 583),
            ("backingCodeComponentId", 429),
            ("backingNodeId", 499),
            ("backingVariableId", 378),
            ("backingVariableSetId", 377),
            ("behaviors", 404),
            ("belongsToCodeLibraryId", 427),
            ("bezierHandles", 508),
            ("blendMode", 9),
            ("blendModeTag", 61),
            ("blobRef", 537),
            ("booleanOperation", 36),
            ("booleanOperationTag", 88),
            ("borderBottomHidden", 288),
            ("borderBottomWeight", 296),
            ("borderLeftHidden", 289),
            ("borderLeftWeight", 297),
            ("borderRightHidden", 290),
            ("borderRightWeight", 298),
            ("borderStrokeWeightsIndependent", 299),
            ("borderTopHidden", 287),
            ("borderTopWeight", 295),
            ("bordersTakeSpace", 294),
            ("breakpointMinWidth", 501),
            ("brushType", 452),
            ("buzzApprovalNodeStatusInfo", 529),
            ("buzzApprovalRequests", 528),
            ("chatCompressionState", 485),
            ("chatMessages", 451),
            ("childReadingDirection", 346),
            ("clipId", 511),
            ("cmsConsumptionMap", 420),
            ("cmsRichTextStyleMap", 460),
            ("cmsSelector", 419),
            ("codeBehaviorData", 478),
            ("codeBlockLanguage", 259),
            ("codeBlockTheme", 433),
            ("codeChatMessagesKey", 484),
            ("codeComponentDescription", 547),
            ("codeCreatedFromDesign", 471),
            ("codeCreatedFromDesignNodeId", 481),
            ("codeEmbedInfo", 532),
            ("codeExamples", 525),
            ("codeExportName", 430),
            ("codeFileCanvasNodeId", 468),
            ("codeFilePath", 472),
            ("codeLibraryFormat", 519),
            ("codeObjectType", 516),
            ("codePreviewSettings", 531),
            ("codeSnapshot", 459),
            ("codeSnapshotInvalidatedAt", 480),
            ("codeSnapshotLayers", 589),
            ("codeSnapshotState", 431),
            ("codeSourceInfo", 558),
            ("codeSyntax", 358),
            ("collaborativeSourceCode", 444),
            ("colorProfile", 341),
            ("componentKey", 216),
            ("componentOrStateGroupKey", 502),
            ("componentOrStateGroupVersion", 503),
            ("componentPropAssignments", 268),
            ("componentPropDefs", 266),
            ("componentPropRefs", 267),
            ("connectionType", 182),
            ("connectionURL", 183),
            ("connectorBezierControlPoints", 479),
            ("connectorControlPoints", 253),
            ("connectorEnd", 243),
            ("connectorEndCap", 246),
            ("connectorLineStyle", 244),
            ("connectorStart", 242),
            ("connectorStartCap", 245),
            ("connectorTextMidpoint", 255),
            ("connectorType", 373),
            ("connectorVersion", 533),
            ("containerSupportsFillStrokeAndCorners", 220),
            ("containersSupportFillStrokeAndCorners", 222),
            ("contractedSize", 179),
            ("cooperRevertData", 421),
            ("cooperTemplateData", 461),
            ("cornerRadius", 20),
            ("cornerRadiusTag", 72),
            ("cornerSmoothing", 160),
            ("count", 10),
            ("countTag", 62),
            ("customEffects", 569),
            ("customToolArtifactRef", 588),
            ("dashPattern", 13),
            ("dashPatternTag", 65),
            ("defaultResponsiveSetId", 398),
            ("derivedBreakpointData", 500),
            ("derivedImmutableFrameData", 254),
            ("derivedImmutableFrameDataVersion", 338),
            ("derivedJsxData", 492),
            ("derivedSymbolData", 125),
            ("derivedSymbolDataLayoutVersion", 196),
            ("derivedTextData", 359),
            ("description", 318),
            ("destinationIsOverlay", 192),
            ("detachOpticalSizeFromFontSize", 261),
            ("detachedSymbolId", 342),
            ("developerRelatedLinks", 354),
            ("diagramLayoutPaused", 368),
            ("diagramLayoutRuleType", 366),
            ("diagramParentId", 363),
            ("diagramParentIndex", 367),
            ("disableJitDst", 567),
            ("documentColorProfile", 349),
            ("dynamicStrokeSettings", 448),
            ("easingData", 535),
            ("easingType", 156),
            ("editInfo", 331),
            ("editScopeInfo", 365),
            ("effects", 43),
            ("effectsTag", 95),
            ("embedData", 270),
            ("emojiImageSet", 391),
            ("exportBackgroundDisabled", 119),
            ("exportContentsOnly", 17),
            ("exportContentsOnlyTag", 69),
            ("exportSettings", 45),
            ("exportSettingsTag", 97),
            ("exportTextAsSVGText", 175),
            ("exportedFromCodeFileId", 428),
            ("fallbackGlyphs", 550),
            ("fileAssetIds", 383),
            ("fillGeometry", 51),
            ("fillGeometryTag", 103),
            ("fillPaints", 38),
            ("fillPaintsTag", 90),
            ("firstDraftData", 407),
            ("firstDraftKitElementData", 418),
            ("fixedChildrenDivider", 180),
            ("flappType", 402),
            ("fontName", 41),
            ("fontNameTag", 93),
            ("fontSize", 21),
            ("fontSizeTag", 73),
            ("fontVariantCaps", 136),
            ("fontVariantCommonLigatures", 127),
            ("fontVariantContextualLigatures", 128),
            ("fontVariantDiscretionaryLigatures", 129),
            ("fontVariantHistoricalLigatures", 130),
            ("fontVariantNumericFigure", 133),
            ("fontVariantNumericFraction", 135),
            ("fontVariantNumericSpacing", 134),
            ("fontVariantOrdinal", 131),
            ("fontVariantPosition", 137),
            ("fontVariantSlashedZero", 132),
            ("fontVariations", 260),
            ("fontVersion", 202),
            ("forceUnflatteningMappings", 228),
            ("frameMaskDisabled", 115),
            ("frameMaskDisabledTag", 116),
            ("gridAutoTracks", 555),
            ("gridChildHorizontalAlign", 477),
            ("gridChildVerticalAlign", 476),
            ("gridColumnAnchor", 440),
            ("gridColumnGap", 438),
            ("gridColumnSpan", 442),
            ("gridColumns", 436),
            ("gridColumnsSizing", 474),
            ("gridReflowEnabled", 556),
            ("gridRowAnchor", 439),
            ("gridRowGap", 437),
            ("gridRowSpan", 441),
            ("gridRows", 435),
            ("gridRowsSizing", 475),
            ("guid", 1),
            ("guidPath", 111),
            ("guidPathTag", 112),
            ("guidTag", 53),
            ("guides", 138),
            ("handleMirroring", 44),
            ("handleMirroringTag", 96),
            ("handoffStatusMap", 361),
            ("hangingList", 339),
            ("hangingPunctuation", 337),
            ("hasBeenManuallyRenamed", 470),
            ("hasHadRTLText", 292),
            ("horizontalConstraint", 28),
            ("horizontalConstraintTag", 80),
            ("hubFileAttribution", 422),
            ("hyperlink", 223),
            ("imageImports", 473),
            ("importedCodeFiles", 467),
            ("inheritEffectStyleID", 169),
            ("inheritExportStyleID", 168),
            ("inheritFillStyleID", 158),
            ("inheritFillStyleIDForBackground", 194),
            ("inheritFillStyleIDForStroke", 185),
            ("inheritGridStyleID", 170),
            ("inheritStrokeStyleID", 162),
            ("inheritTextStyleID", 167),
            ("inheritedVariableIds", 517),
            ("interactionDuration", 190),
            ("interactionMaintained", 189),
            ("interactionType", 187),
            ("interactiveSlideConfigData", 371),
            ("interactiveSlideParticipantData", 372),
            ("internalDataForTest", 257),
            ("internalEnumForTest", 251),
            ("internalOnly", 142),
            ("interpolationType", 505),
            ("isBreakpointInFocus", 522),
            ("isC2", 217),
            ("isClip", 545),
            ("isCodeBehavior", 465),
            ("isCodePreviewPlayingOnCanvas", 527),
            ("isCollectionExtendable", 385),
            ("isDecorativeImage", 490),
            ("isEmbedCodeLayer", 546),
            ("isEmbeddedPrototype", 486),
            ("isEntrypointCodeFile", 498),
            ("isFillStyle", 157),
            ("isMainCodeComponent", 487),
            ("isMakeKit", 551),
            ("isNonUpdateable", 177),
            ("isOverrideOverTextStyle", 376),
            ("isPageDivider", 380),
            ("isPrimaryBreakpoint", 458),
            ("isPublishable", 174),
            ("isResponsiveSet", 387),
            ("isSkippedSlide", 410),
            ("isSlot", 463),
            ("isSlotContent", 495),
            ("isSnakeGameBoard", 344),
            ("isSoftDeleted", 330),
            ("isSoftDeletedStyle", 176),
            ("isStateGroup", 225),
            ("isStrokePaintDerived", 530),
            ("isStrokeStyle", 161),
            ("isSymbolPublishable", 123),
            ("isWidgetStickable", 293),
            ("jsxData", 491),
            ("jsxProps", 489),
            ("key", 319),
            ("keyTrigger", 224),
            ("keyframeOperation", 509),
            ("keyframeValue", 507),
            ("keyframeValueRef", 586),
            ("layoutGrids", 47),
            ("layoutGridsTag", 99),
            ("layoutPosition", 364),
            ("layoutRoot", 362),
            ("leadingTrim", 322),
            ("letterSpacing", 165),
            ("libraryMoveHistory", 281),
            ("libraryMoveInfo", 256),
            ("lineHeight", 40),
            ("lineHeightTag", 92),
            ("linkPreviewData", 278),
            ("listSpacing", 264),
            ("lockMode", 434),
            ("locked", 7),
            ("lockedTag", 59),
            ("makeLibraryComponentId", 518),
            ("managedStringData", 454),
            ("mask", 16),
            ("maskIsOutline", 18),
            ("maskIsOutlineTag", 70),
            ("maskTag", 68),
            ("maskType", 317),
            ("maxLines", 351),
            ("maxSize", 326),
            ("measurements", 384),
            ("mention", 340),
            ("migrationStatus", 329),
            ("mimeType", 536),
            ("minSize", 325),
            ("miterLimit", 25),
            ("miterLimitTag", 77),
            ("moduleType", 382),
            ("motionTransform", 523),
            ("multiEditGlueId", 462),
            ("name", 5),
            ("nameTag", 57),
            ("navigationType", 197),
            ("nestedInstanceResizeEnabled", 394),
            ("nodeGenerationData", 240),
            ("objectAnimations", 426),
            ("offsetFillMaskGeometry", 564),
            ("ojansSuperSecretNodeField", 345),
            ("opacity", 8),
            ("opacityTag", 60),
            ("originComponentKey", 252),
            ("overlayBackgroundAppearance", 201),
            ("overlayBackgroundInteraction", 200),
            ("overlayPositionType", 198),
            ("overlayRelativePosition", 199),
            ("overriddenSymbolID", 143),
            ("overriddenVariableId", 464),
            ("overrideKey", 213),
            ("overrideLevel", 321),
            ("overrideStash", 248),
            ("overrideStashV2", 250),
            ("pageStatus", 548),
            ("pageType", 397),
            ("paragraphIndent", 22),
            ("paragraphIndentTag", 74),
            ("paragraphSpacing", 23),
            ("paragraphSpacingTag", 75),
            ("parameterConsumptionMap", 445),
            ("parentIndex", 3),
            ("parentIndexTag", 55),
            ("partialPasteAnnotation", 581),
            ("pasteSource", 388),
            ("pathTrim", 542),
            ("phase", 2),
            ("phaseTag", 54),
            ("placeholder", 565),
            ("placeholderClientLifecycleId", 584),
            ("placeholderInvalidateAt", 585),
            ("platformShapeDefinition", 409),
            ("playbackStyle", 514),
            ("pluginData", 204),
            ("pluginRelaunchData", 219),
            ("presentationOutlines", 573),
            ("primaryResponsiveNodeId", 457),
            ("proportionsConstrained", 151),
            ("propsAreBubbled", 305),
            ("prototypeBackgroundColor", 141),
            ("prototypeDevice", 184),
            ("prototypeInteractions", 226),
            ("prototypeStartNodeID", 140),
            ("prototypeStartingPoint", 249),
            ("publishFile", 214),
            ("publishID", 215),
            ("publishedVersion", 218),
            ("readingIndex", 347),
            ("rectangleBottomLeftCornerRadius", 147),
            ("rectangleBottomRightCornerRadius", 148),
            ("rectangleCornerRadiiIndependent", 149),
            ("rectangleCornerToolIndependent", 150),
            ("rectangleTopLeftCornerRadius", 145),
            ("rectangleTopRightCornerRadius", 146),
            ("renderedSyncedState", 277),
            ("repeaterCmsOverrideData", 540),
            ("repeaterOverrideData", 541),
            ("repeaterSymbolId", 539),
            ("repeaterSymbolOverrideData", 549),
            ("resizeToFit", 117),
            ("resizeToFitTag", 118),
            ("responsiveSetSettings", 400),
            ("responsiveTextStyleVariants", 417),
            ("richMediaData", 272),
            ("rootVariableKey", 386),
            ("rotationOrigin", 424),
            ("scatterBrushTransforms", 488),
            ("scatterStrokeSettings", 449),
            ("scene3d", 572),
            ("scrollBehavior", 186),
            ("scrollContractedState", 178),
            ("scrollDirection", 159),
            ("scrollOffset", 166),
            ("sectionContentsHidden", 283),
            ("sectionPresetInfo", 370),
            ("sectionStatus", 352),
            ("sectionStatusInfo", 355),
            ("semanticItalic", 375),
            ("semanticWeight", 374),
            ("sevMoonlitLilyData", 348),
            ("shapeTruncates", 282),
            ("shapeUserHeight", 247),
            ("shapeWithTextType", 241),
            ("sharedComponentMasterData", 152),
            ("sharedStyleMasterData", 172),
            ("sharedStyleReference", 173),
            ("sharedSymbolMappings", 124),
            ("sharedSymbolReference", 122),
            ("sharedSymbolVersion", 126),
            ("shouldHideCursorsOnWidgetHover", 360),
            ("shouldHidePreviewForMakeKitCreation", 520),
            ("simplifyInstancePanels", 284),
            ("size", 11),
            ("sizeTag", 63),
            ("slideActiveThemeLibKey", 356),
            ("slideNumber", 443),
            ("slideNumberSeparator", 456),
            ("slideSpeakerNotes", 389),
            ("slideTemplateFileKey", 393),
            ("slideThemeData", 381),
            ("slideThemeMap", 390),
            ("slideThumbnailHash", 392),
            ("sortPosition", 320),
            ("sortedMovingChildIndices", 406),
            ("sourceCode", 414),
            ("sourceCodeCollaborativeTextVersion", 534),
            ("sourceCodeLibraryKey", 504),
            ("sourceCodeLibraryKeys", 515),
            ("sourceControlConfig", 557),
            ("sourceLibraryKey", 395),
            ("specBlockContent", 560),
            ("specBlockIndentLevel", 563),
            ("specBlockTableAlignment", 562),
            ("specBlockTableColumnWidths", 579),
            ("specBlockTableRowHeights", 578),
            ("specBlockType", 559),
            ("specCodeBlockLanguage", 561),
            ("specEmbedUrl", 590),
            ("specHeight", 577),
            ("specImageHash", 575),
            ("specWidth", 576),
            ("stableKey", 493),
            ("stackAlign", 208),
            ("stackChildAlignSelf", 236),
            ("stackChildPrimaryGrow", 232),
            ("stackCounterAlign", 120),
            ("stackCounterAlignContent", 343),
            ("stackCounterAlignItems", 231),
            ("stackCounterSizing", 221),
            ("stackCounterSpacing", 324),
            ("stackHeight", 212),
            ("stackHorizontalPadding", 209),
            ("stackJustify", 121),
            ("stackLayoutVersion", 574),
            ("stackMode", 105),
            ("stackModeTag", 106),
            ("stackPadding", 109),
            ("stackPaddingBottom", 234),
            ("stackPaddingRight", 233),
            ("stackPaddingTag", 110),
            ("stackPositioning", 269),
            ("stackPrimaryAlignItems", 230),
            ("stackPrimarySizing", 229),
            ("stackReverseZIndex", 271),
            ("stackSpacing", 107),
            ("stackSpacingTag", 108),
            ("stackVerticalPadding", 210),
            ("stackWidth", 211),
            ("stackWrap", 323),
            ("stampData", 301),
            ("starInnerScale", 24),
            ("starInnerScaleTag", 76),
            ("stateGroupPropertyValueOrders", 238),
            ("stretchStrokeSettings", 450),
            ("strokeAlign", 29),
            ("strokeAlignTag", 81),
            ("strokeBrushGuid", 446),
            ("strokeCap", 30),
            ("strokeCapSize", 497),
            ("strokeCapTag", 82),
            ("strokeData", 571),
            ("strokeGeometry", 52),
            ("strokeGeometryTag", 104),
            ("strokeJoin", 31),
            ("strokeJoinTag", 83),
            ("strokeOffset", 554),
            ("strokePaints", 39),
            ("strokePaintsTag", 91),
            ("strokeSeed", 482),
            ("strokeWeight", 26),
            ("strokeWeightTag", 78),
            ("styleAnimations", 580),
            ("styleDescription", 191),
            ("styleID", 49),
            ("styleIDTag", 101),
            ("styleIdForEffect", 335),
            ("styleIdForFill", 332),
            ("styleIdForGrid", 336),
            ("styleIdForStrokeFill", 333),
            ("styleIdForText", 334),
            ("styleIdsForAnimation", 582),
            ("styleType", 163),
            ("symbolData", 113),
            ("symbolDataTag", 114),
            ("symbolDescription", 144),
            ("symbolLinks", 237),
            ("tableColumnPositions", 309),
            ("tableColumnWidths", 311),
            ("tableMergedCells", 538),
            ("tableRowHeights", 310),
            ("tableRowPositions", 308),
            ("targetAspectRatio", 423),
            ("textAlignHorizontal", 32),
            ("textAlignHorizontalTag", 84),
            ("textAlignVertical", 33),
            ("textAlignVerticalTag", 85),
            ("textAutoResize", 46),
            ("textAutoResizeTag", 98),
            ("textBidiVersion", 279),
            ("textCase", 34),
            ("textCaseTag", 86),
            ("textData", 42),
            ("textDataTag", 94),
            ("textDecoration", 35),
            ("textDecorationFillPaints", 411),
            ("textDecorationSkipInk", 412),
            ("textDecorationStyle", 416),
            ("textDecorationTag", 87),
            ("textDecorationThickness", 415),
            ("textExplicitLayoutVersion", 396),
            ("textListData", 239),
            ("textPathStart", 432),
            ("textTracking", 27),
            ("textTrackingTag", 79),
            ("textTruncation", 280),
            ("textUnderlineOffset", 413),
            ("textUserLayoutVersion", 203),
            ("themeID", 379),
            ("thumbnailInfo", 466),
            ("timelineAssignments", 553),
            ("timelineDefinitions", 552),
            ("timelineDisabled", 543),
            ("timelineDuration", 512),
            ("timelineOffset", 513),
            ("timelinePosition", 506),
            ("timelinePositionType", 510),
            ("timingDisplayUnit", 566),
            ("toggledOffOTFeatures", 206),
            ("toggledOnOTFeatures", 205),
            ("tools", 568),
            ("transform", 12),
            ("transform3d", 570),
            ("transformModifiers", 455),
            ("transformOrigin", 587),
            ("transformTag", 64),
            ("transitionDuration", 155),
            ("transitionInfo", 153),
            ("transitionNodeID", 139),
            ("transitionOverrides", 526),
            ("transitionPreserveScroll", 181),
            ("transitionShouldSmartAnimate", 207),
            ("transitionTimeout", 188),
            ("transitionType", 154),
            ("type", 4),
            ("typeTag", 56),
            ("unflatteningMappings", 164),
            ("useAbsoluteBounds", 258),
            ("useLegacySmartAnimate", 544),
            ("usedMakeLibraries", 524),
            ("userFacingVersion", 399),
            ("variableConsumptionMap", 307),
            ("variableData", 306),
            ("variableDataValues", 315),
            ("variableModeBySetMap", 316),
            ("variableResolvedType", 314),
            ("variableScopes", 353),
            ("variableSetID", 313),
            ("variableSetModes", 312),
            ("variableTokenName", 350),
            ("variableWidthPoints", 447),
            ("variantPropSpecs", 483),
            ("vectorData", 48),
            ("vectorDataTag", 100),
            ("vectorOperationVersion", 425),
            ("version", 171),
            ("verticalConstraint", 37),
            ("verticalConstraintTag", 89),
            ("videoPlayback", 300),
            ("visible", 6),
            ("visibleTag", 58),
            ("voiceEventPhrase", 227),
            ("widgetCachedAncestor", 276),
            ("widgetDerivedSubtreeCursor", 275),
            ("widgetEvents", 263),
            ("widgetHoverStyle", 291),
            ("widgetInputBehavior", 285),
            ("widgetInputTextNodeType", 401),
            ("widgetMetadata", 262),
            ("widgetPropertyMenuItems", 265),
            ("widgetSyncCursor", 274),
            ("widgetSyncedState", 273),
            ("widgetTooltip", 286),
        ],
    ),
    ("NodeChangesMetadata", &[("blobsFieldOffset", 1)]),
    ("NodeChatCompressionState", &[("startIndex", 1), ("summary", 2)]),
    (
        "NodeChatExchange",
        &[("fileUpdates", 4), ("isTyping", 3), ("messages", 2), ("node", 1)],
    ),
    (
        "NodeChatMessage",
        &[
            ("id", 1),
            ("sentAt", 5),
            ("sentAt64", 8),
            ("textContent", 4),
            ("toolCalls", 6),
            ("toolResults", 7),
            ("type", 2),
            ("userId", 3),
        ],
    ),
    (
        "NodeChatMessageType",
        &[
            ("ASSISTANT_MESSAGE", 1),
            ("SYSTEM_MESSAGE", 3),
            ("TOOL_MESSAGE", 2),
            ("USER_MESSAGE", 0),
        ],
    ),
    ("NodeChatToolCall", &[("argsJson", 3), ("toolCallId", 1), ("toolName", 2)]),
    ("NodeChatToolResult", &[("resultJson", 3), ("toolCallId", 1), ("toolName", 2)]),
    (
        "NodeContentsKeyframeBindingLocation",
        &[
            ("effectParametrizedFieldValue", 4),
            ("index", 3),
            ("parameterFieldValue", 2),
            ("topLevelField", 1),
        ],
    ),
    ("NodeFieldAlias", &[("indexOrKey", 3), ("nodeField", 2), ("stablePathToNode", 1)]),
    ("NodeFieldAliasType", &[("COMPONENT_PROP_ASSIGNMENTS", 1), ("MISSING", 0)]),
    ("NodeFieldMap", &[("entries", 1)]),
    (
        "NodeFieldMapEntry",
        &[("field", 2), ("guid", 1), ("lastModifiedSequenceNumber", 3)],
    ),
    (
        "NodeGenerationData",
        &[("diffOnlyRemovals", 3), ("overrides", 1), ("useFineGrainedSyncing", 2)],
    ),
    ("NodePhase", &[("CREATED", 0), ("REMOVED", 1)]),
    ("NodeStatusChange", &[("nodeIds", 1), ("statusInfo", 2)]),
    (
        "NodeType",
        &[
            ("ANIMATION_PRESET_INSTANCE", 58),
            ("ASSISTED_LAYOUT", 33),
            ("BINARY_FILE", 60),
            ("BOOLEAN_OPERATION", 5),
            ("BRUSH", 46),
            ("CANVAS", 2),
            ("CMS_RICH_TEXT", 49),
            ("CODE_BLOCK", 20),
            ("CODE_COMPONENT", 40),
            ("CODE_EMBED", 59),
            ("CODE_FILE", 44),
            ("CODE_INSTANCE", 42),
            ("CODE_LAYER", 45),
            ("CODE_LIBRARY", 43),
            ("CONNECTOR", 19),
            ("CUSTOM_EFFECT_INSTANCE", 63),
            ("DOCUMENT", 1),
            ("ELLIPSE", 9),
            ("EMBEDDED_PROTOTYPE", 52),
            ("FRAME", 4),
            ("GROUP", 3),
            ("HIGHLIGHT", 24),
            ("INSTANCE", 16),
            ("INTERACTIVE_SLIDE_ELEMENT", 34),
            ("JSX", 51),
            ("KEYFRAME", 56),
            ("KEYFRAME_TRACK", 57),
            ("LINE", 8),
            ("MANAGED_STRING", 47),
            ("MEDIA", 23),
            ("MODULE", 36),
            ("NATIVE_CODE_LAYER_INSTANCE", 64),
            ("NONE", 0),
            ("REACT_FIBER", 53),
            ("RECTANGLE", 10),
            ("REGULAR_POLYGON", 11),
            ("REPEATER", 50),
            ("RESPONSIVE_NODE_SET", 54),
            ("RESPONSIVE_SET", 39),
            ("ROUNDED_RECTANGLE", 12),
            ("SECTION", 25),
            ("SECTION_OVERLAY", 26),
            ("SHAPE_WITH_TEXT", 18),
            ("SLICE", 14),
            ("SLIDE", 32),
            ("SLIDE_GRID", 37),
            ("SLIDE_ROW", 38),
            ("SPEC_BLOCK", 61),
            ("STAMP", 22),
            ("STAR", 7),
            ("STICKY", 17),
            ("SYMBOL", 15),
            ("TABLE", 29),
            ("TABLE_CELL", 30),
            ("TEXT", 13),
            ("TEXT_PATH", 41),
            ("TOOL_INSTANCE", 62),
            ("TRANSFORM", 48),
            ("VARIABLE", 28),
            ("VARIABLE_OVERRIDE", 35),
            ("VARIABLE_SET", 31),
            ("VECTOR", 6),
            ("WASHI_TAPE", 27),
            ("WEBPAGE", 55),
            ("WIDGET", 21),
        ],
    ),
    ("NoiseType", &[("DUOTONE", 2), ("MONOTONE", 1), ("MULTITONE", 0)]),
    ("Number", &[("units", 2), ("value", 1)]),
    ("NumberPropConfig", &[("control", 1), ("max", 3), ("min", 2), ("step", 4)]),
    ("NumberUnits", &[("PERCENT", 2), ("PIXELS", 1), ("RAW", 0)]),
    ("NumberVector2D", &[("x", 1), ("y", 2)]),
    ("ObjectAnimationList", &[("entries", 1)]),
    ("ObjectAnimationListItem", &[("animation", 2), ("targetNodeId", 1)]),
    (
        "OpenTypeFeature",
        &[
            ("AALT", 17),
            ("ABRV", 54),
            ("ABVM", 55),
            ("ABVS", 56),
            ("AFRC", 9),
            ("AKHN", 62),
            ("BLWF", 59),
            ("BLWM", 60),
            ("BLWS", 61),
            ("C2PC", 1),
            ("CALT", 18),
            ("CASE", 2),
            ("CCMP", 26),
            ("CFAR", 64),
            ("CJCT", 63),
            ("CLIG", 13),
            ("CPCT", 65),
            ("CPSP", 3),
            ("CSWH", 24),
            ("CURS", 66),
            ("CV01", 130),
            ("CV02", 131),
            ("CV03", 132),
            ("CV04", 133),
            ("CV05", 134),
            ("CV06", 135),
            ("CV07", 136),
            ("CV08", 137),
            ("CV09", 138),
            ("CV10", 139),
            ("CV11", 140),
            ("CV12", 141),
            ("CV13", 142),
            ("CV14", 143),
            ("CV15", 144),
            ("CV16", 145),
            ("CV17", 146),
            ("CV18", 147),
            ("CV19", 148),
            ("CV20", 149),
            ("CV21", 150),
            ("CV22", 151),
            ("CV23", 152),
            ("CV24", 153),
            ("CV25", 154),
            ("CV26", 155),
            ("CV27", 156),
            ("CV28", 157),
            ("CV29", 158),
            ("CV30", 159),
            ("CV31", 160),
            ("CV32", 161),
            ("CV33", 162),
            ("CV34", 163),
            ("CV35", 164),
            ("CV36", 165),
            ("CV37", 166),
            ("CV38", 167),
            ("CV39", 168),
            ("CV40", 169),
            ("CV41", 170),
            ("CV42", 171),
            ("CV43", 172),
            ("CV44", 173),
            ("CV45", 174),
            ("CV46", 175),
            ("CV47", 176),
            ("CV48", 177),
            ("CV49", 178),
            ("CV50", 179),
            ("CV51", 180),
            ("CV52", 181),
            ("CV53", 182),
            ("CV54", 183),
            ("CV55", 184),
            ("CV56", 185),
            ("CV57", 186),
            ("CV58", 187),
            ("CV59", 188),
            ("CV60", 189),
            ("CV61", 190),
            ("CV62", 191),
            ("CV63", 192),
            ("CV64", 193),
            ("CV65", 194),
            ("CV66", 195),
            ("CV67", 196),
            ("CV68", 197),
            ("CV69", 198),
            ("CV70", 199),
            ("CV71", 200),
            ("CV72", 201),
            ("CV73", 202),
            ("CV74", 203),
            ("CV75", 204),
            ("CV76", 205),
            ("CV77", 206),
            ("CV78", 207),
            ("CV79", 208),
            ("CV80", 209),
            ("CV81", 210),
            ("CV82", 211),
            ("CV83", 212),
            ("CV84", 213),
            ("CV85", 214),
            ("CV86", 215),
            ("CV87", 216),
            ("CV88", 217),
            ("CV89", 218),
            ("CV90", 219),
            ("CV91", 220),
            ("CV92", 221),
            ("CV93", 222),
            ("CV94", 223),
            ("CV95", 224),
            ("CV96", 225),
            ("CV97", 226),
            ("CV98", 227),
            ("CV99", 228),
            ("DIST", 67),
            ("DLIG", 14),
            ("DNOM", 10),
            ("DTLS", 33),
            ("EXPT", 68),
            ("FALT", 69),
            ("FIN2", 71),
            ("FIN3", 72),
            ("FINA", 70),
            ("FLAC", 34),
            ("FWID", 38),
            ("HALF", 73),
            ("HALN", 74),
            ("HALT", 40),
            ("HIST", 28),
            ("HKNA", 75),
            ("HLIG", 15),
            ("HNGL", 76),
            ("HOJO", 77),
            ("HWID", 39),
            ("INIT", 78),
            ("ISOL", 79),
            ("ITAL", 31),
            ("JP04", 83),
            ("JP78", 80),
            ("JP83", 81),
            ("JP90", 82),
            ("JUST", 44),
            ("KERN", 37),
            ("LFBD", 45),
            ("LIGA", 12),
            ("LJMO", 84),
            ("LOCL", 85),
            ("LTRA", 50),
            ("LTRM", 51),
            ("MARK", 86),
            ("MED2", 88),
            ("MEDI", 87),
            ("MGRK", 35),
            ("MKMK", 89),
            ("NALT", 25),
            ("NLCK", 90),
            ("NUKT", 91),
            ("NUMR", 11),
            ("OPBD", 46),
            ("ORDN", 8),
            ("ORNM", 30),
            ("PALT", 48),
            ("PCAP", 0),
            ("PKNA", 49),
            ("PREF", 92),
            ("PRES", 93),
            ("PSTF", 95),
            ("PSTS", 96),
            ("PWID", 43),
            ("QWID", 42),
            ("RAND", 32),
            ("RCLT", 19),
            ("RKRF", 97),
            ("RLIG", 16),
            ("RPHF", 98),
            ("RTBD", 47),
            ("RTLA", 52),
            ("RTLM", 53),
            ("RUBY", 99),
            ("RVRN", 21),
            ("SALT", 20),
            ("SINF", 7),
            ("SIZE", 29),
            ("SMPL", 100),
            ("SS01", 110),
            ("SS02", 111),
            ("SS03", 112),
            ("SS04", 113),
            ("SS05", 114),
            ("SS06", 115),
            ("SS07", 116),
            ("SS08", 117),
            ("SS09", 118),
            ("SS10", 119),
            ("SS11", 120),
            ("SS12", 121),
            ("SS13", 122),
            ("SS14", 123),
            ("SS15", 124),
            ("SS16", 125),
            ("SS17", 126),
            ("SS18", 127),
            ("SS19", 128),
            ("SS20", 129),
            ("SSTY", 36),
            ("STCH", 27),
            ("SWSH", 23),
            ("TITL", 4),
            ("TJMO", 101),
            ("TNAM", 102),
            ("TRAD", 103),
            ("TWID", 41),
            ("UNIC", 5),
            ("VALT", 57),
            ("VATU", 104),
            ("VERT", 22),
            ("VHAL", 58),
            ("VJMO", 105),
            ("VKNA", 106),
            ("VKRN", 107),
            ("VPAL", 94),
            ("VRT2", 109),
            ("VRTR", 108),
            ("ZERO", 6),
        ],
    ),
    ("OptionalVector", &[("value", 1)]),
    ("OverlayBackgroundAppearance", &[("backgroundColor", 2), ("backgroundType", 1)]),
    ("OverlayBackgroundInteraction", &[("CLOSE_ON_CLICK_OUTSIDE", 1), ("NONE", 0)]),
    ("OverlayBackgroundType", &[("NONE", 0), ("SOLID_COLOR", 1)]),
    (
        "OverlayPositionType",
        &[
            ("BOTTOM_CENTER", 5),
            ("BOTTOM_LEFT", 4),
            ("BOTTOM_RIGHT", 6),
            ("CENTER", 0),
            ("MANUAL", 7),
            ("TOP_CENTER", 2),
            ("TOP_LEFT", 1),
            ("TOP_RIGHT", 3),
        ],
    ),
    (
        "Paint",
        &[
            ("altText", 33),
            ("animatedImage", 16),
            ("animationFrame", 17),
            ("blendMode", 5),
            ("color", 2),
            ("colorVar", 21),
            ("componentPropAssignments", 40),
            ("customEffectId", 39),
            ("density", 35),
            ("emojiCodePoints", 15),
            ("filterColorAdjust", 13),
            ("horizontalAlignment", 30),
            ("id", 32),
            ("image", 8),
            ("imageScaleMode", 10),
            ("imageShouldColorManage", 22),
            ("imageThumbnail", 9),
            ("imageVar", 31),
            ("interpolationColorSpace", 41),
            ("interpolationHueMethod", 42),
            ("noiseSize", 36),
            ("noiseType", 34),
            ("opacity", 3),
            ("opacityVar", 38),
            ("originalImageHeight", 20),
            ("originalImageWidth", 19),
            ("paintFilter", 14),
            ("patternSpacing", 37),
            ("patternTileType", 28),
            ("rotation", 11),
            ("scale", 12),
            ("sourceNodeId", 26),
            ("spacing", 27),
            ("stops", 6),
            ("stopsVar", 23),
            ("thumbHash", 25),
            ("thumbHashBase64", 24),
            ("transform", 7),
            ("type", 1),
            ("verticalAlignment", 29),
            ("video", 18),
            ("visible", 4),
        ],
    ),
    (
        "PaintFilterMessage",
        &[
            ("brightness", 10),
            ("contrast", 9),
            ("detail", 4),
            ("exposure", 5),
            ("highlights", 3),
            ("shadows", 2),
            ("temperature", 7),
            ("tint", 1),
            ("vibrance", 8),
            ("vignette", 6),
        ],
    ),
    (
        "PaintType",
        &[
            ("CUSTOM", 10),
            ("EMOJI", 6),
            ("GRADIENT_ANGULAR", 3),
            ("GRADIENT_DIAMOND", 4),
            ("GRADIENT_LINEAR", 1),
            ("GRADIENT_RADIAL", 2),
            ("IMAGE", 5),
            ("NOISE", 9),
            ("PATTERN", 8),
            ("SOLID", 0),
            ("VIDEO", 7),
        ],
    ),
    (
        "ParameterConfig",
        &[
            ("circlePointConfig", 11),
            ("colorPointConfig", 12),
            ("control", 2),
            ("inputConfig", 5),
            ("label", 4),
            ("lineConfig", 8),
            ("numberPropConfig", 1),
            ("pointConfig", 7),
            ("pointRadiusConfig", 9),
            ("rotation3DConfig", 10),
            ("selectConfig", 6),
            ("showDividerAbove", 13),
            ("sliderConfig", 3),
        ],
    ),
    (
        "ParameterConfigControl",
        &[("DEFAULT", 0), ("INPUT", 2), ("SELECT", 3), ("SLIDER", 1)],
    ),
    ("ParentIndex", &[("guid", 1), ("position", 2)]),
    (
        "PartialPasteAnnotation",
        &[("annotatedAt", 2), ("errorState", 3), ("isPartial", 1)],
    ),
    (
        "PasteAssetType",
        &[
            ("STYLE_PROPERTIES", 2),
            ("STYLE_PROPERTIES_EFFECT", 5),
            ("STYLE_PROPERTIES_FILL", 3),
            ("STYLE_PROPERTIES_STROKE", 4),
            ("UNKNOWN", 0),
            ("VARIABLE", 1),
        ],
    ),
    ("PasteSource", &[("srcFile", 1), ("srcNode", 2)]),
    ("Path", &[("commandsBlob", 2), ("styleID", 3), ("windingRule", 1)]),
    ("PatternAlignment", &[("CENTER", 1), ("END", 2), ("START", 0)]),
    (
        "PatternTileType",
        &[("HORIZONTAL_HEXAGONAL", 1), ("RECTANGULAR", 0), ("VERTICAL_HEXAGONAL", 2)],
    ),
    (
        "PlatformShapeBehaviorType",
        &[("ADVANCED_CONTAINER", 2), ("CONTAINER", 1), ("SHAPE", 0)],
    ),
    (
        "PlatformShapeDefinition",
        &[("behaviorType", 2), ("propertyMapEntries", 1), ("thumbnailNode", 3)],
    ),
    (
        "PlatformShapeProperty",
        &[("FILL", 0), ("STROKE", 1), ("STROKE_COLOR", 3), ("TEXT", 2)],
    ),
    ("PlatformShapePropertyMapEntry", &[("nodePaths", 2), ("property", 1)]),
    ("PlaybackChangeKeyframe", &[("phase", 1), ("progress", 2), ("timestamp", 3)]),
    ("PlaybackChangePhase", &[("ABORTED", 1), ("COMMITTED", 2), ("INITIATED", 0)]),
    ("PlaybackStyle", &[("BOOMERANG", 2), ("LOOP", 1), ("ONCE", 0)]),
    (
        "PlaybackUpdate",
        &[
            ("isTopLevelFrameChange", 6),
            ("lastTopLevelChange", 1),
            ("lastTopLevelChangeStatus", 2),
            ("pointerLocation", 5),
            ("scrollMappings", 3),
            ("stateMappings", 7),
            ("timestamp", 4),
        ],
    ),
    ("PluginData", &[("key", 3), ("pluginID", 1), ("value", 2)]),
    (
        "PluginRelaunchData",
        &[
            ("command", 3),
            ("customToolId", 5),
            ("isDeleted", 4),
            ("message", 2),
            ("pluginID", 1),
        ],
    ),
    ("PointConfig", &[("mode", 1), ("unit", 2)]),
    ("PointMode", &[("CANVAS", 1), ("CANVAS_AND_UI", 0), ("UI", 2)]),
    (
        "PointRadiusConfig",
        &[
            ("maxRadius", 5),
            ("minRadius", 4),
            ("mode", 1),
            ("positionUnit", 2),
            ("radiusUnit", 3),
        ],
    ),
    ("PresentedState", &[("baseScreenID", 1), ("overlays", 2)]),
    ("PresenterInfo", &[("isReconnected", 3), ("nomination", 2), ("sessionID", 1)]),
    ("PresenterNomination", &[("isCancelled", 2), ("sessionID", 1)]),
    ("PressBehavior", &[("isDeleted", 3), ("state", 2), ("transition", 1)]),
    ("PropRefValue", &[("defId", 1)]),
    (
        "PrototypeAction",
        &[
            ("animationPhase", 32),
            ("animationSkipToTime", 40),
            ("animationState", 33),
            ("animationTargetId", 31),
            ("animationTimelineAction", 39),
            ("animationTimelineDefId", 41),
            ("animationType", 30),
            ("cmsTarget", 35),
            ("conditionalActions", 24),
            ("conditions", 23),
            ("connectionType", 7),
            ("connectionURL", 8),
            ("easingFunction", 12),
            ("easingType", 4),
            ("extraScrollOffset", 13),
            ("linkParam", 34),
            ("mediaAction", 16),
            ("mediaPlaybackRate", 36),
            ("mediaSkipByAmount", 22),
            ("mediaSkipToTime", 21),
            ("navigationType", 10),
            ("openUrlInNewTab", 18),
            ("overlayRelativePosition", 9),
            ("simpleLink", 37),
            ("targetVariable", 19),
            ("targetVariableData", 20),
            ("targetVariableID", 14),
            ("targetVariableModeID", 28),
            ("targetVariableSetID", 27),
            ("targetVariableSetKey", 29),
            ("targetVariableValue", 15),
            ("transitionDuration", 3),
            ("transitionNodeID", 1),
            ("transitionOverridesEnabled", 42),
            ("transitionPreserveScroll", 11),
            ("transitionResetInteractiveComponents", 26),
            ("transitionResetScrollPosition", 25),
            ("transitionResetVideoPosition", 17),
            ("transitionShouldSmartAnimate", 6),
            ("transitionTimeout", 5),
            ("transitionType", 2),
            ("variableSetTargetExtensionId", 38),
        ],
    ),
    (
        "PrototypeDevice",
        &[("presetIdentifier", 3), ("rotation", 4), ("size", 2), ("type", 1)],
    ),
    (
        "PrototypeDeviceType",
        &[("CUSTOM", 2), ("NONE", 0), ("PRESENTATION", 3), ("PRESET", 1)],
    ),
    (
        "PrototypeEvent",
        &[
            ("interactionDuration", 3),
            ("interactionMaintained", 2),
            ("interactionType", 1),
            ("keyTrigger", 4),
            ("mediaHitTime", 7),
            ("transitionTimeout", 6),
            ("voiceEventPhrase", 5),
        ],
    ),
    (
        "PrototypeInteraction",
        &[
            ("actions", 3),
            ("event", 2),
            ("id", 1),
            ("isDeleted", 4),
            ("stateManagementVersion", 5),
        ],
    ),
    ("PrototypeStartingPoint", &[("description", 2), ("name", 1), ("position", 3)]),
    ("PrototypeVariableTarget", &[("id", 1), ("nodeFieldAlias", 2)]),
    ("Rect", &[("h", 4), ("w", 3), ("x", 1), ("y", 2)]),
    ("RelativeDirection", &[("DOWN", 2), ("LEFT", 3), ("RIGHT", 4), ("UP", 1)]),
    ("RepeatOrder", &[("FORWARD", 0), ("REVERSE", 1)]),
    ("RepeatType", &[("LINEAR", 0), ("RADIAL", 1)]),
    ("RepeaterCmsOverrideData", &[("overrides", 1)]),
    ("RepeaterOverrideData", &[("parentIndexOverrides", 1)]),
    ("RepeaterPositionOverrides", &[("overrides", 2), ("position", 1)]),
    ("RepeaterSymbolOverrideData", &[("overridesByPosition", 1)]),
    ("ResponsiveScalingMode", &[("REFLOW", 0), ("SCALE", 1)]),
    ("ResponsiveSetId", &[("assetRef", 2), ("guid", 1)]),
    (
        "ResponsiveSetSettings",
        &[
            ("addBypassLinks", 19),
            ("blockSearchIndexing", 12),
            ("cookieBanner", 21),
            ("customCodeBodyEnd", 16),
            ("customCodeBodyStart", 15),
            ("customCodeHeadEnd", 14),
            ("customCodeHeadStart", 13),
            ("description", 2),
            ("faviconHash", 9),
            ("faviconID", 17),
            ("googleAnalyticsID", 11),
            ("ignoreReducedMotion", 20),
            ("lang", 8),
            ("scalingMaxFontSize", 5),
            ("scalingMaxLayoutWidth", 7),
            ("scalingMinFontSize", 4),
            ("scalingMinLayoutWidth", 6),
            ("scalingMode", 3),
            ("socialImageHash", 10),
            ("socialImageID", 18),
            ("title", 1),
        ],
    ),
    (
        "ResponsiveTextStyleVariant",
        &[
            ("fields", 2),
            ("minWidth", 1),
            ("name", 7),
            ("variableFontSize", 3),
            ("variableLetterSpacing", 5),
            ("variableLineHeight", 4),
            ("variableParagraphSpacing", 6),
        ],
    ),
    ("RichMediaData", &[("mediaHash", 1), ("richMediaType", 2)]),
    ("RichMediaType", &[("ANIMATED_IMAGE", 0), ("VIDEO", 1)]),
    ("Rotation3D", &[("translateZ", 4), ("x", 1), ("y", 2), ("z", 3)]),
    ("Rotation3DConfig", &[("mode", 1)]),
    (
        "ScatterStrokeSettings",
        &[
            ("angularJitter", 3),
            ("gap", 1),
            ("rotation", 4),
            ("sizeJitter", 5),
            ("wiggle", 2),
        ],
    ),
    ("Scene3d", &[("perspective", 1), ("perspectiveOrigin", 2), ("preserve3d", 3)]),
    ("SceneGraphQuery", &[("behavior", 3), ("depth", 2), ("startingNode", 1)]),
    (
        "SceneGraphQueryBehavior",
        &[("CONTAINING_PAGE", 1), ("DEFAULT", 0), ("PLUGIN", 2)],
    ),
    ("SceneGraphQueryMode", &[("ADD", 0), ("SET", 1)]),
    (
        "ScrollBehavior",
        &[
            ("FIXED_WHEN_CHILD_OF_SCROLLING_FRAME", 1),
            ("SCROLLS", 0),
            ("STICKY_SCROLLS", 2),
        ],
    ),
    ("ScrollContractedState", &[("CONTRACTED", 1), ("EXPANDED", 0)]),
    ("ScrollDirection", &[("BOTH", 3), ("HORIZONTAL", 1), ("NONE", 0), ("VERTICAL", 2)]),
    ("ScrollMapping", &[("blueprintID", 1), ("overlayIndex", 2), ("scrollOffset", 3)]),
    (
        "ScrollParallaxBehavior",
        &[
            ("axis", 1),
            ("isDeleted", 5),
            ("relativeToPage", 3),
            ("speed", 2),
            ("speedVar", 4),
        ],
    ),
    ("ScrollPosition", &[("node", 1), ("scrollOffset", 2)]),
    (
        "ScrollTransformBehavior",
        &[
            ("fromState", 4),
            ("isDeleted", 9),
            ("otherLayer", 2),
            ("playsOnce", 6),
            ("playsOnceVar", 7),
            ("playsOnceVar2", 8),
            ("toState", 5),
            ("transition", 3),
            ("trigger", 1),
        ],
    ),
    (
        "ScrollTransformBehaviorTrigger",
        &[("OTHER_LAYER_IN_VIEW", 3), ("PAGE_HEIGHT", 1), ("THIS_LAYER_IN_VIEW", 2)],
    ),
    (
        "SectionPresetInfo",
        &[("shelfId", 1), ("state", 4), ("templateId", 2), ("templateName", 3)],
    ),
    ("SectionPresetState", &[("INSERTED", 0), ("USER_EDITED", 1)]),
    ("SectionStatus", &[("BUILD", 1), ("COMPLETED", 2), ("NONE", 0)]),
    (
        "SectionStatusInfo",
        &[
            ("description", 3),
            ("lastUpdateUnixTimestamp", 2),
            ("prevStatus", 5),
            ("status", 1),
            ("userId", 4),
        ],
    ),
    ("SelectConfig", &[("options", 1)]),
    ("SelectOption", &[("label", 2), ("value", 1)]),
    ("SelectionRegionFocusType", &[("NONE", 0), ("PRIMARY", 1), ("SECONDARY", 2)]),
    ("SemanticItalic", &[("ITALIC", 1), ("NORMAL", 0)]),
    ("SemanticWeight", &[("BOLD", 1), ("NORMAL", 0)]),
    (
        "ShapeWithTextType",
        &[
            ("ARROW_LEFT", 24),
            ("ARROW_RIGHT", 25),
            ("CHEVRON", 19),
            ("DIAMOND", 2),
            ("DOCUMENT_MULTIPLE", 16),
            ("DOCUMENT_SINGLE", 15),
            ("ELLIPSE", 1),
            ("ENG_DATABASE", 8),
            ("ENG_FILE", 10),
            ("ENG_FOLDER", 11),
            ("ENG_QUEUE", 9),
            ("HEXAGON", 18),
            ("INTERNAL_STORAGE", 29),
            ("MANUAL_INPUT", 17),
            ("OCTAGON", 21),
            ("OR", 27),
            ("PARALLELOGRAM_LEFT", 7),
            ("PARALLELOGRAM_RIGHT", 6),
            ("PENTAGON", 20),
            ("PLUS", 23),
            ("PREDEFINED_PROCESS", 13),
            ("ROUNDED_RECTANGLE", 5),
            ("SHIELD", 14),
            ("SPEECH_BUBBLE", 28),
            ("SQUARE", 0),
            ("STAR", 22),
            ("SUMMING_JUNCTION", 26),
            ("TRAPEZOID", 12),
            ("TRIANGLE_DOWN", 4),
            ("TRIANGLE_UP", 3),
        ],
    ),
    (
        "SharedComponentMasterData",
        &[
            ("componentKey", 1),
            ("isUnflattened", 3),
            ("publishingGUIDPathToTeamLibraryGUID", 2),
        ],
    ),
    ("SharedStyleMasterData", &[("fileKey", 3), ("sortPosition", 2), ("styleKey", 1)]),
    ("SharedStyleReference", &[("styleKey", 1), ("versionHash", 2)]),
    (
        "SharedSymbolReference",
        &[
            ("bytes", 5),
            ("componentKey", 7),
            ("fileKey", 1),
            ("guidPathMappings", 4),
            ("isUnflattened", 9),
            ("libraryGUIDToSubscribingGUID", 6),
            ("symbolID", 2),
            ("unflatteningMappings", 8),
            ("versionHash", 3),
        ],
    ),
    (
        "SitesViewState",
        &[
            ("CODE", 1),
            ("DAKOTA", 2),
            ("FILE", 0),
            ("INSERT", 4),
            ("SETTINGS", 3),
            ("VARIABLES", 5),
        ],
    ),
    (
        "SlideNumber",
        &[
            ("NONE", 0),
            ("SECTION", 2),
            ("SLIDE", 1),
            ("SUBSECTION", 3),
            ("TOTAL_WITHIN_DECK", 4),
            ("TOTAL_WITHIN_SECTION", 5),
        ],
    ),
    ("SlideThemeData", &[("themeID", 1), ("version", 2)]),
    ("SlideThemeMap", &[("entries", 1)]),
    ("SlideThemeMapEntry", &[("themeId", 1), ("themeProps", 2)]),
    (
        "SlideThemeProps",
        &[
            ("isBorderColorManuallySelected", 5),
            ("isGeneratedFromDesign", 8),
            ("isTextColorManuallySelected", 4),
            ("schemaVersion", 7),
            ("subscribedThemeRef", 6),
            ("textStyleIds", 3),
            ("themeVersion", 1),
            ("variableSetId", 2),
        ],
    ),
    ("SliderConfig", &[("max", 2), ("min", 1), ("step", 3), ("unit", 4)]),
    ("SlotContentId", &[("guid", 1)]),
    (
        "SlotPropConfig",
        &[
            ("allowPreferredValuesOnly", 5),
            ("displayByDefault", 2),
            ("maxChildren", 4),
            ("minChildren", 3),
            ("stretchChildOnInsert", 1),
        ],
    ),
    ("SnapshotCaptureMode", &[("FULL", 0), ("PARTIAL", 1)]),
    ("SourceControlConfig", &[("origin", 1), ("upstream", 2)]),
    ("SourceDirectionality", &[("AUTO", 0), ("LTR", 1), ("RTL", 2)]),
    (
        "SpecBlockType",
        &[
            ("BLOCK_QUOTE", 9),
            ("CODE_BLOCK", 8),
            ("DEFAULT", 0),
            ("DOCUMENT", 13),
            ("EMBED", 20),
            ("HEADING_1", 2),
            ("HEADING_2", 3),
            ("HEADING_3", 4),
            ("HEADING_4", 5),
            ("HEADING_5", 6),
            ("HEADING_6", 7),
            ("HORIZONTAL_RULE", 10),
            ("IMAGE", 19),
            ("ORDERED_LIST_ITEM", 11),
            ("PARAGRAPH", 1),
            ("TABLE", 14),
            ("TABLE_CELL", 16),
            ("TABLE_ROW", 15),
            ("TODO_LIST_ITEM_CHECKED", 18),
            ("TODO_LIST_ITEM_UNCHECKED", 17),
            ("UNORDERED_LIST_ITEM", 12),
        ],
    ),
    ("SpringParams", &[("damping", 2), ("mass", 3), ("stiffness", 1)]),
    ("StackAlign", &[("BASELINE", 3), ("CENTER", 1), ("MAX", 2), ("MIN", 0)]),
    (
        "StackCounterAlign",
        &[
            ("AUTO", 4),
            ("BASELINE", 5),
            ("CENTER", 1),
            ("MAX", 2),
            ("MIN", 0),
            ("STRETCH", 3),
        ],
    ),
    ("StackCounterAlignContent", &[("AUTO", 0), ("SPACE_BETWEEN", 1)]),
    (
        "StackJustify",
        &[
            ("CENTER", 1),
            ("MAX", 2),
            ("MIN", 0),
            ("SPACE_BETWEEN", 4),
            ("SPACE_EVENLY", 3),
        ],
    ),
    ("StackMode", &[("GRID", 3), ("HORIZONTAL", 1), ("NONE", 0), ("VERTICAL", 2)]),
    ("StackPositioning", &[("ABSOLUTE", 1), ("AUTO", 0)]),
    (
        "StackSize",
        &[("FIXED", 0), ("RESIZE_TO_FIT", 1), ("RESIZE_TO_FIT_WITH_IMPLICIT_SIZE", 2)],
    ),
    ("StackWrap", &[("NO_WRAP", 0), ("WRAP", 1)]),
    ("StampData", &[("stampedByUserId", 3), ("userId", 1), ("votingSessionId", 2)]),
    ("StateGroupId", &[("assetRef", 2), ("guid", 1)]),
    ("StateGroupPropertyValueOrder", &[("property", 1), ("values", 2)]),
    (
        "StateMapping",
        &[
            ("lastTopLevelChange", 2),
            ("lastTopLevelChangeStatus", 3),
            ("stablePath", 1),
            ("timestamp", 4),
        ],
    ),
    ("StretchStrokeSettings", &[("orientation", 1)]),
    (
        "Stroke",
        &[
            ("dashPattern", 11),
            ("isDeleted", 14),
            ("miterLimit", 10),
            ("pathTrim", 12),
            ("strokeAlign", 6),
            ("strokeCap", 7),
            ("strokeCapSize", 8),
            ("strokeId", 1),
            ("strokeJoin", 9),
            ("strokeOffset", 13),
            ("strokePaint", 4),
            ("strokeWeight", 2),
            ("strokeWeightVar", 3),
            ("styleIdForStrokeFill", 5),
        ],
    ),
    ("StrokeAlign", &[("CENTER", 0), ("INSIDE", 1), ("OFFSET", 3), ("OUTSIDE", 2)]),
    (
        "StrokeCap",
        &[
            ("ARROW_EQUILATERAL", 4),
            ("ARROW_LINES", 3),
            ("CIRCLE_FILLED", 14),
            ("DIAMOND_FILLED", 5),
            ("ERD_EXACTLY_ONE", 16),
            ("ERD_MANY", 20),
            ("ERD_ONE", 19),
            ("ERD_ONE_OR_MORE", 18),
            ("ERD_ZERO_OR_MORE", 17),
            ("ERD_ZERO_OR_ONE", 15),
            ("HIGHLIGHT", 7),
            ("NONE", 0),
            ("ROUND", 1),
            ("SQUARE", 2),
            ("TRIANGLE_FILLED", 6),
            ("WASHI_TAPE_1", 8),
            ("WASHI_TAPE_2", 9),
            ("WASHI_TAPE_3", 10),
            ("WASHI_TAPE_4", 11),
            ("WASHI_TAPE_5", 12),
            ("WASHI_TAPE_6", 13),
        ],
    ),
    ("StrokeData", &[("strokes", 1), ("version", 2)]),
    ("StrokeJoin", &[("BEVEL", 1), ("MITER", 0), ("ROUND", 2)]),
    ("StyleAnimation", &[("animationPresetId", 1)]),
    ("StyleId", &[("assetRef", 2), ("guid", 1)]),
    (
        "StyleIdForAnimation",
        &[
            ("animationStyleId", 3),
            ("id", 1),
            ("timelineDefId", 2),
            ("timelineOffset", 4),
        ],
    ),
    ("StyleSetContentType", &[("GRADIENT", 1), ("IMAGE", 2), ("SOLID", 0)]),
    (
        "StyleSetType",
        &[
            ("CUSTOM", 2),
            ("FREQUENCY", 3),
            ("PERSONAL", 0),
            ("TEAM", 1),
            ("TEMPORARY", 4),
        ],
    ),
    (
        "StyleType",
        &[
            ("ANIMATION", 7),
            ("EFFECT", 4),
            ("EXPORT", 5),
            ("FILL", 1),
            ("GRID", 6),
            ("NONE", 0),
            ("STROKE", 2),
            ("TEXT", 3),
        ],
    ),
    (
        "SymbolData",
        &[("symbolID", 1), ("symbolOverrides", 2), ("uniformScaleFactor", 3)],
    ),
    ("SymbolId", &[("assetRef", 2), ("guid", 1)]),
    ("SymbolLink", &[("displayName", 2), ("displayText", 3), ("uri", 1)]),
    (
        "TRSSTransform2D",
        &[("rotation", 2), ("scale", 3), ("shearX", 4), ("translation", 1)],
    ),
    ("TableMergedCellMap", &[("entries", 1)]),
    (
        "TableMergedCellMapEntry",
        &[("colId", 2), ("colSpan", 4), ("rowId", 1), ("rowSpan", 3)],
    ),
    ("TableRowColumnPositionMap", &[("entries", 1)]),
    ("TableRowColumnPositionMapEntry", &[("id", 1), ("position", 2)]),
    ("TableRowColumnSizeMap", &[("entries", 1)]),
    ("TableRowColumnSizeMapEntry", &[("id", 1), ("size", 2)]),
    (
        "TextAlignHorizontal",
        &[("CENTER", 1), ("JUSTIFIED", 3), ("LEFT", 0), ("RIGHT", 2)],
    ),
    ("TextAlignVertical", &[("BOTTOM", 2), ("CENTER", 1), ("TOP", 0)]),
    ("TextAutoResize", &[("HEIGHT", 2), ("NONE", 0), ("WIDTH_AND_HEIGHT", 1)]),
    (
        "TextCase",
        &[
            ("LOWER", 2),
            ("ORIGINAL", 0),
            ("SMALL_CAPS", 4),
            ("SMALL_CAPS_FORCED", 5),
            ("TITLE", 3),
            ("UPPER", 1),
        ],
    ),
    ("TextCursor", &[("canvasGuid", 2), ("selectionBox", 1), ("textNodeGuid", 3)]),
    (
        "TextData",
        &[
            ("baselines", 5),
            ("blockquotes", 16),
            ("characterStyleIDs", 2),
            ("characters", 1),
            ("decorations", 7),
            ("derivedLines", 19),
            ("fallbackFonts", 10),
            ("fontMetaData", 9),
            ("glyphs", 6),
            ("hyperlinkBoxes", 11),
            ("layoutSize", 4),
            ("layoutVersion", 8),
            ("lines", 12),
            ("logicalIndexToCharacterOffsetMap", 15),
            ("mentionBoxes", 18),
            ("minContentHeight", 17),
            ("styleOverrideTable", 3),
            ("truncatedHeight", 14),
            ("truncationStartIndex", 13),
        ],
    ),
    ("TextDecoration", &[("NONE", 0), ("STRIKETHROUGH", 2), ("UNDERLINE", 1)]),
    ("TextDecorationStyle", &[("DOTTED", 1), ("SOLID", 0), ("WAVY", 2)]),
    (
        "TextLineData",
        &[
            ("consistencyStyleId", 6),
            ("directionality", 3),
            ("directionalityIntent", 4),
            ("downgradeStyleId", 5),
            ("indentationLevel", 2),
            ("isFirstLineOfList", 8),
            ("lineType", 1),
            ("listStartOffset", 7),
            ("sourceDirectionality", 9),
            ("styleId", 10),
        ],
    ),
    (
        "TextListData",
        &[("bulletType", 2), ("indentationLevel", 3), ("lineNumber", 4), ("listID", 1)],
    ),
    ("TextPathStart", &[("forward", 2), ("tValue", 1)]),
    (
        "TextSelection",
        &[
            ("canvasGuid", 2),
            ("selectionBoxes", 1),
            ("tableCellColId", 7),
            ("tableCellRowId", 6),
            ("textNodeGuid", 3),
            ("textNodeOrContainingIfGuid", 5),
            ("textSelectionRange", 4),
        ],
    ),
    ("TextTruncation", &[("DISABLED", 0), ("ENDING", 1)]),
    ("ThemeID", &[("assetRef", 2), ("guid", 1)]),
    ("ThumbnailInfo", &[("nodeID", 1), ("thumbnailVersion", 2)]),
    ("TimelineAssignmentKey", &[("assignedTimelineId", 1), ("containingTimelineId", 2)]),
    ("TimelineAssignmentsMap", &[("entries", 1)]),
    ("TimelineAssignmentsMapEntry", &[("key", 1), ("value", 2)]),
    ("TimelineBindingData", &[("disabled", 2), ("offsetUs", 1)]),
    (
        "TimelineData",
        &[
            ("defaultTimeline", 2),
            ("durationUs", 1),
            ("parentTimelineDefId", 3),
            ("playbackStyle", 4),
        ],
    ),
    ("TimelineDefinitionsMap", &[("entries", 1)]),
    ("TimelineDefinitionsMapEntry", &[("data", 2), ("id", 1)]),
    ("TimelinePositionType", &[("ABSOLUTE", 0), ("RELATIVE", 1)]),
    (
        "TimerInfo",
        &[
            ("isPaused", 1),
            ("lastReceivedSongTimestampMs", 7),
            ("setBy", 5),
            ("songID", 6),
            ("songUUID", 8),
            ("timeRemainingMs", 2),
            ("timerID", 4),
            ("totalTimeMs", 3),
        ],
    ),
    (
        "ToolData",
        &[("backingCodeComponentId", 2), ("componentPropAssignments", 3), ("toolId", 1)],
    ),
    ("ToolId", &[("assetRef", 2), ("guid", 1)]),
    ("Tools", &[("tools", 1)]),
    (
        "TopLevelPlaybackChange",
        &[
            ("direction", 6),
            ("hotspotBlueprintID", 3),
            ("instanceStablePath", 7),
            ("interactionID", 4),
            ("isHotspotInNewPresentedState", 5),
            ("newState", 2),
            ("oldState", 1),
        ],
    ),
    ("Transform3d", &[("backfaceHidden", 3), ("type", 1), ("value", 2)]),
    ("TransformFn", &[("type", 1), ("value", 2)]),
    (
        "TransformFnType",
        &[
            ("MATRIX_3D", 1),
            ("NONE", 0),
            ("PERSPECTIVE", 2),
            ("ROTATE_X", 4),
            ("ROTATE_Y", 5),
            ("ROTATE_Z", 6),
            ("TRANSLATE_Z", 3),
        ],
    ),
    (
        "TransformFnValue",
        &[("matrix3d", 1), ("perspective", 2), ("rotateAngle", 3), ("translateValue", 4)],
    ),
    (
        "TransformModifier",
        &[
            ("axis", 6),
            ("count", 4),
            ("offset", 2),
            ("order", 8),
            ("repeatType", 5),
            ("skewX", 9),
            ("skewY", 10),
            ("type", 1),
            ("unitType", 7),
            ("visible", 3),
        ],
    ),
    ("TransformModifierType", &[("REPEAT", 0), ("SKEW", 2), ("SYMMETRY", 1)]),
    ("TransformOrigin", &[("x", 1), ("y", 2)]),
    ("TransformSchemaType", &[("FIXED_ORDER", 1), ("FREEFORM", 2), ("NONE", 0)]),
    ("TransformSchemaValue", &[("fixedOrderTransform3d", 1), ("transformFunctions", 2)]),
    ("TransitionDirection", &[("FORWARD", 0), ("REVERSE", 1)]),
    ("TransitionEasingAnyValue", &[("bezierEasing", 2), ("springEasing", 1)]),
    ("TransitionInfo", &[("duration", 2), ("type", 1)]),
    (
        "TransitionOverride",
        &[
            ("createdAtMs", 8),
            ("delay", 4),
            ("delayVar", 5),
            ("disabled", 10),
            ("duration", 2),
            ("durationVar", 3),
            ("easing", 6),
            ("easingVar", 7),
            ("id", 1),
            ("interactionIDs", 9),
        ],
    ),
    (
        "TransitionOverrideBindingLocation",
        &[
            ("effectParametrizedFieldValue", 4),
            ("index", 3),
            ("parameterFieldValue", 2),
            ("topLevelField", 1),
        ],
    ),
    (
        "TransitionOverrideBindingTopLevelField",
        &[
            ("EFFECT_DATA", 2),
            ("FILL_PAINT_DATA", 3),
            ("MISSING", 0),
            ("PARAMETER_CONSUMPTION_MAP", 1),
            ("STROKE_PAINT_DATA", 4),
        ],
    ),
    ("TransitionOverrideData", &[("all", 1), ("propertyOverrides", 2)]),
    (
        "TransitionOverrideProp",
        &[("ALL", 0), ("OPACITY", 1), ("ROTATION", 3), ("SCALE", 4), ("TRANSLATION", 2)],
    ),
    ("TransitionOverridePropMap", &[("entries", 1)]),
    (
        "TransitionOverridePropMapEntry",
        &[
            ("bindingLocation", 3),
            ("nodeContentsBindingLocation", 4),
            ("overrides", 2),
            ("prop", 1),
        ],
    ),
    (
        "TransitionType",
        &[
            ("DISSOLVE", 1),
            ("FADE", 2),
            ("INSTANT_TRANSITION", 0),
            ("MAGIC_MOVE", 23),
            ("MOVE_FROM_BOTTOM", 14),
            ("MOVE_FROM_LEFT", 11),
            ("MOVE_FROM_RIGHT", 12),
            ("MOVE_FROM_TOP", 13),
            ("MOVE_OUT_TO_BOTTOM", 22),
            ("MOVE_OUT_TO_LEFT", 19),
            ("MOVE_OUT_TO_RIGHT", 20),
            ("MOVE_OUT_TO_TOP", 21),
            ("PUSH_FROM_BOTTOM", 10),
            ("PUSH_FROM_LEFT", 7),
            ("PUSH_FROM_RIGHT", 8),
            ("PUSH_FROM_TOP", 9),
            ("SCROLL_ANIMATE", 25),
            ("SLIDE_FROM_BOTTOM", 6),
            ("SLIDE_FROM_LEFT", 3),
            ("SLIDE_FROM_RIGHT", 4),
            ("SLIDE_FROM_TOP", 5),
            ("SLIDE_OUT_TO_BOTTOM", 18),
            ("SLIDE_OUT_TO_LEFT", 15),
            ("SLIDE_OUT_TO_RIGHT", 16),
            ("SLIDE_OUT_TO_TOP", 17),
            ("SMART_ANIMATE", 24),
        ],
    ),
    ("TriggerComponentType", &[("BANNER", 0), ("TAG", 1)]),
    (
        "TriggerDevice",
        &[
            ("KEYBOARD", 0),
            ("PS4", 3),
            ("SWITCH_PRO", 4),
            ("UNKNOWN_CONTROLLER", 1),
            ("XBOX_ONE", 2),
        ],
    ),
    ("TriggeredOverlay", &[("hotspotGuid", 2), ("overlayGuid", 1), ("swapGuid", 3)]),
    (
        "TriggeredOverlayData",
        &[
            ("hotspotBlueprintId", 5),
            ("hotspotGuid", 2),
            ("overlayGuid", 1),
            ("prototypeInteractionGuid", 4),
            ("swapGuid", 3),
        ],
    ),
    (
        "TriggeredSetVariableActionData",
        &[
            ("nodeForFindingTopmostScreenId", 1),
            ("resolvedVariableModes", 4),
            ("targetVariableData", 3),
            ("targetVariableId", 2),
        ],
    ),
    (
        "TriggeredSetVariableModeActionData",
        &[
            ("nodeForFindingTopmostScreenId", 1),
            ("targetVariableModeId", 3),
            ("targetVariableSetId", 4),
            ("targetVariableSetKey", 2),
        ],
    ),
    ("UnitType", &[("PIXELS", 0), ("RELATIVE", 1)]),
    ("UsedMakeLibrary", &[("makeLibraryId", 1)]),
    (
        "UserChange",
        &[
            ("activeCodeComponentId", 37),
            ("activeEmbeddedPrototypes", 43),
            ("activeSlidesEmbeddablePrototype", 36),
            ("agentInfo", 46),
            ("aprilFunCursor", 34),
            ("aprilFunFigPal", 39),
            ("canWrite", 21),
            ("chatMessage", 19),
            ("clientID", 31),
            ("collaborativeTextSelection", 40),
            ("color", 4),
            ("connected", 2),
            ("connectedAtTimeS", 26),
            ("designFullPageViewState", 45),
            ("deviceName", 10),
            ("embeddedPrototypeData", 35),
            ("focusOnTextCursor", 27),
            ("focusedSlideId", 32),
            ("heartbeat", 28),
            ("highFiveStatus", 22),
            ("imageURL", 5),
            ("instanceStateChanges", 23),
            ("lastTriggeredHotspot", 15),
            ("lastTriggeredObjectAnimationIndex", 38),
            ("lastTriggeredPrototypeInteractionID", 16),
            ("mouse", 7),
            ("name", 3),
            ("nodeChatExchanges", 42),
            ("observing", 9),
            ("playbackUpdates", 18),
            ("recentClicks", 11),
            ("scrollPositions", 12),
            ("selection", 8),
            ("sessionID", 1),
            ("sitesViewState", 41),
            ("stableSessionID", 44),
            ("textCursor", 24),
            ("textSelection", 25),
            ("triggeredOverlays", 13),
            ("triggeredOverlaysData", 17),
            ("triggeredSetVariableActionData", 29),
            ("triggeredSetVariableModeActionData", 33),
            ("userID", 14),
            ("videoStateChangeData", 30),
            ("viewport", 6),
            ("voiceMetadata", 20),
        ],
    ),
    (
        "VariableAnyValue",
        &[
            ("alias", 4),
            ("boolValue", 1),
            ("circlePointValue", 27),
            ("circleValue", 25),
            ("cmsAliasValue", 12),
            ("colorArrayValue", 23),
            ("colorPointValue", 29),
            ("colorValue", 5),
            ("easingValue", 21),
            ("expressionValue", 6),
            ("floatValue", 3),
            ("fontStyleValue", 9),
            ("gradientValue", 28),
            ("imageValue", 14),
            ("jsRuntimeAliasValue", 17),
            ("keyframeTrackIdValue", 19),
            ("keyframeTrackParameterValue", 20),
            ("lineValue", 24),
            ("linkValue", 16),
            ("managedStringAliasValue", 15),
            ("mapValue", 7),
            ("nodeFieldAliasValue", 11),
            ("propRefValue", 13),
            ("rotation3DValue", 26),
            ("slotContentIdValue", 18),
            ("symbolIdValue", 8),
            ("textDataValue", 10),
            ("textValue", 2),
            ("vectorValue", 22),
        ],
    ),
    ("VariableData", &[("dataType", 2), ("resolvedDataType", 3), ("value", 1)]),
    ("VariableDataMap", &[("entries", 1)]),
    (
        "VariableDataMapEntry",
        &[("nodeField", 1), ("variableData", 2), ("variableField", 3)],
    ),
    (
        "VariableDataType",
        &[
            ("ALIAS", 3),
            ("BOOLEAN", 0),
            ("CIRCLE", 27),
            ("CIRCLE_POINT", 29),
            ("CMS_ALIAS", 12),
            ("COLOR", 4),
            ("COLOR_ARRAY", 25),
            ("COLOR_POINT", 31),
            ("DATE", 19),
            ("EASING", 22),
            ("EXPRESSION", 5),
            ("FLOAT", 1),
            ("FONT_STYLE", 8),
            ("GRADIENT", 30),
            ("IMAGE", 14),
            ("INVALID", 10),
            ("JS_RUNTIME_ALIAS", 17),
            ("KEYFRAME_TRACK_ID", 20),
            ("KEYFRAME_TRACK_PARAMETER_DATA", 21),
            ("LINE", 26),
            ("LINK", 16),
            ("MANAGED_STRING_ALIAS", 15),
            ("MAP", 6),
            ("NODE_FIELD_ALIAS", 11),
            ("PROP_REF", 13),
            ("ROTATION_3D", 28),
            ("SLOT_CONTENT_ID", 18),
            ("STRING", 2),
            ("SYMBOL_ID", 7),
            ("TEXT_DATA", 9),
            ("TIMING", 23),
            ("VECTOR", 24),
        ],
    ),
    ("VariableDataValues", &[("entries", 1)]),
    ("VariableDataValuesEntry", &[("modeID", 1), ("variableData", 2)]),
    (
        "VariableField",
        &[
            ("ARC_DATA_ENDING_ANGLE", 66),
            ("ARC_DATA_INNER_RADIUS", 67),
            ("ARC_DATA_STARTING_ANGLE", 65),
            ("BORDER_BOTTOM_WEIGHT", 19),
            ("BORDER_LEFT_WEIGHT", 20),
            ("BORDER_RIGHT_WEIGHT", 21),
            ("BORDER_TOP_WEIGHT", 18),
            ("CMS_SERIALIZED_RICH_TEXT_DATA", 39),
            ("CORNER_RADIUS", 1),
            ("DISSOLVE_PROGRESS", 56),
            ("EASING_DATA", 57),
            ("FONT_FAMILY", 28),
            ("FONT_SIZE", 32),
            ("FONT_STYLE", 29),
            ("FONT_VARIATIONS", 30),
            ("GRID_COLUMN_GAP", 42),
            ("GRID_ROW_GAP", 41),
            ("HEIGHT", 13),
            ("HYPERLINK", 38),
            ("LETTER_SPACING", 34),
            ("LINE_HEIGHT", 36),
            ("MAX_HEIGHT", 27),
            ("MAX_WIDTH", 25),
            ("MEDIA_CURRENT_TIME", 58),
            ("MIN_HEIGHT", 26),
            ("MIN_WIDTH", 24),
            ("MISSING", 0),
            ("MOTION_ROTATION", 48),
            ("MOTION_SCALE_X", 49),
            ("MOTION_SCALE_Y", 50),
            ("MOTION_SHEAR", 51),
            ("MOTION_TRANSLATION_X", 46),
            ("MOTION_TRANSLATION_Y", 47),
            ("OPACITY", 31),
            ("OVERRIDDEN_SYMBOL_ID", 37),
            ("PARAGRAPH_INDENT", 3),
            ("PARAGRAPH_SPACING", 2),
            ("PATH_TRIM_END", 55),
            ("PATH_TRIM_START", 54),
            ("POLYGON_COUNT", 64),
            ("RECTANGLE_BOTTOM_LEFT_CORNER_RADIUS", 16),
            ("RECTANGLE_BOTTOM_RIGHT_CORNER_RADIUS", 17),
            ("RECTANGLE_TOP_LEFT_CORNER_RADIUS", 14),
            ("RECTANGLE_TOP_RIGHT_CORNER_RADIUS", 15),
            ("ROTATION", 45),
            ("SCROLL_OFFSET_X", 52),
            ("SCROLL_OFFSET_Y", 53),
            ("SLOT_CONTENT_ID", 40),
            ("STACK_COUNTER_SPACING", 23),
            ("STACK_PADDING_BOTTOM", 9),
            ("STACK_PADDING_LEFT", 6),
            ("STACK_PADDING_RIGHT", 8),
            ("STACK_PADDING_TOP", 7),
            ("STACK_SPACING", 5),
            ("STROKE_WEIGHT", 4),
            ("TEXT_DATA", 11),
            ("TRANSFORM_3D_PERSPECTIVE", 59),
            ("TRANSFORM_3D_ROTATION_X", 61),
            ("TRANSFORM_3D_ROTATION_Y", 62),
            ("TRANSFORM_3D_ROTATION_Z", 63),
            ("TRANSFORM_3D_TRANSLATION_Z", 60),
            ("VARIANT_PROPERTIES", 22),
            ("VISIBLE", 10),
            ("WIDTH", 12),
            ("X_POSITION", 43),
            ("Y_POSITION", 44),
        ],
    ),
    ("VariableFontStyle", &[("asFloat", 2), ("asString", 1), ("asVariations", 3)]),
    ("VariableID", &[("assetRef", 2), ("guid", 1)]),
    ("VariableIdOrVariableOverrideId", &[("variableId", 1), ("variableOverrideId", 2)]),
    ("VariableMap", &[("values", 1)]),
    ("VariableMapValue", &[("guidKey", 3), ("key", 1), ("value", 2)]),
    ("VariableModeBySetMap", &[("entries", 1)]),
    (
        "VariableModeBySetMapEntry",
        &[("variableModeID", 2), ("variableSetExtensionID", 3), ("variableSetID", 1)],
    ),
    ("VariableOverrideId", &[("assetRef", 2), ("guid", 1)]),
    (
        "VariableResolvedDataType",
        &[
            ("BOOLEAN", 0),
            ("CIRCLE", 20),
            ("CIRCLE_POINT", 22),
            ("COLOR", 4),
            ("COLOR_ARRAY", 18),
            ("COLOR_POINT", 24),
            ("EASING", 15),
            ("FLOAT", 1),
            ("FONT_STYLE", 7),
            ("GRADIENT", 23),
            ("IMAGE", 9),
            ("JS_RUNTIME_ALIAS", 11),
            ("KEYFRAME_TRACK_ID", 13),
            ("KEYFRAME_TRACK_PARAMETER_DATA", 14),
            ("LINE", 19),
            ("LINK", 10),
            ("MAP", 5),
            ("ROTATION_3D", 21),
            ("SLOT_CONTENT_ID", 12),
            ("STRING", 2),
            ("SYMBOL_ID", 6),
            ("TEXT_DATA", 8),
            ("TIMING", 16),
            ("VECTOR", 17),
        ],
    ),
    (
        "VariableScope",
        &[
            ("ALL_FILLS", 5),
            ("ALL_SCOPES", 0),
            ("CORNER_RADIUS", 2),
            ("EFFECT_COLOR", 12),
            ("EFFECT_FLOAT", 11),
            ("FONT_FAMILY", 15),
            ("FONT_SIZE", 16),
            ("FONT_STYLE", 14),
            ("FONT_VARIATIONS", 21),
            ("FRAME_FILL", 6),
            ("GAP", 4),
            ("LETTER_SPACING", 18),
            ("LINE_HEIGHT", 17),
            ("OPACITY", 13),
            ("PARAGRAPH_INDENT", 20),
            ("PARAGRAPH_SPACING", 19),
            ("SHAPE_FILL", 7),
            ("STROKE", 9),
            ("STROKE_FLOAT", 10),
            ("TEXT_CONTENT", 1),
            ("TEXT_FILL", 8),
            ("TRANSFORM", 22),
            ("WIDTH_HEIGHT", 3),
        ],
    ),
    ("VariableSetID", &[("assetRef", 2), ("guid", 1)]),
    (
        "VariableSetMode",
        &[
            ("id", 1),
            ("name", 2),
            ("parentModeId", 5),
            ("parentVariableSetId", 4),
            ("sortPosition", 3),
        ],
    ),
    ("VariableTimingDisplayUnit", &[("MILLISECONDS", 0), ("SECONDS", 1)]),
    (
        "VariableWidthPoint",
        &[("ascent", 2), ("descent", 3), ("position", 1), ("segmentId", 4)],
    ),
    ("VariantPropSpec", &[("propDefId", 1), ("value", 2)]),
    ("Vector", &[("x", 1), ("y", 2)]),
    (
        "VectorData",
        &[("normalizedSize", 2), ("styleOverrideTable", 3), ("vectorNetworkBlob", 1)],
    ),
    ("VectorMirror", &[("ANGLE", 1), ("ANGLE_AND_LENGTH", 2), ("NONE", 0)]),
    ("Video", &[("hash", 1), ("s3Url", 2)]),
    (
        "VideoPlayback",
        &[
            ("autoplay", 1),
            ("endTimeMs", 6),
            ("mediaLoop", 2),
            ("muted", 3),
            ("showControls", 4),
            ("startTimeMs", 5),
        ],
    ),
    (
        "VideoStateChangeData",
        &[
            ("actionTakenTimestamp", 5),
            ("currentTimes", 4),
            ("isPlaying", 2),
            ("isPlayingSound", 3),
            ("targetNodeId", 1),
        ],
    ),
    (
        "Viewport",
        &[
            ("canvasGuid", 4),
            ("canvasSpaceBounds", 1),
            ("pixelDensity", 3),
            ("pixelPreview", 2),
        ],
    ),
    ("VoiceMetadata", &[("connectedCallId", 1)]),
    ("WebpageId", &[("assetRef", 2), ("guid", 1)]),
    ("WidgetDerivedSubtreeCursor", &[("counter", 2), ("sessionID", 1)]),
    (
        "WidgetEvent",
        &[
            ("ATTACHED_STICKABLES_CHANGED", 3),
            ("CLICK", 1),
            ("MOUSE_DOWN", 0),
            ("STUCK_STATUS_CHANGED", 4),
            ("TEXT_EDIT_END", 2),
        ],
    ),
    (
        "WidgetHoverStyle",
        &[
            ("areFillPaintsSet", 4),
            ("areStrokePaintsSet", 5),
            ("fillPaints", 1),
            ("isOpacitySet", 6),
            ("opacity", 3),
            ("strokePaints", 2),
        ],
    ),
    ("WidgetInputBehavior", &[("MULTILINE", 2), ("TRUNCATE", 1), ("WRAP", 0)]),
    ("WidgetInputTextNodeType", &[("RICH_TEXT", 1), ("WIDGET_CONTROLLED", 0)]),
    (
        "WidgetMetadata",
        &[
            ("isResizable", 4),
            ("isRotatable", 5),
            ("pluginID", 1),
            ("pluginVersionID", 2),
            ("widgetName", 3),
        ],
    ),
    ("WidgetPointer", &[("nodeId", 1)]),
    (
        "WidgetPropertyMenuItem",
        &[
            ("allowCustomColor", 9),
            ("href", 8),
            ("icon", 4),
            ("isToggled", 7),
            ("itemType", 3),
            ("options", 5),
            ("propertyName", 1),
            ("selectedOption", 6),
            ("tooltip", 2),
        ],
    ),
    (
        "WidgetPropertyMenuItemType",
        &[
            ("ACTION", 0),
            ("COLOR", 2),
            ("COLOR_SELECTOR", 4),
            ("DROPDOWN", 3),
            ("LINK", 6),
            ("SEPARATOR", 1),
            ("TOGGLE", 5),
        ],
    ),
    ("WidgetPropertyMenuSelectorOption", &[("option", 1), ("tooltip", 2)]),
    ("WindingRule", &[("NONZERO", 0), ("ODD", 1)]),
];
fn graph_focus_push_guid_ref(
    decoder: &mut Decoder<'_>,
    refs: &mut Option<Vec<GraphFocusGuid>>,
) -> NifResult<()> {
    graph_focus_push_ref(refs, graph_focus_read_guid(decoder)?);
    Ok(())
}
fn graph_focus_extend_symbol_refs(
    data: GraphFocusSymbolData,
    refs: &mut Option<Vec<GraphFocusGuid>>,
) -> NifResult<Option<GraphFocusGuid>> {
    let symbol_id = data.symbol_id;
    graph_focus_extend_refs(refs, data.refs);
    Ok(symbol_id)
}
fn graph_focus_extend_component_prop_assignments(
    decoder: &mut Decoder<'_>,
    refs: &mut Option<Vec<GraphFocusGuid>>,
) -> NifResult<()> {
    let count = decoder.read_var_uint();
    for _assignment in 1..=count? {
        graph_focus_extend_refs(
            refs,
            graph_focus_read_component_prop_assignment(decoder)?,
        );
    }
    Ok(())
}
fn graph_focus_extend_component_prop_value(
    decoder: &mut Decoder<'_>,
    refs: &mut Option<Vec<GraphFocusGuid>>,
) -> NifResult<()> {
    let next = graph_focus_read_component_prop_value(decoder)?;
    graph_focus_extend_refs(refs, next);
    Ok(())
}
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct GraphFocusGuid {
    session_id: u32,
    local_id: u32,
}
struct GraphFocusMeta {
    guid: Option<GraphFocusGuid>,
    parent_guid: Option<GraphFocusGuid>,
    symbol_id: Option<GraphFocusGuid>,
    refs: Option<Vec<GraphFocusGuid>>,
    byte_start: usize,
    byte_end: usize,
}
struct GraphFocusSymbolData {
    symbol_id: Option<GraphFocusGuid>,
    refs: Option<Vec<GraphFocusGuid>>,
}
fn graph_focus_skip_symbol_data_field(
    decoder: &mut Decoder<'_>,
    field: u32,
) -> NifResult<()> {
    match field {
        1 => skip_guid_from_decoder(decoder)?,
        2 => kiwi_skip_repeated(decoder, skip_node_change_from_decoder)?,
        3 => kiwi_skip_float_value(decoder)?,
        field => kiwi_unknown_field(decoder, "SymbolData", field)?,
    }
    Ok(())
}
fn graph_focus_skip_component_prop_assignment_field(
    decoder: &mut Decoder<'_>,
    field: u32,
) -> NifResult<()> {
    match field {
        1 => skip_guid_from_decoder(decoder)?,
        2 => skip_component_prop_value_from_decoder(decoder)?,
        3 => skip_variable_data_from_decoder(decoder)?,
        4 => skip_derived_text_data_from_decoder(decoder)?,
        field => kiwi_unknown_field(decoder, "ComponentPropAssignment", field)?,
    }
    Ok(())
}
fn graph_focus_skip_component_prop_value_field(
    decoder: &mut Decoder<'_>,
    field: u32,
) -> NifResult<()> {
    match field {
        1 => kiwi_skip_bool_value(decoder)?,
        2 => skip_text_data_from_decoder(decoder)?,
        3 => skip_guid_from_decoder(decoder)?,
        4 => kiwi_skip_float_value(decoder)?,
        5 => skip_easing_data_from_decoder(decoder)?,
        6 => skip_vector_from_decoder(decoder)?,
        7 => skip_line_from_decoder(decoder)?,
        8 => skip_circle_from_decoder(decoder)?,
        9 => skip_rotation3_d_from_decoder(decoder)?,
        10 => skip_circle_point_from_decoder(decoder)?,
        11 => skip_gradient_from_decoder(decoder)?,
        12 => skip_color_point_from_decoder(decoder)?,
        field => kiwi_unknown_field(decoder, "ComponentPropValue", field)?,
    }
    Ok(())
}
fn graph_focus_parse_guid(value: &str) -> Option<GraphFocusGuid> {
    let (session_id, local_id) = value.split_once(':')?;
    Some(GraphFocusGuid {
        session_id: session_id.parse().ok()?,
        local_id: local_id.parse().ok()?,
    })
}
fn graph_focus_read_guid(decoder: &mut Decoder<'_>) -> NifResult<GraphFocusGuid> {
    Ok(GraphFocusGuid {
        session_id: decoder.read_var_uint()?,
        local_id: decoder.read_var_uint()?,
    })
}
fn graph_focus_read_parent_guid(decoder: &mut Decoder<'_>) -> NifResult<GraphFocusGuid> {
    let guid = graph_focus_read_guid(decoder)?;
    decoder.skip_string()?;
    Ok(guid)
}
fn graph_focus_push_ref(refs: &mut Option<Vec<GraphFocusGuid>>, guid: GraphFocusGuid) {
    refs.get_or_insert_with(Vec::new).push(guid);
}
fn graph_focus_extend_refs(
    refs: &mut Option<Vec<GraphFocusGuid>>,
    next: Option<Vec<GraphFocusGuid>>,
) {
    if let Some(next) = next {
        refs.get_or_insert_with(Vec::new).extend(next);
    }
}
fn graph_focus_read_symbol_data(
    decoder: &mut Decoder<'_>,
) -> NifResult<GraphFocusSymbolData> {
    let mut symbol_id = None;
    let mut refs = None;
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            1 => {
                symbol_id = Some(graph_focus_read_guid(decoder)?);
            }
            2 => {
                let len = decoder.read_var_uint()? as usize;
                for _ in 0..len {
                    let meta = graph_focus_index_node_change(decoder)?;
                    graph_focus_extend_refs(&mut refs, meta.refs);
                }
            }
            field => graph_focus_skip_symbol_data_field(decoder, field)?,
        }
    }
    Ok(GraphFocusSymbolData {
        symbol_id,
        refs,
    })
}
fn graph_focus_read_component_prop_value(
    decoder: &mut Decoder<'_>,
) -> NifResult<Option<Vec<GraphFocusGuid>>> {
    let mut refs = None;
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            3 => {
                graph_focus_push_guid_ref(decoder, &mut refs)?;
            }
            field => graph_focus_skip_component_prop_value_field(decoder, field)?,
        }
    }
    Ok(refs)
}
fn graph_focus_read_component_prop_assignment(
    decoder: &mut Decoder<'_>,
) -> NifResult<Option<Vec<GraphFocusGuid>>> {
    let mut refs = None;
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            2 => {
                graph_focus_extend_component_prop_value(decoder, &mut refs)?;
            }
            field => graph_focus_skip_component_prop_assignment_field(decoder, field)?,
        }
    }
    Ok(refs)
}
fn graph_focus_index_node_change(
    decoder: &mut Decoder<'_>,
) -> NifResult<GraphFocusMeta> {
    let mut guid = None;
    let mut parent_guid = None;
    let mut symbol_id = None;
    let mut refs = None;
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            1 => {
                guid = Some(graph_focus_read_guid(decoder)?);
            }
            3 => {
                parent_guid = Some(graph_focus_read_parent_guid(decoder)?);
            }
            113 => {
                let data = graph_focus_read_symbol_data(decoder)?;
                symbol_id = graph_focus_extend_symbol_refs(data, &mut refs)?;
            }
            143 => {
                graph_focus_push_guid_ref(decoder, &mut refs)?;
            }
            268 => {
                graph_focus_extend_component_prop_assignments(decoder, &mut refs)?;
            }
            field => skip_fig_node_change_field(decoder, field)?,
        }
    }
    Ok(GraphFocusMeta {
        guid,
        parent_guid,
        symbol_id,
        refs,
        byte_start: 0,
        byte_end: 0,
    })
}
fn graph_focus_index_message(
    decoder: &mut Decoder<'_>,
) -> NifResult<Vec<GraphFocusMeta>> {
    let mut nodes = Vec::new();
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            4 => {
                let len = decoder.read_var_uint()? as usize;
                nodes.reserve(len);
                for _ in 0..len {
                    let byte_start = decoder.position();
                    let mut meta = graph_focus_index_node_change(decoder)?;
                    meta.byte_start = byte_start;
                    meta.byte_end = decoder.position();
                    nodes.push(meta);
                }
            }
            field => skip_fig_message_field(decoder, field)?,
        }
    }
    Ok(nodes)
}
fn graph_focus_collect_subtree(
    wanted: &mut std::collections::HashSet<GraphFocusGuid>,
    guid: GraphFocusGuid,
    by_guid: &std::collections::HashMap<GraphFocusGuid, usize>,
    children: &std::collections::HashMap<GraphFocusGuid, Vec<GraphFocusGuid>>,
) {
    if !by_guid.contains_key(&guid) || !wanted.insert(guid) {
        return;
    }
    if let Some(child_guids) = children.get(&guid) {
        for child_guid in child_guids {
            graph_focus_collect_subtree(wanted, *child_guid, by_guid, children);
        }
    }
}
fn graph_focus_collect_ancestors(
    wanted: &mut std::collections::HashSet<GraphFocusGuid>,
    guid: GraphFocusGuid,
    metas: &[GraphFocusMeta],
    by_guid: &std::collections::HashMap<GraphFocusGuid, usize>,
) {
    let mut current = guid;
    while let Some(index) = by_guid.get(&current) {
        let Some(parent_guid) = metas[*index].parent_guid else {
            break;
        };
        wanted.insert(parent_guid);
        current = parent_guid;
    }
}
fn graph_focus_wanted(
    metas: &[GraphFocusMeta],
    focus: &[String],
) -> std::collections::HashSet<GraphFocusGuid> {
    let mut by_guid = std::collections::HashMap::new();
    let mut children: std::collections::HashMap<GraphFocusGuid, Vec<GraphFocusGuid>> = std::collections::HashMap::new();
    for (index, meta) in metas.iter().enumerate() {
        if let Some(guid) = meta.guid {
            by_guid.insert(guid, index);
            if let Some(parent_guid) = meta.parent_guid {
                children.entry(parent_guid).or_default().push(guid);
            }
        }
    }
    let mut wanted = std::collections::HashSet::new();
    for guid in focus.iter().filter_map(|value| graph_focus_parse_guid(value)) {
        graph_focus_collect_subtree(&mut wanted, guid, &by_guid, &children);
    }
    loop {
        let before = wanted.len();
        let current = wanted.iter().copied().collect::<Vec<_>>();
        for guid in current {
            if let Some(index) = by_guid.get(&guid) {
                if let Some(symbol_id) = metas[*index].symbol_id {
                    graph_focus_collect_subtree(
                        &mut wanted,
                        symbol_id,
                        &by_guid,
                        &children,
                    );
                }
                if let Some(refs) = &metas[*index].refs {
                    for ref_id in refs {
                        graph_focus_collect_subtree(
                            &mut wanted,
                            *ref_id,
                            &by_guid,
                            &children,
                        );
                    }
                }
            }
        }
        if wanted.len() == before {
            break;
        }
    }
    let current = wanted.iter().copied().collect::<Vec<_>>();
    for guid in current {
        graph_focus_collect_ancestors(&mut wanted, guid, metas, &by_guid);
    }
    wanted
}
fn graph_focus_sparse_message_from_slices<'a>(
    env: Env<'a>,
    bytes: &[u8],
    schema: Option<&KiwiRuntimeSchema>,
    metas: &[GraphFocusMeta],
    wanted: &std::collections::HashSet<GraphFocusGuid>,
) -> NifResult<Term<'a>> {
    static NODE_CHANGES_ATOM: OnceLock<Atom> = OnceLock::new();
    let node_changes_atom = cached_atom(env, &NODE_CHANGES_ATOM, "node_changes");
    let mut node_changes = Vec::new();
    for meta in metas {
        let keep = meta.guid.map(|guid| wanted.contains(&guid)).unwrap_or(false);
        if keep {
            let mut decoder = Decoder::with_schema(
                &bytes[meta.byte_start..meta.byte_end],
                schema,
            );
            node_changes
                .push(decode_sparse_node_change_from_decoder(env, &mut decoder)?);
            decoder.finish()?;
        }
    }
    Term::map_from_term_arrays(
        env,
        &[node_changes_atom.encode(env)],
        &[node_changes.encode(env)],
    )
}
const RENDER_FIELD_GUID: u32 = 1;
const RENDER_FIELD_NODE_TYPE: u32 = 4;
const RENDER_FIELD_NAME: u32 = 5;
const RENDER_FIELD_TEXT_DATA: u32 = 42;
const RENDER_FIELD_LINE_HEIGHT: u32 = 40;
const RENDER_FIELD_LETTER_SPACING: u32 = 165;
const RENDER_FIELD_TEXT_DECORATION: u32 = 35;
const RENDER_FIELD_TEXT_DECORATION_STYLE: u32 = 416;
const RENDER_FIELD_TEXT_DECORATION_THICKNESS: u32 = 415;
const RENDER_FIELD_TEXT_DECORATION_SKIP_INK: u32 = 412;
const RENDER_FIELD_TEXT_UNDERLINE_OFFSET: u32 = 413;
const RENDER_FIELD_TEXT_DECORATION_FILL_PAINTS: u32 = 411;
const RENDER_FIELD_TEXT_CASE: u32 = 34;
const RENDER_FIELD_TEXT_ALIGN_HORIZONTAL: u32 = 32;
const RENDER_FIELD_TEXT_ALIGN_VERTICAL: u32 = 33;
const RENDER_FIELD_TEXT_AUTO_RESIZE: u32 = 46;
const RENDER_FIELD_TEXT_TRUNCATION: u32 = 280;
const RENDER_FIELD_MAX_LINES: u32 = 351;
const RENDER_FIELD_BLEND_MODE: u32 = 9;
const RENDER_FIELD_MASK: u32 = 16;
const RENDER_FIELD_MASK_TYPE: u32 = 317;
const RENDER_FIELD_EFFECTS: u32 = 43;
const RENDER_FIELD_FILL_PAINTS: u32 = 38;
const RENDER_FIELD_STROKE_PAINTS: u32 = 39;
const RENDER_FIELD_STROKE_WEIGHT: u32 = 26;
const RENDER_FIELD_STROKE_ALIGN: u32 = 29;
const RENDER_FIELD_STROKE_CAP: u32 = 30;
const RENDER_FIELD_STROKE_CAP_SIZE: u32 = 497;
const RENDER_FIELD_STROKE_JOIN: u32 = 31;
const RENDER_FIELD_MITER_LIMIT: u32 = 25;
const RENDER_FIELD_DASH_PATTERN: u32 = 13;
const RENDER_FIELD_FILL_GEOMETRY: u32 = 51;
const RENDER_FIELD_STROKE_GEOMETRY: u32 = 52;
const RENDER_FIELD_VECTOR_DATA: u32 = 48;
const RENDER_FIELD_BOOLEAN_OPERATION: u32 = 36;
const RENDER_FIELD_COUNT: u32 = 10;
const RENDER_FIELD_STAR_INNER_SCALE: u32 = 24;
const RENDER_FIELD_ARC_DATA: u32 = 195;
const RENDER_FIELD_CORNER_RADIUS: u32 = 20;
const RENDER_FIELD_RECTANGLE_TOP_LEFT_CORNER_RADIUS: u32 = 145;
const RENDER_FIELD_RECTANGLE_TOP_RIGHT_CORNER_RADIUS: u32 = 146;
const RENDER_FIELD_RECTANGLE_BOTTOM_RIGHT_CORNER_RADIUS: u32 = 148;
const RENDER_FIELD_RECTANGLE_BOTTOM_LEFT_CORNER_RADIUS: u32 = 147;
const RENDER_FIELD_RECTANGLE_CORNER_RADII_INDEPENDENT: u32 = 149;
const RENDER_FIELD_CORNER_SMOOTHING: u32 = 160;
const RENDER_FIELD_FRAME_MASK_DISABLED: u32 = 115;
const RENDER_VECTOR_DATA_FIELD_NETWORK_BLOB: u32 = 1;
const RENDER_VECTOR_DATA_FIELD_NORMALIZED_SIZE: u32 = 2;
const RENDER_VECTOR_DATA_FIELD_STYLE_OVERRIDE_TABLE: u32 = 3;
const DOCUMENT_FIELD_NODE_CHANGES: u32 = 4;
const DOCUMENT_FIELD_BLOBS: u32 = 6;
const DOCUMENT_NODE_TYPE_CANVAS: u32 = 2;
fn render_nil<'a>(env: Env<'a>) -> Term<'a> {
    Atom::from_str(env, "nil").unwrap().encode(env)
}
fn render_guid<'a>(env: Env<'a>, decoder: &mut Decoder<'_>) -> NifResult<Term<'a>> {
    let session_id = decoder.read_var_uint()?;
    let local_id = decoder.read_var_uint()?;
    Ok((session_id, local_id).encode(env))
}
fn render_repeated_terms<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
    decode: KiwiDecodeFn,
) -> NifResult<Term<'a>> {
    let values = decoder.read_repeated(|decoder| decode(env, decoder))?;
    Ok(values.encode(env))
}
fn render_vector_data_from_decoder<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
) -> NifResult<Term<'a>> {
    let nil = render_nil(env);
    let mut blob_index = nil;
    let mut normalized_size = nil;
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            RENDER_VECTOR_DATA_FIELD_NETWORK_BLOB => {
                blob_index = decoder.read_var_uint()?.encode(env);
            }
            RENDER_VECTOR_DATA_FIELD_NORMALIZED_SIZE => {
                normalized_size = decode_sparse_vector_from_decoder(env, decoder)?;
            }
            RENDER_VECTOR_DATA_FIELD_STYLE_OVERRIDE_TABLE => {
                let len = decoder.read_var_uint()? as usize;
                for _ in 0..len {
                    skip_node_change_from_decoder(decoder)?;
                }
            }
            field => kiwi_unknown_field(decoder, "VectorData", field)?,
        }
    }
    Ok(rustler::types::tuple::make_tuple(env, &[blob_index, normalized_size]))
}
fn render_projection_node_from_decoder<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
) -> NifResult<Term<'a>> {
    let nil = render_nil(env);
    let empty = Vec::<Term<'a>>::new().encode(env);
    let mut guid = nil;
    let mut node_type = nil;
    let mut name = nil;
    let mut text_data = nil;
    let mut line_height = nil;
    let mut letter_spacing = nil;
    let mut text_decoration = nil;
    let mut text_decoration_style = nil;
    let mut text_decoration_thickness = nil;
    let mut text_decoration_skip_ink = nil;
    let mut text_underline_offset = nil;
    let mut text_decoration_fill_paints = nil;
    let mut text_case = nil;
    let mut text_align_horizontal = nil;
    let mut text_align_vertical = nil;
    let mut text_auto_resize = nil;
    let mut text_truncation = nil;
    let mut max_lines = nil;
    let mut blend_mode = nil;
    let mut mask = nil;
    let mut mask_type = nil;
    let mut effects = empty;
    let mut fill_paints = empty;
    let mut stroke_paints = empty;
    let mut stroke_weight = nil;
    let mut stroke_align = nil;
    let mut stroke_cap = nil;
    let mut stroke_cap_size = nil;
    let mut stroke_join = nil;
    let mut miter_limit = nil;
    let mut dash_pattern = empty;
    let mut fill_geometry = empty;
    let mut stroke_geometry = empty;
    let mut vector_data = nil;
    let mut boolean_operation = nil;
    let mut count = nil;
    let mut star_inner_scale = nil;
    let mut arc_data = nil;
    let mut corner_radius = nil;
    let mut rectangle_top_left_corner_radius = nil;
    let mut rectangle_top_right_corner_radius = nil;
    let mut rectangle_bottom_right_corner_radius = nil;
    let mut rectangle_bottom_left_corner_radius = nil;
    let mut rectangle_corner_radii_independent = nil;
    let mut corner_smoothing = nil;
    let mut frame_mask_disabled = nil;
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            RENDER_FIELD_GUID => guid = render_guid(env, decoder)?,
            RENDER_FIELD_NODE_TYPE => {
                node_type = scene_node_type_name(decoder.read_var_uint()?).encode(env);
            }
            RENDER_FIELD_NAME => name = decoder.read_string(env)?,
            RENDER_FIELD_TEXT_DATA => {
                text_data = decode_sparse_text_data_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_LINE_HEIGHT => {
                line_height = decode_sparse_number_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_LETTER_SPACING => {
                letter_spacing = decode_sparse_number_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_TEXT_DECORATION => {
                text_decoration = decode_sparse_text_decoration_from_decoder(
                    env,
                    decoder,
                )?;
            }
            RENDER_FIELD_TEXT_DECORATION_STYLE => {
                text_decoration_style = decode_sparse_text_decoration_style_from_decoder(
                    env,
                    decoder,
                )?;
            }
            RENDER_FIELD_TEXT_DECORATION_THICKNESS => {
                text_decoration_thickness = decode_sparse_number_from_decoder(
                    env,
                    decoder,
                )?;
            }
            RENDER_FIELD_TEXT_DECORATION_SKIP_INK => {
                text_decoration_skip_ink = decoder.read_bool()?.encode(env);
            }
            RENDER_FIELD_TEXT_UNDERLINE_OFFSET => {
                text_underline_offset = decode_sparse_number_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_TEXT_DECORATION_FILL_PAINTS => {
                text_decoration_fill_paints = render_repeated_terms(
                    env,
                    decoder,
                    decode_sparse_paint_from_decoder,
                )?;
            }
            RENDER_FIELD_TEXT_CASE => {
                text_case = decode_sparse_text_case_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_TEXT_ALIGN_HORIZONTAL => {
                text_align_horizontal = decode_sparse_text_align_horizontal_from_decoder(
                    env,
                    decoder,
                )?;
            }
            RENDER_FIELD_TEXT_ALIGN_VERTICAL => {
                text_align_vertical = decode_sparse_text_align_vertical_from_decoder(
                    env,
                    decoder,
                )?;
            }
            RENDER_FIELD_TEXT_AUTO_RESIZE => {
                text_auto_resize = decode_sparse_text_auto_resize_from_decoder(
                    env,
                    decoder,
                )?;
            }
            RENDER_FIELD_TEXT_TRUNCATION => {
                text_truncation = decode_sparse_text_truncation_from_decoder(
                    env,
                    decoder,
                )?;
            }
            RENDER_FIELD_MAX_LINES => max_lines = decoder.read_var_int()?.encode(env),
            RENDER_FIELD_BLEND_MODE => {
                blend_mode = decode_sparse_blend_mode_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_MASK => mask = decoder.read_bool()?.encode(env),
            RENDER_FIELD_MASK_TYPE => {
                mask_type = decode_sparse_mask_type_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_EFFECTS => {
                effects = render_repeated_terms(
                    env,
                    decoder,
                    decode_sparse_effect_from_decoder,
                )?;
            }
            RENDER_FIELD_FILL_PAINTS => {
                fill_paints = render_repeated_terms(
                    env,
                    decoder,
                    decode_sparse_paint_from_decoder,
                )?;
            }
            RENDER_FIELD_STROKE_PAINTS => {
                stroke_paints = render_repeated_terms(
                    env,
                    decoder,
                    decode_sparse_paint_from_decoder,
                )?;
            }
            RENDER_FIELD_STROKE_WEIGHT => stroke_weight = decoder.read_var_float(env)?,
            RENDER_FIELD_STROKE_ALIGN => {
                stroke_align = decode_sparse_stroke_align_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_STROKE_CAP => {
                stroke_cap = decode_sparse_stroke_cap_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_STROKE_CAP_SIZE => {
                stroke_cap_size = decode_sparse_number_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_STROKE_JOIN => {
                stroke_join = decode_sparse_stroke_join_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_MITER_LIMIT => miter_limit = decoder.read_var_float(env)?,
            RENDER_FIELD_DASH_PATTERN => {
                let len = decoder.read_var_uint()? as usize;
                let mut values = Vec::with_capacity(len);
                for _ in 0..len {
                    values.push(decoder.read_var_float(env)?);
                }
                dash_pattern = values.encode(env);
            }
            RENDER_FIELD_FILL_GEOMETRY => {
                fill_geometry = render_repeated_terms(
                    env,
                    decoder,
                    decode_sparse_path_from_decoder,
                )?;
            }
            RENDER_FIELD_STROKE_GEOMETRY => {
                stroke_geometry = render_repeated_terms(
                    env,
                    decoder,
                    decode_sparse_path_from_decoder,
                )?;
            }
            RENDER_FIELD_VECTOR_DATA => {
                vector_data = render_vector_data_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_BOOLEAN_OPERATION => {
                boolean_operation = decode_sparse_boolean_operation_from_decoder(
                    env,
                    decoder,
                )?;
            }
            RENDER_FIELD_COUNT => count = decoder.read_var_uint()?.encode(env),
            RENDER_FIELD_STAR_INNER_SCALE => {
                star_inner_scale = decoder.read_var_float(env)?;
            }
            RENDER_FIELD_ARC_DATA => {
                arc_data = decode_sparse_arc_data_from_decoder(env, decoder)?;
            }
            RENDER_FIELD_CORNER_RADIUS => corner_radius = decoder.read_var_float(env)?,
            RENDER_FIELD_RECTANGLE_TOP_LEFT_CORNER_RADIUS => {
                rectangle_top_left_corner_radius = decoder.read_var_float(env)?;
            }
            RENDER_FIELD_RECTANGLE_TOP_RIGHT_CORNER_RADIUS => {
                rectangle_top_right_corner_radius = decoder.read_var_float(env)?;
            }
            RENDER_FIELD_RECTANGLE_BOTTOM_RIGHT_CORNER_RADIUS => {
                rectangle_bottom_right_corner_radius = decoder.read_var_float(env)?;
            }
            RENDER_FIELD_RECTANGLE_BOTTOM_LEFT_CORNER_RADIUS => {
                rectangle_bottom_left_corner_radius = decoder.read_var_float(env)?;
            }
            RENDER_FIELD_RECTANGLE_CORNER_RADII_INDEPENDENT => {
                rectangle_corner_radii_independent = decoder.read_bool()?.encode(env);
            }
            RENDER_FIELD_CORNER_SMOOTHING => {
                corner_smoothing = decoder.read_var_float(env)?;
            }
            RENDER_FIELD_FRAME_MASK_DISABLED => {
                frame_mask_disabled = decoder.read_bool()?.encode(env);
            }
            field => skip_fig_node_change_field(decoder, field)?,
        }
    }
    let record = vec![
        guid, node_type, name, text_data, line_height, letter_spacing, text_decoration,
        text_decoration_style, text_decoration_thickness, text_decoration_skip_ink,
        text_underline_offset, text_decoration_fill_paints, text_case,
        text_align_horizontal, text_align_vertical, text_auto_resize, text_truncation,
        max_lines, blend_mode, mask, mask_type, effects, fill_paints, stroke_paints,
        stroke_weight, stroke_align, stroke_cap, stroke_cap_size, stroke_join,
        miter_limit, dash_pattern, fill_geometry, stroke_geometry, vector_data,
        boolean_operation, count, star_inner_scale, arc_data, corner_radius,
        rectangle_top_left_corner_radius, rectangle_top_right_corner_radius,
        rectangle_bottom_right_corner_radius, rectangle_bottom_left_corner_radius,
        rectangle_corner_radii_independent, corner_smoothing, frame_mask_disabled
    ];
    Ok(rustler::types::tuple::make_tuple(env, &record))
}
fn document_page_from_decoder<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
) -> NifResult<Option<Term<'a>>> {
    let nil = render_nil(env);
    let mut guid = nil;
    let mut node_type = None;
    let mut name = nil;
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            RENDER_FIELD_GUID => guid = render_guid(env, decoder)?,
            RENDER_FIELD_NODE_TYPE => node_type = Some(decoder.read_var_uint()?),
            RENDER_FIELD_NAME => name = decoder.read_string(env)?,
            field => skip_fig_node_change_field(decoder, field)?,
        }
    }
    if node_type == Some(DOCUMENT_NODE_TYPE_CANVAS) {
        Ok(Some(rustler::types::tuple::make_tuple(env, &[guid, name])))
    } else {
        Ok(None)
    }
}
fn document_metadata_from_decoder<'a>(
    env: Env<'a>,
    decoder: &mut Decoder<'_>,
) -> NifResult<Term<'a>> {
    let mut pages = Vec::new();
    let mut blobs = Vec::<Term<'a>>::new().encode(env);
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            DOCUMENT_FIELD_NODE_CHANGES => {
                let len = decoder.read_var_uint()? as usize;
                for _ in 0..len {
                    if let Some(page) = document_page_from_decoder(env, decoder)? {
                        pages.push(page);
                    }
                }
            }
            DOCUMENT_FIELD_BLOBS => {
                blobs = render_repeated_terms(
                    env,
                    decoder,
                    decode_sparse_blob_from_decoder,
                )?;
            }
            field => skip_fig_message_field(decoder, field)?,
        }
    }
    Ok(rustler::types::tuple::make_tuple(env, &[pages.encode(env), blobs]))
}
fn render_projection_nodes_from_slices<'a>(
    env: Env<'a>,
    bytes: &[u8],
    schema: Option<&KiwiRuntimeSchema>,
    metas: &[GraphFocusMeta],
    wanted: Option<&std::collections::HashSet<GraphFocusGuid>>,
) -> NifResult<Term<'a>> {
    let mut records = Vec::new();
    for meta in metas {
        let keep = match wanted {
            Some(wanted) => meta.guid.map(|guid| wanted.contains(&guid)).unwrap_or(false),
            None => meta.guid.is_some(),
        };
        if keep {
            let mut decoder = Decoder::with_schema(
                &bytes[meta.byte_start..meta.byte_end],
                schema,
            );
            records.push(render_projection_node_from_decoder(env, &mut decoder)?);
            decoder.finish()?;
        }
    }
    Ok(records.encode(env))
}
mod scene_xpath_runtime {
    use super::*;
    use std::cmp::Ordering;
    use std::sync::Arc;
    use markup5ever::{ns, LocalName, Namespace, Prefix};
    use rustler::{Resource, ResourceArc};
    use servo_xpath::{
        Attribute, Document, Dom, Element, NamespaceResolver, Node,
        ProcessingInstruction, Value,
    };
    #[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
    struct SceneGuid {
        session_id: u32,
        local_id: u32,
    }
    impl SceneGuid {
        fn parse(value: &str) -> Option<Self> {
            let (session_id, local_id) = value.split_once(':')?;
            Some(Self {
                session_id: session_id.parse().ok()?,
                local_id: local_id.parse().ok()?,
            })
        }
    }
    impl std::fmt::Display for SceneGuid {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}:{}", self.session_id, self.local_id)
        }
    }
    #[derive(Clone, Debug)]
    struct SceneNodeRecord {
        guid: SceneGuid,
        node_type: &'static str,
        name: Option<String>,
        parent_guid: Option<SceneGuid>,
        position: Option<String>,
        size: Option<SceneSize>,
        transform: Option<SceneTransform>,
        visible: Option<bool>,
        locked: Option<bool>,
        opacity: Option<f32>,
        text: Option<String>,
        font_family: Option<String>,
        font_style: Option<String>,
        font_postscript: Option<String>,
        font_size: Option<f32>,
        text_style_guid: Option<String>,
        component_key: Option<String>,
        origin_component_key: Option<String>,
        fill_style_guid: Option<String>,
        stroke_style_guid: Option<String>,
        effect_style_guid: Option<String>,
        grid_style_guid: Option<String>,
        fill_count: Option<usize>,
        stroke_count: Option<usize>,
        parent: Option<usize>,
        children: Vec<usize>,
    }
    /// A record attribute XPath reads: its name and its value as text.
    type RecordAttribute = (&'static str, String);
    #[derive(Clone, Debug)]
    struct SceneIndex {
        nodes: Vec<SceneNodeRecord>,
        roots: Vec<usize>,
        preorder: Vec<usize>,
        ranks: Vec<usize>,
        by_guid: std::collections::HashMap<SceneGuid, usize>,
        by_type: std::collections::HashMap<&'static str, Vec<usize>>,
        by_name: std::sync::OnceLock<std::collections::HashMap<String, Vec<usize>>>,
    }
    #[derive(Clone, Debug, Eq, PartialEq, std::hash::Hash)]
    enum SceneHandleKind {
        Document,
        Element(usize),
        Attribute { owner: usize, index: usize },
    }
    #[derive(Clone, Debug)]
    struct SceneHandle {
        scene: Arc<SceneIndex>,
        kind: SceneHandleKind,
    }
    impl PartialEq for SceneHandle {
        fn eq(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.scene, &other.scene) && self.kind == other.kind
        }
    }
    impl Eq for SceneHandle {}
    #[derive(Clone, Debug, Eq, PartialEq)]
    struct SceneElement(SceneHandle);
    #[derive(Clone, Debug, Eq, PartialEq)]
    struct SceneAttribute(SceneHandle);
    #[derive(Clone, Debug, Eq, PartialEq)]
    struct SceneProcessingInstruction;
    #[derive(Clone, Debug)]
    struct SceneDocument(Arc<SceneIndex>);
    impl PartialEq for SceneDocument {
        fn eq(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.0, &other.0)
        }
    }
    impl Eq for SceneDocument {}
    #[derive(Clone, Debug, Eq, PartialEq)]
    struct SceneNamespaceResolver;
    pub struct SceneIndexResource {
        index: Arc<SceneIndex>,
    }
    impl Resource for SceneIndexResource {}
    struct SceneDom;
    static GUID_ATOM: OnceLock<Atom> = OnceLock::new();
    static NODE_TYPE_ATOM: OnceLock<Atom> = OnceLock::new();
    static NAME_ATOM: OnceLock<Atom> = OnceLock::new();
    static PARENT_GUID_ATOM: OnceLock<Atom> = OnceLock::new();
    static POSITION_ATOM: OnceLock<Atom> = OnceLock::new();
    static SIZE_ATOM: OnceLock<Atom> = OnceLock::new();
    static TRANSFORM_ATOM: OnceLock<Atom> = OnceLock::new();
    static VISIBLE_ATOM: OnceLock<Atom> = OnceLock::new();
    static LOCKED_ATOM: OnceLock<Atom> = OnceLock::new();
    static OPACITY_ATOM: OnceLock<Atom> = OnceLock::new();
    static TEXT_ATOM: OnceLock<Atom> = OnceLock::new();
    static FONT_FAMILY_ATOM: OnceLock<Atom> = OnceLock::new();
    static FONT_STYLE_ATOM: OnceLock<Atom> = OnceLock::new();
    static FONT_POSTSCRIPT_ATOM: OnceLock<Atom> = OnceLock::new();
    static FONT_SIZE_ATOM: OnceLock<Atom> = OnceLock::new();
    static TEXT_STYLE_GUID_ATOM: OnceLock<Atom> = OnceLock::new();
    static COMPONENT_KEY_ATOM: OnceLock<Atom> = OnceLock::new();
    static ORIGIN_COMPONENT_KEY_ATOM: OnceLock<Atom> = OnceLock::new();
    static FILL_STYLE_GUID_ATOM: OnceLock<Atom> = OnceLock::new();
    static STROKE_STYLE_GUID_ATOM: OnceLock<Atom> = OnceLock::new();
    static EFFECT_STYLE_GUID_ATOM: OnceLock<Atom> = OnceLock::new();
    static GRID_STYLE_GUID_ATOM: OnceLock<Atom> = OnceLock::new();
    static FILL_COUNT_ATOM: OnceLock<Atom> = OnceLock::new();
    static STROKE_COUNT_ATOM: OnceLock<Atom> = OnceLock::new();
    impl SceneNodeRecord {
        fn attr(&self, index: usize) -> Option<RecordAttribute> {
            scene_node_record_attr(self, index)
        }
        fn attr_count(&self) -> usize {
            scene_node_record_attr_count(self)
        }
    }
    impl SceneIndex {
        fn new(mut nodes: Vec<SceneNodeRecord>) -> Self {
            let by_guid = nodes
                .iter()
                .enumerate()
                .map(|(index, node)| (node.guid, index))
                .collect::<std::collections::HashMap<_, _>>();
            let mut roots = Vec::new();
            for index in 0..nodes.len() {
                let parent = nodes[index]
                    .parent_guid
                    .and_then(|guid| by_guid.get(&guid).copied());
                nodes[index].parent = parent;
                if let Some(parent) = parent {
                    nodes[parent].children.push(index);
                } else {
                    roots.push(index);
                }
            }
            for index in 0..nodes.len() {
                let mut children = std::mem::take(&mut nodes[index].children);
                children
                    .sort_by(|left, right| {
                        nodes[*left]
                            .position
                            .cmp(&nodes[*right].position)
                            .then_with(|| nodes[*left].guid.cmp(&nodes[*right].guid))
                    });
                nodes[index].children = children;
            }
            roots.sort_by(|left, right| nodes[*left].guid.cmp(&nodes[*right].guid));
            let mut preorder = Vec::with_capacity(nodes.len());
            for root in roots.iter().copied() {
                Self::push_preorder(&nodes, root, &mut preorder);
            }
            let mut ranks = vec![0; nodes.len()];
            for (rank, index) in preorder.iter().copied().enumerate() {
                ranks[index] = rank;
            }
            let mut by_type: std::collections::HashMap<&'static str, Vec<usize>> = std::collections::HashMap::new();
            for index in preorder.iter().copied() {
                by_type.entry(nodes[index].node_type).or_default().push(index);
            }
            Self {
                nodes,
                roots,
                preorder,
                ranks,
                by_guid,
                by_type,
                by_name: std::sync::OnceLock::new(),
            }
        }
        fn push_preorder(nodes: &[SceneNodeRecord], index: usize, out: &mut Vec<usize>) {
            out.push(index);
            for child in nodes[index].children.iter().copied() {
                Self::push_preorder(nodes, child, out);
            }
        }
        fn by_name(&self) -> &std::collections::HashMap<String, Vec<usize>> {
            self.by_name
                .get_or_init(|| {
                    let mut by_name = std::collections::HashMap::new();
                    for index in self.preorder.iter().copied() {
                        if let Some(name) = self.nodes[index].name.as_ref() {
                            by_name
                                .entry(name.clone())
                                .or_insert_with(Vec::new)
                                .push(index);
                        }
                    }
                    by_name
                })
        }
        fn children_of(&self, handle: &SceneHandleKind) -> Vec<usize> {
            match handle {
                SceneHandleKind::Document => self.roots.clone(),
                SceneHandleKind::Element(index) => self.nodes[*index].children.clone(),
                SceneHandleKind::Attribute { .. } => Vec::new(),
            }
        }
        fn descendants_of(&self, handle: &SceneHandleKind) -> Vec<usize> {
            let mut out = Vec::new();
            match handle {
                SceneHandleKind::Document => {
                    for root in self.roots.iter().copied() {
                        Self::push_preorder(&self.nodes, root, &mut out);
                    }
                }
                SceneHandleKind::Element(index) => {
                    Self::push_preorder(&self.nodes, *index, &mut out)
                }
                SceneHandleKind::Attribute { .. } => {}
            }
            out
        }
        fn siblings_before(&self, index: usize) -> Vec<usize> {
            let siblings = self
                .nodes[index]
                .parent
                .map(|parent| self.nodes[parent].children.as_slice())
                .unwrap_or(self.roots.as_slice());
            siblings.iter().copied().take_while(|sibling| *sibling != index).collect()
        }
        fn siblings_after(&self, index: usize) -> Vec<usize> {
            let siblings = self
                .nodes[index]
                .parent
                .map(|parent| self.nodes[parent].children.as_slice())
                .unwrap_or(self.roots.as_slice());
            siblings
                .iter()
                .copied()
                .skip_while(|sibling| *sibling != index)
                .skip(1)
                .collect()
        }
    }
    impl SceneHandle {
        fn document(scene: Arc<SceneIndex>) -> Self {
            Self {
                scene,
                kind: SceneHandleKind::Document,
            }
        }
        fn element(scene: Arc<SceneIndex>, index: usize) -> Self {
            Self {
                scene,
                kind: SceneHandleKind::Element(index),
            }
        }
        fn attribute(scene: Arc<SceneIndex>, owner: usize, index: usize) -> Self {
            Self {
                scene,
                kind: SceneHandleKind::Attribute {
                    owner,
                    index,
                },
            }
        }
        fn element_index(&self) -> Option<usize> {
            match self.kind {
                SceneHandleKind::Element(index) => Some(index),
                _ => None,
            }
        }
    }
    impl NamespaceResolver for SceneNamespaceResolver {
        type Context = ();
        fn resolve_namespace_prefix(
            &self,
            _cx: &mut (),
            _prefix: &str,
        ) -> Option<String> {
            None
        }
    }
    impl Dom for SceneDom {
        type Context = ();
        type Node = SceneHandle;
        type NamespaceResolver = SceneNamespaceResolver;
    }
    impl Node for SceneHandle {
        type Context = ();
        type ProcessingInstruction = SceneProcessingInstruction;
        type Document = SceneDocument;
        type Attribute = SceneAttribute;
        type Element = SceneElement;
        type Opaque = SceneHandleKind;
        fn is_comment(&self) -> bool {
            false
        }
        fn is_text(&self) -> bool {
            false
        }
        fn text_content(&self) -> String {
            match self.kind {
                SceneHandleKind::Document => String::new(),
                SceneHandleKind::Element(index) => {
                    self.scene.nodes[index].name.clone().unwrap_or_default()
                }
                SceneHandleKind::Attribute { owner, index } => {
                    self.scene
                        .nodes[owner]
                        .attr(index)
                        .map(|(_, value)| value)
                        .unwrap_or_default()
                }
            }
        }
        fn language(&self) -> Option<String> {
            None
        }
        fn parent(&self) -> Option<Self> {
            match self.kind {
                SceneHandleKind::Document => None,
                SceneHandleKind::Element(index) => {
                    self.scene
                        .nodes[index]
                        .parent
                        .map(|parent| Self::element(self.scene.clone(), parent))
                        .or_else(|| Some(Self::document(self.scene.clone())))
                }
                SceneHandleKind::Attribute { owner, .. } => {
                    Some(Self::element(self.scene.clone(), owner))
                }
            }
        }
        fn children(&self) -> impl Iterator<Item = Self> {
            let scene = self.scene.clone();
            self.scene
                .children_of(&self.kind)
                .into_iter()
                .map(move |index| Self::element(scene.clone(), index))
        }
        fn compare_tree_order(&self, other: &Self) -> Ordering {
            fn rank(handle: &SceneHandle) -> usize {
                match handle.kind {
                    SceneHandleKind::Document => 0,
                    SceneHandleKind::Element(index) => handle.scene.ranks[index] + 1,
                    SceneHandleKind::Attribute { owner, index } => {
                        handle.scene.ranks[owner] + 1_000_000_000 + index
                    }
                }
            }
            rank(self).cmp(&rank(other))
        }
        fn traverse_preorder(&self) -> impl Iterator<Item = Self> {
            let scene = self.scene.clone();
            let mut handles = Vec::new();
            if matches!(self.kind, SceneHandleKind::Document) {
                handles.push(Self::document(scene.clone()));
            }
            handles
                .extend(
                    self
                        .scene
                        .descendants_of(&self.kind)
                        .into_iter()
                        .map(move |index| Self::element(scene.clone(), index)),
                );
            handles.into_iter()
        }
        fn inclusive_ancestors(&self) -> impl Iterator<Item = Self> {
            let mut ancestors = Vec::new();
            let mut current = Some(self.clone());
            while let Some(node) = current {
                current = node.parent();
                ancestors.push(node);
            }
            ancestors.into_iter()
        }
        fn preceding_nodes(&self) -> impl Iterator<Item = Self> {
            let scene = self.scene.clone();
            let ancestors = self
                .inclusive_ancestors()
                .filter_map(|node| node.element_index())
                .collect::<Vec<_>>();
            let cutoff = self
                .element_index()
                .map(|index| self.scene.ranks[index])
                .unwrap_or(0);
            let indexes = self
                .scene
                .preorder
                .iter()
                .copied()
                .take(cutoff)
                .filter(|index| !ancestors.contains(index))
                .collect::<Vec<_>>();
            indexes.into_iter().map(move |index| Self::element(scene.clone(), index))
        }
        fn following_nodes(&self) -> impl Iterator<Item = Self> {
            let scene = self.scene.clone();
            let descendants = self.scene.descendants_of(&self.kind);
            let start = descendants
                .last()
                .map(|index| self.scene.ranks[*index] + 1)
                .unwrap_or(0);
            let indexes = self
                .scene
                .preorder
                .iter()
                .copied()
                .skip(start)
                .collect::<Vec<_>>();
            indexes.into_iter().map(move |index| Self::element(scene.clone(), index))
        }
        fn preceding_siblings(&self) -> impl Iterator<Item = Self> {
            let scene = self.scene.clone();
            let indexes = self
                .element_index()
                .map(|index| self.scene.siblings_before(index))
                .unwrap_or_default();
            indexes.into_iter().map(move |index| Self::element(scene.clone(), index))
        }
        fn following_siblings(&self) -> impl Iterator<Item = Self> {
            let scene = self.scene.clone();
            let indexes = self
                .element_index()
                .map(|index| self.scene.siblings_after(index))
                .unwrap_or_default();
            indexes.into_iter().map(move |index| Self::element(scene.clone(), index))
        }
        fn owner_document(&self) -> Self::Document {
            SceneDocument(self.scene.clone())
        }
        fn to_opaque(&self) -> Self::Opaque {
            self.kind.clone()
        }
        fn as_processing_instruction(&self) -> Option<Self::ProcessingInstruction> {
            None
        }
        fn as_attribute(&self) -> Option<Self::Attribute> {
            matches!(self.kind, SceneHandleKind::Attribute { .. })
                .then(|| SceneAttribute(self.clone()))
        }
        fn as_element(&self) -> Option<Self::Element> {
            matches!(self.kind, SceneHandleKind::Element(_))
                .then(|| SceneElement(self.clone()))
        }
        fn get_root_node(&self) -> Self {
            Self::document(self.scene.clone())
        }
    }
    impl ProcessingInstruction for SceneProcessingInstruction {
        fn target(&self) -> String {
            String::new()
        }
    }
    impl Document for SceneDocument {
        type Node = SceneHandle;
        fn get_elements_with_id(
            &self,
            id: &str,
        ) -> impl Iterator<Item = <Self::Node as Node>::Element> {
            let scene = self.0.clone();
            let index = SceneGuid::parse(id)
                .and_then(|guid| scene.by_guid.get(&guid).copied());
            index
                .into_iter()
                .map(move |index| SceneElement(
                    SceneHandle::element(scene.clone(), index),
                ))
        }
    }
    impl Element for SceneElement {
        type Context = ();
        type Node = SceneHandle;
        type Attribute = SceneAttribute;
        fn as_node(&self) -> Self::Node {
            self.0.clone()
        }
        fn prefix(&self) -> Option<Prefix> {
            None
        }
        fn namespace(&self) -> Namespace {
            ns!()
        }
        fn local_name(&self) -> LocalName {
            let SceneHandleKind::Element(index) = self.0.kind else { unreachable!() };
            LocalName::from(self.0.scene.nodes[index].node_type)
        }
        fn attributes(&self, _cx: &mut ()) -> impl Iterator<Item = Self::Attribute> {
            let SceneHandleKind::Element(owner) = self.0.kind else { unreachable!() };
            let scene = self.0.scene.clone();
            let count = self.0.scene.nodes[owner].attr_count();
            (0..count)
                .map(move |index| SceneAttribute(
                    SceneHandle::attribute(scene.clone(), owner, index),
                ))
        }
        fn is_html_element_in_html_document(&self) -> bool {
            false
        }
    }
    impl Attribute for SceneAttribute {
        type Node = SceneHandle;
        fn as_node(&self) -> Self::Node {
            self.0.clone()
        }
        fn prefix(&self) -> Option<Prefix> {
            None
        }
        fn namespace(&self) -> Namespace {
            ns!()
        }
        fn local_name(&self) -> LocalName {
            let SceneHandleKind::Attribute { owner, index } = self.0.kind else {
                unreachable!()
            };
            LocalName::from(
                self.0.scene.nodes[owner].attr(index).map(|(name, _)| name).unwrap_or(""),
            )
        }
    }
    fn read_guid_value(decoder: &mut Decoder<'_>) -> NifResult<SceneGuid> {
        let session_id = decoder.read_var_uint()?;
        let local_id = decoder.read_var_uint()?;
        Ok(SceneGuid { session_id, local_id })
    }
    fn read_parent_index_value(
        decoder: &mut Decoder<'_>,
    ) -> NifResult<(SceneGuid, String)> {
        let guid = read_guid_value(decoder)?;
        let position = decoder.read_string_value()?;
        Ok((guid, position))
    }
    fn scene_node_record_optional_attr(
        record: &SceneNodeRecord,
        index: usize,
    ) -> Option<RecordAttribute> {
        let present = vec![
            record.name.is_some(), record.parent_guid.is_some(), record.position
            .is_some(), record.size.is_some(), record.size.is_some(), record.size
            .is_some(), record.size.is_some(), record.transform.is_some(), record.visible
            .is_some(), record.locked.is_some(), record.opacity.is_some(), record.text
            .is_some(), record.font_family.is_some(), record.font_style.is_some(), record
            .font_postscript.is_some(), record.font_size.is_some(), record
            .text_style_guid.is_some(), record.component_key.is_some(), record
            .origin_component_key.is_some(), record.fill_style_guid.is_some(), record
            .stroke_style_guid.is_some(), record.effect_style_guid.is_some(), record
            .grid_style_guid.is_some(), record.fill_count.is_some(), record.stroke_count
            .is_some()
        ];
        match present
            .into_iter()
            .enumerate()
            .map(|(index, item)| (item, index))
            .filter(|&(set, _field)| set)
            .nth(index)
        {
            Some((_set, field)) => {
                match field {
                    0 => record.name.as_ref().map(|value| ("name", value.clone())),
                    1 => {
                        record
                            .parent_guid
                            .as_ref()
                            .map(|value| ("parent_guid", value.to_string()))
                    }
                    2 => {
                        record.position.as_ref().map(|value| ("position", value.clone()))
                    }
                    3 => record.size.as_ref().map(|value| ("x", value.x.to_string())),
                    4 => record.size.as_ref().map(|value| ("y", value.y.to_string())),
                    5 => record.size.as_ref().map(|value| ("width", value.x.to_string())),
                    6 => {
                        record.size.as_ref().map(|value| ("height", value.y.to_string()))
                    }
                    7 => {
                        record
                            .transform
                            .as_ref()
                            .map(|value| (
                                "transform",
                                format!(
                                    "{},{},{},{},{},{}", value.m00, value.m01, value.m02, value
                                    .m10, value.m11, value.m12
                                ),
                            ))
                    }
                    8 => record.visible.map(|value| ("visible", value.to_string())),
                    9 => record.locked.map(|value| ("locked", value.to_string())),
                    10 => record.opacity.map(|value| ("opacity", value.to_string())),
                    11 => record.text.as_ref().map(|value| ("text", value.clone())),
                    12 => {
                        record
                            .font_family
                            .as_ref()
                            .map(|value| ("font_family", value.clone()))
                    }
                    13 => {
                        record
                            .font_style
                            .as_ref()
                            .map(|value| ("font_style", value.clone()))
                    }
                    14 => {
                        record
                            .font_postscript
                            .as_ref()
                            .map(|value| ("font_postscript", value.clone()))
                    }
                    15 => record.font_size.map(|value| ("font_size", value.to_string())),
                    16 => {
                        record
                            .text_style_guid
                            .as_ref()
                            .map(|value| ("text_style_guid", value.clone()))
                    }
                    17 => {
                        record
                            .component_key
                            .as_ref()
                            .map(|value| ("component_key", value.clone()))
                    }
                    18 => {
                        record
                            .origin_component_key
                            .as_ref()
                            .map(|value| ("origin_component_key", value.clone()))
                    }
                    19 => {
                        record
                            .fill_style_guid
                            .as_ref()
                            .map(|value| ("fill_style_guid", value.clone()))
                    }
                    20 => {
                        record
                            .stroke_style_guid
                            .as_ref()
                            .map(|value| ("stroke_style_guid", value.clone()))
                    }
                    21 => {
                        record
                            .effect_style_guid
                            .as_ref()
                            .map(|value| ("effect_style_guid", value.clone()))
                    }
                    22 => {
                        record
                            .grid_style_guid
                            .as_ref()
                            .map(|value| ("grid_style_guid", value.clone()))
                    }
                    23 => {
                        record.fill_count.map(|value| ("fill_count", value.to_string()))
                    }
                    24 => {
                        record
                            .stroke_count
                            .map(|value| ("stroke_count", value.to_string()))
                    }
                    _ => None,
                }
            }
            None => None,
        }
    }
    fn scene_node_record_optional_attr_count(record: &SceneNodeRecord) -> usize {
        let present = vec![
            record.name.is_some(), record.parent_guid.is_some(), record.position
            .is_some(), record.size.is_some(), record.size.is_some(), record.size
            .is_some(), record.size.is_some(), record.transform.is_some(), record.visible
            .is_some(), record.locked.is_some(), record.opacity.is_some(), record.text
            .is_some(), record.font_family.is_some(), record.font_style.is_some(), record
            .font_postscript.is_some(), record.font_size.is_some(), record
            .text_style_guid.is_some(), record.component_key.is_some(), record
            .origin_component_key.is_some(), record.fill_style_guid.is_some(), record
            .stroke_style_guid.is_some(), record.effect_style_guid.is_some(), record
            .grid_style_guid.is_some(), record.fill_count.is_some(), record.stroke_count
            .is_some()
        ];
        present.into_iter().filter(|&set| set).count()
    }
    fn read_scene_float64_value(decoder: &mut Decoder<'_>) -> NifResult<f64> {
        Ok(decoder.read_var_float_value()? as f64)
    }
    #[allow(clippy::redundant_field_names)]
    fn read_scene_size_value(decoder: &mut Decoder<'_>) -> NifResult<SceneSize> {
        Ok(SceneSize {
            x: read_scene_float64_value(decoder)?,
            y: read_scene_float64_value(decoder)?,
        })
    }
    #[allow(clippy::redundant_field_names)]
    fn read_scene_transform_value(
        decoder: &mut Decoder<'_>,
    ) -> NifResult<SceneTransform> {
        Ok(SceneTransform {
            m00: read_scene_float64_value(decoder)?,
            m01: read_scene_float64_value(decoder)?,
            m02: read_scene_float64_value(decoder)?,
            m10: read_scene_float64_value(decoder)?,
            m11: read_scene_float64_value(decoder)?,
            m12: read_scene_float64_value(decoder)?,
        })
    }
    fn read_scene_font_name_value(
        decoder: &mut Decoder<'_>,
    ) -> NifResult<(Option<String>, Option<String>, Option<String>)> {
        let family = decoder.read_string_value()?;
        let style = decoder.read_string_value()?;
        let postscript = decoder.read_string_value()?;
        Ok((Some(family), Some(style), Some(postscript)))
    }
    fn scene_node_record_base_attr_count() -> usize {
        2
    }
    fn scene_node_record_attr(
        record: &SceneNodeRecord,
        index: usize,
    ) -> Option<RecordAttribute> {
        match index {
            0 => Some(("guid", record.guid.to_string())),
            1 => Some(("type", record.node_type.to_string())),
            _ => scene_node_record_optional_attr(record, index - 2),
        }
    }
    fn scene_node_record_attr_count(record: &SceneNodeRecord) -> usize {
        scene_node_record_base_attr_count()
            + scene_node_record_optional_attr_count(record)
    }
    fn scene_query_node(scene: &SceneIndex, node_index: usize) -> SceneQueryNode {
        let node = &scene.nodes[node_index];
        SceneQueryNode {
            guid: node.guid.to_string(),
            node_type: node.node_type.to_string(),
            name: node.name.clone(),
            parent_guid: node.parent_guid.map(|guid| guid.to_string()),
            position: node.position.clone(),
            size: node.size.clone(),
            transform: node.transform.clone(),
            visible: node.visible,
            locked: node.locked,
            opacity: node.opacity,
            text: node.text.clone(),
            font_family: node.font_family.clone(),
            font_style: node.font_style.clone(),
            font_postscript: node.font_postscript.clone(),
            font_size: node.font_size,
            text_style_guid: node.text_style_guid.clone(),
            component_key: node.component_key.clone(),
            origin_component_key: node.origin_component_key.clone(),
            fill_style_guid: node.fill_style_guid.clone(),
            stroke_style_guid: node.stroke_style_guid.clone(),
            effect_style_guid: node.effect_style_guid.clone(),
            grid_style_guid: node.grid_style_guid.clone(),
            fill_count: node.fill_count,
            stroke_count: node.stroke_count,
        }
    }
    fn scene_query_node_term<'a>(
        env: Env<'a>,
        scene: &SceneIndex,
        node_index: usize,
        fields: &[String],
    ) -> NifResult<Term<'a>> {
        let node = &scene.nodes[node_index];
        let mut keys = Vec::with_capacity(fields.len().max(2));
        let mut values = Vec::with_capacity(fields.len().max(2));
        keys.push(cached_atom(env, &GUID_ATOM, "guid").encode(env));
        values.push(node.guid.to_string().encode(env));
        keys.push(cached_atom(env, &NODE_TYPE_ATOM, "node_type").encode(env));
        values.push(node.node_type.encode(env));
        if wants_field(fields, "name") {
            keys.push(cached_atom(env, &NAME_ATOM, "name").encode(env));
            values.push(node.name.encode(env));
        }
        if wants_field(fields, "parent_guid") {
            keys.push(cached_atom(env, &PARENT_GUID_ATOM, "parent_guid").encode(env));
            values.push(node.parent_guid.map(|guid| guid.to_string()).encode(env));
        }
        if wants_field(fields, "position") {
            keys.push(cached_atom(env, &POSITION_ATOM, "position").encode(env));
            values.push(node.position.encode(env));
        }
        if wants_field(fields, "size") {
            keys.push(cached_atom(env, &SIZE_ATOM, "size").encode(env));
            values.push(node.size.encode(env));
        }
        if wants_field(fields, "transform") {
            keys.push(cached_atom(env, &TRANSFORM_ATOM, "transform").encode(env));
            values.push(node.transform.encode(env));
        }
        if wants_field(fields, "visible") {
            keys.push(cached_atom(env, &VISIBLE_ATOM, "visible").encode(env));
            values.push(node.visible.encode(env));
        }
        if wants_field(fields, "locked") {
            keys.push(cached_atom(env, &LOCKED_ATOM, "locked").encode(env));
            values.push(node.locked.encode(env));
        }
        if wants_field(fields, "opacity") {
            keys.push(cached_atom(env, &OPACITY_ATOM, "opacity").encode(env));
            values.push(node.opacity.encode(env));
        }
        if wants_field(fields, "text") {
            keys.push(cached_atom(env, &TEXT_ATOM, "text").encode(env));
            values.push(node.text.encode(env));
        }
        if wants_field(fields, "font_family") {
            keys.push(cached_atom(env, &FONT_FAMILY_ATOM, "font_family").encode(env));
            values.push(node.font_family.encode(env));
        }
        if wants_field(fields, "font_style") {
            keys.push(cached_atom(env, &FONT_STYLE_ATOM, "font_style").encode(env));
            values.push(node.font_style.encode(env));
        }
        if wants_field(fields, "font_postscript") {
            keys.push(
                cached_atom(env, &FONT_POSTSCRIPT_ATOM, "font_postscript").encode(env),
            );
            values.push(node.font_postscript.encode(env));
        }
        if wants_field(fields, "font_size") {
            keys.push(cached_atom(env, &FONT_SIZE_ATOM, "font_size").encode(env));
            values.push(node.font_size.encode(env));
        }
        if wants_field(fields, "text_style_guid") {
            keys.push(
                cached_atom(env, &TEXT_STYLE_GUID_ATOM, "text_style_guid").encode(env),
            );
            values.push(node.text_style_guid.encode(env));
        }
        if wants_field(fields, "component_key") {
            keys.push(
                cached_atom(env, &COMPONENT_KEY_ATOM, "component_key").encode(env),
            );
            values.push(node.component_key.encode(env));
        }
        if wants_field(fields, "origin_component_key") {
            keys.push(
                cached_atom(env, &ORIGIN_COMPONENT_KEY_ATOM, "origin_component_key")
                    .encode(env),
            );
            values.push(node.origin_component_key.encode(env));
        }
        if wants_field(fields, "fill_style_guid") {
            keys.push(
                cached_atom(env, &FILL_STYLE_GUID_ATOM, "fill_style_guid").encode(env),
            );
            values.push(node.fill_style_guid.encode(env));
        }
        if wants_field(fields, "stroke_style_guid") {
            keys.push(
                cached_atom(env, &STROKE_STYLE_GUID_ATOM, "stroke_style_guid")
                    .encode(env),
            );
            values.push(node.stroke_style_guid.encode(env));
        }
        if wants_field(fields, "effect_style_guid") {
            keys.push(
                cached_atom(env, &EFFECT_STYLE_GUID_ATOM, "effect_style_guid")
                    .encode(env),
            );
            values.push(node.effect_style_guid.encode(env));
        }
        if wants_field(fields, "grid_style_guid") {
            keys.push(
                cached_atom(env, &GRID_STYLE_GUID_ATOM, "grid_style_guid").encode(env),
            );
            values.push(node.grid_style_guid.encode(env));
        }
        if wants_field(fields, "fill_count") {
            keys.push(cached_atom(env, &FILL_COUNT_ATOM, "fill_count").encode(env));
            values.push(node.fill_count.encode(env));
        }
        if wants_field(fields, "stroke_count") {
            keys.push(cached_atom(env, &STROKE_COUNT_ATOM, "stroke_count").encode(env));
            values.push(node.stroke_count.encode(env));
        }
        Term::map_from_term_arrays(env, &keys, &values)
    }
    fn read_scene_counted_array_value(
        decoder: &mut Decoder<'_>,
        mut skip_item: impl FnMut(&mut Decoder<'_>) -> NifResult<()>,
    ) -> NifResult<Option<usize>> {
        let len = decoder.read_var_uint()? as usize;
        for _ in 0..len {
            skip_item(decoder)?;
        }
        Ok(Some(len))
    }
    fn read_scene_text_data_value(
        decoder: &mut Decoder<'_>,
    ) -> NifResult<Option<String>> {
        let mut text = None;
        loop {
            match decoder.read_var_uint()? {
                0 => break,
                1 => text = Some(decoder.read_string_value()?),
                2 => kiwi_skip_repeated(decoder, kiwi_skip_uint_value)?,
                3 => kiwi_skip_repeated(decoder, skip_node_change_from_decoder)?,
                12 => kiwi_skip_repeated(decoder, skip_text_line_data_from_decoder)?,
                8 => kiwi_skip_uint_value(decoder)?,
                10 => kiwi_skip_repeated(decoder, skip_font_name_from_decoder)?,
                17 => kiwi_skip_float_value(decoder)?,
                4 => skip_vector_from_decoder(decoder)?,
                5 => kiwi_skip_repeated(decoder, skip_baseline_from_decoder)?,
                6 => kiwi_skip_repeated(decoder, skip_glyph_from_decoder)?,
                7 => kiwi_skip_repeated(decoder, skip_decoration_from_decoder)?,
                16 => kiwi_skip_repeated(decoder, skip_blockquote_from_decoder)?,
                9 => kiwi_skip_repeated(decoder, skip_font_meta_data_from_decoder)?,
                11 => kiwi_skip_repeated(decoder, skip_hyperlink_box_from_decoder)?,
                13 => kiwi_skip_int_value(decoder)?,
                14 => kiwi_skip_float_value(decoder)?,
                15 => kiwi_skip_repeated(decoder, kiwi_skip_float_value)?,
                18 => kiwi_skip_repeated(decoder, skip_mention_box_from_decoder)?,
                19 => {
                    kiwi_skip_repeated(
                        decoder,
                        skip_derived_text_line_data_from_decoder,
                    )?
                }
                field => kiwi_unknown_field(decoder, "TextData", field)?,
            }
        }
        Ok(text)
    }
    fn read_scene_style_id_value(
        decoder: &mut Decoder<'_>,
    ) -> NifResult<Option<String>> {
        let mut guid = None;
        loop {
            match decoder.read_var_uint()? {
                0 => break,
                1 => guid = Some(read_guid_value(decoder)?.to_string()),
                2 => skip_asset_ref_from_decoder(decoder)?,
                field => kiwi_unknown_field(decoder, "StyleId", field)?,
            }
        }
        Ok(guid)
    }
    fn wants_field(fields: &[String], field: &str) -> bool {
        fields.iter().any(|selected| selected == field)
    }
    pub fn build_scene_index_value(
        bytes: Binary<'_>,
        schema: Option<&KiwiRuntimeSchema>,
    ) -> NifResult<ResourceArc<SceneIndexResource>> {
        let mut decoder = Decoder::with_schema(bytes.as_slice(), schema);
        let mut nodes = Vec::new();
        decode_scene_index_message_from_decoder(&mut decoder, &mut nodes)?;
        decoder.finish()?;
        Ok(scene_index_resource(SceneIndex::new(nodes)))
    }
    pub fn build_scene_index_with_summary_value(
        bytes: Binary<'_>,
        schema: Option<&KiwiRuntimeSchema>,
    ) -> NifResult<(ResourceArc<SceneIndexResource>, SceneSummary)> {
        let mut decoder = Decoder::with_schema(bytes.as_slice(), schema);
        let mut nodes = Vec::new();
        decode_scene_index_message_from_decoder(&mut decoder, &mut nodes)?;
        decoder.finish()?;
        let index = SceneIndex::new(nodes);
        let summary = scene_index_summary(&index);
        Ok((scene_index_resource(index), summary))
    }
    fn scene_index_resource(index: SceneIndex) -> ResourceArc<SceneIndexResource> {
        ResourceArc::new(SceneIndexResource {
            index: Arc::new(index),
        })
    }
    fn scene_index_summary(index: &SceneIndex) -> SceneSummary {
        let node_count = index.nodes.len();
        let parented_count = node_count.saturating_sub(index.roots.len());
        let mut type_counts = index
            .by_type
            .iter()
            .map(|(node_type, nodes)| ((*node_type).to_string(), nodes.len()))
            .collect::<Vec<_>>();
        type_counts
            .sort_by(|left, right| {
                right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0))
            });
        SceneSummary {
            node_count,
            parented_count,
            root_count: index.roots.len(),
            type_counts,
        }
    }
    pub fn query_scene_xpath_value<'a>(
        env: Env<'a>,
        bytes: Binary<'a>,
        schema: Option<&KiwiRuntimeSchema>,
        xpath: String,
    ) -> NifResult<Term<'a>> {
        let resource = build_scene_index_value(bytes, schema)?;
        query_scene_index_value(env, resource, xpath)
    }
    pub fn query_scene_xpath_fields_value<'a>(
        env: Env<'a>,
        bytes: Binary<'a>,
        schema: Option<&KiwiRuntimeSchema>,
        xpath: String,
        fields: Vec<String>,
    ) -> NifResult<Term<'a>> {
        let resource = build_scene_index_value(bytes, schema)?;
        query_scene_index_fields_value(env, resource, xpath, fields)
    }
    fn evaluate_scene_xpath(
        index: Arc<SceneIndex>,
        xpath: &str,
    ) -> NifResult<Vec<usize>> {
        let root = SceneHandle::document(index);
        let mut cx = ();
        let expression = servo_xpath::parse::<
            SceneNamespaceResolver,
        >(&mut cx, xpath, None, false)
            .map_err(|error| Error::Term(
                Box::new(format!("invalid XPath: {:?}", error)),
            ))?;
        let value = servo_xpath::evaluate_parsed_xpath::<
            SceneDom,
        >(&mut cx, &expression, root)
            .map_err(|error| Error::Term(
                Box::new(format!("XPath evaluation failed: {:?}", error)),
            ))?;
        Ok(
            match value {
                Value::NodeSet(node_set) => {
                    node_set
                        .into_iter()
                        .filter_map(|handle| match handle.kind {
                            SceneHandleKind::Element(node_index) => Some(node_index),
                            SceneHandleKind::Attribute { owner, .. } => Some(owner),
                            SceneHandleKind::Document => None,
                        })
                        .collect()
                }
                _ => Vec::new(),
            },
        )
    }
    pub fn query_scene_index_value<'a>(
        env: Env<'a>,
        resource: ResourceArc<SceneIndexResource>,
        xpath: String,
    ) -> NifResult<Term<'a>> {
        let index = resource.index.clone();
        let matched = evaluate_scene_xpath(index.clone(), &xpath)?
            .into_iter()
            .map(|node_index| scene_query_node(&index, node_index))
            .collect::<Vec<_>>();
        Ok(matched.encode(env))
    }
    pub fn query_scene_index_fields_value<'a>(
        env: Env<'a>,
        resource: ResourceArc<SceneIndexResource>,
        xpath: String,
        fields: Vec<String>,
    ) -> NifResult<Term<'a>> {
        let index = resource.index.clone();
        let matched = evaluate_scene_xpath(index.clone(), &xpath)?
            .into_iter()
            .map(|node_index| scene_query_node_term(env, &index, node_index, &fields))
            .collect::<NifResult<Vec<_>>>()?;
        Ok(matched.encode(env))
    }
    fn find_node_index(index: &SceneIndex, guid: &str) -> Option<usize> {
        SceneGuid::parse(guid).and_then(|guid| index.by_guid.get(&guid).copied())
    }
    pub fn scene_index_node_value<'a>(
        env: Env<'a>,
        resource: ResourceArc<SceneIndexResource>,
        guid: String,
    ) -> NifResult<Term<'a>> {
        let index = resource.index.clone();
        match find_node_index(&index, &guid) {
            Some(node_index) => Ok(scene_query_node(&index, node_index).encode(env)),
            None => Ok(None::<SceneQueryNode>.encode(env)),
        }
    }
    pub fn scene_index_parent_value<'a>(
        env: Env<'a>,
        resource: ResourceArc<SceneIndexResource>,
        guid: String,
    ) -> NifResult<Term<'a>> {
        let index = resource.index.clone();
        match find_node_index(&index, &guid)
            .and_then(|node_index| index.nodes[node_index].parent)
        {
            Some(parent_index) => Ok(scene_query_node(&index, parent_index).encode(env)),
            None => Ok(None::<SceneQueryNode>.encode(env)),
        }
    }
    pub fn scene_index_roots_value(
        resource: ResourceArc<SceneIndexResource>,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        index
            .roots
            .iter()
            .copied()
            .map(|node_index| scene_query_node(&index, node_index))
            .collect()
    }
    pub fn scene_index_children_value(
        resource: ResourceArc<SceneIndexResource>,
        guid: String,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        find_node_index(&index, &guid)
            .map(|node_index| {
                index
                    .nodes[node_index]
                    .children
                    .iter()
                    .copied()
                    .map(|child| scene_query_node(&index, child))
                    .collect()
            })
            .unwrap_or_default()
    }
    pub fn scene_index_siblings_value(
        resource: ResourceArc<SceneIndexResource>,
        guid: String,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        find_node_index(&index, &guid)
            .map(|node_index| {
                let siblings = index
                    .nodes[node_index]
                    .parent
                    .map(|parent| index.nodes[parent].children.as_slice())
                    .unwrap_or(index.roots.as_slice());
                siblings
                    .iter()
                    .copied()
                    .filter(|sibling| *sibling != node_index)
                    .map(|sibling| scene_query_node(&index, sibling))
                    .collect()
            })
            .unwrap_or_default()
    }
    fn scene_query_nodes_matching(
        index: &SceneIndex,
        predicate: impl Fn(&SceneNodeRecord) -> bool,
    ) -> Vec<SceneQueryNode> {
        index
            .preorder
            .iter()
            .copied()
            .filter(|node_index| predicate(&index.nodes[*node_index]))
            .map(|node_index| scene_query_node(index, node_index))
            .collect()
    }
    fn encode_scene_indexes<'a>(
        env: Env<'a>,
        index: &SceneIndex,
        node_indexes: impl IntoIterator<Item = usize>,
        fields: &[String],
    ) -> NifResult<Term<'a>> {
        let mut out = Vec::new();
        for node_index in node_indexes {
            out.push(scene_query_node_term(env, index, node_index, fields)?);
        }
        Ok(out.encode(env))
    }
    pub fn scene_index_by_type_value(
        resource: ResourceArc<SceneIndexResource>,
        node_type: String,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        index
            .by_type
            .get(node_type.as_str())
            .into_iter()
            .flatten()
            .copied()
            .map(|node_index| scene_query_node(&index, node_index))
            .collect()
    }
    pub fn scene_index_by_type_fields_value<'a>(
        env: Env<'a>,
        resource: ResourceArc<SceneIndexResource>,
        node_type: String,
        fields: Vec<String>,
    ) -> NifResult<Term<'a>> {
        let index = resource.index.clone();
        let node_indexes = index
            .by_type
            .get(node_type.as_str())
            .into_iter()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        encode_scene_indexes(env, &index, node_indexes, &fields)
    }
    pub fn scene_index_named_value(
        resource: ResourceArc<SceneIndexResource>,
        name: String,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        index
            .by_name()
            .get(&name)
            .into_iter()
            .flatten()
            .copied()
            .map(|node_index| scene_query_node(&index, node_index))
            .collect()
    }
    pub fn scene_index_name_contains_value(
        resource: ResourceArc<SceneIndexResource>,
        needle: String,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        scene_query_nodes_matching(
            &index,
            |node| { node.name.as_ref().is_some_and(|name| name.contains(&needle)) },
        )
    }
    pub fn scene_index_name_contains_fields_value<'a>(
        env: Env<'a>,
        resource: ResourceArc<SceneIndexResource>,
        needle: String,
        fields: Vec<String>,
    ) -> NifResult<Term<'a>> {
        let index = resource.index.clone();
        let node_indexes = index
            .preorder
            .iter()
            .copied()
            .filter(|node_index| {
                index
                    .nodes[*node_index]
                    .name
                    .as_ref()
                    .is_some_and(|name| name.contains(&needle))
            })
            .collect::<Vec<_>>();
        encode_scene_indexes(env, &index, node_indexes, &fields)
    }
    pub fn scene_index_text_contains_value(
        resource: ResourceArc<SceneIndexResource>,
        needle: String,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        scene_query_nodes_matching(
            &index,
            |node| { node.text.as_ref().is_some_and(|text| text.contains(&needle)) },
        )
    }
    pub fn scene_index_text_contains_fields_value<'a>(
        env: Env<'a>,
        resource: ResourceArc<SceneIndexResource>,
        needle: String,
        fields: Vec<String>,
    ) -> NifResult<Term<'a>> {
        let index = resource.index.clone();
        let node_indexes = index
            .preorder
            .iter()
            .copied()
            .filter(|node_index| {
                index
                    .nodes[*node_index]
                    .text
                    .as_ref()
                    .is_some_and(|text| text.contains(&needle))
            })
            .collect::<Vec<_>>();
        encode_scene_indexes(env, &index, node_indexes, &fields)
    }
    pub fn scene_index_components_value(
        resource: ResourceArc<SceneIndexResource>,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        scene_query_nodes_matching(&index, |node| node.component_key.is_some())
    }
    pub fn scene_index_with_fills_value(
        resource: ResourceArc<SceneIndexResource>,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        scene_query_nodes_matching(&index, |node| node.fill_count.unwrap_or(0) > 0)
    }
    pub fn scene_index_with_strokes_value(
        resource: ResourceArc<SceneIndexResource>,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        scene_query_nodes_matching(&index, |node| node.stroke_count.unwrap_or(0) > 0)
    }
    pub fn scene_index_ancestors_value(
        resource: ResourceArc<SceneIndexResource>,
        guid: String,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        let mut out = Vec::new();
        let mut current = find_node_index(&index, &guid)
            .and_then(|node_index| index.nodes[node_index].parent);
        while let Some(node_index) = current {
            out.push(scene_query_node(&index, node_index));
            current = index.nodes[node_index].parent;
        }
        out.reverse();
        out
    }
    pub fn scene_index_descendants_value(
        resource: ResourceArc<SceneIndexResource>,
        guid: String,
    ) -> Vec<SceneQueryNode> {
        let index = resource.index.clone();
        let mut out = Vec::new();
        if let Some(node_index) = find_node_index(&index, &guid) {
            for child in index.nodes[node_index].children.iter().copied() {
                let mut preorder = Vec::new();
                SceneIndex::push_preorder(&index.nodes, child, &mut preorder);
                out.extend(
                    preorder
                        .into_iter()
                        .map(|index_node| scene_query_node(&index, index_node)),
                );
            }
        }
        out
    }
    fn decode_scene_index_message_from_decoder(
        decoder: &mut Decoder<'_>,
        nodes: &mut Vec<SceneNodeRecord>,
    ) -> NifResult<()> {
        loop {
            match decoder.read_var_uint()? {
                0 => break,
                4 => {
                    let len = decoder.read_var_uint()? as usize;
                    nodes.reserve(len);
                    for _ in 0..len {
                        nodes
                            .push(decode_scene_index_node_change_from_decoder(decoder)?);
                    }
                }
                field => super::skip_fig_message_field(decoder, field)?,
            }
        }
        Ok(())
    }
    fn decode_scene_index_node_change_from_decoder(
        decoder: &mut Decoder<'_>,
    ) -> NifResult<SceneNodeRecord> {
        let mut guid = None;
        let mut node_type: Option<&'static str> = None;
        let mut name = None;
        let mut parent_guid = None;
        let mut position = None;
        let mut size = None;
        let mut transform = None;
        let mut visible = None;
        let mut locked = None;
        let mut opacity = None;
        let mut text = None;
        let mut font_family = None;
        let mut font_style = None;
        let mut font_postscript = None;
        let mut font_size = None;
        let mut text_style_guid = None;
        let mut component_key = None;
        let mut origin_component_key = None;
        let mut fill_style_guid = None;
        let mut stroke_style_guid = None;
        let mut effect_style_guid = None;
        let mut grid_style_guid = None;
        let mut fill_count = None;
        let mut stroke_count = None;
        loop {
            match decoder.read_var_uint()? {
                0 => break,
                1 => guid = Some(read_guid_value(decoder)?),
                3 => {
                    let (parent, pos) = read_parent_index_value(decoder)?;
                    parent_guid = Some(parent);
                    position = Some(pos);
                }
                4 => {
                    node_type = Some(scene_node_type_name(decoder.read_var_uint()?));
                }
                5 => {
                    name = Some(decoder.read_string_value()?);
                }
                11 => {
                    size = Some(read_scene_size_value(decoder)?);
                }
                12 => {
                    transform = Some(read_scene_transform_value(decoder)?);
                }
                6 => {
                    visible = Some(decoder.read_bool()?);
                }
                7 => {
                    locked = Some(decoder.read_bool()?);
                }
                8 => {
                    opacity = Some(decoder.read_var_float_value()?);
                }
                42 => {
                    text = read_scene_text_data_value(decoder)?;
                }
                41 => {
                    let font_name = read_scene_font_name_value(decoder)?;
                    font_family = font_name.0;
                    font_style = font_name.1;
                    font_postscript = font_name.2;
                }
                21 => {
                    font_size = Some(decoder.read_var_float_value()?);
                }
                334 => {
                    text_style_guid = read_scene_style_id_value(decoder)?;
                }
                216 => {
                    component_key = Some(decoder.read_string_value()?);
                }
                252 => {
                    origin_component_key = Some(decoder.read_string_value()?);
                }
                332 => {
                    fill_style_guid = read_scene_style_id_value(decoder)?;
                }
                333 => {
                    stroke_style_guid = read_scene_style_id_value(decoder)?;
                }
                335 => {
                    effect_style_guid = read_scene_style_id_value(decoder)?;
                }
                336 => {
                    grid_style_guid = read_scene_style_id_value(decoder)?;
                }
                38 => {
                    fill_count = read_scene_counted_array_value(
                        decoder,
                        skip_paint_from_decoder,
                    )?;
                }
                39 => {
                    stroke_count = read_scene_counted_array_value(
                        decoder,
                        skip_paint_from_decoder,
                    )?;
                }
                field => super::skip_fig_node_change_field(decoder, field)?,
            }
        }
        Ok(SceneNodeRecord {
            guid: guid.unwrap_or_default(),
            node_type: node_type.unwrap_or("unknown"),
            name,
            parent_guid,
            position,
            size,
            transform,
            visible,
            locked,
            opacity,
            text,
            font_family,
            font_style,
            font_postscript,
            font_size,
            text_style_guid,
            component_key,
            origin_component_key,
            fill_style_guid,
            stroke_style_guid,
            effect_style_guid,
            grid_style_guid,
            fill_count,
            stroke_count,
            parent: None,
            children: Vec::new(),
        })
    }
}
#[derive(Clone, Debug)]
pub struct FigSceneSkipField {
    pub id: u32,
    pub repeated: bool,
    pub bytes: bool,
    pub skip: KiwiSkipFn,
}
macro_rules! fig_scene_skip_field_decoder {
    (
        fn $name:ident; decoder $decoder:ident; field $field:ident; definition
        $definition_name:literal; skip_fields[$($field_id:literal,
        $field_repeated:literal, $field_bytes:literal, $field_skip:ident;)*]
    ) => {
        fn $name ($decoder : & mut Decoder <'_ >, $field : u32) -> NifResult < () > {
        fig_scene_skip_field($decoder, $field, $definition_name, & [$(FigSceneSkipField {
        id : $field_id, repeated : $field_repeated, bytes : $field_bytes, skip :
        $field_skip },)*]) }
    };
}
fn fig_scene_skip_field(
    decoder: &mut Decoder<'_>,
    field_id: u32,
    definition_name: &str,
    fields: &[FigSceneSkipField],
) -> NifResult<()> {
    match fields.binary_search_by_key(&field_id, |field| field.id) {
        Ok(index) => {
            let field = fields.get(index).unwrap();
            let kind = kiwi_skip_descriptor_kind(
                field.repeated,
                field.bytes,
                field.skip,
            );
            kiwi_skip_kind(decoder, &kind)
        }
        Err(_index) => kiwi_unknown_field(decoder, definition_name, field_id),
    }
}
fig_scene_skip_field_decoder! {
    fn skip_fig_message_field; decoder decoder; field field; definition "Message";
    skip_fields[1, false, false, kiwi_skip_uint_value; 2, false, false,
    kiwi_skip_uint_value; 3, false, false, kiwi_skip_uint_value; 4, true, false,
    skip_node_change_from_decoder; 5, true, false, skip_user_change_from_decoder; 6,
    true, false, skip_blob_from_decoder; 7, false, false, kiwi_skip_string_value; 8,
    false, false, kiwi_skip_uint_value; 9, false, false, kiwi_skip_string_value; 10,
    false, false, kiwi_skip_uint_value; 11, false, false, kiwi_skip_uint_value; 12,
    false, false, kiwi_skip_int_value; 13, false, false, skip_vector_from_decoder; 14,
    false, false, kiwi_skip_string_value; 15, false, false, kiwi_skip_string_value; 16,
    true, false, skip_scene_graph_query_from_decoder; 17, false, false,
    skip_node_changes_metadata_from_decoder; 18, false, false, kiwi_skip_uint_value; 19,
    false, false, kiwi_skip_bool_value; 20, false, false, skip_guid_from_decoder; 21,
    false, false, kiwi_skip_bool_value; 22, true, false, skip_message_from_decoder; 23,
    true, false, skip_message_from_decoder; 24, true, false,
    skip_client_broadcast_from_decoder; 25, false, false, kiwi_skip_uint_value; 26,
    false, false, kiwi_skip_string_value; 27, false, false, kiwi_skip_uint_value; 28,
    false, false, kiwi_skip_string_value; 29, true, false, skip_guid_from_decoder; 30,
    false, false, kiwi_skip_uint_value; 31, false, false, kiwi_skip_bool_value; 32,
    false, false, skip_interactive_slide_element_change_from_decoder; 33, true, false,
    skip_clipboard_selection_region_from_decoder; 34, false, false,
    skip_encoded_offsets_index_from_decoder; 35, false, false, kiwi_skip_bool_value; 36,
    false, false, skip_node_status_change_from_decoder; 37, false, false,
    kiwi_skip_bool_value; 38, false, false, kiwi_skip_uint64_value; 39, true, false,
    skip_annotation_category_from_decoder; 40, false, false,
    skip_client_rendered_metadata_from_decoder; 41, false, false, kiwi_skip_uint_value;
    42, false, false, kiwi_skip_string_value; 43, false, false,
    skip_object_animation_list_from_decoder; 44, false, false,
    skip_buzz_approval_change_from_decoder; 45, false, false, kiwi_skip_uint_value;]
}
fig_scene_skip_field_decoder! {
    fn skip_fig_node_change_field; decoder decoder; field field; definition "NodeChange";
    skip_fields[1, false, false, skip_guid_from_decoder; 2, false, false,
    kiwi_skip_uint_value; 3, false, false, skip_parent_index_from_decoder; 4, false,
    false, kiwi_skip_uint_value; 5, false, false, kiwi_skip_string_value; 6, false,
    false, kiwi_skip_bool_value; 7, false, false, kiwi_skip_bool_value; 8, false, false,
    kiwi_skip_float_value; 9, false, false, kiwi_skip_uint_value; 10, false, false,
    kiwi_skip_uint_value; 11, false, false, skip_vector_from_decoder; 12, false, false,
    skip_matrix_from_decoder; 13, true, false, kiwi_skip_float_value; 14, false, false,
    kiwi_skip_bool_value; 15, false, false, kiwi_skip_bool_value; 16, false, false,
    kiwi_skip_bool_value; 17, false, false, kiwi_skip_bool_value; 18, false, false,
    kiwi_skip_bool_value; 19, false, false, kiwi_skip_float_value; 20, false, false,
    kiwi_skip_float_value; 21, false, false, kiwi_skip_float_value; 22, false, false,
    kiwi_skip_float_value; 23, false, false, kiwi_skip_float_value; 24, false, false,
    kiwi_skip_float_value; 25, false, false, kiwi_skip_float_value; 26, false, false,
    kiwi_skip_float_value; 27, false, false, kiwi_skip_float_value; 28, false, false,
    kiwi_skip_uint_value; 29, false, false, kiwi_skip_uint_value; 30, false, false,
    kiwi_skip_uint_value; 31, false, false, kiwi_skip_uint_value; 32, false, false,
    kiwi_skip_uint_value; 33, false, false, kiwi_skip_uint_value; 34, false, false,
    kiwi_skip_uint_value; 35, false, false, kiwi_skip_uint_value; 36, false, false,
    kiwi_skip_uint_value; 37, false, false, kiwi_skip_uint_value; 38, true, false,
    skip_paint_from_decoder; 39, true, false, skip_paint_from_decoder; 40, false, false,
    skip_number_from_decoder; 41, false, false, skip_font_name_from_decoder; 42, false,
    false, skip_text_data_from_decoder; 43, true, false, skip_effect_from_decoder; 44,
    false, false, kiwi_skip_uint_value; 45, true, false,
    skip_export_settings_from_decoder; 46, false, false, kiwi_skip_uint_value; 47, true,
    false, skip_layout_grid_from_decoder; 48, false, false,
    skip_vector_data_from_decoder; 49, false, false, kiwi_skip_uint_value; 50, false,
    false, skip_color_from_decoder; 51, true, false, skip_path_from_decoder; 52, true,
    false, skip_path_from_decoder; 53, false, false, kiwi_skip_uint_value; 54, false,
    false, kiwi_skip_uint_value; 55, false, false, kiwi_skip_uint_value; 56, false,
    false, kiwi_skip_uint_value; 57, false, false, kiwi_skip_uint_value; 58, false,
    false, kiwi_skip_uint_value; 59, false, false, kiwi_skip_uint_value; 60, false,
    false, kiwi_skip_uint_value; 61, false, false, kiwi_skip_uint_value; 62, false,
    false, kiwi_skip_uint_value; 63, false, false, kiwi_skip_uint_value; 64, false,
    false, kiwi_skip_uint_value; 65, false, false, kiwi_skip_uint_value; 66, false,
    false, kiwi_skip_uint_value; 67, false, false, kiwi_skip_uint_value; 68, false,
    false, kiwi_skip_uint_value; 69, false, false, kiwi_skip_uint_value; 70, false,
    false, kiwi_skip_uint_value; 71, false, false, kiwi_skip_uint_value; 72, false,
    false, kiwi_skip_uint_value; 73, false, false, kiwi_skip_uint_value; 74, false,
    false, kiwi_skip_uint_value; 75, false, false, kiwi_skip_uint_value; 76, false,
    false, kiwi_skip_uint_value; 77, false, false, kiwi_skip_uint_value; 78, false,
    false, kiwi_skip_uint_value; 79, false, false, kiwi_skip_uint_value; 80, false,
    false, kiwi_skip_uint_value; 81, false, false, kiwi_skip_uint_value; 82, false,
    false, kiwi_skip_uint_value; 83, false, false, kiwi_skip_uint_value; 84, false,
    false, kiwi_skip_uint_value; 85, false, false, kiwi_skip_uint_value; 86, false,
    false, kiwi_skip_uint_value; 87, false, false, kiwi_skip_uint_value; 88, false,
    false, kiwi_skip_uint_value; 89, false, false, kiwi_skip_uint_value; 90, false,
    false, kiwi_skip_uint_value; 91, false, false, kiwi_skip_uint_value; 92, false,
    false, kiwi_skip_uint_value; 93, false, false, kiwi_skip_uint_value; 94, false,
    false, kiwi_skip_uint_value; 95, false, false, kiwi_skip_uint_value; 96, false,
    false, kiwi_skip_uint_value; 97, false, false, kiwi_skip_uint_value; 98, false,
    false, kiwi_skip_uint_value; 99, false, false, kiwi_skip_uint_value; 100, false,
    false, kiwi_skip_uint_value; 101, false, false, kiwi_skip_uint_value; 102, false,
    false, kiwi_skip_uint_value; 103, false, false, kiwi_skip_uint_value; 104, false,
    false, kiwi_skip_uint_value; 105, false, false, kiwi_skip_uint_value; 106, false,
    false, kiwi_skip_uint_value; 107, false, false, kiwi_skip_float_value; 108, false,
    false, kiwi_skip_uint_value; 109, false, false, kiwi_skip_float_value; 110, false,
    false, kiwi_skip_uint_value; 111, false, false, skip_guid_path_from_decoder; 112,
    false, false, kiwi_skip_uint_value; 113, false, false, skip_symbol_data_from_decoder;
    114, false, false, kiwi_skip_uint_value; 115, false, false, kiwi_skip_bool_value;
    116, false, false, kiwi_skip_uint_value; 117, false, false, kiwi_skip_bool_value;
    118, false, false, kiwi_skip_uint_value; 119, false, false, kiwi_skip_bool_value;
    120, false, false, kiwi_skip_uint_value; 121, false, false, kiwi_skip_uint_value;
    122, false, false, skip_shared_symbol_reference_from_decoder; 123, false, false,
    kiwi_skip_bool_value; 124, true, false, skip_guid_path_mapping_from_decoder; 125,
    true, false, skip_node_change_from_decoder; 126, false, false,
    kiwi_skip_string_value; 127, false, false, kiwi_skip_bool_value; 128, false, false,
    kiwi_skip_bool_value; 129, false, false, kiwi_skip_bool_value; 130, false, false,
    kiwi_skip_bool_value; 131, false, false, kiwi_skip_bool_value; 132, false, false,
    kiwi_skip_bool_value; 133, false, false, kiwi_skip_uint_value; 134, false, false,
    kiwi_skip_uint_value; 135, false, false, kiwi_skip_uint_value; 136, false, false,
    kiwi_skip_uint_value; 137, false, false, kiwi_skip_uint_value; 138, true, false,
    skip_guide_from_decoder; 139, false, false, skip_guid_from_decoder; 140, false,
    false, skip_guid_from_decoder; 141, false, false, skip_color_from_decoder; 142,
    false, false, kiwi_skip_bool_value; 143, false, false, skip_guid_from_decoder; 144,
    false, false, kiwi_skip_string_value; 145, false, false, kiwi_skip_float_value; 146,
    false, false, kiwi_skip_float_value; 147, false, false, kiwi_skip_float_value; 148,
    false, false, kiwi_skip_float_value; 149, false, false, kiwi_skip_bool_value; 150,
    false, false, kiwi_skip_bool_value; 151, false, false, kiwi_skip_bool_value; 152,
    false, false, skip_shared_component_master_data_from_decoder; 153, false, false,
    skip_transition_info_from_decoder; 154, false, false, kiwi_skip_uint_value; 155,
    false, false, kiwi_skip_float_value; 156, false, false, kiwi_skip_uint_value; 157,
    false, false, kiwi_skip_bool_value; 158, false, false, skip_guid_from_decoder; 159,
    false, false, kiwi_skip_uint_value; 160, false, false, kiwi_skip_float_value; 161,
    false, false, kiwi_skip_bool_value; 162, false, false, skip_guid_from_decoder; 163,
    false, false, kiwi_skip_uint_value; 164, true, false,
    skip_guid_path_mapping_from_decoder; 165, false, false, skip_number_from_decoder;
    166, false, false, skip_vector_from_decoder; 167, false, false,
    skip_guid_from_decoder; 168, false, false, skip_guid_from_decoder; 169, false, false,
    skip_guid_from_decoder; 170, false, false, skip_guid_from_decoder; 171, false, false,
    kiwi_skip_string_value; 172, false, false,
    skip_shared_style_master_data_from_decoder; 173, false, false,
    skip_shared_style_reference_from_decoder; 174, false, false, kiwi_skip_bool_value;
    175, false, false, kiwi_skip_bool_value; 176, false, false, kiwi_skip_bool_value;
    177, false, false, kiwi_skip_bool_value; 178, false, false, kiwi_skip_uint_value;
    179, false, false, skip_vector_from_decoder; 180, false, false,
    kiwi_skip_string_value; 181, false, false, kiwi_skip_bool_value; 182, false, false,
    kiwi_skip_uint_value; 183, false, false, kiwi_skip_string_value; 184, false, false,
    skip_prototype_device_from_decoder; 185, false, false, skip_guid_from_decoder; 186,
    false, false, kiwi_skip_uint_value; 187, false, false, kiwi_skip_uint_value; 188,
    false, false, kiwi_skip_float_value; 189, false, false, kiwi_skip_bool_value; 190,
    false, false, kiwi_skip_float_value; 191, false, false, kiwi_skip_string_value; 192,
    false, false, kiwi_skip_bool_value; 193, true, false, skip_paint_from_decoder; 194,
    false, false, skip_guid_from_decoder; 195, false, false, skip_arc_data_from_decoder;
    196, false, false, kiwi_skip_int_value; 197, false, false, kiwi_skip_uint_value; 198,
    false, false, kiwi_skip_uint_value; 199, false, false, skip_vector_from_decoder; 200,
    false, false, kiwi_skip_uint_value; 201, false, false,
    skip_overlay_background_appearance_from_decoder; 202, false, false,
    kiwi_skip_string_value; 203, false, false, kiwi_skip_uint_value; 204, true, false,
    skip_plugin_data_from_decoder; 205, true, false, kiwi_skip_uint_value; 206, true,
    false, kiwi_skip_uint_value; 207, false, false, kiwi_skip_bool_value; 208, false,
    false, kiwi_skip_uint_value; 209, false, false, kiwi_skip_float_value; 210, false,
    false, kiwi_skip_float_value; 211, false, false, kiwi_skip_uint_value; 212, false,
    false, kiwi_skip_uint_value; 213, false, false, skip_guid_from_decoder; 214, false,
    false, kiwi_skip_string_value; 215, false, false, skip_guid_from_decoder; 216, false,
    false, kiwi_skip_string_value; 217, false, false, kiwi_skip_bool_value; 218, false,
    false, kiwi_skip_string_value; 219, true, false,
    skip_plugin_relaunch_data_from_decoder; 220, false, false, kiwi_skip_bool_value; 221,
    false, false, kiwi_skip_uint_value; 222, false, false, kiwi_skip_bool_value; 223,
    false, false, skip_hyperlink_from_decoder; 224, false, false,
    skip_key_trigger_from_decoder; 225, false, false, kiwi_skip_bool_value; 226, true,
    false, skip_prototype_interaction_from_decoder; 227, false, false,
    kiwi_skip_string_value; 228, true, false, skip_guid_path_mapping_from_decoder; 229,
    false, false, kiwi_skip_uint_value; 230, false, false, kiwi_skip_uint_value; 231,
    false, false, kiwi_skip_uint_value; 232, false, false, kiwi_skip_float_value; 233,
    false, false, kiwi_skip_float_value; 234, false, false, kiwi_skip_float_value; 235,
    true, false, skip_guid_from_decoder; 236, false, false, kiwi_skip_uint_value; 237,
    true, false, skip_symbol_link_from_decoder; 238, true, false,
    skip_state_group_property_value_order_from_decoder; 239, false, false,
    skip_text_list_data_from_decoder; 240, false, false,
    skip_node_generation_data_from_decoder; 241, false, false, kiwi_skip_uint_value; 242,
    false, false, skip_connector_endpoint_from_decoder; 243, false, false,
    skip_connector_endpoint_from_decoder; 244, false, false, kiwi_skip_uint_value; 245,
    false, false, kiwi_skip_uint_value; 246, false, false, kiwi_skip_uint_value; 247,
    false, false, kiwi_skip_float_value; 248, true, false,
    skip_instance_override_stash_from_decoder; 249, false, false,
    skip_prototype_starting_point_from_decoder; 250, true, false,
    skip_instance_override_stash_v2_from_decoder; 251, false, false,
    kiwi_skip_uint_value; 252, false, false, kiwi_skip_string_value; 253, true, false,
    skip_connector_control_point_from_decoder; 254, false, false,
    skip_derived_immutable_frame_data_from_decoder; 255, false, false,
    skip_connector_text_midpoint_from_decoder; 256, false, false,
    skip_library_move_info_from_decoder; 257, false, false,
    skip_internal_data_for_test_from_decoder; 258, false, false, kiwi_skip_bool_value;
    259, false, false, kiwi_skip_uint_value; 260, true, false,
    skip_font_variation_from_decoder; 261, false, false, kiwi_skip_bool_value; 262,
    false, false, skip_widget_metadata_from_decoder; 263, true, false,
    kiwi_skip_uint_value; 264, false, false, kiwi_skip_float_value; 265, true, false,
    skip_widget_property_menu_item_from_decoder; 266, true, false,
    skip_component_prop_def_from_decoder; 267, true, false,
    skip_component_prop_ref_from_decoder; 268, true, false,
    skip_component_prop_assignment_from_decoder; 269, false, false, kiwi_skip_uint_value;
    270, false, false, skip_embed_data_from_decoder; 271, false, false,
    kiwi_skip_bool_value; 272, false, false, skip_rich_media_data_from_decoder; 273,
    false, false, skip_multiplayer_map_from_decoder; 274, false, false,
    kiwi_skip_uint_value; 275, false, false,
    skip_widget_derived_subtree_cursor_from_decoder; 276, false, false,
    skip_widget_pointer_from_decoder; 277, false, false,
    skip_multiplayer_map_from_decoder; 278, false, false,
    skip_link_preview_data_from_decoder; 279, false, false, kiwi_skip_uint_value; 280,
    false, false, kiwi_skip_uint_value; 281, true, false,
    skip_library_move_history_item_from_decoder; 282, false, false, kiwi_skip_bool_value;
    283, false, false, kiwi_skip_bool_value; 284, false, false, kiwi_skip_bool_value;
    285, false, false, kiwi_skip_uint_value; 286, false, false, kiwi_skip_string_value;
    287, false, false, kiwi_skip_bool_value; 288, false, false, kiwi_skip_bool_value;
    289, false, false, kiwi_skip_bool_value; 290, false, false, kiwi_skip_bool_value;
    291, false, false, skip_widget_hover_style_from_decoder; 292, false, false,
    kiwi_skip_bool_value; 293, false, false, kiwi_skip_bool_value; 294, false, false,
    kiwi_skip_bool_value; 295, false, false, kiwi_skip_float_value; 296, false, false,
    kiwi_skip_float_value; 297, false, false, kiwi_skip_float_value; 298, false, false,
    kiwi_skip_float_value; 299, false, false, kiwi_skip_bool_value; 300, false, false,
    skip_video_playback_from_decoder; 301, false, false, skip_stamp_data_from_decoder;
    302, false, false, kiwi_skip_uint_value; 303, false, false, kiwi_skip_uint_value;
    304, false, false, kiwi_skip_string_value; 305, false, false, kiwi_skip_bool_value;
    306, false, false, skip_variable_data_from_decoder; 307, false, false,
    skip_variable_data_map_from_decoder; 308, false, false,
    skip_table_row_column_position_map_from_decoder; 309, false, false,
    skip_table_row_column_position_map_from_decoder; 310, false, false,
    skip_table_row_column_size_map_from_decoder; 311, false, false,
    skip_table_row_column_size_map_from_decoder; 312, true, false,
    skip_variable_set_mode_from_decoder; 313, false, false,
    skip_variable_set_id_from_decoder; 314, false, false, kiwi_skip_uint_value; 315,
    false, false, skip_variable_data_values_from_decoder; 316, false, false,
    skip_variable_mode_by_set_map_from_decoder; 317, false, false, kiwi_skip_uint_value;
    318, false, false, kiwi_skip_string_value; 319, false, false, kiwi_skip_string_value;
    320, false, false, kiwi_skip_string_value; 321, false, false, kiwi_skip_int_value;
    322, false, false, kiwi_skip_uint_value; 323, false, false, kiwi_skip_uint_value;
    324, false, false, kiwi_skip_float_value; 325, false, false,
    skip_optional_vector_from_decoder; 326, false, false,
    skip_optional_vector_from_decoder; 327, false, false,
    skip_agenda_position_map_from_decoder; 328, false, false,
    skip_agenda_metadata_map_from_decoder; 329, false, false,
    skip_migration_status_from_decoder; 330, false, false, kiwi_skip_bool_value; 331,
    false, false, skip_edit_info_from_decoder; 332, false, false,
    skip_style_id_from_decoder; 333, false, false, skip_style_id_from_decoder; 334,
    false, false, skip_style_id_from_decoder; 335, false, false,
    skip_style_id_from_decoder; 336, false, false, skip_style_id_from_decoder; 337,
    false, false, kiwi_skip_bool_value; 338, false, false,
    skip_multiplayer_field_version_from_decoder; 339, false, false, kiwi_skip_bool_value;
    340, false, false, skip_mention_from_decoder; 341, false, false,
    kiwi_skip_uint_value; 342, false, false, skip_symbol_id_from_decoder; 343, false,
    false, kiwi_skip_uint_value; 344, false, false, kiwi_skip_bool_value; 345, false,
    false, skip_shared_style_master_data_from_decoder; 346, false, false,
    kiwi_skip_uint_value; 347, false, false, kiwi_skip_string_value; 348, false, false,
    skip_shared_style_master_data_from_decoder; 349, false, false, kiwi_skip_uint_value;
    350, false, false, kiwi_skip_string_value; 351, false, false, kiwi_skip_int_value;
    352, false, false, kiwi_skip_uint_value; 353, true, false, kiwi_skip_uint_value; 354,
    true, false, skip_developer_related_link_from_decoder; 355, false, false,
    skip_section_status_info_from_decoder; 356, false, false, kiwi_skip_string_value;
    357, false, false, skip_aria_attributes_map_from_decoder; 358, false, false,
    skip_code_syntax_map_from_decoder; 359, false, false,
    skip_derived_text_data_from_decoder; 360, false, false, kiwi_skip_bool_value; 361,
    false, false, skip_handoff_status_map_from_decoder; 362, false, false,
    skip_guid_from_decoder; 363, false, false, skip_guid_from_decoder; 364, false, false,
    kiwi_skip_string_value; 365, false, false, skip_edit_scope_info_from_decoder; 366,
    false, false, kiwi_skip_uint_value; 367, false, false,
    skip_diagram_parent_index_from_decoder; 368, false, false, kiwi_skip_uint_value; 369,
    true, false, skip_annotation_from_decoder; 370, false, false,
    skip_section_preset_info_from_decoder; 371, false, false,
    skip_multiplayer_map_from_decoder; 372, false, false,
    skip_multiplayer_map_from_decoder; 373, false, false, kiwi_skip_uint_value; 374,
    false, false, kiwi_skip_uint_value; 375, false, false, kiwi_skip_uint_value; 376,
    false, false, kiwi_skip_bool_value; 377, false, false,
    skip_variable_set_id_from_decoder; 378, false, false,
    skip_variable_id_or_variable_override_id_from_decoder; 379, false, false,
    skip_theme_id_from_decoder; 380, false, false, kiwi_skip_bool_value; 381, false,
    false, skip_slide_theme_data_from_decoder; 382, false, false, kiwi_skip_uint_value;
    383, false, false, skip_asset_id_map_from_decoder; 384, true, false,
    skip_annotation_measurement_from_decoder; 385, false, false, kiwi_skip_bool_value;
    386, false, false, kiwi_skip_string_value; 387, false, false, kiwi_skip_bool_value;
    388, false, false, skip_paste_source_from_decoder; 389, false, false,
    kiwi_skip_string_value; 390, false, false, skip_slide_theme_map_from_decoder; 391,
    false, false, kiwi_skip_uint_value; 392, false, false, kiwi_skip_string_value; 393,
    false, false, kiwi_skip_string_value; 394, false, false, kiwi_skip_bool_value; 395,
    false, false, kiwi_skip_string_value; 396, false, false, kiwi_skip_uint_value; 397,
    false, false, kiwi_skip_uint_value; 398, false, false, skip_guid_from_decoder; 399,
    false, false, kiwi_skip_string_value; 400, false, false,
    skip_responsive_set_settings_from_decoder; 401, false, false, kiwi_skip_uint_value;
    402, false, false, kiwi_skip_uint_value; 403, false, false, kiwi_skip_bool_value;
    404, false, false, skip_node_behaviors_from_decoder; 405, true, false,
    kiwi_skip_uint_value; 406, true, false, kiwi_skip_int_value; 407, false, false,
    skip_first_draft_data_from_decoder; 408, false, false, kiwi_skip_string_value; 409,
    false, false, skip_platform_shape_definition_from_decoder; 410, false, false,
    kiwi_skip_bool_value; 411, true, false, skip_paint_from_decoder; 412, false, false,
    kiwi_skip_bool_value; 413, false, false, skip_number_from_decoder; 414, false, false,
    kiwi_skip_string_value; 415, false, false, skip_number_from_decoder; 416, false,
    false, kiwi_skip_uint_value; 417, true, false,
    skip_responsive_text_style_variant_from_decoder; 418, false, false,
    skip_first_draft_kit_element_data_from_decoder; 419, false, false,
    skip_cms_selector_from_decoder; 420, false, false,
    skip_cms_consumption_map_from_decoder; 421, false, false,
    skip_cooper_revert_data_from_decoder; 422, false, false,
    skip_hub_file_attribution_from_decoder; 423, false, false,
    skip_optional_vector_from_decoder; 424, false, false, skip_vector_from_decoder; 425,
    false, false, kiwi_skip_uint_value; 426, true, false,
    skip_prototype_interaction_from_decoder; 427, false, false,
    skip_code_library_id_from_decoder; 428, false, false, skip_code_file_id_from_decoder;
    429, false, false, skip_code_component_id_from_decoder; 430, false, false,
    kiwi_skip_string_value; 431, false, false, kiwi_skip_uint_value; 432, false, false,
    skip_text_path_start_from_decoder; 433, false, false, kiwi_skip_uint_value; 434,
    false, false, kiwi_skip_uint_value; 435, false, false,
    skip_guid_position_map_from_decoder; 436, false, false,
    skip_guid_position_map_from_decoder; 437, false, false, kiwi_skip_float_value; 438,
    false, false, kiwi_skip_float_value; 439, false, false, skip_guid_from_decoder; 440,
    false, false, skip_guid_from_decoder; 441, false, false, kiwi_skip_uint_value; 442,
    false, false, kiwi_skip_uint_value; 443, false, false, kiwi_skip_uint_value; 444,
    false, false, skip_collaborative_plain_text_from_decoder; 445, false, false,
    skip_variable_data_map_from_decoder; 446, false, false, skip_guid_from_decoder; 447,
    true, false, skip_variable_width_point_from_decoder; 448, false, false,
    skip_dynamic_stroke_settings_from_decoder; 449, false, false,
    skip_scatter_stroke_settings_from_decoder; 450, false, false,
    skip_stretch_stroke_settings_from_decoder; 451, true, false,
    skip_node_chat_message_from_decoder; 452, false, false, kiwi_skip_uint_value; 453,
    false, false, skip_annotation_categories_from_decoder; 454, false, false,
    skip_managed_string_data_from_decoder; 455, true, false,
    skip_transform_modifier_from_decoder; 456, false, false, kiwi_skip_string_value; 457,
    false, false, skip_guid_from_decoder; 458, false, false, kiwi_skip_bool_value; 459,
    false, false, skip_code_snapshot_from_decoder; 460, false, false,
    skip_cms_rich_text_style_map_from_decoder; 461, false, false,
    skip_cooper_template_data_from_decoder; 462, false, false, skip_guid_from_decoder;
    463, false, false, kiwi_skip_bool_value; 464, false, false,
    skip_variable_id_from_decoder; 465, false, false, kiwi_skip_bool_value; 466, false,
    false, skip_thumbnail_info_from_decoder; 467, false, false,
    skip_imported_code_files_from_decoder; 468, false, false,
    skip_canvas_node_id_from_decoder; 469, false, false, kiwi_skip_bool_value; 470,
    false, false, kiwi_skip_bool_value; 471, false, false, kiwi_skip_bool_value; 472,
    false, false, kiwi_skip_string_value; 473, false, false,
    skip_image_import_map_from_decoder; 474, false, false,
    skip_guid_grid_track_size_map_from_decoder; 475, false, false,
    skip_guid_grid_track_size_map_from_decoder; 476, false, false, kiwi_skip_uint_value;
    477, false, false, kiwi_skip_uint_value; 478, false, false,
    skip_code_behavior_data_from_decoder; 479, true, false,
    skip_connector_control_point_from_decoder; 480, false, false, kiwi_skip_uint_value;
    481, false, false, skip_canvas_node_id_from_decoder; 482, false, false,
    kiwi_skip_uint64_value; 483, true, false, skip_variant_prop_spec_from_decoder; 484,
    false, false, kiwi_skip_string_value; 485, false, false,
    skip_node_chat_compression_state_from_decoder; 486, false, false,
    kiwi_skip_bool_value; 487, false, false, kiwi_skip_bool_value; 488, true, false,
    skip_matrix_from_decoder; 489, false, false, skip_multiplayer_map_from_decoder; 490,
    false, false, kiwi_skip_bool_value; 491, false, false, skip_jsx_data_from_decoder;
    492, false, false, skip_derived_jsx_data_from_decoder; 493, false, false,
    kiwi_skip_string_value; 494, false, false, skip_ai_canvas_prompt_from_decoder; 495,
    false, false, kiwi_skip_bool_value; 496, false, false,
    skip_ai_chat_thread_from_decoder; 497, false, false, skip_number_from_decoder; 498,
    false, false, kiwi_skip_bool_value; 499, false, false,
    skip_canvas_node_id_from_decoder; 500, false, false,
    skip_derived_breakpoint_data_from_decoder; 501, false, false, kiwi_skip_float_value;
    502, false, false, kiwi_skip_string_value; 503, false, false, kiwi_skip_uint_value;
    504, false, false, kiwi_skip_string_value; 505, false, false, kiwi_skip_uint_value;
    506, false, false, kiwi_skip_int64_value; 507, false, false,
    skip_keyframe_value_data_from_decoder; 508, false, false,
    skip_bezier_handles_from_decoder; 509, false, false, kiwi_skip_uint_value; 510,
    false, false, kiwi_skip_uint_value; 511, false, false, skip_guid_from_decoder; 512,
    false, false, kiwi_skip_uint64_value; 513, false, false, kiwi_skip_int64_value; 514,
    false, false, kiwi_skip_uint_value; 515, true, false, kiwi_skip_string_value; 516,
    false, false, kiwi_skip_uint_value; 517, false, false,
    skip_inherited_variables_data_from_decoder; 518, false, false,
    kiwi_skip_string_value; 519, false, false, kiwi_skip_uint_value; 520, false, false,
    kiwi_skip_bool_value; 521, false, false, skip_animation_presets_from_decoder; 522,
    false, false, kiwi_skip_bool_value; 523, false, false,
    skip_trss_transform2_d_from_decoder; 524, true, false,
    skip_used_make_library_from_decoder; 525, true, false,
    skip_code_example_from_decoder; 526, false, false,
    skip_transition_override_data_from_decoder; 527, false, false, kiwi_skip_bool_value;
    528, false, false, skip_buzz_approval_requests_from_decoder; 529, false, false,
    skip_buzz_approval_node_status_info_from_decoder; 530, false, false,
    kiwi_skip_bool_value; 531, false, false, skip_prototype_device_from_decoder; 532,
    false, false, skip_code_embed_info_from_decoder; 533, false, false,
    kiwi_skip_int_value; 534, true, false, skip_collaborative_text_op_id_from_decoder;
    535, false, false, skip_easing_data_from_decoder; 536, false, false,
    kiwi_skip_string_value; 537, false, true, kiwi_skip_bytes_value; 538, false, false,
    skip_table_merged_cell_map_from_decoder; 539, false, false,
    skip_symbol_id_from_decoder; 540, false, false,
    skip_repeater_cms_override_data_from_decoder; 541, false, false,
    skip_repeater_override_data_from_decoder; 542, false, false,
    skip_optional_vector_from_decoder; 543, false, false, kiwi_skip_bool_value; 544,
    false, false, kiwi_skip_bool_value; 545, false, false, kiwi_skip_bool_value; 546,
    false, false, kiwi_skip_bool_value; 547, false, false, kiwi_skip_string_value; 548,
    false, false, kiwi_skip_string_value; 549, false, false,
    skip_repeater_symbol_override_data_from_decoder; 550, false, false,
    kiwi_skip_bool_value; 551, false, false, kiwi_skip_bool_value; 552, false, false,
    skip_timeline_definitions_map_from_decoder; 553, false, false,
    skip_timeline_assignments_map_from_decoder; 554, false, false, kiwi_skip_float_value;
    555, false, false, kiwi_skip_uint_value; 556, false, false, kiwi_skip_bool_value;
    557, false, false, skip_source_control_config_from_decoder; 558, false, false,
    skip_code_source_info_from_decoder; 559, false, false, kiwi_skip_uint_value; 560,
    false, false, skip_collaborative_plain_text_from_decoder; 561, false, false,
    kiwi_skip_string_value; 562, false, false, kiwi_skip_string_value; 563, false, false,
    kiwi_skip_int_value; 564, true, false, skip_path_from_decoder; 565, false, false,
    kiwi_skip_bool_value; 566, false, false, kiwi_skip_uint_value; 567, false, false,
    kiwi_skip_bool_value; 568, false, false, skip_tools_from_decoder; 569, false, false,
    skip_custom_effects_from_decoder; 570, false, false, skip_transform3d_from_decoder;
    571, false, false, skip_stroke_data_from_decoder; 572, false, false,
    skip_scene3d_from_decoder; 573, false, false, skip_multiplayer_map_from_decoder; 574,
    false, false, kiwi_skip_uint_value; 575, false, false, kiwi_skip_string_value; 576,
    false, false, kiwi_skip_int_value; 577, false, false, kiwi_skip_int_value; 578,
    false, false, skip_table_row_column_size_map_from_decoder; 579, false, false,
    skip_table_row_column_size_map_from_decoder; 580, true, false,
    skip_style_animation_from_decoder; 581, false, false,
    skip_partial_paste_annotation_from_decoder; 582, true, false,
    skip_style_id_for_animation_from_decoder; 583, false, false,
    skip_animation_preset_id_from_decoder; 584, false, false, kiwi_skip_string_value;
    585, false, false, kiwi_skip_int_value; 586, false, false,
    skip_variable_data_from_decoder; 587, false, false,
    skip_transform_origin_from_decoder; 588, false, false,
    skip_custom_tool_artifact_ref_from_decoder; 589, false, false,
    skip_code_snapshot_layers_from_decoder; 590, false, false, kiwi_skip_string_value;]
}
fn decode_scene_message_from_decoder(
    decoder: &mut Decoder<'_>,
    node_count: &mut usize,
    parented_count: &mut usize,
    type_counts: &mut std::collections::HashMap<String, usize>,
) -> NifResult<()> {
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            4 => {
                let len = decoder.read_var_uint()? as usize;
                for _ in 0..len {
                    decode_scene_node_change_from_decoder(
                        decoder,
                        node_count,
                        parented_count,
                        type_counts,
                    )?;
                }
            }
            field => skip_fig_message_field(decoder, field)?,
        }
    }
    Ok(())
}
fn decode_scene_node_change_from_decoder(
    decoder: &mut Decoder<'_>,
    node_count: &mut usize,
    parented_count: &mut usize,
    type_counts: &mut std::collections::HashMap<String, usize>,
) -> NifResult<()> {
    *node_count += 1;
    loop {
        match decoder.read_var_uint()? {
            0 => break,
            1 => skip_guid_from_decoder(decoder)?,
            3 => {
                skip_parent_index_from_decoder(decoder)?;
                *parented_count += 1;
            }
            4 => {
                let value = decoder.read_var_uint()?;
                let name = scene_node_type_name(value).to_string();
                *type_counts.entry(name).or_insert(0) += 1;
            }
            field => skip_fig_node_change_field(decoder, field)?,
        }
    }
    Ok(())
}
/// The effective graph `crate::effective` builds, held natively, with the indexes
/// `Figler.Scene.Graph` reads by type and name.
pub mod graph {
    use super::*;
    use crate::effective::{
        self, BoundField, CloneGuid, GraphGuid, GraphNode, GuidKey, Provenance,
        Unresolved,
    };
    use std::collections::{HashMap, HashSet};
    fn atom<'a>(env: Env<'a>, name: &str) -> Term<'a> {
        Atom::from_str(env, name).expect("atom").encode(env)
    }
    fn map<'a>(env: Env<'a>, entries: &[(&str, Term<'a>)]) -> Term<'a> {
        let keys = entries.iter().map(|(key, _)| atom(env, key)).collect::<Vec<_>>();
        let values = entries.iter().map(|(_, value)| *value).collect::<Vec<_>>();
        Term::map_from_term_arrays(env, &keys, &values).expect("unique keys")
    }
    fn guid_key(guid: Option<&KiwiRecord>) -> Option<GuidKey> {
        let guid = guid?;
        Some((
            guid.uint(kiwi_records::Guid::SESSION_ID)?,
            guid.uint(kiwi_records::Guid::LOCAL_ID)?,
        ))
    }
    fn node_change_field(field: u32) -> &'static str {
        let fields = KIWI_RECORD_DEFINITIONS[kiwi_record_definitions::NODE_CHANGE
                as usize]
            .fields;
        fields
            .binary_search_by_key(&field, |candidate| candidate.id)
            .map(|position| fields[position].name)
            .unwrap_or("unknown")
    }
    /// An effective graph held natively, with the document it was read from and the indexes
    /// `Figler.Scene.Graph` reads by type and name.
    pub struct GraphResource {
        graph: effective::Graph,
        document: open_pencil_fig::Document,
        by_type: HashMap<&'static str, Vec<usize>>,
        by_name: HashMap<String, Vec<usize>>,
    }
    impl rustler::Resource for GraphResource {}
    /// Builds the effective graph of a file's schema and message, with the microseconds spent
    /// indexing and reading. With `wanted`, only those records are placed.
    pub fn build_graph_resource(
        schema: &[u8],
        message: &[u8],
        wanted: Option<&HashSet<GuidKey>>,
        variables: bool,
    ) -> NifResult<(GraphResource, u64, u64)> {
        let started = std::time::Instant::now();
        let document = effective::open(schema, message)
            .map_err(|reason| Error::Term(Box::new(reason)))?;
        let indexed = started.elapsed().as_micros() as u64;
        let started = std::time::Instant::now();
        let graph = effective::build(&document, wanted, variables)
            .map_err(|reason| Error::Term(Box::new(reason)))?;
        let mut by_type: HashMap<&'static str, Vec<usize>> = HashMap::new();
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (position, node) in graph.nodes.iter().enumerate() {
            if let Some(node_type) = node.type_name() {
                by_type.entry(node_type).or_default().push(position);
            }
            if let Some(name) = node.record.name() {
                by_name.entry(name.to_string()).or_default().push(position);
            }
        }
        let interpreted = started.elapsed().as_micros() as u64;
        Ok((
            GraphResource {
                graph,
                document,
                by_type,
                by_name,
            },
            indexed,
            interpreted,
        ))
    }
    /// Reads a graph GUID as Elixir's graph holds it.
    pub fn decode_graph_guid(term: Term<'_>) -> NifResult<GraphGuid> {
        if let Ok(id) = term.decode::<GuidKey>() {
            return Ok(GraphGuid::Source(id));
        }
        let (tag, root, path): (Atom, GuidKey, Term<'_>) = term.decode()?;
        if tag != Atom::from_str(term.get_env(), "clone")? {
            return Err(Error::BadArg);
        }
        let mut segments = Vec::new();
        decode_clone_path(path, &mut segments)?;
        Ok(GraphGuid::Clone(CloneGuid { root, path: segments }))
    }
    fn decode_clone_path(term: Term<'_>, segments: &mut Vec<GuidKey>) -> NifResult<()> {
        if let Ok(list) = term.decode::<Vec<GuidKey>>() {
            segments.extend(list);
            return Ok(());
        }
        let (prefix, segment): (Term<'_>, GuidKey) = term.decode()?;
        decode_clone_path(prefix, segments)?;
        segments.push(segment);
        Ok(())
    }
    impl GraphResource {
        fn position(&self, guid: Term<'_>) -> Option<usize> {
            decode_graph_guid(guid)
                .ok()
                .and_then(|guid| self.graph.positions.get(&guid).copied())
        }
        fn guid<'a>(&self, env: Env<'a>, position: usize) -> Term<'a> {
            encode_graph_guid(env, &self.graph.nodes[position].guid)
        }
        fn guids<'a>(&self, env: Env<'a>, positions: &[usize]) -> Term<'a> {
            positions
                .iter()
                .map(|position| self.guid(env, *position))
                .collect::<Vec<_>>()
                .encode(env)
        }
        /// The scene node at a GUID, or `nil`.
        pub fn node<'a>(&self, env: Env<'a>, guid: Term<'a>) -> NifResult<Term<'a>> {
            match self.position(guid) {
                Some(position) => self.node_at(env, position),
                None => Ok(atom(env, "nil")),
            }
        }
        fn node_at<'a>(&self, env: Env<'a>, position: usize) -> NifResult<Term<'a>> {
            encode_scene_node(env, &self.graph.nodes[position], self.guid(env, position))
        }
        /// The scene nodes at GUIDs, leaving out those the graph lacks.
        pub fn nodes<'a>(
            &self,
            env: Env<'a>,
            guids: Vec<Term<'a>>,
        ) -> NifResult<Term<'a>> {
            let nodes = guids
                .into_iter()
                .filter_map(|guid| self.position(guid))
                .map(|position| self.node_at(env, position))
                .collect::<NifResult<Vec<_>>>()?;
            Ok(nodes.encode(env))
        }
        /// The scene nodes from `offset`, at most `limit`, in graph order.
        pub fn node_slice<'a>(
            &self,
            env: Env<'a>,
            offset: usize,
            limit: usize,
        ) -> NifResult<Term<'a>> {
            let end = offset.saturating_add(limit).min(self.graph.nodes.len());
            let nodes = (offset.min(end)..end)
                .map(|position| self.node_at(env, position))
                .collect::<NifResult<Vec<_>>>()?;
            Ok(nodes.encode(env))
        }
        /// The effective record at a GUID, holding only `fields` when given, or `nil`.
        pub fn record<'a>(
            &self,
            env: Env<'a>,
            guid: Term<'a>,
            fields: Option<Vec<String>>,
        ) -> NifResult<Term<'a>> {
            match self.position(guid) {
                Some(position) => {
                    self.record_at(env, position, field_ids(fields).as_deref())
                }
                None => Ok(atom(env, "nil")),
            }
        }
        fn record_at<'a>(
            &self,
            env: Env<'a>,
            position: usize,
            only: Option<&[u32]>,
        ) -> NifResult<Term<'a>> {
            let record = self
                .graph
                .nodes[position]
                .kiwi()
                .map_err(|reason| Error::Term(Box::new(reason)))?;
            kiwi_encode_record_fields(env, &record, only)
        }
        /// The effective records at GUIDs, as `{guid, record}` pairs, leaving out those the
        /// graph lacks.
        pub fn records<'a>(
            &self,
            env: Env<'a>,
            guids: Vec<Term<'a>>,
            fields: Option<Vec<String>>,
        ) -> NifResult<Term<'a>> {
            let only = field_ids(fields);
            let records = guids
                .into_iter()
                .filter_map(|guid| self.position(guid).map(|position| (guid, position)))
                .map(|(guid, position)| Ok(
                    (guid, self.record_at(env, position, only.as_deref())?).encode(env),
                ))
                .collect::<NifResult<Vec<_>>>()?;
            Ok(records.encode(env))
        }
        /// The GUIDs of a node's children, in order.
        pub fn children<'a>(&self, env: Env<'a>, guid: Term<'a>) -> Term<'a> {
            match self.position(guid) {
                Some(position) => self.guids(env, &self.graph.nodes[position].children),
                None => Vec::<Term<'a>>::new().encode(env),
            }
        }
        /// Every node's GUID, in graph order.
        pub fn all_guids<'a>(&self, env: Env<'a>) -> Term<'a> {
            (0..self.graph.nodes.len())
                .map(|position| self.guid(env, position))
                .collect::<Vec<_>>()
                .encode(env)
        }
        /// The GUIDs of the records the graph starts from.
        pub fn roots<'a>(&self, env: Env<'a>) -> Term<'a> {
            self.graph.roots.encode(env)
        }
        /// The GUIDs of nodes of a type, by its snake-case name, in graph order.
        pub fn of_type<'a>(&self, env: Env<'a>, node_type: &str) -> Term<'a> {
            self.guids(
                env,
                self.by_type.get(node_type).map_or(&[], |positions| positions.as_slice()),
            )
        }
        /// The GUIDs of nodes with a name, in graph order.
        pub fn named<'a>(&self, env: Env<'a>, name: &str) -> Term<'a> {
            self.guids(
                env,
                self.by_name.get(name).map_or(&[], |positions| positions.as_slice()),
            )
        }
        /// Where a node came from, or `nil` for a source node nothing changed.
        pub fn provenance<'a>(
            &self,
            env: Env<'a>,
            guid: Term<'a>,
        ) -> NifResult<Term<'a>> {
            match self
                .position(guid)
                .and_then(|position| self.graph.nodes[position].provenance.as_ref())
            {
                Some(provenance) => encode_provenance(env, provenance),
                None => Ok(atom(env, "nil")),
            }
        }
        /// The overrides and variables the graph could not resolve.
        pub fn unresolved<'a>(&self, env: Env<'a>) -> Term<'a> {
            self.graph
                .unresolved
                .iter()
                .map(|entry| match entry {
                    Unresolved::VariableExpression(variable, mode) => {
                        (atom(env, "unsupported_variable_expression"), *variable, *mode)
                            .encode(env)
                    }
                    Unresolved::Expansion(kind, count) => {
                        (atom(env, kind), *count).encode(env)
                    }
                })
                .collect::<Vec<_>>()
                .encode(env)
        }
        fn source_record(&self, id: GuidKey) -> NifResult<Option<KiwiRecord>> {
            let guid = u64::from(id.0) << 32 | u64::from(id.1);
            match self.document.index.find(guid) {
                Some(record) => {
                    effective::source(&self.document, record)
                        .map(Some)
                        .map_err(|reason| Error::Term(Box::new(reason)))
                }
                None => Ok(None),
            }
        }
        /// The source record a graph node was built from, or `nil`.
        pub fn source<'a>(&self, env: Env<'a>, id: GuidKey) -> NifResult<Term<'a>> {
            match self.source_record(id)? {
                Some(record) => kiwi_encode_record(env, &record),
                None => Ok(atom(env, "nil")),
            }
        }
        /// The source record a graph node was built from, projected as a scene node, or `nil`.
        pub fn source_node<'a>(&self, env: Env<'a>, id: GuidKey) -> NifResult<Term<'a>> {
            match self.source_record(id)? {
                Some(record) => {
                    let parent = record
                        .record(kiwi_records::NodeChange::PARENT_INDEX)
                        .and_then(|parent| guid_key(
                            parent.record(kiwi_records::ParentIndex::GUID),
                        ))
                        .map(|parent| parent.encode(env));
                    encode_record_node(env, &record, id.encode(env), parent)
                }
                None => Ok(atom(env, "nil")),
            }
        }
        /// How many things the graph could not resolve: each variable value, and every layer,
        /// swap, or component an expansion could not place.
        fn unresolved_count(&self) -> u64 {
            self.graph
                .unresolved
                .iter()
                .map(|entry| match entry {
                    Unresolved::VariableExpression(..) => 1,
                    Unresolved::Expansion(_, count) => u64::from(*count),
                })
                .sum()
        }
        /// Counts of nodes, clones, instances, unresolved overrides, and applied claims.
        pub fn stats<'a>(&self, env: Env<'a>) -> Term<'a> {
            let clones = self
                .graph
                .nodes
                .iter()
                .filter(|node| matches!(node.guid, GraphGuid::Clone(_)))
                .count();
            let applied = self
                .graph
                .nodes
                .iter()
                .filter_map(|node| node.provenance.as_ref())
                .map(|provenance| provenance.applied.len())
                .sum::<usize>();
            map(
                env,
                &[
                    ("node_count", self.graph.nodes.len().encode(env)),
                    ("clone_count", clones.encode(env)),
                    (
                        "instance_count",
                        self.by_type.get("instance").map_or(0, Vec::len).encode(env),
                    ),
                    ("unresolved_count", self.unresolved_count().encode(env)),
                    ("applied_count", applied.encode(env)),
                ],
            )
        }
        /// The graph's fields as `Figler.Scene.Graph` once held them, only those named.
        pub fn fields<'a>(
            &self,
            env: Env<'a>,
            only: Vec<String>,
        ) -> NifResult<Term<'a>> {
            let wants = |field: &str| only.iter().any(|name| name == field);
            let all = (0..self.graph.nodes.len()).collect::<Vec<_>>();
            let keys = if wants("nodes") || wants("records") || wants("provenance")
                || wants("children")
            {
                all.iter().map(|position| self.guid(env, *position)).collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let mut entries = Vec::new();
            if wants("nodes") {
                let values = all
                    .iter()
                    .map(|position| self.node_at(env, *position))
                    .collect::<NifResult<Vec<_>>>()?;
                entries
                    .push(("nodes", Term::map_from_term_arrays(env, &keys, &values)?));
            }
            if wants("records") {
                let values = all
                    .iter()
                    .map(|position| self.record_at(env, *position, None))
                    .collect::<NifResult<Vec<_>>>()?;
                entries
                    .push(("records", Term::map_from_term_arrays(env, &keys, &values)?));
            }
            if wants("children") {
                let (child_keys, child_values): (Vec<_>, Vec<_>) = all
                    .iter()
                    .filter(|position| !self.graph.nodes[**position].children.is_empty())
                    .map(|position| (
                        keys[*position],
                        self.guids(env, &self.graph.nodes[*position].children),
                    ))
                    .unzip();
                entries
                    .push((
                        "children",
                        Term::map_from_term_arrays(env, &child_keys, &child_values)?,
                    ));
            }
            if wants("provenance") {
                let mut provenance_keys = Vec::new();
                let mut provenance_values = Vec::new();
                for position in &all {
                    if let Some(provenance) = &self.graph.nodes[*position].provenance {
                        provenance_keys.push(keys[*position]);
                        provenance_values.push(encode_provenance(env, provenance)?);
                    }
                }
                entries
                    .push((
                        "provenance",
                        Term::map_from_term_arrays(
                            env,
                            &provenance_keys,
                            &provenance_values,
                        )?,
                    ));
            }
            if wants("roots") {
                entries.push(("roots", self.roots(env)));
            }
            if wants("by_type") {
                let (type_keys, type_values): (Vec<_>, Vec<_>) = self
                    .by_type
                    .iter()
                    .map(|(key, positions)| (
                        key.encode(env),
                        self.guids(env, positions),
                    ))
                    .unzip();
                entries
                    .push((
                        "by_type",
                        Term::map_from_term_arrays(env, &type_keys, &type_values)?,
                    ));
            }
            if wants("by_name") {
                let (name_keys, name_values): (Vec<_>, Vec<_>) = self
                    .by_name
                    .iter()
                    .map(|(key, positions)| (
                        key.encode(env),
                        self.guids(env, positions),
                    ))
                    .unzip();
                entries
                    .push((
                        "by_name",
                        Term::map_from_term_arrays(env, &name_keys, &name_values)?,
                    ));
            }
            if wants("unresolved") {
                entries.push(("unresolved", self.unresolved(env)));
            }
            Ok(map(env, &entries))
        }
    }
    /// The `NodeChange` field ids named by their decoded-map keys; unknown names are left out.
    fn field_ids(fields: Option<Vec<String>>) -> Option<Vec<u32>> {
        fields
            .map(|fields| {
                fields
                    .iter()
                    .filter_map(|name| kiwi_record_field(
                        kiwi_record_definitions::NODE_CHANGE,
                        name,
                    ))
                    .collect()
            })
    }
    /// A graph GUID as Elixir's graph holds it: `{session, local}` for a source record, and
    /// `{:clone, root, path}` for a layer of an instance expansion, its path nested to the
    /// left: `[a]`, `{[a], b}`, `{{[a], b}, c}`.
    fn encode_graph_guid<'a>(env: Env<'a>, guid: &GraphGuid) -> Term<'a> {
        match guid {
            GraphGuid::Source(id) => id.encode(env),
            GraphGuid::Clone(clone) => {
                let mut path = vec![clone.path[0]].encode(env);
                for segment in &clone.path[1..] {
                    path = (path, *segment).encode(env);
                }
                (atom(env, "clone"), clone.root, path).encode(env)
            }
        }
    }
    fn encode_scene_node<'a>(
        env: Env<'a>,
        node: &GraphNode,
        guid: Term<'a>,
    ) -> NifResult<Term<'a>> {
        let parent = node.parent.as_ref().map(|parent| encode_graph_guid(env, parent));
        let record = node.kiwi().map_err(|reason| Error::Term(Box::new(reason)))?;
        encode_record_node(env, &record, guid, parent)
    }
    /// Projects a record into a `Figler.Scene.Node` with the GUIDs given.
    fn encode_record_node<'a>(
        env: Env<'a>,
        record: &KiwiRecord,
        guid: Term<'a>,
        parent: Option<Term<'a>>,
    ) -> NifResult<Term<'a>> {
        use kiwi_records::NodeChange as field;
        let nil = atom(env, "nil");
        let text = record
            .record(field::TEXT_DATA)
            .and_then(|text| text.str(kiwi_records::TextData::CHARACTERS));
        let font = record.record(field::FONT_NAME);
        let font_field = |name: u32| {
            font.and_then(|font| font.str(name)).map_or(nil, |value| value.encode(env))
        };
        let float = |name: u32| {
            record.float(name).map_or(nil, |value| kiwi_encode_float(env, value))
        };
        let flag = |name: u32| record.bool(name).map_or(nil, |value| value.encode(env));
        let string = |name: u32| record.str(name).map_or(nil, |value| value.encode(env));
        let count = |name: u32| match record.get(name) {
            Some(KiwiValue::Array(values)) => values.len().encode(env),
            _ => nil,
        };
        let style = |name: u32| {
            record
                .record(name)
                .and_then(|style| guid_key(style.record(kiwi_records::StyleId::GUID)))
                .map_or(nil, |(session, local)| format!("{session}:{local}").encode(env))
        };
        let size = record
            .record(field::SIZE)
            .and_then(|size| {
                Some(
                    map(
                        env,
                        &[
                            (
                                "x",
                                kiwi_encode_float(env, size.float(kiwi_records::Vector::X)?),
                            ),
                            (
                                "y",
                                kiwi_encode_float(env, size.float(kiwi_records::Vector::Y)?),
                            ),
                        ],
                    ),
                )
            });
        let transform = record
            .record(field::TRANSFORM)
            .and_then(|matrix| {
                use kiwi_records::Matrix as m;
                let entry = |name: &'static str, id: u32| Some((
                    name,
                    kiwi_encode_float(env, matrix.float(id)?),
                ));
                Some(
                    map(
                        env,
                        &[
                            entry("m00", m::M00)?,
                            entry("m01", m::M01)?,
                            entry("m02", m::M02)?,
                            entry("m10", m::M10)?,
                            entry("m11", m::M11)?,
                            entry("m12", m::M12)?,
                        ],
                    ),
                )
            });
        let position = record
            .record(field::PARENT_INDEX)
            .and_then(|parent| parent.str(kiwi_records::ParentIndex::POSITION))
            .map_or(nil, |value| value.encode(env));
        let parent = parent.unwrap_or(nil);
        let node_type = enum_name(record.get(field::TYPE))
            .map_or(nil, |name| name.encode(env));
        Ok(
            map(
                env,
                &[
                    ("__struct__", atom(env, "Elixir.Figler.Scene.Node")),
                    ("guid", guid),
                    ("node_type", node_type),
                    ("name", string(field::NAME)),
                    ("parent_guid", parent),
                    ("position", position),
                    ("size", size.unwrap_or(nil)),
                    ("transform", transform.unwrap_or(nil)),
                    ("visible", flag(field::VISIBLE)),
                    ("locked", flag(field::LOCKED)),
                    ("opacity", float(field::OPACITY)),
                    ("text", text.map_or(nil, |text| text.encode(env))),
                    ("font_family", font_field(kiwi_records::FontName::FAMILY)),
                    ("font_style", font_field(kiwi_records::FontName::STYLE)),
                    ("font_postscript", font_field(kiwi_records::FontName::POSTSCRIPT)),
                    ("font_size", float(field::FONT_SIZE)),
                    ("text_style_guid", style(field::STYLE_ID_FOR_TEXT)),
                    ("component_key", string(field::COMPONENT_KEY)),
                    ("origin_component_key", string(field::ORIGIN_COMPONENT_KEY)),
                    ("fill_style_guid", style(field::STYLE_ID_FOR_FILL)),
                    ("stroke_style_guid", style(field::STYLE_ID_FOR_STROKE_FILL)),
                    ("effect_style_guid", style(field::STYLE_ID_FOR_EFFECT)),
                    ("grid_style_guid", style(field::STYLE_ID_FOR_GRID)),
                    ("fill_count", count(field::FILL_PAINTS)),
                    ("stroke_count", count(field::STROKE_PAINTS)),
                    ("children", nil),
                ],
            ),
        )
    }
    fn encode_provenance<'a>(
        env: Env<'a>,
        provenance: &Provenance,
    ) -> NifResult<Term<'a>> {
        let nil = atom(env, "nil");
        let applied = provenance
            .applied
            .iter()
            .map(|claim| {
                let mut fields = claim
                    .fields
                    .iter()
                    .copied()
                    .map(node_change_field)
                    .collect::<Vec<_>>();
                fields.sort_unstable();
                map(
                    env,
                    &[
                        ("declared_by", claim.declared_by.encode(env)),
                        ("path", claim.path.encode(env)),
                        (
                            "fields",
                            fields
                                .iter()
                                .map(|field| atom(env, field))
                                .collect::<Vec<_>>()
                                .encode(env),
                        ),
                    ],
                )
            })
            .collect::<Vec<_>>();
        let bindings = provenance
            .bindings
            .iter()
            .map(|claim| {
                let field = match claim.field {
                    BoundField::Visible => "visible",
                    BoundField::TextData => "text_data",
                };
                map(
                    env,
                    &[
                        ("field", atom(env, field)),
                        (
                            "origin",
                            atom(
                                env,
                                if claim.assigned { "assignment" } else { "default" },
                            ),
                        ),
                    ],
                )
            })
            .collect::<Vec<_>>();
        Ok(
            map(
                env,
                &[
                    (
                        "source",
                        atom(
                            env,
                            if provenance.clone { "instance_clone" } else { "source" },
                        ),
                    ),
                    ("source_guid", provenance.source_guid.encode(env)),
                    (
                        "instance_guid",
                        provenance
                            .instance_guid
                            .as_ref()
                            .map_or(nil, |guid| encode_graph_guid(env, guid)),
                    ),
                    ("component_guid", provenance.component_guid.encode(env)),
                    ("applied", applied.encode(env)),
                    ("bindings", bindings.encode(env)),
                    ("unresolved", Vec::<Term<'a>>::new().encode(env)),
                ],
            ),
        )
    }
    /// The variant name of an enum value, as a decoded record's atom spells it.
    fn enum_name(value: Option<&KiwiValue>) -> Option<&'static str> {
        match value {
            Some(KiwiValue::Enum(value, definition)) => {
                let variants = KIWI_RECORD_DEFINITIONS[*definition as usize].variants;
                variants
                    .binary_search_by_key(value, |variant| variant.value)
                    .ok()
                    .map(|index| variants[index].name)
            }
            _ => None,
        }
    }
}
use crate::runtime::runtime_schema;
pub fn decode_sparse_message_impl<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<Term<'a>> {
    let schema = runtime_schema(&schema)?;
    let mut decoder = Decoder::with_schema(bytes.as_slice(), schema.as_ref());
    let value = decode_sparse_message_from_decoder(env, &mut decoder)?;
    decoder.finish()?;
    Ok(value)
}
/// Decodes the message into native records, then encodes them as `decode_sparse_message_impl`
/// returns it.
pub fn decode_record_message_impl<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<Term<'a>> {
    let schema = runtime_schema(&schema)?;
    let mut decoder = Decoder::with_schema(bytes.as_slice(), schema.as_ref());
    let record = kiwi_decode_record(&mut decoder, kiwi_record_definitions::MESSAGE)?;
    decoder.finish()?;
    kiwi_encode_record(env, &record)
}
type GraphRef = rustler::ResourceArc<graph::GraphResource>;
/// Builds the effective graph natively, keeping it in a resource, with the microseconds spent
/// decoding, indexing, and interpreting. With `focus`, only those subtrees, their ancestors,
/// and the components they use are decoded.
pub fn graph_new_impl<'a>(
    bytes: Binary<'a>,
    schema: Binary<'a>,
    variables: bool,
    focus: Vec<String>,
) -> NifResult<(GraphRef, u64, u64, u64)> {
    let started = std::time::Instant::now();
    let wanted = if focus.is_empty() {
        None
    } else {
        let runtime = runtime_schema(&schema)?;
        let mut index_decoder = Decoder::with_schema(bytes.as_slice(), runtime.as_ref());
        let metas = graph_focus_index_message(&mut index_decoder)?;
        index_decoder.finish()?;
        Some(
            graph_focus_wanted(&metas, &focus)
                .into_iter()
                .map(|guid| (guid.session_id, guid.local_id))
                .collect::<std::collections::HashSet<_>>(),
        )
    };
    let decoded = started.elapsed().as_micros() as u64;
    let (graph, indexed, interpreted) = graph::build_graph_resource(
        schema.as_slice(),
        bytes.as_slice(),
        wanted.as_ref(),
        variables,
    )?;
    Ok((rustler::ResourceArc::new(graph), decoded, indexed, interpreted))
}
pub fn graph_node_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guid: Term<'a>,
) -> NifResult<Term<'a>> {
    graph.node(env, guid)
}
pub fn graph_nodes_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guids: Vec<Term<'a>>,
) -> NifResult<Term<'a>> {
    graph.nodes(env, guids)
}
pub fn graph_node_slice_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    offset: usize,
    limit: usize,
) -> NifResult<Term<'a>> {
    graph.node_slice(env, offset, limit)
}
pub fn graph_record_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guid: Term<'a>,
    fields: Option<Vec<String>>,
) -> NifResult<Term<'a>> {
    graph.record(env, guid, fields)
}
pub fn graph_records_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guids: Vec<Term<'a>>,
    fields: Option<Vec<String>>,
) -> NifResult<Term<'a>> {
    graph.records(env, guids, fields)
}
pub fn graph_children_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guid: Term<'a>,
) -> NifResult<Term<'a>> {
    Ok(graph.children(env, guid))
}
pub fn graph_guids_impl<'a>(env: Env<'a>, graph: GraphRef) -> NifResult<Term<'a>> {
    Ok(graph.all_guids(env))
}
pub fn graph_roots_impl<'a>(env: Env<'a>, graph: GraphRef) -> NifResult<Term<'a>> {
    Ok(graph.roots(env))
}
pub fn graph_of_type_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    node_type: String,
) -> NifResult<Term<'a>> {
    Ok(graph.of_type(env, &node_type))
}
pub fn graph_named_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    name: String,
) -> NifResult<Term<'a>> {
    Ok(graph.named(env, &name))
}
pub fn graph_provenance_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guid: Term<'a>,
) -> NifResult<Term<'a>> {
    graph.provenance(env, guid)
}
pub fn graph_unresolved_impl<'a>(env: Env<'a>, graph: GraphRef) -> NifResult<Term<'a>> {
    Ok(graph.unresolved(env))
}
pub fn graph_source_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    id: (u32, u32),
) -> NifResult<Term<'a>> {
    graph.source(env, id)
}
pub fn graph_source_node_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    id: (u32, u32),
) -> NifResult<Term<'a>> {
    graph.source_node(env, id)
}
pub fn graph_stats_impl<'a>(env: Env<'a>, graph: GraphRef) -> NifResult<Term<'a>> {
    Ok(graph.stats(env))
}
pub fn graph_fields_impl<'a>(
    env: Env<'a>,
    graph: GraphRef,
    only: Vec<String>,
) -> NifResult<Term<'a>> {
    graph.fields(env, only)
}
pub fn decode_graph_focused_sparse_message_impl<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
    focus: Vec<String>,
) -> NifResult<Term<'a>> {
    let schema = runtime_schema(&schema)?;
    if focus.is_empty() {
        let mut decoder = Decoder::with_schema(bytes.as_slice(), schema.as_ref());
        let value = decode_sparse_message_from_decoder(env, &mut decoder)?;
        decoder.finish()?;
        return Ok(value);
    }
    let mut index_decoder = Decoder::with_schema(bytes.as_slice(), schema.as_ref());
    let metas = graph_focus_index_message(&mut index_decoder)?;
    index_decoder.finish()?;
    let wanted = graph_focus_wanted(&metas, &focus);
    graph_focus_sparse_message_from_slices(
        env,
        bytes.as_slice(),
        schema.as_ref(),
        &metas,
        &wanted,
    )
}
pub fn decode_document_metadata_impl<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<Term<'a>> {
    let schema = runtime_schema(&schema)?;
    let mut decoder = Decoder::with_schema(bytes.as_slice(), schema.as_ref());
    let value = document_metadata_from_decoder(env, &mut decoder)?;
    decoder.finish()?;
    Ok(value)
}
pub fn decode_render_source_nodes_impl<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
    focus: Vec<String>,
) -> NifResult<Term<'a>> {
    let schema = runtime_schema(&schema)?;
    let mut index_decoder = Decoder::with_schema(bytes.as_slice(), schema.as_ref());
    let metas = graph_focus_index_message(&mut index_decoder)?;
    index_decoder.finish()?;
    if focus.is_empty() {
        return render_projection_nodes_from_slices(
            env,
            bytes.as_slice(),
            schema.as_ref(),
            &metas,
            None,
        );
    }
    let wanted = graph_focus_wanted(&metas, &focus);
    render_projection_nodes_from_slices(
        env,
        bytes.as_slice(),
        schema.as_ref(),
        &metas,
        Some(&wanted),
    )
}
pub fn load(env: Env<'_>, _term: Term<'_>) -> bool {
    env.register::<scene_xpath_runtime::SceneIndexResource>().is_ok()
        && env.register::<graph::GraphResource>().is_ok()
}
pub fn decode_scene_summary_impl<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<Term<'a>> {
    let schema = runtime_schema(&schema)?;
    let mut decoder = Decoder::with_schema(bytes.as_slice(), schema.as_ref());
    let mut node_count: usize = 0;
    let mut parented_count: usize = 0;
    let mut type_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    decode_scene_message_from_decoder(
        &mut decoder,
        &mut node_count,
        &mut parented_count,
        &mut type_counts,
    )?;
    decoder.finish()?;
    let mut type_counts = type_counts.into_iter().collect::<Vec<_>>();
    type_counts
        .sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    Ok(
        SceneSummary {
            node_count,
            parented_count,
            root_count: node_count.saturating_sub(parented_count),
            type_counts,
        }
            .encode(env),
    )
}
pub fn build_scene_index_impl<'a>(
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>> {
    let schema = runtime_schema(&schema)?;
    scene_xpath_runtime::build_scene_index_value(bytes, schema.as_ref())
}
pub fn build_scene_index_with_summary_impl<'a>(
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<
    (rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>, SceneSummary),
> {
    let schema = runtime_schema(&schema)?;
    scene_xpath_runtime::build_scene_index_with_summary_value(bytes, schema.as_ref())
}
pub fn query_scene_xpath_impl<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
    xpath: String,
) -> NifResult<Term<'a>> {
    let schema = runtime_schema(&schema)?;
    scene_xpath_runtime::query_scene_xpath_value(env, bytes, schema.as_ref(), xpath)
}
pub fn query_scene_xpath_fields_impl<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
    xpath: String,
    fields: Vec<String>,
) -> NifResult<Term<'a>> {
    let schema = runtime_schema(&schema)?;
    scene_xpath_runtime::query_scene_xpath_fields_value(
        env,
        bytes,
        schema.as_ref(),
        xpath,
        fields,
    )
}
pub fn query_scene_index_impl<'a>(
    env: Env<'a>,
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    xpath: String,
) -> NifResult<Term<'a>> {
    scene_xpath_runtime::query_scene_index_value(env, resource, xpath)
}
pub fn query_scene_index_fields_impl<'a>(
    env: Env<'a>,
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    xpath: String,
    fields: Vec<String>,
) -> NifResult<Term<'a>> {
    scene_xpath_runtime::query_scene_index_fields_value(env, resource, xpath, fields)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn decode_sparse_message<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<Term<'a>> {
    decode_sparse_message_impl(env, bytes, schema)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn decode_record_message<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<Term<'a>> {
    decode_record_message_impl(env, bytes, schema)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_new<'a>(
    bytes: Binary<'a>,
    schema: Binary<'a>,
    variables: bool,
    focus: Vec<String>,
) -> NifResult<(GraphRef, u64, u64, u64)> {
    graph_new_impl(bytes, schema, variables, focus)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_node<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guid: Term<'a>,
) -> NifResult<Term<'a>> {
    graph_node_impl(env, graph, guid)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_nodes<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guids: Vec<Term<'a>>,
) -> NifResult<Term<'a>> {
    graph_nodes_impl(env, graph, guids)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_node_slice<'a>(
    env: Env<'a>,
    graph: GraphRef,
    offset: usize,
    limit: usize,
) -> NifResult<Term<'a>> {
    graph_node_slice_impl(env, graph, offset, limit)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_record<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guid: Term<'a>,
    fields: Option<Vec<String>>,
) -> NifResult<Term<'a>> {
    graph_record_impl(env, graph, guid, fields)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_records<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guids: Vec<Term<'a>>,
    fields: Option<Vec<String>>,
) -> NifResult<Term<'a>> {
    graph_records_impl(env, graph, guids, fields)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_children<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guid: Term<'a>,
) -> NifResult<Term<'a>> {
    graph_children_impl(env, graph, guid)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_guids<'a>(env: Env<'a>, graph: GraphRef) -> NifResult<Term<'a>> {
    graph_guids_impl(env, graph)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_roots<'a>(env: Env<'a>, graph: GraphRef) -> NifResult<Term<'a>> {
    graph_roots_impl(env, graph)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_of_type<'a>(
    env: Env<'a>,
    graph: GraphRef,
    node_type: String,
) -> NifResult<Term<'a>> {
    graph_of_type_impl(env, graph, node_type)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_named<'a>(
    env: Env<'a>,
    graph: GraphRef,
    name: String,
) -> NifResult<Term<'a>> {
    graph_named_impl(env, graph, name)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_provenance<'a>(
    env: Env<'a>,
    graph: GraphRef,
    guid: Term<'a>,
) -> NifResult<Term<'a>> {
    graph_provenance_impl(env, graph, guid)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_unresolved<'a>(env: Env<'a>, graph: GraphRef) -> NifResult<Term<'a>> {
    graph_unresolved_impl(env, graph)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_source<'a>(
    env: Env<'a>,
    graph: GraphRef,
    id: (u32, u32),
) -> NifResult<Term<'a>> {
    graph_source_impl(env, graph, id)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_source_node<'a>(
    env: Env<'a>,
    graph: GraphRef,
    id: (u32, u32),
) -> NifResult<Term<'a>> {
    graph_source_node_impl(env, graph, id)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_stats<'a>(env: Env<'a>, graph: GraphRef) -> NifResult<Term<'a>> {
    graph_stats_impl(env, graph)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn graph_fields<'a>(
    env: Env<'a>,
    graph: GraphRef,
    only: Vec<String>,
) -> NifResult<Term<'a>> {
    graph_fields_impl(env, graph, only)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn decode_graph_focused_sparse_message<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
    focus: Vec<String>,
) -> NifResult<Term<'a>> {
    decode_graph_focused_sparse_message_impl(env, bytes, schema, focus)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn decode_document_metadata<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<Term<'a>> {
    decode_document_metadata_impl(env, bytes, schema)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn decode_render_source_nodes<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
    focus: Vec<String>,
) -> NifResult<Term<'a>> {
    decode_render_source_nodes_impl(env, bytes, schema, focus)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn decode_scene_summary<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<Term<'a>> {
    decode_scene_summary_impl(env, bytes, schema)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn build_scene_index<'a>(
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>> {
    build_scene_index_impl(bytes, schema)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn build_scene_index_with_summary<'a>(
    bytes: Binary<'a>,
    schema: Binary<'a>,
) -> NifResult<
    (rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>, SceneSummary),
> {
    build_scene_index_with_summary_impl(bytes, schema)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn query_scene_xpath<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
    xpath: String,
) -> NifResult<Term<'a>> {
    query_scene_xpath_impl(env, bytes, schema, xpath)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn query_scene_xpath_fields<'a>(
    env: Env<'a>,
    bytes: Binary<'a>,
    schema: Binary<'a>,
    xpath: String,
    fields: Vec<String>,
) -> NifResult<Term<'a>> {
    query_scene_xpath_fields_impl(env, bytes, schema, xpath, fields)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn query_scene_index<'a>(
    env: Env<'a>,
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    xpath: String,
) -> NifResult<Term<'a>> {
    query_scene_index_impl(env, resource, xpath)
}
#[rustler::nif(schedule = "DirtyCpu")]
pub fn query_scene_index_fields<'a>(
    env: Env<'a>,
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    xpath: String,
    fields: Vec<String>,
) -> NifResult<Term<'a>> {
    query_scene_index_fields_impl(env, resource, xpath, fields)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_node<'a>(
    env: Env<'a>,
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    guid: String,
) -> NifResult<Term<'a>> {
    scene_xpath_runtime::scene_index_node_value(env, resource, guid)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_parent<'a>(
    env: Env<'a>,
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    guid: String,
) -> NifResult<Term<'a>> {
    scene_xpath_runtime::scene_index_parent_value(env, resource, guid)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_roots(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_roots_value(resource)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_children(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    guid: String,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_children_value(resource, guid)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_siblings(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    guid: String,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_siblings_value(resource, guid)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_by_type(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    node_type: String,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_by_type_value(resource, node_type)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_named(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    name: String,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_named_value(resource, name)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_name_contains(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    needle: String,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_name_contains_value(resource, needle)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_text_contains(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    needle: String,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_text_contains_value(resource, needle)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_ancestors(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    guid: String,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_ancestors_value(resource, guid)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_descendants(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    guid: String,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_descendants_value(resource, guid)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_by_type_fields<'a>(
    env: Env<'a>,
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    node_type: String,
    fields: Vec<String>,
) -> NifResult<Term<'a>> {
    scene_xpath_runtime::scene_index_by_type_fields_value(
        env,
        resource,
        node_type,
        fields,
    )
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_name_contains_fields<'a>(
    env: Env<'a>,
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    needle: String,
    fields: Vec<String>,
) -> NifResult<Term<'a>> {
    scene_xpath_runtime::scene_index_name_contains_fields_value(
        env,
        resource,
        needle,
        fields,
    )
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_text_contains_fields<'a>(
    env: Env<'a>,
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
    needle: String,
    fields: Vec<String>,
) -> NifResult<Term<'a>> {
    scene_xpath_runtime::scene_index_text_contains_fields_value(
        env,
        resource,
        needle,
        fields,
    )
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_components(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_components_value(resource)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_with_fills(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_with_fills_value(resource)
}
#[rustler::nif(schedule = "DirtyCpu")]
fn scene_index_with_strokes(
    resource: rustler::ResourceArc<scene_xpath_runtime::SceneIndexResource>,
) -> Vec<SceneQueryNode> {
    scene_xpath_runtime::scene_index_with_strokes_value(resource)
}
