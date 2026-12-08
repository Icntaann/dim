//! Disposable-store text-search timing for the Unicode candidate change.
//! `text_search_2b build <root> <sessions> <docs>` builds the store under
//! `<root>`; `text_search_2b query <root> <term> <iterations>` times one
//! session-wide candidate count over it.
use dim_agent_runtime::*;
use dim_agent_types::*;
use dim_app_server::storage::{SqliteStorage, SqliteTimelineStore};
use std::{path::PathBuf, sync::Arc, time::Instant};

fn record(sequence: u64, kind: EventKind) -> StoredEvent {
    StoredEvent {
        event: Arc::new(AgentEvent {
            id: format!("event-{sequence}"),
            sequence,
            create_at: sequence,
            tags: None,
            parent_call_id: None,
            kind,
        }),
        trace: None,
        batch_end: sequence,
    }
}

fn text(sequence: u64, body: &str) -> StoredEvent {
    record(
        sequence,
        EventKind::InputMessage(InputMessageData::text(body, None)),
    )
}

async fn append(store: &SqliteTimelineStore, session: &str, records: Vec<StoredEvent>) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    store
        .append(
            TimelineKey {
                session_id: session.into(),
                branch_id: "main".into(),
            },
            records,
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        )
        .unwrap();
    rx.await.unwrap().unwrap();
}

fn scope(session: &str, through: u64) -> TimelineReadScope {
    TimelineReadScope {
        key: TimelineKey {
            session_id: session.into(),
            branch_id: "main".into(),
        },
        through,
        segments: vec![TimelineReadSegment {
            branch_id: "main".into(),
            from: 1,
            through,
            stored_through: through,
            tail: vec![],
        }],
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args[0].as_str() {
        "build" => {
            let root = PathBuf::from(&args[1]);
            let sessions: u64 = args[2].parse().unwrap();
            let docs: u64 = args[3].parse().unwrap();
            std::fs::create_dir_all(&root).unwrap();
            let path = root.join("store.sqlite");
            let db = SqliteStorage::open(path).unwrap();
            let store = SqliteTimelineStore::new(db.clone());
            for session in 1..=sessions {
                let name = if session == 1 {
                    "target".to_owned()
                } else {
                    format!("session-{session}")
                };
                store
                    .create_session(&name, &SessionConfig::default())
                    .await
                    .unwrap();
                let mut records = Vec::new();
                for doc in 1..=docs {
                    let body = if doc % 3 == 0 {
                        format!("ordinary {doc} 中文词 needle content")
                    } else {
                        format!("ordinary {doc} content")
                    };
                    records.push(text(doc, &body));
                }
                append(&store, &name, records).await;
            }
            store.close().await.unwrap();
            db.close().await.unwrap();
            println!("built {} sessions x {} documents", sessions, docs);
        }
        "query" => {
            let root = PathBuf::from(&args[1]);
            let term = args[2].clone();
            let iterations: usize = args[3].parse().unwrap();
            let db = SqliteStorage::open(root.join("store.sqlite")).unwrap();
            let store = SqliteTimelineStore::new(db.clone());
            let through = 170;
            let mut query = QuerySpec {
                filter: Some(QueryFilter::And {
                    conditions: vec![
                        QueryFilter::Compare {
                            left: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            comparison: QueryComparison::Eq,
                            right: QueryOperand::Value {
                                value: "input/message".into(),
                            },
                        },
                        QueryFilter::TextCandidate {
                            field: "data".into(),
                            partition_by: vec![],
                            terms: vec![term.clone()],
                        },
                    ],
                }),
                select: QuerySelect::Count,
                group_by: vec![],
                pick: None,
                order_by: vec![],
            };
            let mut samples = Vec::new();
            for _ in 0..iterations {
                let begin = Instant::now();
                let result = store
                    .query(&scope("target", through), &query, None)
                    .await
                    .unwrap();
                let elapsed = begin.elapsed().as_secs_f64() * 1000.;
                let QueryOutput::Count { count } = result.result else {
                    panic!("count")
                };
                samples.push((elapsed, count));
            }
            samples.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            let p50 = samples[samples.len() / 2].0;
            let p99 = samples[(samples.len() * 99 / 100).min(samples.len() - 1)].0;
            let count = samples[0].1;
            println!(
                "{}",
                serde_json::json!({"term": term, "count": count, "p50Ms": p50, "p99Ms": p99, "minMs": samples[0].0, "maxMs": samples[samples.len()-1].0})
            );
            let _ = &mut query;
            store.close().await.unwrap();
            db.close().await.unwrap();
        }
        other => panic!("unknown mode {other}"),
    }
}
