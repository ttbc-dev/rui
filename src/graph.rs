//! Relate-backed graph store: schema, one-transaction commit and reads.
//!
//! Phase P5 of the sync pipeline (docs/architecture.md). A single Relate
//! transaction carries the domain node/edge revisions, coverage rows, the
//! record-revision ledger and the source-state row (checkpoint included),
//! so the published graph and the stored checkpoint always describe the
//! same export. Every wire-derived value crosses into Cypher as a bound
//! parameter — never interpolated text.
//!
//! Schema:
//! - `(:Record)` — one vertex per stored source record revision. The
//!   ledger for `StoredIndex` and the integrity-conflict checks.
//! - `(:Node:<Kind>)` — one vertex per domain node revision. `id` is the
//!   deterministic local [`NodeId`]; `payload` is the full serialized
//!   [`Node`], so read-back is identity-exact. A tombstone revision keeps
//!   the entity's original kind label, so kind-labeled queries must also
//!   filter `retracted`/`revision_seq` — the read API below does that.
//! - `()-[:<EDGE_KIND> {id}]->()` — one relationship per domain edge
//!   revision, bound to its endpoint revision vertices.
//! - `(:Coverage)` — one vertex per deduplicated coverage row.
//! - `(:SourceState {id: "source"})` — the singleton source-state row.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use relate::{Connection, Database, Value};

use crate::model::{
    Coverage, Edge, EdgeKind, EdgeState, EvidenceBatch, Node, NodeData, NodeId, NodeKind,
    SourceIdentity,
};
use crate::output::RuiError;
use crate::protocol::sha256;
use crate::sync::StoredIndex;

/// The source-state row committed inside the same transaction as the
/// batch (architecture.md P5 item 3). `checkpoint` is opaque: bound to
/// `(installation_id, store_epoch)` and never parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceState {
    pub installation_id: String,
    pub store_epoch: String,
    pub protocol_version: String,
    pub mapping_version: String,
    pub checkpoint: String,
    pub snapshot_seq: u64,
    /// Epoch seconds of the commit's `last_sync`.
    pub last_sync: i64,
    /// `receipts/<receipt_id>/` holding the export's raw pages.
    pub receipt_id: Option<String>,
    pub record_count: u64,
    pub artifact_count: u64,
}

/// Link-record endpoints carried into the ledger so reads can resolve a
/// binding's declared endpoints without replaying receipts. `None` for
/// entity and folded records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordLink {
    pub relation: String,
    pub from_source_id: String,
    pub from_revision: String,
    pub to_source_id: String,
    pub to_revision: String,
    /// `true` when this revision is the link's tombstone: the record
    /// retracts its declared relation rather than asserting it.
    pub tombstone: bool,
}

/// One source record revision as the wire emitted it. The commit's ledger
/// input: domain nodes/edges carry `body_sha256` in their provenance, but
/// folded records (works, invocations, rounds) do not, so the full record
/// list must arrive alongside the [`EvidenceBatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRevision {
    pub source_id: String,
    pub revision: String,
    pub revision_seq: u64,
    pub body_sha256: String,
    /// Set for `link` records: the declared relation and endpoints.
    pub link: Option<RecordLink>,
}

/// Everything one commit publishes: the normalized batch, the wire-level
/// record revisions (for the ledger and conflict checks) and the new
/// source-state row.
pub struct CommitInput<'a> {
    pub batch: &'a EvidenceBatch,
    pub records: &'a [RecordRevision],
    pub source_state: &'a SourceState,
}

/// A stored `:Record` ledger row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerRow {
    pub source_id: String,
    pub revision: String,
    pub revision_seq: u64,
    pub body_sha256: String,
    /// `node` records map to a `:Node` vertex; `link` and `folded` are
    /// non-node records (existence only for endpoint resolution).
    pub role: String,
    /// Set for `node` rows: the domain [`NodeId`] the revision mapped to.
    pub local_id: Option<String>,
}

/// A stored `link` ledger row: the declared relation and endpoints of a
/// link record. Reads use it to attribute bindings (e.g. a
/// `verification_tests_repair` declaration that produced no VALIDATES
/// edge) without replaying raw receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRow {
    pub source_id: String,
    pub revision: String,
    pub revision_seq: u64,
    pub relation: String,
    pub from_source_id: String,
    pub from_revision: String,
    pub to_source_id: String,
    pub to_revision: String,
    /// `true` when this revision is the link's tombstone. A link record
    /// whose latest revision is a tombstone declares no binding — the
    /// retraction is reported, never an "unbound" declaration.
    pub tombstone: bool,
}

/// One currently asserted incident edge together with the exact endpoint
/// revisions it binds. Missing endpoints remain explicit `None` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedIncidentEdge {
    pub edge: Edge,
    pub from: Option<Node>,
    pub to: Option<Node>,
}

/// Outcome of [`GraphStore::resolved_incident_edges_bounded`].
#[derive(Debug)]
pub struct ResolvedIncidentScan {
    /// Fully resolved asserted incident edges — a prefix when cut.
    pub edges: Vec<ResolvedIncidentEdge>,
    /// Rows billed against the caller's scan budget.
    pub rows_inspected: u64,
    /// `true` when the budget cut the scan.
    pub truncated: bool,
    /// Latest committed `link` revision per consulted edge source id —
    /// `None` when the edge's `link` ledger row is absent entirely (a
    /// store inconsistency the caller must surface, not a stale edge to
    /// silently drop).
    pub link_revisions: BTreeMap<String, Option<String>>,
}

/// The graph store rooted at `graph/` under RUI_HOME.
pub struct GraphStore {
    db: Database,
}

impl GraphStore {
    /// Open (creating if absent) the directory store under `graph_dir`.
    /// The store writes only inside this directory — the WAL lives next
    /// to the snapshot.
    ///
    /// Relate takes a writer lock on the directory: only one `GraphStore`
    /// (or writer process) can hold it at a time — a second `open`
    /// reports `busy` (exit 4), matching the home-lock contract. A
    /// "reopen" means dropping the prior handle and opening again, the
    /// same thing a fresh process does.
    pub fn open(graph_dir: &Path) -> Result<Self, RuiError> {
        let uri = graph_dir
            .to_str()
            .ok_or_else(|| RuiError::store("graph path is not valid UTF-8".to_string()))?;
        // relate exposes no typed lock-conflict error kind at the pinned
        // revision, so the busy case is matched on the engine's message —
        // brittle against upstream rewording, mitigated by the git pin.
        let db = Database::open(uri).map_err(|e| {
            if e.to_string().contains("storage locked") {
                RuiError::busy(format!("graph store already open: {e}"))
            } else {
                RuiError::store(format!("open graph store: {e}"))
            }
        })?;
        // Targeted `source_id`/`id` lookups bill a bounded row count, but
        // without an index the engine still scans the whole label — the
        // billed budget stays constant while real query time grows with
        // unrelated ledger history. The index keeps the physical seek
        // proportional to the billed rows. Read-only opens cannot run
        // DDL; the writer open declares it once, and `IF NOT EXISTS`
        // keeps every later open idempotent.
        let mut conn = db.connect().map_err(store_err)?;
        // The DDL below mutates the store, so the version gate runs first:
        // a store written by a newer schema must be refused here — before
        // open touches it — not after indexes have been written into it.
        check_schema_version(&mut conn)?;
        for ddl in [
            "CREATE INDEX IF NOT EXISTS rui_record_source_id FOR (r:Record) ON (r.source_id)",
            "CREATE INDEX IF NOT EXISTS rui_node_source_id FOR (n:Node) ON (n.source_id)",
            "CREATE INDEX IF NOT EXISTS rui_node_id FOR (n:Node) ON (n.id)",
        ] {
            conn.query(ddl).map_err(store_err)?;
        }
        Ok(Self { db })
    }

    /// Open the store read-only (relate `OpenMode::ReadOnly`): loads the
    /// last committed snapshot + WAL and refuses writes. A missing store
    /// is not created.
    ///
    /// At this store layer a read-only handle can sit beside a writable
    /// owner in the same process, as exercised by
    /// `read_only_open_coexists_with_a_relate_writer`. The CLI does not
    /// use that coincidence concurrently: `history` takes the shared
    /// home lock before opening the store, so while `sync` holds the
    /// exclusive home lock `history` is `busy` (exit 4) per the
    /// architecture lock table.
    pub fn open_read_only(graph_dir: &Path) -> Result<Self, RuiError> {
        let uri = graph_dir
            .to_str()
            .ok_or_else(|| RuiError::store("graph path is not valid UTF-8".to_string()))?;
        let db = Database::open_read_only(uri)
            .map_err(|e| RuiError::store(format!("open graph store read-only: {e}")))?;
        Ok(Self { db })
    }

    /// Commit one export: nodes, edges, coverage, the record ledger and
    /// the source-state row in a single transaction. A failure before the
    /// transaction's commit rolls everything back.
    ///
    /// `&mut self` makes the writer exclusive by type: the pre-transaction
    /// conflict reads and the transaction are only atomic under a single
    /// writer, which the home lock plus Relate's own directory writer lock
    /// already guarantee for the one-sync-at-a-time engine.
    ///
    /// The source-state row's `snapshot_seq`/`checkpoint` are committed
    /// exactly as delivered — no monotonicity is enforced; the source is
    /// authoritative for cursor ordering.
    ///
    /// Errors:
    /// - `conflict` (exit 5): a record identity conflicts with stored
    ///   history (same `(source_id, revision)` with a different digest or
    ///   sequence, or a reused `revision_seq` under a different
    ///   revision), or the batch's installation/epoch differs from the
    ///   stored source state — a separate home is required (RM-4/RM-7).
    /// - `schema` (exit 2): the batch and source state disagree on
    ///   `snapshot_seq` or `record_count`, a node/edge id or provenance
    ///   installation/epoch does not match the batch, `records` does not
    ///   cover every node/edge provenance in the batch, disagrees with a
    ///   provenance digest or sequence, or an edge endpoint resolves to
    ///   no stored/emitted node — internal contract violations by the
    ///   caller, not user input, but exit 2 keeps them out of the
    ///   conflict family.
    /// - `store` (exit 4): the engine rejected a write or the commit.
    pub fn commit(&mut self, input: &CommitInput<'_>) -> Result<(), RuiError> {
        self.commit_inner(input, None)
    }

    /// Like [`Self::commit`] but aborts mid-transaction: after
    /// `fail_after` successful write statements a deliberately invalid
    /// statement is run so the transaction must roll back. Test hook for
    /// the abort-path acceptance criterion — never called by production
    /// paths; compiled out of release builds.
    #[doc(hidden)]
    #[cfg(debug_assertions)]
    pub fn commit_fail_at(
        &mut self,
        input: &CommitInput<'_>,
        fail_after: usize,
    ) -> Result<(), RuiError> {
        self.commit_inner(input, Some(fail_after))
    }

    fn commit_inner(
        &mut self,
        input: &CommitInput<'_>,
        fail_after: Option<usize>,
    ) -> Result<(), RuiError> {
        let stored = self.source_state()?;
        check_source_identity(input, &stored)?;
        let ledger = self.ledger_rows()?;
        check_input_consistency(input, &ledger)?;
        let planned = planned_records(input);
        check_conflicts(input, &ledger, &planned)?;

        let mut conn = self.connect()?;
        conn.begin().map_err(store_err)?;
        let result = self.write_batch(&mut conn, input, &planned, fail_after);
        match result.and_then(|()| conn.commit().map_err(store_err).map(|_| ())) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = conn.rollback();
                Err(e)
            }
        }
    }

    fn write_batch(
        &self,
        conn: &mut Connection,
        input: &CommitInput<'_>,
        planned: &[PlannedRecord],
        fail_after: Option<usize>,
    ) -> Result<(), RuiError> {
        let mut statements = 0usize;
        let mut run = |conn: &mut Connection, cypher: &str, rows: Vec<Value>| {
            run_rows(conn, cypher, rows, &mut statements, fail_after)
        };

        run(
            conn,
            "UNWIND $rows AS row MERGE (r:Record {key: row.key}) SET r += row.props",
            record_rows(planned),
        )?;
        for kind in NODE_KINDS {
            let cypher = format!(
                "UNWIND $rows AS row MERGE (n:Node:{} {{id: row.key}}) SET n += row.props",
                node_label(kind)
            );
            run(conn, &cypher, node_rows(input.batch, kind))?;
        }
        for kind in EDGE_KINDS {
            let cypher = format!(
                "UNWIND $rows AS row MATCH (a:Node {{id: row.from_id}}), (b:Node {{id: row.to_id}}) \
                 MERGE (a)-[e:{} {{id: row.id}}]->(b) SET e += row.props",
                rel_type(kind)
            );
            run(conn, &cypher, edge_rows(input.batch, kind))?;
        }
        // Every edge row must have landed: a `MATCH` that finds no
        // endpoint silently drops the row rather than erroring, so count
        // what the transaction actually contains against what the batch
        // asked for — the checkpoint must never advance on a graph that
        // is missing edges.
        if !input.batch.edges.is_empty() {
            let mut params = BTreeMap::new();
            params.insert(
                "ids".to_string(),
                Value::List(Arc::new(
                    input
                        .batch
                        .edges
                        .iter()
                        .map(|e| v_str(e.id.as_str()))
                        .collect(),
                )),
            );
            let result = conn
                .query_with_params(
                    "UNWIND $ids AS eid OPTIONAL MATCH ()-[e {id: eid}]->() RETURN count(e)",
                    params,
                )
                .map_err(store_err)?;
            let found = match result.rows.first().and_then(|row| row.first()) {
                Some(Value::Int(n)) => *n as u64,
                _ => 0,
            };
            if found != input.batch.edges.len() as u64 {
                return Err(RuiError::store(format!(
                    "edge commit landed {found} of {} edges — rolling back",
                    input.batch.edges.len()
                )));
            }
        }
        run(
            conn,
            "UNWIND $rows AS row MERGE (c:Coverage {key: row.key}) SET c += row.props",
            coverage_rows(input.batch),
        )?;
        drop(run);
        let mut params = BTreeMap::new();
        params.insert("props".to_string(), source_state_props(input.source_state));
        conn.query_with_params(
            "MERGE (s:SourceState {id: 'source'}) SET s += $props",
            params,
        )
        .map_err(store_err)?;
        statements += 1;
        inject_fail(conn, statements, fail_after)
    }

    /// All stored record revisions — the raw material for
    /// [`Self::stored_index`] and the integrity-conflict checks.
    pub fn ledger_rows(&self) -> Result<Vec<LedgerRow>, RuiError> {
        let mut conn = self.connect()?;
        let result = conn
            .query("MATCH (r:Record) RETURN r.source_id, r.revision, r.revision_seq, r.body_sha256, r.role, r.local_id")
            .map_err(store_err)?;
        result.rows.iter().map(|row| read_ledger_row(row)).collect()
    }

    /// The greatest stored revision of one record. The source-id lookup is
    /// targeted, so unrelated ledger growth does not enter an `explain`
    /// scan budget.
    pub fn latest_record(&self, source_id: &str) -> Result<Option<LedgerRow>, RuiError> {
        let mut conn = self.connect()?;
        let mut params = BTreeMap::new();
        params.insert("sid".to_string(), v_str(source_id));
        let result = conn
            .query_with_params(
                "MATCH (r:Record {source_id: $sid}) \
                 RETURN r.source_id, r.revision, r.revision_seq, r.body_sha256, r.role, r.local_id \
                 ORDER BY r.revision_seq DESC LIMIT 1",
                params,
            )
            .map_err(store_err)?;
        result
            .rows
            .first()
            .map(|row| read_ledger_row(row))
            .transpose()
    }

    /// Whether one exact record revision is committed. `explain` uses this
    /// to distinguish an older committed revision gap from a gap that can
    /// still hide the current answer, without loading the whole ledger.
    pub fn record_revision_exists(
        &self,
        source_id: &str,
        revision: &str,
    ) -> Result<bool, RuiError> {
        let mut conn = self.connect()?;
        let mut params = BTreeMap::new();
        params.insert("sid".to_string(), v_str(source_id));
        params.insert("rev".to_string(), v_str(revision));
        let result = conn
            .query_with_params(
                "MATCH (r:Record {source_id: $sid, revision: $rev}) RETURN r.revision_seq LIMIT 1",
                params,
            )
            .map_err(store_err)?;
        Ok(!result.rows.is_empty())
    }

    /// The `StoredIndex` normalize consumes in P4: node identities mapped
    /// to their local [`NodeId`], every other held revision as existence
    /// only.
    pub fn stored_index(&self) -> Result<StoredIndex, RuiError> {
        let mut nodes = BTreeMap::new();
        let mut non_nodes = std::collections::BTreeSet::new();
        for row in self.ledger_rows()? {
            let key = (row.source_id.clone(), row.revision.clone());
            match (row.role.as_str(), row.local_id) {
                ("node", Some(id)) => {
                    nodes.insert(key, NodeId(id));
                }
                _ => {
                    non_nodes.insert(key);
                }
            }
        }
        Ok(StoredIndex { nodes, non_nodes })
    }

    /// `true` when committing `input` would publish nothing the store
    /// does not already hold: every planned record revision is stored
    /// with an identical digest, sequence and node/link mapping, every
    /// batch node and edge id exists, and every coverage row is
    /// present. `source_state` is excluded — its checkpoint and
    /// timestamps always advance. Sync reads this before commit to
    /// report the RM-21 idempotent case; a `false` here does not imply
    /// the commit will succeed (conflicts still surface inside
    /// [`Self::commit`]).
    pub fn holds_all(&self, input: &CommitInput<'_>) -> Result<bool, RuiError> {
        let ledger = self.ledger_rows()?;
        let planned = planned_records(input);
        let mut stored: HashMap<(&str, &str), &LedgerRow> = HashMap::new();
        for row in &ledger {
            stored.insert((row.source_id.as_str(), row.revision.as_str()), row);
        }
        for p in &planned {
            match stored.get(&(p.source_id.as_str(), p.revision.as_str())) {
                Some(prev)
                    if prev.revision_seq == p.revision_seq
                        && prev.body_sha256 == p.body_sha256
                        && prev.role == p.role
                        && prev.local_id == p.local_id => {}
                _ => return Ok(false),
            }
        }
        let node_ids: HashSet<&str> = ledger
            .iter()
            .filter(|r| r.role == "node")
            .filter_map(|r| r.local_id.as_deref())
            .collect();
        if input
            .batch
            .nodes
            .iter()
            .any(|n| !node_ids.contains(n.id.as_str()))
        {
            return Ok(false);
        }
        let edge_ids = self.stored_edge_ids()?;
        if input
            .batch
            .edges
            .iter()
            .any(|e| !edge_ids.contains(e.id.as_str()))
        {
            return Ok(false);
        }
        let coverage_keys = self.stored_coverage_keys()?;
        if input
            .batch
            .coverage
            .iter()
            .any(|c| !coverage_keys.contains(&coverage_key(c)))
        {
            return Ok(false);
        }
        Ok(true)
    }

    /// Edge ids currently committed — [`Self::holds_all`]'s edge check.
    fn stored_edge_ids(&self) -> Result<HashSet<String>, RuiError> {
        let mut conn = self.connect()?;
        let result = conn
            .query("MATCH ()-[e]->() RETURN e.id")
            .map_err(store_err)?;
        result
            .rows
            .iter()
            .map(|row| prop_str(&row[0], "edge.id"))
            .collect()
    }

    /// Coverage row keys currently committed — [`Self::holds_all`]'s
    /// coverage check.
    fn stored_coverage_keys(&self) -> Result<HashSet<String>, RuiError> {
        let mut conn = self.connect()?;
        let result = conn
            .query("MATCH (c:Coverage) RETURN c.key")
            .map_err(store_err)?;
        result
            .rows
            .iter()
            .map(|row| prop_str(&row[0], "coverage.key"))
            .collect()
    }

    /// The committed source-state row — `None` before the first sync.
    pub fn source_state(&self) -> Result<Option<SourceState>, RuiError> {
        let mut conn = self.connect()?;
        let result = conn
            .query("MATCH (s:SourceState {id: 'source'}) RETURN s")
            .map_err(store_err)?;
        match result.rows.first().and_then(|row| row.first()) {
            Some(Value::Node(n)) => Ok(Some(read_source_state(&n.properties)?)),
            Some(_) => Err(RuiError::store("source-state row has an unexpected shape")),
            None => Ok(None),
        }
    }

    /// The current revision of a record's domain node: the vertex with
    /// the greatest `revision_seq`. A tombstone current revision retracts
    /// the record — this returns `None` as if absent (prior revisions
    /// stay retrievable via [`Self::node_revision`]).
    pub fn current_node(&self, source_id: &str) -> Result<Option<Node>, RuiError> {
        let mut conn = self.connect()?;
        let mut params = BTreeMap::new();
        params.insert("sid".to_string(), v_str(source_id));
        let result = conn
            .query_with_params(
                "MATCH (n:Node {source_id: $sid}) RETURN n.payload, n.retracted \
                 ORDER BY n.revision_seq DESC LIMIT 1",
                params,
            )
            .map_err(store_err)?;
        let Some(row) = result.rows.first() else {
            return Ok(None);
        };
        match &row[1] {
            Value::Bool(true) => Ok(None),
            _ => Ok(Some(read_payload(&row[0])?)),
        }
    }

    /// A specific stored revision of a record's domain node — history
    /// stays retrievable after later revisions (including tombstones).
    pub fn node_revision(&self, source_id: &str, revision: &str) -> Result<Option<Node>, RuiError> {
        let mut conn = self.connect()?;
        let mut params = BTreeMap::new();
        params.insert("sid".to_string(), v_str(source_id));
        params.insert("rev".to_string(), v_str(revision));
        let result = conn
            .query_with_params(
                "MATCH (n:Node {source_id: $sid, revision: $rev}) RETURN n.payload",
                params,
            )
            .map_err(store_err)?;
        match result.rows.first().and_then(|row| row.first()) {
            Some(v) => Ok(Some(read_payload(v)?)),
            None => Ok(None),
        }
    }

    /// The record's latest node revision by `revision_seq`, including a
    /// tombstone ([`NodeData::Retracted`]) — unlike [`Self::current_node`],
    /// which reports a retracted record as absent. `explain` needs the
    /// retraction itself, not a hidden absence.
    pub fn latest_node(&self, source_id: &str) -> Result<Option<Node>, RuiError> {
        let mut conn = self.connect()?;
        let mut params = BTreeMap::new();
        params.insert("sid".to_string(), v_str(source_id));
        let result = conn
            .query_with_params(
                "MATCH (n:Node {source_id: $sid}) RETURN n.payload \
                 ORDER BY n.revision_seq DESC LIMIT 1",
                params,
            )
            .map_err(store_err)?;
        match result.rows.first().and_then(|row| row.first()) {
            Some(v) => Ok(Some(read_payload(v)?)),
            None => Ok(None),
        }
    }

    /// One stored edge by its deterministic [`EdgeId`].
    pub fn edge(&self, edge_id: &str) -> Result<Option<Edge>, RuiError> {
        let mut conn = self.connect()?;
        let mut params = BTreeMap::new();
        params.insert("id".to_string(), v_str(edge_id));
        let result = conn
            .query_with_params("MATCH ()-[e {id: $id}]->() RETURN e.payload", params)
            .map_err(store_err)?;
        match result.rows.first().and_then(|row| row.first()) {
            Some(v) => Ok(Some(read_payload(v)?)),
            None => Ok(None),
        }
    }

    /// All edges one link record revision emitted — a link can fan out
    /// (a work-level relation binds every run of that work), so the read
    /// is a set, not a single edge.
    pub fn edge_revisions(&self, source_id: &str, revision: &str) -> Result<Vec<Edge>, RuiError> {
        let mut conn = self.connect()?;
        let mut params = BTreeMap::new();
        params.insert("sid".to_string(), v_str(source_id));
        params.insert("rev".to_string(), v_str(revision));
        let result = conn
            .query_with_params(
                "MATCH ()-[e {source_id: $sid, revision: $rev}]->() RETURN e.payload",
                params,
            )
            .map_err(store_err)?;
        result
            .rows
            .iter()
            .map(|row| read_payload(&row[0]))
            .collect()
    }

    /// The edges a link's current revision emits: the asserted edges whose
    /// provenance `revision_seq` equals the current revision.
    ///
    /// The current revision is selected from the committed record ledger
    /// (the greatest `revision_seq` for `source_id`), never from the
    /// stored edge set. A current revision that emitted no edge — a
    /// gap-covered endpoint or an unplaceable stored-only container, both
    /// of which normalize records in the ledger but emits no edge for —
    /// therefore reads as empty, never as the previous revision's edges.
    /// A link tombstone likewise reads as empty while its asserted
    /// revisions stay retrievable through [`Self::edge_revisions`], which
    /// relies on normalize's rule that a link tombstone revision emits
    /// `EdgeState::Retracted` edges for what it retracts. When the ledger
    /// holds no row for `source_id` the current revision is unknown and
    /// the read is empty. The second tuple element counts ledger rows
    /// scanned.
    pub fn current_edges(&self, source_id: &str) -> Result<(Vec<Edge>, u64), RuiError> {
        let mut conn = self.connect()?;
        let mut params = BTreeMap::new();
        params.insert("sid".to_string(), v_str(source_id));
        let ledger = conn
            .query_with_params(
                "MATCH (r:Record {source_id: $sid}) RETURN r.revision_seq",
                params.clone(),
            )
            .map_err(store_err)?;
        let scanned = ledger.rows.len() as u64;
        let mut top: Option<u64> = None;
        for row in &ledger.rows {
            let seq = prop_u64(&row[0], "record.revision_seq")?;
            top = Some(top.map_or(seq, |t| t.max(seq)));
        }
        let Some(top) = top else {
            return Ok((Vec::new(), scanned));
        };
        let result = conn
            .query_with_params(
                "MATCH ()-[e {source_id: $sid}]->() RETURN e.payload",
                params,
            )
            .map_err(store_err)?;
        let mut edges = Vec::new();
        for row in &result.rows {
            let edge: Edge = read_payload(&row[0])?;
            if edge.provenance.identity.revision_seq == top
                && matches!(edge.state, EdgeState::Asserted)
            {
                edges.push(edge);
            }
        }
        Ok((edges, scanned))
    }

    /// All committed coverage rows.
    pub fn coverage(&self) -> Result<Vec<Coverage>, RuiError> {
        Ok(self.coverage_impl(None)?.0)
    }

    /// Coverage rows bounded by `max_rows` (the remaining `history`
    /// scan budget). Returns the rows actually inspected and whether
    /// more rows exist beyond the budget; the query carries a Cypher
    /// `LIMIT` so the store never materializes the whole set.
    pub fn coverage_bounded(&self, max_rows: u64) -> Result<(Vec<Coverage>, u64, bool), RuiError> {
        self.coverage_impl(Some(max_rows))
    }

    fn coverage_impl(&self, max_rows: Option<u64>) -> Result<(Vec<Coverage>, u64, bool), RuiError> {
        if max_rows == Some(0) {
            return Ok((Vec::new(), 0, true));
        }
        let mut cypher = "MATCH (c:Coverage) RETURN c.payload ORDER BY c.key".to_string();
        if let Some(max_rows) = max_rows {
            cypher.push_str(&format!(" LIMIT {}", sentinel_limit(max_rows)));
        }
        let mut conn = self.connect()?;
        let result = conn.query(&cypher).map_err(store_err)?;
        let keep = max_rows
            .map(|n| n as usize)
            .unwrap_or(result.rows.len())
            .min(result.rows.len());
        let truncated = result.rows.len() > keep;
        let rows = &result.rows[..keep];
        let coverage = rows
            .iter()
            .map(|row| read_payload(&row[0]))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((coverage, keep as u64, truncated))
    }

    /// Edge count across all revisions — idempotency and rollback checks.
    pub fn edge_count(&self) -> Result<u64, RuiError> {
        let mut conn = self.connect()?;
        let result = conn
            .query("MATCH ()-[e]->() RETURN count(e)")
            .map_err(store_err)?;
        result
            .rows
            .first()
            .and_then(|row| row.first())
            .map(|v| prop_u64(v, "edge count"))
            .unwrap_or(Ok(0))
    }

    /// All current nodes of one kind: the max-`revision_seq` payload per
    /// `source_id`, with retracted revisions excluded — same selection
    /// rule as [`Self::current_node`], collected in one query for
    /// read-side enumeration. Sorted by `source_id` for determinism.
    pub fn current_nodes(&self, kind: NodeKind) -> Result<Vec<Node>, RuiError> {
        Ok(self.current_nodes_impl(kind, None)?.0)
    }

    /// The current nodes of one kind, bounded by `max_rows` raw node
    /// revisions. Ordering by `(source_id, revision_seq DESC)` makes the
    /// returned prefix sound: every source's current revision appears
    /// before its older revisions, so a cut can only omit whole later
    /// sources, never promote a stale revision. Returns the rows actually
    /// inspected and whether the cap cut the scan.
    pub fn current_nodes_bounded(
        &self,
        kind: NodeKind,
        max_rows: u64,
    ) -> Result<(Vec<Node>, u64, bool), RuiError> {
        self.current_nodes_impl(kind, Some(max_rows))
    }

    fn current_nodes_impl(
        &self,
        kind: NodeKind,
        max_rows: Option<u64>,
    ) -> Result<(Vec<Node>, u64, bool), RuiError> {
        if max_rows == Some(0) {
            return Ok((Vec::new(), 0, true));
        }
        let mut cypher = format!(
            "MATCH (n:Node:{}) RETURN n.payload, n.source_id, n.revision_seq, n.retracted \
             ORDER BY n.source_id, n.revision_seq DESC",
            node_label(kind)
        );
        if let Some(max_rows) = max_rows {
            cypher.push_str(&format!(" LIMIT {}", sentinel_limit(max_rows)));
        }
        let mut conn = self.connect()?;
        let result = conn.query(&cypher).map_err(store_err)?;
        let keep = max_rows
            .map(|n| n as usize)
            .unwrap_or(result.rows.len())
            .min(result.rows.len());
        let truncated = result.rows.len() > keep;
        let rows = &result.rows[..keep];
        let mut inspected = keep as u64;
        let mut latest: HashMap<String, (u64, &Value, bool)> = HashMap::new();
        for row in rows {
            let sid = prop_str(&row[1], "node.source_id")?;
            let seq = prop_u64(&row[2], "node.revision_seq")?;
            let retracted = matches!(row.get(3), Some(Value::Bool(true)));
            match latest.entry(sid) {
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    if seq > e.get().0 {
                        e.insert((seq, &row[0], retracted));
                    }
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert((seq, &row[0], retracted));
                }
            }
        }
        // The current revision of a record is its max `revision_seq`
        // across ALL kinds — the kind-labeled scan above only sees this
        // kind's revisions, so a newer revision stored under another
        // kind's label would leave a stale winner. Verify each
        // candidate's kind-max sequence against the global max for its
        // source_id: one aggregated row per candidate.
        if !latest.is_empty() {
            let mut params = BTreeMap::new();
            params.insert(
                "sids".to_string(),
                Value::List(Arc::new(
                    latest.keys().map(|s| v_str(s.as_str())).collect::<Vec<_>>(),
                )),
            );
            let result = conn
                .query_with_params(
                    "UNWIND $sids AS sid MATCH (n:Node {source_id: sid}) \
                     RETURN n.source_id, max(n.revision_seq) AS max_seq",
                    params,
                )
                .map_err(store_err)?;
            inspected = inspected.saturating_add(result.rows.len() as u64);
            let mut global_max: HashMap<String, u64> = HashMap::new();
            for row in &result.rows {
                global_max.insert(
                    prop_str(&row[0], "node.source_id")?,
                    prop_u64(&row[1], "node.max_seq")?,
                );
            }
            latest.retain(|sid, (seq, _, _)| global_max.get(sid).is_some_and(|m| m == seq));
        }
        let mut nodes = Vec::new();
        for (_, (_, payload, retracted)) in latest {
            if !retracted {
                nodes.push(read_payload::<Node>(payload)?);
            }
        }
        nodes.sort_by(|a, b| {
            a.provenance
                .identity
                .source_id
                .as_str()
                .cmp(b.provenance.identity.source_id.as_str())
        });
        Ok((nodes, inspected, truncated))
    }

    /// All asserted edges of one kind: the edges each link record's
    /// *latest ledger revision* emitted (one link revision can emit
    /// several edges of the same kind — they share the record id and
    /// revision, so all are kept), filtered to [`EdgeState::Asserted`].
    /// An older revision's edge is dropped when a newer revision exists
    /// — whether the newer revision is an assert, a tombstone that
    /// emitted `Retracted` edges, or a revision that emitted none (a
    /// gap-covered endpoint or a withheld binding): only the current
    /// revision asserts. Edges bind the endpoint revision vertices they
    /// were written against; use [`Self::node_at`] to resolve them. The
    /// second tuple element counts edge rows plus ledger lookups actually
    /// inspected.
    pub fn asserted_edges(&self, kind: EdgeKind) -> Result<(Vec<Edge>, u64), RuiError> {
        let (edges, inspected, _) = self.asserted_edges_impl(kind, None)?;
        Ok((edges, inspected))
    }

    /// Asserted edges of one kind bounded by `max_rows` inspected rows.
    /// Only the distinct link `source_id`s of the returned edge rows are
    /// resolved against the ledger; an unrelated link revision costs
    /// nothing. Returns the rows actually inspected and whether the cap
    /// cut the scan (or left an edge's current-revision status unresolved).
    pub fn asserted_edges_bounded(
        &self,
        kind: EdgeKind,
        max_rows: u64,
    ) -> Result<(Vec<Edge>, u64, bool), RuiError> {
        self.asserted_edges_impl(kind, Some(max_rows))
    }

    fn asserted_edges_impl(
        &self,
        kind: EdgeKind,
        max_rows: Option<u64>,
    ) -> Result<(Vec<Edge>, u64, bool), RuiError> {
        if max_rows == Some(0) {
            return Ok((Vec::new(), 0, true));
        }
        let mut cypher = format!(
            "MATCH ()-[e:{}]->() RETURN e.payload, e.source_id, e.revision_seq \
             ORDER BY e.source_id, e.revision_seq DESC, e.id",
            rel_type(kind)
        );
        if let Some(max_rows) = max_rows {
            cypher.push_str(&format!(" LIMIT {}", sentinel_limit(max_rows)));
        }
        let mut conn = self.connect()?;
        let result = conn.query(&cypher).map_err(store_err)?;
        let keep = max_rows
            .map(|n| n as usize)
            .unwrap_or(result.rows.len())
            .min(result.rows.len());
        let mut truncated = result.rows.len() > keep;
        let rows = &result.rows[..keep];
        let mut inspected = keep as u64;

        // Resolve current-revision status only for the distinct link
        // records these edge rows belong to. The ledger is an index
        // lookup per record; charging the whole store's link revisions
        // would let unrelated history starve the scan.
        let mut sids: BTreeSet<String> = BTreeSet::new();
        for row in rows {
            sids.insert(prop_str(&row[1], "edge.source_id")?);
        }
        let sids: Vec<String> = sids.into_iter().collect();
        let mut latest: HashMap<String, u64> = HashMap::new();
        for sid in &sids {
            if max_rows.is_some_and(|max| inspected >= max) {
                // No budget left to establish this record's current
                // revision: its edges are dropped and the scan is cut.
                truncated = true;
                break;
            }
            let mut params = BTreeMap::new();
            params.insert("sid".to_string(), v_str(sid));
            let ledger = conn
                .query_with_params(
                    "MATCH (r:Record {role: \"link\", source_id: $sid}) \
                     RETURN r.revision_seq ORDER BY r.revision_seq DESC LIMIT 1",
                    params,
                )
                .map_err(store_err)?;
            inspected += 1;
            if let Some(row) = ledger.rows.first() {
                latest.insert(sid.clone(), prop_u64(&row[0], "record.revision_seq")?);
            }
        }

        let mut edges = Vec::new();
        for row in rows {
            let sid = prop_str(&row[1], "edge.source_id")?;
            let seq = prop_u64(&row[2], "edge.revision_seq")?;
            if latest.get(sid.as_str()) != Some(&seq) {
                continue;
            }
            let edge: Edge = read_payload(&row[0])?;
            if matches!(edge.state, EdgeState::Asserted) {
                edges.push(edge);
            }
        }
        edges.sort_by(|a, b| {
            let pa = &a.provenance.identity;
            let pb = &b.provenance.identity;
            pa.source_id
                .as_str()
                .cmp(pb.source_id.as_str())
                .then(a.id.as_str().cmp(b.id.as_str()))
        });
        Ok((edges, inspected, truncated))
    }

    /// Currently asserted edges incident to a record, resolved together
    /// with their exact endpoint revisions under one row budget.
    ///
    /// Candidate edges are paged deterministically by
    /// `(edge.source_id, edge.revision_seq DESC, edge.id)`. Each distinct
    /// link source id is checked against its latest ledger revision with a
    /// targeted lookup; every issued lookup bills one row whether it hits
    /// or not. Endpoint revisions are memoized for the call, so a shared
    /// endpoint costs one lookup no matter the fan-out. Candidate rows and
    /// targeted lookups consume the budget; unrelated ledger records
    /// consume nothing. When the budget cuts the scan, the returned prefix
    /// is incomplete and `truncated` is `true`.
    ///
    /// `link_revisions` reports, for each candidate link source id
    /// consulted, its latest committed ledger revision — or `None` when
    /// the edge's `link` record row is absent entirely (a store
    /// inconsistency the caller must surface, not a stale edge to
    /// silently drop).
    pub fn resolved_incident_edges_bounded(
        &self,
        source_id: &str,
        max_rows: u64,
    ) -> Result<ResolvedIncidentScan, RuiError> {
        const PAGE_SIZE: u64 = 64;
        // No special-casing `max_rows == 0`: the loop's `remaining == 0`
        // probe still distinguishes "no incident edges" (complete) from
        // "edges exist but the budget never let us look" (cut).
        let mut conn = self.connect()?;
        let mut params = BTreeMap::new();
        params.insert("sid".to_string(), v_str(source_id));
        let mut latest: HashMap<String, Option<(u64, String)>> = HashMap::new();
        let mut endpoints: HashMap<NodeId, Option<Node>> = HashMap::new();
        let mut edges = Vec::new();
        let mut inspected = 0u64;
        let mut truncated = false;
        let mut offset = 0u64;

        loop {
            let remaining = max_rows.saturating_sub(inspected);
            if remaining == 0 {
                // An exact budget fit is not proof of truncation: probe
                // for one candidate past the consumed prefix, the same
                // `LIMIT max+1` sentinel the sibling scans use.
                let probe = conn
                    .query_with_params(
                        &format!(
                            "MATCH (a)-[e]->(b) \
                             WHERE a.source_id = $sid OR b.source_id = $sid OR e.source_id = $sid \
                             RETURN e.id SKIP {offset} LIMIT 1"
                        ),
                        params.clone(),
                    )
                    .map_err(store_err)?;
                truncated = !probe.rows.is_empty();
                break;
            }
            // Reserve the worst case for one candidate row, one targeted
            // ledger row, and two endpoint rows. Small tails still probe
            // one candidate so an exact end-of-scan is not guessed.
            let page_size = if remaining >= 4 {
                PAGE_SIZE.min(remaining / 4)
            } else {
                1
            };
            let cypher = format!(
                "MATCH (a)-[e]->(b) \
                 WHERE a.source_id = $sid OR b.source_id = $sid OR e.source_id = $sid \
                 RETURN e.payload, e.source_id, e.revision_seq \
                 ORDER BY e.source_id, e.revision_seq DESC, e.id \
                 SKIP {offset} LIMIT {page_size}"
            );
            let result = conn
                .query_with_params(&cypher, params.clone())
                .map_err(store_err)?;
            if result.rows.is_empty() {
                break;
            }
            let page_len = result.rows.len() as u64;
            let mut processed = 0u64;

            for row in &result.rows {
                if inspected >= max_rows {
                    truncated = true;
                    break;
                }
                inspected = inspected.saturating_add(1);
                processed += 1;
                let sid = prop_str(&row[1], "edge.source_id")?;
                let seq = prop_u64(&row[2], "edge.revision_seq")?;
                let current = if let Some(current) = latest.get(&sid) {
                    current.clone()
                } else {
                    if inspected >= max_rows {
                        truncated = true;
                        break;
                    }
                    let current = latest_link_revision(&mut conn, &sid)?;
                    inspected = inspected.saturating_add(1);
                    latest.insert(sid, current.clone());
                    current
                };
                match current {
                    Some((latest_seq, _)) if latest_seq == seq => {}
                    // Stale edge or edge whose link record row is absent;
                    // both drop from the answer, and the map entry
                    // distinguishes them for the caller.
                    _ => continue,
                }
                let edge: Edge = read_payload(&row[0])?;
                if !matches!(edge.state, EdgeState::Asserted) {
                    continue;
                }
                // Endpoint rows bill per lookup issued; memoized hits
                // cost nothing, so an edge binding already-resolved
                // vertices survives a tight budget.
                let needed = (!endpoints.contains_key(&edge.from)) as u64
                    + (!endpoints.contains_key(&edge.to)) as u64;
                if max_rows.saturating_sub(inspected) < needed {
                    truncated = true;
                    break;
                }
                for id in [&edge.from, &edge.to] {
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        endpoints.entry(id.clone())
                    {
                        let node = Self::node_at_with_conn(&mut conn, id)?;
                        inspected = inspected.saturating_add(1);
                        entry.insert(node);
                    }
                }
                let from = endpoints[&edge.from].clone();
                let to = endpoints[&edge.to].clone();
                edges.push(ResolvedIncidentEdge { edge, from, to });
            }

            // Fetched rows the budget left unprocessed were still read
            // from the store — they count against the observed total.
            if truncated {
                inspected = inspected.saturating_add(page_len - processed);
            }
            offset = offset.saturating_add(page_len);
            if truncated || page_len < page_size {
                break;
            }
        }

        edges.sort_by(|a, b| a.edge.id.as_str().cmp(b.edge.id.as_str()));
        let link_revisions = latest
            .into_iter()
            .map(|(sid, current)| (sid, current.map(|(_, revision)| revision)))
            .collect();
        Ok(ResolvedIncidentScan {
            edges,
            rows_inspected: inspected,
            truncated,
            link_revisions,
        })
    }

    /// The node revision stored at a specific vertex id — edges carry
    /// vertex ids in `from`/`to`, so this resolves an edge endpoint to
    /// the revision the edge was written against (which may not be the
    /// record's current revision).
    pub fn node_at(&self, id: &NodeId) -> Result<Option<Node>, RuiError> {
        let mut conn = self.connect()?;
        Self::node_at_with_conn(&mut conn, id)
    }

    fn node_at_with_conn(conn: &mut Connection, id: &NodeId) -> Result<Option<Node>, RuiError> {
        let mut params = BTreeMap::new();
        params.insert("id".to_string(), v_str(id.as_str()));
        let result = conn
            .query_with_params("MATCH (n:Node {id: $id}) RETURN n.payload LIMIT 1", params)
            .map_err(store_err)?;
        match result.rows.first() {
            Some(row) => Ok(Some(read_payload(&row[0])?)),
            None => Ok(None),
        }
    }

    /// `link` ledger rows for one relation — the declared endpoints of
    /// binding records, all revisions including tombstones. Reads
    /// attribute bindings a link revision declared, including ones that
    /// produced no edge (an unbound `verification_tests_repair`).
    /// `relation` is interpolated as a literal since relate binds params
    /// only to values; the charset guard confines callers to
    /// identifier-shaped names.
    pub fn link_rows(&self, relation: &str) -> Result<Vec<LinkRow>, RuiError> {
        Ok(self.link_rows_impl(relation, None)?.0)
    }

    /// `link` ledger rows for one relation bounded by `max_rows`, with
    /// order `(source_id, revision_seq DESC)` so a cut keeps each
    /// included record's latest revision first. Returns the rows
    /// actually inspected and whether the cap cut the scan.
    pub fn link_rows_bounded(
        &self,
        relation: &str,
        max_rows: u64,
    ) -> Result<(Vec<LinkRow>, u64, bool), RuiError> {
        self.link_rows_impl(relation, Some(max_rows))
    }

    fn link_rows_impl(
        &self,
        relation: &str,
        max_rows: Option<u64>,
    ) -> Result<(Vec<LinkRow>, u64, bool), RuiError> {
        if !relation
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(RuiError::usage(format!(
                "invalid link relation name `{relation}`"
            )));
        }
        if max_rows == Some(0) {
            return Ok((Vec::new(), 0, true));
        }
        let mut cypher = format!(
            "MATCH (r:Record {{role: \"link\", relation: \"{relation}\"}}) \
             RETURN r.source_id, r.revision, r.revision_seq, r.from_sid, r.from_rev, \
             r.to_sid, r.to_rev, r.tombstone \
             ORDER BY r.source_id, r.revision_seq DESC"
        );
        if let Some(max_rows) = max_rows {
            cypher.push_str(&format!(" LIMIT {}", sentinel_limit(max_rows)));
        }
        let mut conn = self.connect()?;
        let result = conn.query(&cypher).map_err(store_err)?;
        let keep = max_rows
            .map(|n| n as usize)
            .unwrap_or(result.rows.len())
            .min(result.rows.len());
        let truncated = result.rows.len() > keep;
        let rows = &result.rows[..keep];
        let links = rows
            .iter()
            .map(|row| {
                Ok(LinkRow {
                    source_id: prop_str(&row[0], "record.source_id")?,
                    revision: prop_str(&row[1], "record.revision")?,
                    revision_seq: prop_u64(&row[2], "record.revision_seq")?,
                    relation: relation.to_string(),
                    from_source_id: prop_str(&row[3], "record.from_sid")?,
                    from_revision: prop_str(&row[4], "record.from_rev")?,
                    to_source_id: prop_str(&row[5], "record.to_sid")?,
                    to_revision: prop_str(&row[6], "record.to_rev")?,
                    tombstone: matches!(row.get(7), Some(Value::Bool(true))),
                })
            })
            .collect::<Result<Vec<_>, RuiError>>()?;
        Ok((links, keep as u64, truncated))
    }

    fn connect(&self) -> Result<Connection, RuiError> {
        let mut conn = self.db.connect().map_err(store_err)?;
        check_schema_version(&mut conn)?;
        Ok(conn)
    }
}

fn read_ledger_row(row: &[Value]) -> Result<LedgerRow, RuiError> {
    Ok(LedgerRow {
        source_id: prop_str(&row[0], "record.source_id")?,
        revision: prop_str(&row[1], "record.revision")?,
        revision_seq: prop_u64(&row[2], "record.revision_seq")?,
        body_sha256: prop_str(&row[3], "record.body_sha256")?,
        role: prop_str(&row[4], "record.role")?,
        local_id: prop_opt_str(&row[5], "record.local_id")?,
    })
}

/// The persisted schema version gates every call, not only
/// `source_state`: payload shapes and the vertex/relationship layout
/// evolve together, so a store written by a newer schema must be refused
/// before any row is decoded — whichever constructor opened the handle.
fn check_schema_version(conn: &mut Connection) -> Result<(), RuiError> {
    let result = conn
        .query("MATCH (s:SourceState {id: 'source'}) RETURN s.schema_version")
        .map_err(store_err)?;
    for row in &result.rows {
        check_schema_version_value(row.first().unwrap_or(&Value::Null))?;
    }
    Ok(())
}

fn store_err(e: relate::Error) -> RuiError {
    RuiError::store(format!("graph store: {e}"))
}

/// One `UNWIND $rows` write statement, skipped when the row list is
/// empty. `statements` counts executed writes for `fail_after` injection.
fn run_rows(
    conn: &mut Connection,
    cypher: &str,
    rows: Vec<Value>,
    statements: &mut usize,
    fail_after: Option<usize>,
) -> Result<(), RuiError> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut params = BTreeMap::new();
    params.insert("rows".to_string(), Value::List(Arc::new(rows)));
    conn.query_with_params(cypher, params).map_err(store_err)?;
    *statements += 1;
    inject_fail(conn, *statements, fail_after)
}

/// The test hook's injection point: after `fail_after` successful write
/// statements a deliberately invalid statement fails the transaction so
/// every staged write must roll back (`done` reaches `fail_after` right
/// after that statement runs).
fn inject_fail(
    conn: &mut Connection,
    done: usize,
    fail_after: Option<usize>,
) -> Result<(), RuiError> {
    if fail_after.is_some_and(|n| done >= n) {
        conn.query("THIS IS NOT CYPHER (").map_err(store_err)?;
    }
    Ok(())
}

/// Stored installation/epoch is part of the home's identity: a batch from
/// a different installation or epoch is a conflict — plan §5 fixes the
/// remedy at a separate home, never a reset.
fn check_source_identity(
    input: &CommitInput<'_>,
    stored: &Option<SourceState>,
) -> Result<(), RuiError> {
    if let Some(ss) = stored {
        if ss.installation_id != input.source_state.installation_id {
            return Err(RuiError::conflict(format!(
                "installation mismatch: stored {}, batch {} — a separate home is required",
                ss.installation_id, input.source_state.installation_id
            )));
        }
        if ss.store_epoch != input.source_state.store_epoch {
            return Err(RuiError::conflict(format!(
                "epoch mismatch: stored {}, batch {} — a separate home is required",
                ss.store_epoch, input.source_state.store_epoch
            )));
        }
    }
    let batch = input.batch;
    if batch.installation.as_str() != input.source_state.installation_id
        || batch.epoch.as_str() != input.source_state.store_epoch
    {
        return Err(RuiError::conflict(
            "batch identity does not match the source state being committed".to_string(),
        ));
    }
    Ok(())
}

/// A node/edge provenance must name the same installation and epoch as
/// the batch it rides in — otherwise the commit would publish vertices
/// and edges under a foreign home's identity derivation.
fn check_batch_identity(id: &SourceIdentity, batch: &EvidenceBatch) -> Result<(), RuiError> {
    if id.installation != batch.installation || id.epoch != batch.epoch {
        return Err(RuiError::schema(
            "provenance identity does not match the batch installation/epoch".to_string(),
        ));
    }
    Ok(())
}

/// Input contract checks, run before the transaction starts (classified
/// `schema`/exit 2: a violation here is a caller bug — the wire layer
/// would already have rejected real source data this shape):
///
/// - the batch's `snapshot_seq` and the source state's must agree, and
///   `records.len()` must equal `record_count` — the graph and the
///   checkpoint describe one export, and the ledger input is its whole
///   record list;
/// - every node/edge id must equal its deterministic re-derivation and
///   its provenance installation/epoch must match the batch's — a
///   malformed batch cannot publish under a foreign identity;
/// - every node/edge provenance must appear in `records` — a record the
///   ledger misses could never resolve as a later batch's endpoint;
/// - the ledger's digest and `revision_seq` must equal the provenance's
///   — otherwise the ledger and the vertices would disagree about the
///   same identity;
/// - every edge endpoint must resolve to a node vertex — one emitted in
///   this batch or one already stored (the delta-endpoint case), so an
///   edge row can never silently drop inside the transaction;
/// - wire counts must fit the `i64` range the store carries.
fn check_input_consistency(input: &CommitInput<'_>, stored: &[LedgerRow]) -> Result<(), RuiError> {
    // Fold duplicate identities: an agreed pair keeps one representative
    // for the provenance comparison below, while a disagreeing pair is
    // deferred to `check_conflicts` so the exit class is the RM-7
    // conflict (exit 5) regardless of record order and regardless of
    // which duplicate the batch provenance happens to agree with. A
    // single record whose digest/seq disagrees with provenance remains a
    // schema error here.
    let mut recorded: HashMap<(&str, &str), &RecordRevision> = HashMap::new();
    let mut deferred: HashSet<(&str, &str)> = HashSet::new();
    for r in input.records {
        let key = (r.source_id.as_str(), r.revision.as_str());
        match recorded.entry(key) {
            std::collections::hash_map::Entry::Occupied(slot) => {
                let prev = *slot.get();
                if prev.body_sha256 != r.body_sha256 || prev.revision_seq != r.revision_seq {
                    deferred.insert(key);
                }
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(r);
            }
        }
    }
    let check_identity = |sid: &str, rev: &str, seq: u64, digest: &str| {
        if deferred.contains(&(sid, rev)) {
            return Ok(());
        }
        let Some(record) = recorded.get(&(sid, rev)) else {
            return Err(RuiError::schema(format!(
                "record ledger misses {sid}@{rev} emitted in the batch"
            )));
        };
        if record.body_sha256 != digest {
            return Err(RuiError::schema(format!(
                "ledger digest for {sid}@{rev} disagrees with the batch provenance"
            )));
        }
        if record.revision_seq != seq {
            return Err(RuiError::schema(format!(
                "ledger revision_seq for {sid}@{rev} disagrees with the batch provenance"
            )));
        }
        Ok(())
    };
    // The published graph and the stored checkpoint must describe one
    // export: the batch's snapshot and the source state's snapshot are
    // the same wire value by construction, so a divergence is a caller
    // bug — a checkpoint ahead of or behind the graph would skip or
    // replay records on the next sync.
    if input.batch.snapshot_seq != input.source_state.snapshot_seq {
        return Err(RuiError::schema(
            "batch snapshot_seq does not match the source-state snapshot_seq".to_string(),
        ));
    }
    // The ledger input is the export's whole record list. Its length
    // agreeing with `record_count` is the only completeness signal this
    // boundary has — both derive from the same page iteration in the
    // sync engine, so a mismatch means records were dropped or invented
    // after the count was taken (e.g. a folded record omitted). It
    // cannot detect a caller that skews both values together; that
    // obligation stays with the caller.
    if input.records.len() as u64 != input.source_state.record_count {
        return Err(RuiError::schema(format!(
            "record ledger carries {} revisions but source-state record_count is {}",
            input.records.len(),
            input.source_state.record_count
        )));
    }
    for node in &input.batch.nodes {
        let id = &node.provenance.identity;
        check_batch_identity(id, input.batch)?;
        if node.id != id.node_id() {
            return Err(RuiError::schema(format!(
                "node id {} does not match its provenance identity",
                node.id
            )));
        }
        check_identity(
            id.source_id.as_str(),
            id.revision.as_str(),
            id.revision_seq,
            node.provenance.body_sha256.as_str(),
        )?;
    }
    for edge in &input.batch.edges {
        let id = &edge.provenance.identity;
        check_batch_identity(id, input.batch)?;
        if edge.id != id.edge_id(edge.kind, &edge.from, &edge.to) {
            return Err(RuiError::schema(format!(
                "edge id {} does not match its provenance identity",
                edge.id
            )));
        }
        check_identity(
            id.source_id.as_str(),
            id.revision.as_str(),
            id.revision_seq,
            edge.provenance.body_sha256.as_str(),
        )?;
    }

    let mut known: HashSet<&str> = stored
        .iter()
        .filter_map(|r| r.local_id.as_deref())
        .collect();
    known.extend(input.batch.nodes.iter().map(|n| n.id.as_str()));
    for edge in &input.batch.edges {
        for (what, id) in [("from", &edge.from), ("to", &edge.to)] {
            if !known.contains(id.as_str()) {
                return Err(RuiError::schema(format!(
                    "edge {} {what} endpoint {} resolves to no node revision",
                    edge.id, id
                )));
            }
        }
    }

    for r in input.records {
        if r.revision_seq > i64::MAX as u64 {
            return Err(RuiError::schema(format!(
                "revision_seq {} of {} exceeds the i64 range the store carries",
                r.revision_seq, r.source_id
            )));
        }
    }
    for (what, v) in [
        ("snapshot_seq", input.source_state.snapshot_seq),
        ("record_count", input.source_state.record_count),
        ("artifact_count", input.source_state.artifact_count),
    ] {
        if v > i64::MAX as u64 {
            return Err(RuiError::schema(format!(
                "source-state {what} {v} exceeds the i64 range the store carries"
            )));
        }
    }
    Ok(())
}

/// RM-7 integrity checks, both against stored history and within the
/// input itself: a record is immutable, so the same identity must carry
/// the same digest and sequence, a `revision_seq` must never rename to a
/// different revision, and a redelivered record must not silently change
/// what the graph mapped it to.
fn check_conflicts(
    input: &CommitInput<'_>,
    stored: &[LedgerRow],
    planned: &[PlannedRecord],
) -> Result<(), RuiError> {
    let mut by_identity: HashMap<(&str, &str), &RecordRevision> = HashMap::new();
    let mut by_seq: HashMap<(&str, u64), &RecordRevision> = HashMap::new();
    for r in input.records {
        if let Some(prev) = by_identity.insert((&r.source_id, &r.revision), r) {
            check_same_record(&r.source_id, &r.revision, prev, r)?;
        }
        if let Some(prev) = by_seq.insert((&r.source_id, r.revision_seq), r)
            && prev.revision != r.revision
        {
            return Err(RuiError::conflict(format!(
                "revision_seq {} of {} names both {} and {}",
                r.revision_seq, r.source_id, prev.revision, r.revision
            )));
        }
    }

    let stored_by_identity: HashMap<(&str, &str), &LedgerRow> = stored
        .iter()
        .map(|r| ((r.source_id.as_str(), r.revision.as_str()), r))
        .collect();
    let stored_by_seq: HashMap<(&str, u64), &LedgerRow> = stored
        .iter()
        .map(|r| ((r.source_id.as_str(), r.revision_seq), r))
        .collect();
    let planned_by_identity: HashMap<(&str, &str), &PlannedRecord> = planned
        .iter()
        .map(|r| ((r.source_id.as_str(), r.revision.as_str()), r))
        .collect();
    for r in input.records {
        let key = (r.source_id.as_str(), r.revision.as_str());
        if let Some(prev) = stored_by_identity.get(&key) {
            if prev.body_sha256 != r.body_sha256 {
                return Err(RuiError::conflict(format!(
                    "record {}@{} stored with digest {} but redelivered as {}",
                    r.source_id, r.revision, prev.body_sha256, r.body_sha256
                )));
            }
            if prev.revision_seq != r.revision_seq {
                return Err(RuiError::conflict(format!(
                    "record {}@{} stored with revision_seq {} but redelivered as {}",
                    r.source_id, r.revision, prev.revision_seq, r.revision_seq
                )));
            }
            // A stored record is immutable: what the graph mapped it to
            // cannot change between syncs (RM-7's meaning-change case).
            // `role` derives from the record's wire kind, which the
            // body digest already pins — a same-digest redelivery cannot
            // legitimately drift `link`/`folded`, and node-ness plus the
            // mapped local id are the only remap signals that matter.
            if let Some(next) = planned_by_identity.get(&key) {
                let was_node = prev.role == "node";
                let is_node = next.role == "node";
                if was_node != is_node || prev.local_id != next.local_id {
                    return Err(RuiError::conflict(format!(
                        "record {}@{} stored as {} but remapped to {}",
                        r.source_id, r.revision, prev.role, next.role
                    )));
                }
            }
        }
        if let Some(prev) = stored_by_seq.get(&(r.source_id.as_str(), r.revision_seq))
            && prev.revision != r.revision
        {
            return Err(RuiError::conflict(format!(
                "revision_seq {} of {} stored as {} but redelivered as {}",
                r.revision_seq, r.source_id, prev.revision, r.revision
            )));
        }
    }
    Ok(())
}

fn check_same_record(
    source_id: &str,
    revision: &str,
    a: &RecordRevision,
    b: &RecordRevision,
) -> Result<(), RuiError> {
    if a.body_sha256 != b.body_sha256 {
        return Err(RuiError::conflict(format!(
            "record {source_id}@{revision} appears twice in the batch with different digests"
        )));
    }
    if a.revision_seq != b.revision_seq {
        return Err(RuiError::conflict(format!(
            "record {source_id}@{revision} appears twice in the batch with different revision_seq"
        )));
    }
    Ok(())
}

/// One ledger row per wire record, planned once and shared between the
/// conflict checks and the transaction's write so a record's mapping can
/// never drift between the two. `role`/`local_id` come from what the
/// batch mapped it to — `node` records carry their [`NodeId`], link and
/// folded records are existence-only.
struct PlannedRecord {
    key: String,
    source_id: String,
    revision: String,
    revision_seq: u64,
    body_sha256: String,
    role: &'static str,
    local_id: Option<String>,
    link: Option<RecordLink>,
}

fn planned_records(input: &CommitInput<'_>) -> Vec<PlannedRecord> {
    let node_ids: HashMap<(&str, &str), &str> = input
        .batch
        .nodes
        .iter()
        .map(|n| {
            let id = &n.provenance.identity;
            ((id.source_id.as_str(), id.revision.as_str()), n.id.as_str())
        })
        .collect();
    input
        .records
        .iter()
        .map(|r| {
            let key = (r.source_id.as_str(), r.revision.as_str());
            // `link` is the record's wire kind, not whether it emitted an
            // edge: a declared binding whose VALIDATES edge was withheld
            // still needs its link row for read-side attribution.
            let (role, local_id) = match (node_ids.get(&key), r.link.is_some()) {
                (Some(id), _) => ("node", Some(id.to_string())),
                (None, true) => ("link", None),
                (None, false) => ("folded", None),
            };
            PlannedRecord {
                key: record_key(&r.source_id, &r.revision),
                source_id: r.source_id.clone(),
                revision: r.revision.clone(),
                revision_seq: r.revision_seq,
                body_sha256: r.body_sha256.clone(),
                role,
                local_id,
                link: r.link.clone(),
            }
        })
        .collect()
}

fn record_rows(planned: &[PlannedRecord]) -> Vec<Value> {
    planned
        .iter()
        .map(|r| {
            let link = r.link.as_ref();
            row(
                r.key.clone(),
                vec![
                    ("key", v_str(&r.key)),
                    ("source_id", v_str(&r.source_id)),
                    ("revision", v_str(&r.revision)),
                    ("revision_seq", Value::Int(r.revision_seq as i64)),
                    ("body_sha256", v_str(&r.body_sha256)),
                    ("role", v_str(r.role)),
                    (
                        "local_id",
                        r.local_id.as_deref().map(v_str).unwrap_or(Value::Null),
                    ),
                    (
                        "relation",
                        link.map(|l| v_str(&l.relation)).unwrap_or(Value::Null),
                    ),
                    (
                        "from_sid",
                        link.map(|l| v_str(&l.from_source_id))
                            .unwrap_or(Value::Null),
                    ),
                    (
                        "from_rev",
                        link.map(|l| v_str(&l.from_revision)).unwrap_or(Value::Null),
                    ),
                    (
                        "to_sid",
                        link.map(|l| v_str(&l.to_source_id)).unwrap_or(Value::Null),
                    ),
                    (
                        "to_rev",
                        link.map(|l| v_str(&l.to_revision)).unwrap_or(Value::Null),
                    ),
                    (
                        "tombstone",
                        link.map(|l| Value::Bool(l.tombstone))
                            .unwrap_or(Value::Null),
                    ),
                ],
            )
        })
        .collect()
}

fn node_rows(batch: &EvidenceBatch, kind: NodeKind) -> Vec<Value> {
    batch
        .nodes
        .iter()
        .filter(|n| n.data.kind() == Some(kind))
        .map(|n| {
            let id = &n.provenance.identity;
            row(
                n.id.to_string(),
                vec![
                    ("id", v_str(n.id.as_str())),
                    ("source_id", v_str(id.source_id.as_str())),
                    ("revision", v_str(id.revision.as_str())),
                    ("revision_seq", Value::Int(id.revision_seq as i64)),
                    ("kind", v_str(node_label(kind))),
                    (
                        "retracted",
                        Value::Bool(matches!(n.data, NodeData::Retracted { .. })),
                    ),
                    ("body_sha256", v_str(n.provenance.body_sha256.as_str())),
                    ("payload", payload(n)),
                ],
            )
        })
        .collect()
}

fn edge_rows(batch: &EvidenceBatch, kind: EdgeKind) -> Vec<Value> {
    batch
        .edges
        .iter()
        .filter(|e| e.kind == kind)
        .map(|e| {
            let id = &e.provenance.identity;
            let (state, reason) = match &e.state {
                EdgeState::Asserted => ("asserted", Value::Null),
                EdgeState::Retracted { reason } => ("retracted", v_str(reason)),
            };
            row_endpoints(
                e.id.to_string(),
                e.from.to_string(),
                e.to.to_string(),
                vec![
                    ("id", v_str(e.id.as_str())),
                    ("source_id", v_str(id.source_id.as_str())),
                    ("revision", v_str(id.revision.as_str())),
                    ("revision_seq", Value::Int(id.revision_seq as i64)),
                    ("kind", v_str(rel_type(kind))),
                    ("state", v_str(state)),
                    ("reason", reason),
                    ("body_sha256", v_str(e.provenance.body_sha256.as_str())),
                    ("payload", payload(e)),
                ],
            )
        })
        .collect()
}

/// Coverage dedupes on a content-derived key so a re-declared gap never
/// doubles the row (RM-21): identical coverage commits once.
fn coverage_rows(batch: &EvidenceBatch) -> Vec<Value> {
    batch
        .coverage
        .iter()
        .map(|c| {
            let key = coverage_key(c);
            row(
                key.clone(),
                vec![
                    ("key", v_str(&key)),
                    ("class", json_string(&c.class)),
                    ("code", json_string(&c.code)),
                    ("scope", json_string(&c.scope)),
                    ("reason", v_str(&c.reason)),
                    ("payload", payload(c)),
                ],
            )
        })
        .collect()
}

/// The persisted schema version of this store: payload shapes and the
/// vertex/relationship layout evolve together — a reader that meets a
/// version it does not know must refuse rather than mis-decode.
const SCHEMA_VERSION: i64 = 1;

/// One schema-version value as stored on the source-state row: absent
/// (pre-version stores) and [`SCHEMA_VERSION`] are this build's version;
/// anything else — newer, older, or malformed — refuses the read rather
/// than mis-decode.
fn check_schema_version_value(v: &Value) -> Result<(), RuiError> {
    match v {
        Value::Null | Value::Int(SCHEMA_VERSION) => Ok(()),
        Value::Int(v) => Err(RuiError::store(format!(
            "graph schema version {v} is not the version this build reads ({SCHEMA_VERSION})"
        ))),
        _ => Err(RuiError::store(
            "graph schema_version is malformed".to_string(),
        )),
    }
}

fn source_state_props(s: &SourceState) -> Value {
    v_map(vec![
        ("id", v_str("source")),
        ("schema_version", Value::Int(SCHEMA_VERSION)),
        ("installation_id", v_str(&s.installation_id)),
        ("store_epoch", v_str(&s.store_epoch)),
        ("protocol_version", v_str(&s.protocol_version)),
        ("mapping_version", v_str(&s.mapping_version)),
        ("checkpoint", v_str(&s.checkpoint)),
        ("snapshot_seq", Value::Int(s.snapshot_seq as i64)),
        ("last_sync", Value::Int(s.last_sync)),
        (
            "receipt_id",
            s.receipt_id.as_deref().map(v_str).unwrap_or(Value::Null),
        ),
        ("record_count", Value::Int(s.record_count as i64)),
        ("artifact_count", Value::Int(s.artifact_count as i64)),
    ])
}

fn read_source_state(props: &relate::PropertyMap) -> Result<SourceState, RuiError> {
    let null = Value::Null;
    let get = |key: &str| props.get(key).unwrap_or(&null);
    check_schema_version_value(get("schema_version"))?;
    Ok(SourceState {
        installation_id: prop_str(get("installation_id"), "source_state.installation_id")?,
        store_epoch: prop_str(get("store_epoch"), "source_state.store_epoch")?,
        protocol_version: prop_str(get("protocol_version"), "source_state.protocol_version")?,
        mapping_version: prop_str(get("mapping_version"), "source_state.mapping_version")?,
        checkpoint: prop_str(get("checkpoint"), "source_state.checkpoint")?,
        snapshot_seq: prop_u64(get("snapshot_seq"), "source_state.snapshot_seq")?,
        last_sync: prop_i64(get("last_sync"), "source_state.last_sync")?,
        receipt_id: prop_opt_str(get("receipt_id"), "source_state.receipt_id")?,
        record_count: prop_u64(get("record_count"), "source_state.record_count")?,
        artifact_count: prop_u64(get("artifact_count"), "source_state.artifact_count")?,
    })
}

const NODE_KINDS: [NodeKind; 7] = [
    NodeKind::Run,
    NodeKind::Requirement,
    NodeKind::Invariant,
    NodeKind::Finding,
    NodeKind::Remediation,
    NodeKind::Verification,
    NodeKind::Outcome,
];

const EDGE_KINDS: [EdgeKind; 8] = [
    EdgeKind::Addresses,
    EdgeKind::MustPreserve,
    EdgeKind::HasFinding,
    EdgeKind::HasRemediation,
    EdgeKind::HasVerification,
    EdgeKind::Violates,
    EdgeKind::Validates,
    EdgeKind::ResultedIn,
];

fn node_label(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Run => "Run",
        NodeKind::Requirement => "Requirement",
        NodeKind::Invariant => "Invariant",
        NodeKind::Finding => "Finding",
        NodeKind::Remediation => "Remediation",
        NodeKind::Verification => "Verification",
        NodeKind::Outcome => "Outcome",
    }
}

/// Latest `(revision_seq, revision)` for one link-record source id. The
/// record's current revision decides its edge set, not the greatest edge
/// revision. This targeted lookup returns at most one ledger row.
fn latest_link_revision(
    conn: &mut Connection,
    source_id: &str,
) -> Result<Option<(u64, String)>, RuiError> {
    let mut params = BTreeMap::new();
    params.insert("sid".to_string(), v_str(source_id));
    let ledger = conn
        .query_with_params(
            "MATCH (r:Record {role: \"link\", source_id: $sid}) \
             RETURN r.revision_seq, r.revision ORDER BY r.revision_seq DESC LIMIT 1",
            params,
        )
        .map_err(store_err)?;
    ledger
        .rows
        .first()
        .map(|row| {
            Ok((
                prop_u64(&row[0], "record.revision_seq")?,
                prop_str(&row[1], "record.revision")?,
            ))
        })
        .transpose()
}

/// The `LIMIT` a bounded scan emits: `max_rows + 1` sentinel rows so a
/// real cut is distinguishable from an exact fit, clamped to the signed
/// integer range relate's Cypher parser accepts.
fn sentinel_limit(max_rows: u64) -> u64 {
    max_rows.saturating_add(1).min(i64::MAX as u64)
}

fn rel_type(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Addresses => "ADDRESSES",
        EdgeKind::MustPreserve => "MUST_PRESERVE",
        EdgeKind::HasFinding => "HAS_FINDING",
        EdgeKind::HasRemediation => "HAS_REMEDIATION",
        EdgeKind::HasVerification => "HAS_VERIFICATION",
        EdgeKind::Violates => "VIOLATES",
        EdgeKind::Validates => "VALIDATES",
        EdgeKind::ResultedIn => "RESULTED_IN",
    }
}

/// A record vertex key: the serialized `(source_id, revision)` tuple's
/// digest — same derivation discipline as [`NodeId`]/[`EdgeId`].
fn record_key(source_id: &str, revision: &str) -> String {
    let tuple =
        serde_json::to_string(&[source_id, revision]).expect("string tuple is always serializable");
    sha256(tuple.as_bytes())
}

fn coverage_key(c: &Coverage) -> String {
    let payload = serde_json::to_string(c).expect("coverage is always serializable");
    sha256(payload.as_bytes())
}

/// The vertex/relationship payload: the domain object serialized whole,
/// so reads reconstruct it with identical identity and provenance.
fn payload<T: serde::Serialize>(v: &T) -> Value {
    v_str(&serde_json::to_string(v).expect("domain objects are serializable"))
}

fn read_payload<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, RuiError> {
    match v {
        Value::String(s) => serde_json::from_str(s)
            .map_err(|e| RuiError::store(format!("graph payload failed to decode: {e}"))),
        _ => Err(RuiError::store("graph payload is not a string".to_string())),
    }
}

/// A `UNWIND $rows` element keyed for `MERGE {key: row.key}` (records,
/// coverage) or `MERGE {id: row.key}` (nodes) — one uniform shape.
fn row(key: String, props: Vec<(&str, Value)>) -> Value {
    v_map(vec![("key", v_str(&key)), ("props", v_map(props))])
}

fn row_endpoints(id: String, from: String, to: String, props: Vec<(&str, Value)>) -> Value {
    v_map(vec![
        ("id", v_str(&id)),
        ("from_id", v_str(&from)),
        ("to_id", v_str(&to)),
        ("props", v_map(props)),
    ])
}

fn json_string<T: serde::Serialize>(v: &T) -> Value {
    let s = serde_json::to_string(v).expect("domain enums are serializable");
    Value::String(Arc::from(s.trim_matches('"')))
}

fn v_str(s: &str) -> Value {
    Value::String(Arc::from(s))
}

fn v_map(props: Vec<(&str, Value)>) -> Value {
    Value::Map(Arc::new(
        props.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
    ))
}

fn prop_str(v: &Value, what: &str) -> Result<String, RuiError> {
    match v {
        Value::String(s) => Ok(s.to_string()),
        _ => Err(RuiError::store(format!("{what} is not a string"))),
    }
}

fn prop_opt_str(v: &Value, what: &str) -> Result<Option<String>, RuiError> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.to_string())),
        _ => Err(RuiError::store(format!("{what} is not a string or null"))),
    }
}

fn prop_u64(v: &Value, what: &str) -> Result<u64, RuiError> {
    match v {
        Value::Int(i) if *i >= 0 => Ok(*i as u64),
        _ => Err(RuiError::store(format!("{what} is not a non-negative int"))),
    }
}

fn prop_i64(v: &Value, what: &str) -> Result<i64, RuiError> {
    match v {
        Value::Int(i) => Ok(*i),
        _ => Err(RuiError::store(format!("{what} is not an int"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::ExitClass;

    #[test]
    fn open_maps_a_non_directory_path_to_a_store_error() {
        // The store phase's own mapping: a path occupied by a regular
        // file cannot be opened as a Relate directory store. It must be
        // a store fault (exit 4) with the open message — never a busy
        // passthrough.
        let dir = tempfile::tempdir().unwrap();
        let graph_dir = dir.path().join("graph");
        std::fs::write(&graph_dir, b"not a store").unwrap();
        let err = match GraphStore::open(&graph_dir) {
            Ok(_) => panic!("a regular file must not open as a graph store"),
            Err(err) => err,
        };
        assert_eq!(err.exit_class(), ExitClass::Store);
        assert!(
            err.message().contains("open graph store"),
            "{}",
            err.message()
        );
    }

    /// A store written by a newer schema must be refused on every read
    /// path: `connect` is the funnel, so the version gate cannot be
    /// bypassed by a read that never asks `source_state` first. The
    /// writer `open` additionally refuses up front, before its index DDL
    /// could mutate a store this build must not touch.
    #[test]
    fn newer_schema_version_is_refused_on_every_read_path() {
        let dir = tempfile::tempdir().unwrap();
        let graph_dir = dir.path().join("graph");
        {
            let db = Database::open(graph_dir.to_str().unwrap()).unwrap();
            let mut conn = db.connect().unwrap();
            conn.query("CREATE (s:SourceState {id: 'source', schema_version: 2})")
                .unwrap();
        }
        assert!(GraphStore::open(&graph_dir).is_err());
        let store = GraphStore::open_read_only(&graph_dir).unwrap();
        assert!(store.source_state().is_err());
        assert!(store.ledger_rows().is_err());
        assert!(store.stored_index().is_err());
        assert!(store.current_node("x").is_err());
        assert!(store.node_revision("x", "r").is_err());
        assert!(store.edge("x").is_err());
        assert!(store.edge_revisions("x", "r").is_err());
        assert!(store.current_edges("x").is_err());
        assert!(store.coverage().is_err());
        assert!(store.edge_count().is_err());
    }
}
