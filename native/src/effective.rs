//! The effective graph, built by OpenPencil's reader: the `open-pencil-fig` crate expands every
//! page's instances and gives each occurrence its field values, and `open-pencil-scene-graph`
//! resolves the variables its layers bind. Figler keeps the result as `KiwiRecord`s, the records
//! its own decoder returns, so the graph reads like any other record it has.
//!
//! Every root record is read on its own: a document by its pages, any other root by itself.
//! Layers inside an instance expansion get clone GUIDs that append each source GUID to the path
//! from the outermost instance, so every occurrence has its own identity.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use open_pencil_fig::expand::{OccurrenceFlags, OccurrenceId, Source, Step};
use open_pencil_fig::index::{RecordId, NO_GUID};
use open_pencil_fig::model::{NodeChange, NodeField};
use open_pencil_fig::{Canvas, Document, Expansion, Kind, Properties};
use open_pencil_scene_graph::bindings::{apply, bound_values};
use open_pencil_scene_graph::variables::Diagnostic;
use open_pencil_scene_graph::Variables;

use crate::kiwi_serde;
use crate::{kiwi_record_definitions, KiwiRecord, KiwiValue, KIWI_RECORD_DEFINITIONS};

/// A GUID as Figler keys records, `{session, local}`.
pub type GuidKey = (u32, u32);

fn key(guid: u64) -> GuidKey {
    ((guid >> 32) as u32, guid as u32)
}

/// A layer of an instance expansion: the outermost instance and the source GUIDs below it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CloneGuid {
    pub root: GuidKey,
    pub path: Vec<GuidKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GraphGuid {
    Source(GuidKey),
    Clone(CloneGuid),
}

/// An owner's override that set fields of a layer.
pub struct Applied {
    pub declared_by: GuidKey,
    pub path: Vec<GuidKey>,
    pub fields: Vec<u32>,
}

/// What a component property binding gave a layer.
pub enum BoundField {
    Visible,
    TextData,
}

pub struct BoundClaim {
    pub field: BoundField,
    /// Whether an assignment set it, rather than the definition's default.
    pub assigned: bool,
}

/// Where a layer came from: its source record, the instance whose expansion holds it, its
/// component, and the overrides and bindings that changed it.
pub struct Provenance {
    pub clone: bool,
    pub source_guid: GuidKey,
    pub instance_guid: Option<GraphGuid>,
    pub component_guid: Option<GuidKey>,
    pub applied: Vec<Applied>,
    pub bindings: Vec<BoundClaim>,
}

pub struct GraphNode {
    pub guid: GraphGuid,
    pub parent: Option<GraphGuid>,
    /// The layer's fields as OpenPencil's reader gives them; `kiwi` writes them as Figler's
    /// records when they are asked for.
    pub record: NodeChange,
    pub provenance: Option<Provenance>,
    pub children: Vec<usize>,
}

/// What the reader could not resolve.
pub enum Unresolved {
    /// A variable value whose expression OpenPencil cannot evaluate, by variable and mode.
    VariableExpression(GuidKey, GuidKey),
    /// Overrides, saved layout, swaps, and assignments whose path names no single layer; instances
    /// left out because their component would contain itself; and missing components; each with
    /// how many a page had.
    Expansion(&'static str, u32),
}

pub struct Graph {
    pub nodes: Vec<GraphNode>,
    pub positions: HashMap<GraphGuid, usize>,
    pub roots: Vec<GuidKey>,
    pub unresolved: Vec<Unresolved>,
}

/// Why the graph could not be built: what the reader or the record conversion reported.
pub type BuildError = String;

fn read(error: impl std::fmt::Display) -> BuildError {
    error.to_string()
}

/// Opens the document a file's schema and message make up.
pub fn open(schema: &[u8], message: &[u8]) -> Result<Document, BuildError> {
    Document::from_canvas(Canvas {
        kind: Kind::Design,
        version: 0,
        schema: schema.to_vec(),
        message: message.to_vec(),
    })
    .map_err(read)
}

/// The source record at `record`, as Figler's decoder reads it.
pub fn source(document: &Document, record: RecordId) -> Result<KiwiRecord, BuildError> {
    let record = document.record(record).map_err(read)?;
    kiwi_serde::record(kiwi_record_definitions::NODE_CHANGE, &record).map_err(read)
}

/// Builds the graph of `document`. With `wanted`, only the records it names are placed, as
/// a focused graph decodes only them. With `variables`, each layer takes the values its
/// variable bindings resolve to.
pub fn build(
    document: &Document,
    wanted: Option<&HashSet<GuidKey>>,
    variables: bool,
) -> Result<Graph, BuildError> {
    let mut graph = Graph {
        nodes: Vec::new(),
        positions: HashMap::new(),
        roots: Vec::new(),
        unresolved: Vec::new(),
    };
    let variables = if variables {
        let (variables, diagnostics) = Variables::read(document).map_err(read)?;
        graph
            .unresolved
            .extend(diagnostics.iter().filter_map(unsupported_expression));
        Some(variables)
    } else {
        None
    };
    let builder = Builder {
        document,
        wanted,
        variables: variables.as_ref(),
    };

    let index = &document.index;
    let mut roots = index
        .records
        .iter_enumerated()
        .filter(|(_, record)| record.parent == NO_GUID || index.find(record.parent).is_none())
        .filter(|(_, record)| builder.wants(record.guid))
        .map(|(id, record)| (key(record.guid), id))
        .collect::<Vec<_>>();
    roots.sort();

    for (guid, root) in roots {
        graph.roots.push(guid);
        // A document holds pages, which are read one by one.
        let pages = index
            .pages
            .iter()
            .enumerate()
            .filter(|(_, page)| index.records[**page].parent == index.records[root].guid)
            .map(|(page, _)| page)
            .collect::<Vec<_>>();
        if !pages.is_empty() {
            let position = graph.put(
                GraphGuid::Source(guid),
                None,
                document.record(root).map_err(read)?,
                None,
            );
            for page in pages {
                if builder.wants(index.records[index.pages[page]].guid) {
                    if let Some(expansion) = document.expand_page(page) {
                        builder.place(&mut graph, &expansion, Some(position))?;
                    }
                }
            }
        } else if let Some(expansion) = document.expand_record(index.records[root].guid) {
            builder.place(&mut graph, &expansion, None)?;
        }
    }
    Ok(graph)
}

fn unsupported_expression(diagnostic: &Diagnostic) -> Option<Unresolved> {
    match diagnostic {
        Diagnostic::UnsupportedExpression { record, mode, .. } => Some(
            Unresolved::VariableExpression(parse_id(record)?, parse_id(mode)?),
        ),
        _ => None,
    }
}

/// A scene graph id, `session:local`, as a GUID key.
fn parse_id(id: &str) -> Option<GuidKey> {
    let (session, local) = id.split_once(':')?;
    Some((session.parse().ok()?, local.parse().ok()?))
}

impl GraphNode {
    /// The layer's fields as Figler's decoder reads a record.
    pub fn kiwi(&self) -> Result<KiwiRecord, BuildError> {
        kiwi_serde::record(kiwi_record_definitions::NODE_CHANGE, &self.record).map_err(read)
    }

    /// The layer's type as a decoded record's atom spells it.
    pub fn type_name(&self) -> Option<&'static str> {
        let value =
            kiwi_serde::value(kiwi_record_definitions::NODE_TYPE, self.record.r#type()?).ok()?;
        let KiwiValue::Enum(value, definition) = value else {
            return None;
        };
        let variants = KIWI_RECORD_DEFINITIONS[definition as usize].variants;
        variants
            .binary_search_by_key(&value, |variant| variant.value)
            .ok()
            .map(|at| variants[at].name)
    }
}

impl Graph {
    fn put(
        &mut self,
        guid: GraphGuid,
        parent: Option<usize>,
        record: NodeChange,
        provenance: Option<Provenance>,
    ) -> usize {
        let position = self.nodes.len();
        let parent_guid = parent.map(|parent| self.nodes[parent].guid.clone());
        if let Some(parent) = parent {
            self.nodes[parent].children.push(position);
        }
        self.positions.insert(guid.clone(), position);
        self.nodes.push(GraphNode {
            guid,
            parent: parent_guid,
            record,
            provenance,
            children: Vec::new(),
        });
        position
    }
}

struct Builder<'a> {
    document: &'a Document,
    wanted: Option<&'a HashSet<GuidKey>>,
    variables: Option<&'a Variables>,
}

/// Where an occurrence goes: its GUID, its parent's position, and the instance it is in.
struct Placement {
    guid: GraphGuid,
    parent: Option<usize>,
    owner: Option<GraphGuid>,
}

impl Builder<'_> {
    fn wants(&self, guid: u64) -> bool {
        self.wanted.is_none_or(|wanted| wanted.contains(&key(guid)))
    }

    /// Places every occurrence of `expansion` below `parent`.
    fn place(
        &self,
        graph: &mut Graph,
        expansion: &Expansion<'_>,
        parent: Option<usize>,
    ) -> Result<(), BuildError> {
        let properties = self.document.properties(expansion).map_err(read)?;
        let mut values = HashMap::new();
        if let Some(variables) = self.variables {
            for layer in
                bound_values(self.document, expansion, &properties, variables).map_err(read)?
            {
                values.insert(layer.occurrence, layer.values);
            }
        }
        record_unresolved(graph, expansion);

        let Some(root) = expansion.occurrences.first() else {
            return Ok(());
        };
        let guid = GraphGuid::Source(key(expansion.index().records[root.record].guid));
        // Each layer's fields, kept by the page's properties until they are done with.
        let mut layers = Vec::new();
        let mut stack = vec![(
            OccurrenceId(0),
            Placement {
                guid,
                parent,
                owner: None,
            },
        )];
        while let Some((occurrence, placement)) = stack.pop() {
            let at = &expansion.occurrences[occurrence];
            let source_guid = expansion.index().records[at.record].guid;
            if !self.wants(source_guid) {
                continue;
            }
            let instance = at.flags.contains(OccurrenceFlags::INSTANCE);
            let provenance = self.provenance(expansion, &properties, occurrence, &placement)?;
            let position = graph.put(
                placement.guid.clone(),
                placement.parent,
                NodeChange::default(),
                provenance,
            );
            layers.push((
                position,
                occurrence,
                properties.of(occurrence).map_err(read)?,
            ));

            let owner = if instance {
                Some(placement.guid.clone())
            } else {
                placement.owner.clone()
            };
            let children = expansion.children_of(occurrence).collect::<Vec<_>>();
            for child in children.into_iter().rev() {
                let child_guid =
                    key(expansion.index().records[expansion.occurrences[child].record].guid);
                let guid = child_graph_guid(&placement.guid, instance, child_guid);
                stack.push((
                    child,
                    Placement {
                        guid,
                        parent: Some(position),
                        owner: owner.clone(),
                    },
                ));
            }
        }
        // Once the properties are gone, each layer's fields are the graph's alone.
        drop(properties);
        for (position, occurrence, fields) in layers {
            let mut record =
                Rc::try_unwrap(fields).unwrap_or_else(|shared| NodeChange::clone(&shared));
            if let Some(values) = values.get(&occurrence) {
                apply(&mut record, values);
            }
            graph.nodes[position].record = record;
        }
        Ok(())
    }

    /// Source layers keep no provenance unless they are instances or something changed them;
    /// every clone records where it came from.
    fn provenance(
        &self,
        expansion: &Expansion<'_>,
        properties: &Properties<'_>,
        occurrence: OccurrenceId,
        placement: &Placement,
    ) -> Result<Option<Provenance>, BuildError> {
        let index = expansion.index();
        let at = &expansion.occurrences[occurrence];
        let mut applied = Vec::new();
        let mut bindings = Vec::new();
        for step in properties.steps(occurrence).map_err(read)? {
            let Step::Layer(layer) = step else { continue };
            match layer.source {
                Source::Override(entry) if layer.owner != occurrence => {
                    let fields = properties
                        .entry(layer.source)
                        .map_err(read)?
                        .map(|entry| {
                            entry
                                .fields()
                                .filter(|&field| field != NodeField::GuidPath)
                                .filter_map(|field| {
                                    kiwi_serde::field_id(
                                        kiwi_record_definitions::NODE_CHANGE,
                                        field.name(),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let path = index.guids[index.overrides[entry as usize].path.range()]
                        .iter()
                        .map(|guid| key(*guid))
                        .collect();
                    let declared_by =
                        key(index.records[expansion.occurrences[layer.owner].record].guid);
                    applied.push(Applied {
                        declared_by,
                        path,
                        fields,
                    });
                }
                Source::Bound(bound) => {
                    let bound = &expansion.bound[bound as usize];
                    if let Some((_, rank)) = bound.visible {
                        bindings.push(BoundClaim {
                            field: BoundField::Visible,
                            assigned: rank != u32::MAX,
                        });
                    }
                    if let Some((_, rank)) = bound.text {
                        bindings.push(BoundClaim {
                            field: BoundField::TextData,
                            assigned: rank != u32::MAX,
                        });
                    }
                }
                _ => {}
            }
        }

        let clone = matches!(placement.guid, GraphGuid::Clone(_));
        let instance = at.flags.contains(OccurrenceFlags::INSTANCE);
        if !(clone || instance || !applied.is_empty() || !bindings.is_empty()) {
            return Ok(None);
        }
        Ok(Some(Provenance {
            clone,
            source_guid: key(index.records[at.record].guid),
            instance_guid: placement.owner.clone(),
            component_guid: (at.expands != NO_GUID).then(|| key(at.expands)),
            applied,
            bindings,
        }))
    }
}

/// Layers of an instance expansion, and everything below them, are clones.
fn child_graph_guid(parent: &GraphGuid, instance: bool, child: GuidKey) -> GraphGuid {
    match parent {
        GraphGuid::Clone(clone) => {
            let mut path = clone.path.clone();
            path.push(child);
            GraphGuid::Clone(CloneGuid {
                root: clone.root,
                path,
            })
        }
        GraphGuid::Source(id) if instance => GraphGuid::Clone(CloneGuid {
            root: *id,
            path: vec![child],
        }),
        GraphGuid::Source(_) => GraphGuid::Source(child),
    }
}

fn record_unresolved(graph: &mut Graph, expansion: &Expansion<'_>) {
    let unresolved = &expansion.unresolved;
    for (kind, count) in [
        ("unresolved_property", unresolved.properties),
        ("unresolved_derived", unresolved.derived),
        ("unresolved_structural", unresolved.structural),
        ("component_loop", unresolved.loops),
        ("missing_component", unresolved.missing_components),
        ("swap_on_non_instance", unresolved.swaps_on_non_instances),
    ] {
        if count > 0 {
            graph.unresolved.push(Unresolved::Expansion(kind, count));
        }
    }
}
