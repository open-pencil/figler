/// The effective graph `crate::effective` builds, held natively, with the indexes
/// `Figler.Scene.Graph` reads by type and name.
pub mod graph {
    use super::*;
    use crate::effective::{
        self, BoundField, CloneGuid, GraphGuid, GraphNode, GuidKey, Provenance, Unresolved,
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
        Some((guid.uint(kiwi_records::Guid::SESSION_ID)?, guid.uint(kiwi_records::Guid::LOCAL_ID)?))
    }

    fn node_change_field(field: u32) -> &'static str {
        let fields = KIWI_RECORD_DEFINITIONS[kiwi_record_definitions::NODE_CHANGE as usize].fields;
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
        let document = effective::open(schema, message).map_err(|reason| Error::Term(Box::new(reason)))?;
        let indexed = started.elapsed().as_micros() as u64;

        let started = std::time::Instant::now();
        let graph = effective::build(&document, wanted, variables).map_err(|reason| Error::Term(Box::new(reason)))?;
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

        Ok((GraphResource { graph, document, by_type, by_name }, indexed, interpreted))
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
            decode_graph_guid(guid).ok().and_then(|guid| self.graph.positions.get(&guid).copied())
        }

        fn guid<'a>(&self, env: Env<'a>, position: usize) -> Term<'a> {
            encode_graph_guid(env, &self.graph.nodes[position].guid)
        }

        fn guids<'a>(&self, env: Env<'a>, positions: &[usize]) -> Term<'a> {
            positions.iter().map(|position| self.guid(env, *position)).collect::<Vec<_>>().encode(env)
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
        pub fn nodes<'a>(&self, env: Env<'a>, guids: Vec<Term<'a>>) -> NifResult<Term<'a>> {
            let nodes = guids
                .into_iter()
                .filter_map(|guid| self.position(guid))
                .map(|position| self.node_at(env, position))
                .collect::<NifResult<Vec<_>>>()?;
            Ok(nodes.encode(env))
        }

        /// The scene nodes from `offset`, at most `limit`, in graph order.
        pub fn node_slice<'a>(&self, env: Env<'a>, offset: usize, limit: usize) -> NifResult<Term<'a>> {
            let end = offset.saturating_add(limit).min(self.graph.nodes.len());
            let nodes = (offset.min(end)..end)
                .map(|position| self.node_at(env, position))
                .collect::<NifResult<Vec<_>>>()?;
            Ok(nodes.encode(env))
        }

        /// The effective record at a GUID, holding only `fields` when given, or `nil`.
        pub fn record<'a>(&self, env: Env<'a>, guid: Term<'a>, fields: Option<Vec<String>>) -> NifResult<Term<'a>> {
            match self.position(guid) {
                Some(position) => self.record_at(env, position, field_ids(fields).as_deref()),
                None => Ok(atom(env, "nil")),
            }
        }

        fn record_at<'a>(&self, env: Env<'a>, position: usize, only: Option<&[u32]>) -> NifResult<Term<'a>> {
            let record = self.graph.nodes[position].kiwi().map_err(|reason| Error::Term(Box::new(reason)))?;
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
                .map(|(guid, position)| Ok((guid, self.record_at(env, position, only.as_deref())?).encode(env)))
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
            (0..self.graph.nodes.len()).map(|position| self.guid(env, position)).collect::<Vec<_>>().encode(env)
        }

        /// The GUIDs of the records the graph starts from.
        pub fn roots<'a>(&self, env: Env<'a>) -> Term<'a> {
            self.graph.roots.encode(env)
        }

        /// The GUIDs of nodes of a type, by its snake-case name, in graph order.
        pub fn of_type<'a>(&self, env: Env<'a>, node_type: &str) -> Term<'a> {
            self.guids(env, self.by_type.get(node_type).map_or(&[], |positions| positions.as_slice()))
        }

        /// The GUIDs of nodes with a name, in graph order.
        pub fn named<'a>(&self, env: Env<'a>, name: &str) -> Term<'a> {
            self.guids(env, self.by_name.get(name).map_or(&[], |positions| positions.as_slice()))
        }

        /// Where a node came from, or `nil` for a source node nothing changed.
        pub fn provenance<'a>(&self, env: Env<'a>, guid: Term<'a>) -> NifResult<Term<'a>> {
            match self.position(guid).and_then(|position| self.graph.nodes[position].provenance.as_ref()) {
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
                        (atom(env, "unsupported_variable_expression"), *variable, *mode).encode(env)
                    }
                    Unresolved::Expansion(kind, count) => (atom(env, kind), *count).encode(env),
                })
                .collect::<Vec<_>>()
                .encode(env)
        }

        fn source_record(&self, id: GuidKey) -> NifResult<Option<KiwiRecord>> {
            let guid = u64::from(id.0) << 32 | u64::from(id.1);
            match self.document.index.find(guid) {
                Some(record) => effective::source(&self.document, record)
                    .map(Some)
                    .map_err(|reason| Error::Term(Box::new(reason))),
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
                        .and_then(|parent| guid_key(parent.record(kiwi_records::ParentIndex::GUID)))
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
                    ("instance_count", self.by_type.get("instance").map_or(0, Vec::len).encode(env)),
                    ("unresolved_count", self.unresolved_count().encode(env)),
                    ("applied_count", applied.encode(env)),
                ],
            )
        }

        /// The graph's fields as `Figler.Scene.Graph` once held them, only those named.
        pub fn fields<'a>(&self, env: Env<'a>, only: Vec<String>) -> NifResult<Term<'a>> {
            let wants = |field: &str| only.iter().any(|name| name == field);
            let all = (0..self.graph.nodes.len()).collect::<Vec<_>>();
            let keys = if wants("nodes") || wants("records") || wants("provenance") || wants("children") {
                all.iter().map(|position| self.guid(env, *position)).collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let mut entries = Vec::new();

            if wants("nodes") {
                let values = all.iter().map(|position| self.node_at(env, *position)).collect::<NifResult<Vec<_>>>()?;
                entries.push(("nodes", Term::map_from_term_arrays(env, &keys, &values)?));
            }
            if wants("records") {
                let values = all.iter().map(|position| self.record_at(env, *position, None)).collect::<NifResult<Vec<_>>>()?;
                entries.push(("records", Term::map_from_term_arrays(env, &keys, &values)?));
            }
            if wants("children") {
                let (child_keys, child_values): (Vec<_>, Vec<_>) = all
                    .iter()
                    .filter(|position| !self.graph.nodes[**position].children.is_empty())
                    .map(|position| (keys[*position], self.guids(env, &self.graph.nodes[*position].children)))
                    .unzip();
                entries.push(("children", Term::map_from_term_arrays(env, &child_keys, &child_values)?));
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
                entries.push(("provenance", Term::map_from_term_arrays(env, &provenance_keys, &provenance_values)?));
            }
            if wants("roots") {
                entries.push(("roots", self.roots(env)));
            }
            if wants("by_type") {
                let (type_keys, type_values): (Vec<_>, Vec<_>) =
                    self.by_type.iter().map(|(key, positions)| (key.encode(env), self.guids(env, positions))).unzip();
                entries.push(("by_type", Term::map_from_term_arrays(env, &type_keys, &type_values)?));
            }
            if wants("by_name") {
                let (name_keys, name_values): (Vec<_>, Vec<_>) =
                    self.by_name.iter().map(|(key, positions)| (key.encode(env), self.guids(env, positions))).unzip();
                entries.push(("by_name", Term::map_from_term_arrays(env, &name_keys, &name_values)?));
            }
            if wants("unresolved") {
                entries.push(("unresolved", self.unresolved(env)));
            }
            Ok(map(env, &entries))
        }
    }

    /// The `NodeChange` field ids named by their decoded-map keys; unknown names are left out.
    fn field_ids(fields: Option<Vec<String>>) -> Option<Vec<u32>> {
        fields.map(|fields| {
            fields
                .iter()
                .filter_map(|name| kiwi_record_field(kiwi_record_definitions::NODE_CHANGE, name))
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

    fn encode_scene_node<'a>(env: Env<'a>, node: &GraphNode, guid: Term<'a>) -> NifResult<Term<'a>> {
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
        let text = record.record(field::TEXT_DATA).and_then(|text| text.str(kiwi_records::TextData::CHARACTERS));
        let font = record.record(field::FONT_NAME);
        let font_field = |name: u32| font.and_then(|font| font.str(name)).map_or(nil, |value| value.encode(env));
        let float = |name: u32| record.float(name).map_or(nil, |value| kiwi_encode_float(env, value));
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
        let size = record.record(field::SIZE).and_then(|size| {
            Some(map(
                env,
                &[
                    ("x", kiwi_encode_float(env, size.float(kiwi_records::Vector::X)?)),
                    ("y", kiwi_encode_float(env, size.float(kiwi_records::Vector::Y)?)),
                ],
            ))
        });
        let transform = record.record(field::TRANSFORM).and_then(|matrix| {
            use kiwi_records::Matrix as m;
            let entry = |name: &'static str, id: u32| Some((name, kiwi_encode_float(env, matrix.float(id)?)));
            Some(map(
                env,
                &[
                    entry("m00", m::M00)?,
                    entry("m01", m::M01)?,
                    entry("m02", m::M02)?,
                    entry("m10", m::M10)?,
                    entry("m11", m::M11)?,
                    entry("m12", m::M12)?,
                ],
            ))
        });
        let position = record
            .record(field::PARENT_INDEX)
            .and_then(|parent| parent.str(kiwi_records::ParentIndex::POSITION))
            .map_or(nil, |value| value.encode(env));
        let parent = parent.unwrap_or(nil);
        let node_type = enum_name(record.get(field::TYPE)).map_or(nil, |name| name.encode(env));

        Ok(map(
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
        ))
    }

    fn encode_provenance<'a>(env: Env<'a>, provenance: &Provenance) -> NifResult<Term<'a>> {
        let nil = atom(env, "nil");
        let applied = provenance
            .applied
            .iter()
            .map(|claim| {
                let mut fields = claim.fields.iter().copied().map(node_change_field).collect::<Vec<_>>();
                fields.sort_unstable();
                map(
                    env,
                    &[
                        ("declared_by", claim.declared_by.encode(env)),
                        ("path", claim.path.encode(env)),
                        ("fields", fields.iter().map(|field| atom(env, field)).collect::<Vec<_>>().encode(env)),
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
                        ("origin", atom(env, if claim.assigned { "assignment" } else { "default" })),
                    ],
                )
            })
            .collect::<Vec<_>>();

        Ok(map(
            env,
            &[
                ("source", atom(env, if provenance.clone { "instance_clone" } else { "source" })),
                ("source_guid", provenance.source_guid.encode(env)),
                (
                    "instance_guid",
                    provenance.instance_guid.as_ref().map_or(nil, |guid| encode_graph_guid(env, guid)),
                ),
                ("component_guid", provenance.component_guid.encode(env)),
                ("applied", applied.encode(env)),
                ("bindings", bindings.encode(env)),
                ("unresolved", Vec::<Term<'a>>::new().encode(env)),
            ],
        ))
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
