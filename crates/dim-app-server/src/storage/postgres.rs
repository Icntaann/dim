//! PostgreSQL Session storage. Each checkout owns one connection for the lifetime
//! of its transaction. Connection errors never include connection parameters.
use deadpool_postgres::{Manager, Pool};
use dim_agent_runtime::{AgentError, Result};
use dim_agent_types::EventKind;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio_postgres::{CancelToken, config::SslMode};
use tokio_postgres_rustls::MakeRustlsConnect;

pub(crate) mod agents;
pub(crate) mod catalog;
mod files;
pub(crate) mod import;
mod query;
pub(crate) mod session;
mod timeline;
mod writer;
pub use timeline::PostgresTimelineStore;
pub(crate) use timeline::{append_batch, fork_timeline, insert_root, save_snapshot};

/// The PostgreSQL Session store format this daemon creates and opens. Opening
/// a format 1 store adds the branch title column and fills it from the stored
/// creations in the same transaction before marking format 2.
const FORMAT: i32 = 2;

pub struct PostgresStorage {
    pool: Pool,
    tls: MakeRustlsConnect,
    store_id: String,
    round_trip: Duration,
    pub(in crate::storage) output_root: OnceLock<PathBuf>,
    pub(super) launch_flights: Arc<Mutex<HashMap<String, u64>>>,
}

pub(crate) fn db_error(error: tokio_postgres::Error) -> AgentError {
    // Database details may contain the complete input row (including user or
    // provider content). Only SQLSTATE and the driver's operation are public.
    AgentError::Storage(match error.code() {
        Some(code) => format!("PostgreSQL operation failed (SQLSTATE {})", code.code()),
        None => format!("PostgreSQL {error}"),
    })
}

/// Fills every child's directory title from its stored `branch/create` while a
/// format 1 store opens, inside the caller's startup transaction.
async fn backfill_branch_titles(tx: &tokio_postgres::Transaction<'_>) -> Result<u64> {
    let rows = tx
        .query(
            "SELECT b.session_id,b.branch_id,p.body FROM timeline_branches b
             LEFT JOIN timeline_events e ON e.session_id=b.session_id AND e.branch_id=b.parent
                 AND e.sequence=b.create_anchor AND e.kind='branch/create'
             LEFT JOIN timeline_payloads p ON p.session_id=e.session_id AND p.branch_id=e.branch_id
                 AND p.sequence=e.sequence
             WHERE b.branch_id<>'main'
             ORDER BY b.session_id,b.branch_id",
            &[],
        )
        .await
        .map_err(db_error)?;
    let children: i64 = tx
        .query_one(
            "SELECT count(*) FROM timeline_branches WHERE branch_id<>'main'",
            &[],
        )
        .await
        .map_err(db_error)?
        .get(0);
    if rows.len() as i64 != children {
        return Err(AgentError::Storage(
            "PostgreSQL branch directory has a child without its branch/create fact".into(),
        ));
    }
    for row in rows {
        let session: String = row.get(0);
        let branch: String = row.get(1);
        let Some(body) = row.get::<_, Option<&[u8]>>(2) else {
            return Err(AgentError::Storage(
                "PostgreSQL branch directory has a child without its branch/create fact".into(),
            ));
        };
        let kind: EventKind = serde_json::from_slice(body).map_err(|error| {
            AgentError::Storage(format!("invalid stored Timeline JSON: {error}"))
        })?;
        let EventKind::BranchCreate(data) = kind else {
            return Err(AgentError::Storage(
                "PostgreSQL branch/create payload is not a creation".into(),
            ));
        };
        let title = dim_agent_types::branch_title(data.title.as_deref(), &data.prompt).into_bytes();
        tx.execute(
            "UPDATE timeline_branches SET title=$3 WHERE session_id=$1 AND branch_id=$2",
            &[&session, &branch, &title],
        )
        .await
        .map_err(db_error)?;
    }
    Ok(children as u64)
}

impl PostgresStorage {
    pub async fn open(url: &str) -> Result<Arc<Self>> {
        let mut config: tokio_postgres::Config = url.parse().map_err(|_| {
            AgentError::InvalidInput("invalid PostgreSQL connection configuration".into())
        })?;
        if config.get_ssl_mode() != SslMode::Disable {
            config.ssl_mode(SslMode::Require);
        }
        if config.get_connect_timeout().is_none() {
            config.connect_timeout(Duration::from_secs(5));
        }
        let mut roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        let tls = MakeRustlsConnect::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(|_| AgentError::Storage("PostgreSQL TLS setup failed".into()))?
            .with_root_certificates(roots)
            .with_no_client_auth(),
        );
        let pool = Pool::builder(Manager::new(config, tls.clone()))
            .build()
            .map_err(|_| AgentError::Storage("PostgreSQL pool setup failed".into()))?;
        let mut client = pool
            .get()
            .await
            .map_err(|_| AgentError::Storage("PostgreSQL connection unavailable".into()))?;
        let started = Instant::now();
        client.simple_query("SELECT 1").await.map_err(db_error)?;
        let round_trip = started.elapsed();
        let tx = client.transaction().await.map_err(db_error)?;
        tx.batch_execute("SELECT pg_advisory_xact_lock(42002415)")
            .await
            .map_err(db_error)?;
        let namespace = tx.query_one(
            "SELECT EXISTS(SELECT FROM pg_class WHERE relnamespace=current_schema()::regnamespace AND relname='dim_store_format'),
                    EXISTS(SELECT FROM pg_class WHERE relnamespace=current_schema()::regnamespace AND relkind IN ('r','p','v','m','f','S'))",
            &[],
        ).await.map_err(db_error)?;
        let store_id = if namespace.get::<_, bool>(0) {
            let row = tx
                .query_one(
                    "SELECT version,store_id FROM dim_store_format WHERE singleton",
                    &[],
                )
                .await
                .map_err(db_error)?;
            let version = row.try_get::<_, i32>(0).map_err(db_error)?;
            if version == 1 {
                tx.batch_execute(
                    "ALTER TABLE timeline_branches ADD COLUMN title BYTEA;
                     ALTER TABLE timeline_branches ADD CONSTRAINT timeline_branches_title
                         CHECK (branch_id <> 'main' OR title IS NULL)",
                )
                .await
                .map_err(db_error)?;
                backfill_branch_titles(&tx).await?;
                tx.execute(
                    "UPDATE dim_store_format SET version=$1 WHERE singleton",
                    &[&FORMAT],
                )
                .await
                .map_err(db_error)?;
            } else if version != FORMAT {
                return Err(AgentError::Storage(format!(
                    "unsupported PostgreSQL Session store format v{version}; supported formats are 1 (upgraded on open) and {FORMAT}"
                )));
            }
            row.try_get(1).map_err(db_error)?
        } else {
            if namespace.get::<_, bool>(1) {
                return Err(AgentError::Storage("PostgreSQL schema contains existing tables without a Session store format marker".into()));
            }
            tx.batch_execute(include_str!("postgres/schema.sql"))
                .await
                .map_err(db_error)?;
            tx.batch_execute(include_str!("postgres/session.sql"))
                .await
                .map_err(db_error)?;
            tx.batch_execute(include_str!("postgres/catalog.sql"))
                .await
                .map_err(db_error)?;
            tx.batch_execute(include_str!("postgres/agents.sql"))
                .await
                .map_err(db_error)?;
            tx.batch_execute(include_str!("postgres/files.sql"))
                .await
                .map_err(db_error)?;
            tx.batch_execute(include_str!("postgres/import.sql"))
                .await
                .map_err(db_error)?;
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO dim_store_format VALUES (true,$1,$2)",
                &[&FORMAT, &id],
            )
            .await
            .map_err(db_error)?;
            id
        };
        tx.commit().await.map_err(db_error)?;
        Ok(Arc::new(Self {
            pool,
            tls,
            store_id,
            round_trip,
            output_root: OnceLock::new(),
            launch_flights: Default::default(),
        }))
    }

    pub fn store_id(&self) -> &str {
        &self.store_id
    }

    pub fn set_output_root(&self, path: PathBuf) -> Result<()> {
        if self.output_root.get_or_init(|| path.clone()) != &path {
            return Err(AgentError::Storage(
                "PostgreSQL output root already configured".into(),
            ));
        }
        Ok(())
    }

    pub(crate) async fn client(&self) -> Result<deadpool_postgres::Object> {
        self.pool
            .get()
            .await
            .map_err(|_| AgentError::Storage("PostgreSQL connection unavailable".into()))
    }

    pub(crate) async fn cancel(&self, token: CancelToken) -> Result<()> {
        token.cancel_query(self.tls.clone()).await.map_err(db_error)
    }
}
