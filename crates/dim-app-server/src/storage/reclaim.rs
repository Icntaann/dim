//! Reclaims `timeline_content` rows no stored reference reaches any more
//! (#1697). The v50 image conversion rewrote inline image bytes into Session
//! files and gave the rewritten requests content addresses of their own, but
//! the rows holding the old addresses stayed, so the store kept the base64
//! payload beside the file. Removing such a row deletes only content nothing
//! reaches: it rewrites no fact, keeps every live address and changes no
//! format.
//!
//! Content is shared only inside one Session, so reachability is per Session
//! and is computed by this module's single entrypoint (shared with fork):
//!
//! ```text
//!  timeline_events.body
//!    WireEvent.refs  --------------------------> list / messages / tools / system / capability-snapshot
//!    WireEvent.response_output  ---------------> response-output
//!    WireEvent.changes  -----------------------> timeline_array_elements -> array-element
//!      (record, trace.original, trace.steps[].result, output records)
//!
//!  node content row $.parent  ---------------> the node of the message before it
//!  node content row $.response_output  ------> response-output attached to that message
//! ```
//!
//! Deleting is safe because a content row is derived and re-creatable: a
//! writer inserts content before the rows that name it, in the same
//! transaction, and never rewrites it in place. A row no reference reaches
//! cannot become reachable later, and a writer that needs the same bytes again
//! inserts them under the same address.
//!
//! The offline repair reads every Session before it deletes anything, so a
//! Session whose rows name missing or corrupted content refuses the whole
//! run rather than being shrunk into looking healthy. The image conversion
//! deletes inside the transaction of its own rewrites instead, and removes only
//! the rows whose addresses that rewrite replaced.
use super::{
    arrays, codec,
    compact::{blob32_to_hex, decode_hex32},
    sqlite::error,
    timeline::{Row, sql_sequence},
};
use dim_agent_runtime::Result;
use rusqlite::{Connection, TransactionBehavior, params};
use std::collections::BTreeMap;

/// The top-level content kinds eligible for unreachable reclamation. An
/// `array-element` row remains owned by its `timeline_array_elements` locator
/// and two-phase Session deletion.
const CANDIDATE_KINDS: &str =
    "'node','message','tools','system','capability-snapshot','response-output'";
/// Rows read per statement while the roots are collected, so a long history
/// never holds more than one page of bodies.
const PAGE: usize = 256;

/// What one repair removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reclaimed {
    /// Content rows removed.
    pub rows: u64,
    /// The UTF-8 bytes those rows held in their bodies. This is what the store
    /// no longer holds; it is not space returned to the file system. A delete
    /// returns the rows' pages to the store's freelist, and only a `VACUUM`
    /// gives them back, so this count and the database file's size answer
    /// different questions.
    pub bytes: u64,
}
impl Reclaimed {
    fn add(&mut self, other: Self) {
        self.rows += other.rows;
        self.bytes += other.bytes;
    }
}

/// Sessions with stored events or content, including events whose content
/// rows are all missing and content left by an interrupted Session deletion.
fn sessions(connection: &Connection) -> Result<Vec<String>> {
    let mut query = connection
        .prepare(
            "SELECT session_id FROM timeline_events \
             UNION SELECT session_id FROM timeline_content ORDER BY session_id",
        )
        .map_err(error)?;
    query
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(error)
}

/// Records an expected `(hash, kind)` edge, rejecting conflicting expectations
/// for the same content address.
pub(super) fn insert_expected(
    roots: &mut BTreeMap<String, &'static str>,
    hash: String,
    expected: &'static str,
) -> Result<()> {
    if let Some(previous) = roots.insert(hash.clone(), expected)
        && previous != expected
    {
        return Err(error(format!(
            "content {hash} is referenced as both {previous} and {expected}"
        )));
    }
    Ok(())
}

/// Collects direct content roots (with each edge's expected kind) and array
/// locators from one stored `Row`, shared by fork and reclamation so both
/// traverse identical edges.
pub(super) fn collect_row_roots(
    row: &Row,
    roots: &mut BTreeMap<String, &'static str>,
    arrays: &mut BTreeMap<String, u64>,
) -> Result<()> {
    for wire in row.wires() {
        for (kind, hash) in wire.references() {
            insert_expected(roots, hash.to_owned(), kind)?;
        }
        for array in wire.array_references() {
            if arrays
                .insert(array.id.clone(), array.length)
                .is_some_and(|length| length != array.length)
            {
                return Err(error("array references disagree on length"));
            }
        }
    }
    Ok(())
}

/// Reads the `content_ref` hashes of `array_id`'s elements in `[start, end)`.
pub(super) fn array_element_refs_chunk(
    connection: &Connection,
    session: &str,
    array_id: &str,
    start: u64,
    end: u64,
) -> Result<Vec<String>> {
    array_element_refs_chunk_with_format(connection, session, array_id, start, end, true)
}

fn array_element_refs_chunk_with_format(
    connection: &Connection,
    session: &str,
    array_id: &str,
    start: u64,
    end: u64,
    binary_hashes: bool,
) -> Result<Vec<String>> {
    let mut statement = connection
        .prepare_cached(
            "SELECT content_ref FROM timeline_array_elements \
             WHERE session_id=?1 AND array_id=?2 AND element_index>=?3 AND element_index<?4 \
             ORDER BY element_index",
        )
        .map_err(error)?;
    let hashes = if binary_hashes {
        let array_blob = decode_hex32(array_id)?;
        statement
            .query_map(
                params![
                    session,
                    &array_blob[..],
                    sql_sequence(start)?,
                    sql_sequence(end)?
                ],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .map_err(error)?
            .map(|row| blob32_to_hex(&row.map_err(error)?))
            .collect::<Result<Vec<_>>>()?
    } else {
        statement
            .query_map(
                params![session, array_id, sql_sequence(start)?, sql_sequence(end)?],
                |row| row.get::<_, String>(0),
            )
            .map_err(error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(error)?
    };
    if u64::try_from(hashes.len()).map_err(error)? != end - start {
        return Err(error(format!("incomplete array {array_id}")));
    }
    Ok(hashes)
}

/// The content addresses `session`'s rows reach (paired with each address's
/// expected `timeline_content.kind`), directly, through array locators, or
/// through a node's `parent` and `response_output`.
fn reachable_with_format(
    connection: &Connection,
    session: &str,
    binary_hashes: bool,
) -> Result<BTreeMap<String, &'static str>> {
    let mut roots = BTreeMap::new();
    let mut array_refs = BTreeMap::new();
    let mut after = 0i64;
    loop {
        // `rowid` orders one Session's rows uniquely; `sequence` does not, because
        // every branch numbers its own.
        let rows: Vec<(i64, String)> = connection
            .prepare_cached(
                "SELECT rowid, body FROM timeline_events \
                 WHERE session_id = ?1 AND rowid > ?2 ORDER BY rowid LIMIT ?3",
            )
            .map_err(error)?
            .query_map(params![session, after, PAGE as i64], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .map_err(error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(error)?;
        let Some((last, _)) = rows.last() else {
            break;
        };
        for (rowid, body) in &rows {
            let row: Row = serde_json::from_str(body).map_err(|failure| {
                error(format!(
                    "stored row {rowid} of {session} does not decode: {failure}"
                ))
            })?;
            collect_row_roots(&row, &mut roots, &mut array_refs)?;
        }
        after = *last;
    }
    for (id, length) in &array_refs {
        let array = arrays::Reference {
            id: id.clone(),
            length: *length,
        };
        arrays::check(connection, session, &array, binary_hashes)?;
        let mut index = 0;
        while index < *length {
            let end = index.saturating_add(PAGE as u64).min(*length);
            for hash in array_element_refs_chunk_with_format(
                connection,
                session,
                id,
                index,
                end,
                binary_hashes,
            )? {
                insert_expected(&mut roots, hash, "array-element")?;
            }
            index = end;
        }
    }
    closure_with_format(connection, session, &roots, binary_hashes)
}

/// The roots, every node `parent` reached from `"node"` roots, and every
/// `response_output` referenced by a reached node, preserving expected kinds.
/// Shared by fork and reclamation.
pub(super) fn closure(
    connection: &Connection,
    session: &str,
    roots: &BTreeMap<String, &'static str>,
) -> Result<BTreeMap<String, &'static str>> {
    closure_with_format(connection, session, roots, true)
}

fn closure_with_format(
    connection: &Connection,
    session: &str,
    roots: &BTreeMap<String, &'static str>,
    binary_hashes: bool,
) -> Result<BTreeMap<String, &'static str>> {
    let mut reached = roots.clone();
    let node_roots: Vec<&str> = roots
        .iter()
        .filter_map(|(hash, kind)| (*kind == "node").then_some(hash.as_str()))
        .collect();
    if node_roots.is_empty() {
        return Ok(reached);
    }
    let node_roots = serde_json::to_string(&node_roots).map_err(error)?;
    let join_hash = if binary_hashes {
        "c.hash = unhex(nodes.hash)"
    } else {
        "c.hash = nodes.hash"
    };
    let body = if binary_hashes {
        "CASE WHEN c.refs IS NOT NULL THEN c.refs WHEN c.encoding = 0 THEN c.body END"
    } else {
        "c.body"
    };
    let mut statement = connection
        .prepare(&format!(
            "WITH RECURSIVE nodes(hash) AS ( \
               SELECT value FROM json_each(?2) \
               UNION SELECT json_extract({body}, '$.parent') FROM nodes \
                 CROSS JOIN timeline_content c ON c.session_id = ?1 AND {join_hash} \
                 WHERE c.kind = 'node' AND json_valid({body}) \
                   AND json_type({body}, '$.parent') = 'text') \
             SELECT hash, 'node' FROM nodes \
             UNION SELECT json_extract({body}, '$.response_output'), 'response-output' FROM nodes \
               CROSS JOIN timeline_content c ON c.session_id = ?1 AND {join_hash} \
               WHERE c.kind = 'node' AND json_valid({body}) \
                 AND json_type({body}, '$.response_output') = 'text'"
        ))
        .map_err(error)?;
    let mut rows = statement
        .query(params![session, node_roots])
        .map_err(error)?;
    while let Some(row) = rows.next().map_err(error)? {
        let hash: String = row.get(0).map_err(error)?;
        let expected: String = row.get(1).map_err(error)?;
        let expected = match expected.as_str() {
            "node" => "node",
            "response-output" => "response-output",
            _ => unreachable!("closure emits only node and response-output edges"),
        };
        insert_expected(&mut reached, hash, expected)?;
    }
    Ok(reached)
}

/// Fails when `session`'s rows name content the store does not hold or whose
/// stored row fails expected-kind, hash, or node-shape integrity checks.
fn assert_held(
    connection: &Connection,
    session: &str,
    reachable: &BTreeMap<String, &'static str>,
) -> Result<()> {
    for address in reachable.keys() {
        if decode_hex32(address).is_err() {
            return Err(error(format!(
                "Session {session} names content {address}, which the store does not hold"
            )));
        }
    }
    let hashes: Vec<&str> = reachable.keys().map(String::as_str).collect();
    let mut statement = connection
        .prepare_cached(
            "SELECT j.value, c.kind, c.body, c.encoding \
             FROM json_each(?2) j \
             LEFT JOIN timeline_content c ON c.session_id = ?1 AND c.hash = unhex(j.value)",
        )
        .map_err(error)?;
    for chunk in hashes.chunks(PAGE) {
        let names = serde_json::to_string(chunk).map_err(error)?;
        let mut rows = statement.query(params![session, names]).map_err(error)?;
        while let Some(row) = rows.next().map_err(error)? {
            let address: String = row.get(0).map_err(error)?;
            let kind: Option<String> = row.get(1).map_err(error)?;
            let stored: Option<Vec<u8>> = match row.get_ref(2).map_err(error)? {
                rusqlite::types::ValueRef::Null => None,
                _ => Some(codec::content_body(row, 2).map_err(error)?),
            };
            let (Some(kind), Some(stored)) = (kind, stored) else {
                return Err(error(format!(
                    "Session {session} names content {address}, which the store does not hold"
                )));
            };
            let encoding: i64 = row.get(3).map_err(error)?;
            let body = codec::decode_content(&stored, encoding)?;
            let expected = reachable[&address];
            if kind != expected {
                return Err(error(format!(
                    "Session {session} content {address} has kind {kind}, expected {expected}"
                )));
            }
            if codec::hash(&kind, &body) != address {
                return Err(error(format!(
                    "Session {session} content {address} hash mismatch"
                )));
            }
            if kind == "node" && serde_json::from_str::<codec::Node>(&body).is_err() {
                return Err(error(format!(
                    "Session {session} node content {address} is not a valid node"
                )));
            }
        }
    }
    Ok(())
}

/// The content rows of `session` that nothing reaches, with the bytes of each.
/// Empty when the Session has nothing to remove, which is what makes a repeated
/// repair write nothing.
fn unreached_with_format(
    connection: &Connection,
    session: &str,
    reachable: &BTreeMap<String, &'static str>,
    binary_hashes: bool,
) -> Result<Vec<(String, u64)>> {
    let names = serde_json::to_string(&reachable.keys().collect::<Vec<_>>()).map_err(error)?;
    let sql = if binary_hashes {
        format!(
            "SELECT lower(hex(hash)), length(CAST(body AS BLOB)) \
             FROM timeline_content \
             WHERE session_id = ?1 AND kind IN ({CANDIDATE_KINDS}) \
               AND hash NOT IN (SELECT unhex(value) FROM json_each(?2) WHERE unhex(value) IS NOT NULL)"
        )
    } else {
        format!(
            "SELECT hash, length(CAST(body AS BLOB)) \
             FROM timeline_content \
             WHERE session_id = ?1 AND kind IN ({CANDIDATE_KINDS}) \
               AND hash NOT IN (SELECT value FROM json_each(?2))"
        )
    };
    connection
        .prepare(&sql)
        .map_err(error)?
        .query_map(params![session, names], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(error)?
        .map(|row| {
            let (hash, bytes) = row.map_err(error)?;
            Ok((hash, u64::try_from(bytes).map_err(error)?))
        })
        .collect()
}

/// Legacy v49→v50 staging helper using TEXT hex hashes on the staging DB.
pub(super) fn replaced_legacy(
    connection: &Connection,
    session: &str,
    seeds: &BTreeMap<String, &'static str>,
) -> Result<Vec<(String, u64)>> {
    let replaced = closure_with_format(connection, session, seeds, false)?;
    let live = reachable_with_format(connection, session, false)?;
    let candidates = unreached_with_format(connection, session, &live, false)?;
    Ok(candidates
        .into_iter()
        .filter(|(hash, _)| replaced.contains_key(hash) && !live.contains_key(hash))
        .collect())
}

/// Removes exactly `rows` from `session` on the caller's transaction.
pub(super) fn remove_legacy(
    connection: &Connection,
    session: &str,
    rows: &[(String, u64)],
) -> Result<Reclaimed> {
    remove_with_format(connection, session, rows, false)
}

fn remove_with_format(
    connection: &Connection,
    session: &str,
    rows: &[(String, u64)],
    binary_hashes: bool,
) -> Result<Reclaimed> {
    if rows.is_empty() {
        return Ok(Reclaimed::default());
    }
    let hashes = serde_json::to_string(&rows.iter().map(|(hash, _)| hash).collect::<Vec<_>>())
        .map_err(error)?;
    let sql = if binary_hashes {
        format!(
            "DELETE FROM timeline_content WHERE session_id = ?1 \
             AND kind IN ({CANDIDATE_KINDS}) \
             AND hash IN (SELECT unhex(value) FROM json_each(?2) WHERE unhex(value) IS NOT NULL)"
        )
    } else {
        format!(
            "DELETE FROM timeline_content WHERE session_id = ?1 \
             AND kind IN ({CANDIDATE_KINDS}) AND hash IN (SELECT value FROM json_each(?2))"
        )
    };
    let deleted = connection
        .prepare_cached(&sql)
        .map_err(error)?
        .execute(params![session, hashes])
        .map_err(error)?;
    if u64::try_from(deleted).map_err(error)? != rows.len() as u64 {
        return Err(error(format!(
            "{deleted} content rows of {session} left the store while {} were reclaimed",
            rows.len()
        )));
    }
    Ok(Reclaimed {
        rows: rows.len() as u64,
        bytes: rows.iter().map(|(_, bytes)| bytes).sum(),
    })
}

fn obsolete(
    connection: &mut Connection,
    session: &str,
    rows: &[(String, u64)],
) -> Result<Reclaimed> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    let removed = remove_with_format(&tx, session, rows, true)?;
    tx.commit().map_err(error)?;
    Ok(removed)
}

/// Verifies content reachability, expected kinds, hashes, and array locators
/// across every Session in a v62 database without deleting anything.
pub(super) fn verify_all_sessions(connection: &Connection) -> Result<()> {
    for session in sessions(connection)? {
        let reachable = reachable_with_format(connection, &session, true)?;
        assert_held(connection, &session, &reachable)?;
    }
    Ok(())
}

/// Removes every content row of the store that nothing reaches, as
/// `dimcode daemon vacuum` does before `VACUUM`.
pub(super) fn obsolete_content(connection: &mut Connection) -> Result<Reclaimed> {
    let mut plan = Vec::new();
    for session in sessions(connection)? {
        let reachable = reachable_with_format(connection, &session, true)?;
        assert_held(connection, &session, &reachable)?;
        let rows = unreached_with_format(connection, &session, &reachable, true)?;
        if !rows.is_empty() {
            plan.push((session, rows));
        }
    }
    let mut removed = Reclaimed::default();
    for (session, rows) in &plan {
        removed.add(obsolete(connection, session, rows)?);
    }
    Ok(removed)
}
