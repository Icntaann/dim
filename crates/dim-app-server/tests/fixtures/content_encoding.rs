//! Fixtures that take a current store back to a format before v63 stored a
//! content row's links and body encoding. A compressed body is decoded first,
//! so the copy is readable at every earlier format.

use rusqlite::{Connection, types::ValueRef};

pub(crate) fn decode(body: &[u8], encoding: i64) -> Vec<u8> {
    match encoding {
        0 => body.to_vec(),
        1 => zstd::stream::decode_all(body).unwrap(),
        other => panic!("unknown content encoding {other}"),
    }
}

fn stored(row: &rusqlite::Row<'_>) -> Vec<u8> {
    match row.get_ref(2).unwrap() {
        ValueRef::Text(text) => text.to_vec(),
        ValueRef::Blob(blob) => blob.to_vec(),
        other => panic!("content body is {other:?}"),
    }
}

/// Takes `timeline_content` back to its four columns. A store that never had
/// the two v63 columns is left as it is.
pub(crate) fn without_content_encoding(connection: &Connection) {
    let columns: Vec<String> = connection
        .prepare("SELECT name FROM pragma_table_info('timeline_content')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    if !columns.iter().any(|name| name == "encoding") {
        return;
    }
    let rows: Vec<(String, Vec<u8>, Vec<u8>, i64)> = connection
        .prepare(
            "SELECT session_id, hash, body, encoding FROM timeline_content WHERE encoding != 0",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, stored(row), row.get(3)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for (session, hash, body, encoding) in rows {
        let plain = String::from_utf8(decode(&body, encoding)).unwrap();
        connection
            .execute(
                "UPDATE timeline_content SET body=?3 WHERE session_id=?1 AND hash=?2",
                rusqlite::params![session, hash, plain],
            )
            .unwrap();
    }
    connection
        .execute_batch(
            "ALTER TABLE timeline_content DROP COLUMN encoding;
             ALTER TABLE timeline_content DROP COLUMN refs;",
        )
        .unwrap();
}
