//! Persistance locale (F13) : métadonnées et checkpoints en `SQLite` (`SQLx`), artefacts lourds sur
//! disque adressés par leur SHA-256. Aucun secret n'est stocké ici (SECURITY.md).
//!
//! Disposition du dossier de données (0700) :
//! - `qmp.sqlite3` (WAL, clés étrangères actives, migrations embarquées) ;
//! - `artifacts/objects/..`, `artifacts/tmp/` ;
//! - `lock` : verrou exclusif, un seul processus ouvre le dossier à la fois.

mod ai_cache;
mod artifacts;
mod campaigns;
mod checkpoints;
mod error;
mod lists;
mod plans;
mod projects;
mod purge;
mod results;

use std::{
    collections::HashSet,
    fs::{File, OpenOptions, TryLockError},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use qmp_contracts::{api::CampaignId, gateway::ArtifactRef};
use qmp_domain::CampaignState;
use sqlx::{
    Sqlite, SqlitePool, Transaction,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

pub use artifacts::ArtifactStore;
pub use campaigns::{CampaignRecord, VersionId};
pub use checkpoints::{Replay, StepDecision, StepStatus};
pub use error::StorageError;
pub use plans::StoredPlan;
pub use projects::{DocumentRecord, NewDocument, ProjectRecord};
pub use purge::{PurgeOptions, PurgeReport};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Accès au dossier de données d'une instance.
#[derive(Debug)]
pub struct Storage {
    pool: SqlitePool,
    artifacts: ArtifactStore,
    /// Sérialise l'écriture d'artefacts et leur suppression par la purge : sans lui, une écriture
    /// pourrait trouver un fichier encore présent, ne pas le réécrire, puis le voir supprimé.
    artifact_lock: tokio::sync::Mutex<()>,
    // Verrou exclusif tenu pendant toute la vie de l'instance.
    _lock: File,
}

impl Storage {
    pub const DB_FILE: &str = "qmp.sqlite3";
    pub const ARTIFACTS_DIR: &str = "artifacts";
    pub const LOCK_FILE: &str = "lock";

    /// Ouvre (ou crée) le dossier de données, applique les migrations et range les artefacts
    /// orphelins laissés par une interruption.
    ///
    /// # Errors
    /// [`StorageError::Locked`] si un autre processus l'utilise, [`StorageError::Migration`] si la
    /// base vient d'une version plus récente (migration inconnue) ou a été modifiée, erreurs d'E/S.
    pub async fn open(data_dir: &Path) -> Result<Self, StorageError> {
        artifacts::create_private_dir(data_dir)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(data_dir.join(Self::LOCK_FILE))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(StorageError::Locked),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        let options = SqliteConnectOptions::new()
            .filename(data_dir.join(Self::DB_FILE))
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        MIGRATOR.run(&pool).await?;
        let storage = Self {
            pool,
            artifacts: ArtifactStore::open(&data_dir.join(Self::ARTIFACTS_DIR))?,
            artifact_lock: tokio::sync::Mutex::new(()),
            _lock: lock,
        };
        storage.sweep_orphan_objects().await?;
        Ok(storage)
    }

    /// Ferme proprement les connexions (point de contrôle WAL).
    pub async fn close(self) {
        self.pool.close().await;
    }

    #[must_use]
    pub const fn artifacts(&self) -> &ArtifactStore {
        &self.artifacts
    }

    /// Stocke un artefact produit par une campagne et l'en rend propriétaire. Bloquant pendant
    /// l'écriture sur disque.
    ///
    /// # Errors
    /// [`StorageError::NotFound`] si la campagne est inconnue, [`StorageError::CampaignClosed`] si
    /// elle est exportée ou purgée, erreur d'E/S ou de base de données.
    pub async fn put_artifact(
        &self,
        campaign: CampaignId,
        content: impl std::io::Read,
    ) -> Result<ArtifactRef, StorageError> {
        let _guard = self.artifact_lock.lock().await;
        let mut tx = self.write_tx().await?;
        let state = campaigns::load_state(&mut tx, campaign).await?;
        if matches!(state, CampaignState::Exported | CampaignState::Purged) {
            return Err(StorageError::CampaignClosed(state));
        }
        let digest = self.write_artifact(&mut tx, content).await?;
        sqlx::query("INSERT INTO artifact_owners (campaign_id, sha256) VALUES (?, ?) ON CONFLICT DO NOTHING")
            .bind(campaign.0.to_string())
            .bind(digest.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(digest)
    }

    /// Écrit le fichier et sa ligne `artifacts` dans la transaction donnée. L'appelant tient
    /// `artifact_lock`.
    async fn write_artifact(
        &self,
        tx: &mut Transaction<'static, Sqlite>,
        content: impl std::io::Read,
    ) -> Result<ArtifactRef, StorageError> {
        let (digest, size) = self.artifacts.write(content)?;
        let size = i64::try_from(size).map_err(|_| StorageError::Corrupted("taille".to_owned()))?;
        sqlx::query(
            "INSERT INTO artifacts (sha256, size, created_at) VALUES (?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(digest.as_str())
        .bind(size)
        .bind(now())
        .execute(&mut **tx)
        .await?;
        Ok(digest)
    }

    /// Transaction en écriture prise immédiatement : pas d'échec tardif de promotion du verrou.
    async fn write_tx(&self) -> Result<Transaction<'static, Sqlite>, StorageError> {
        Ok(self.pool.begin_with("BEGIN IMMEDIATE").await?)
    }

    /// Supprime les fichiers d'objets sans ligne en base : écriture interrompue avant
    /// enregistrement, ou purge interrompue après validation. Exécuté à l'ouverture seulement,
    /// sous le verrou exclusif, donc sans écriture concurrente.
    async fn sweep_orphan_objects(&self) -> Result<(), StorageError> {
        let known: HashSet<String> = sqlx::query_scalar("SELECT sha256 FROM artifacts")
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .collect();
        let (objects, foreign) = self.artifacts.list()?;
        if let Some(path) = foreign.first() {
            return Err(StorageError::UnsafePath(path.display().to_string()));
        }
        for digest in objects {
            if !known.contains(digest.as_str()) {
                self.artifacts.remove(&digest)?;
            }
        }
        Ok(())
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn artifact_ref(value: String) -> Result<ArtifactRef, StorageError> {
    ArtifactRef::try_from(value).map_err(|e| StorageError::Corrupted(e.to_string()))
}

/// Supprime les lignes d'artefacts candidates que plus rien ne référence et les renvoie ; les
/// fichiers sont à supprimer par l'appelant après validation, sous `artifact_lock`.
async fn collect_unreferenced(
    tx: &mut Transaction<'static, Sqlite>,
    candidates: impl IntoIterator<Item = String>,
) -> Result<Vec<ArtifactRef>, StorageError> {
    let mut removed = Vec::new();
    for sha in candidates {
        let deleted = sqlx::query(
            "DELETE FROM artifacts WHERE sha256 = ?1
             AND NOT EXISTS (SELECT 1 FROM checkpoint_evidence WHERE sha256 = ?1)
             AND NOT EXISTS (SELECT 1 FROM exports WHERE manifest_sha256 = ?1)
             AND NOT EXISTS (SELECT 1 FROM campaign_results WHERE result_sha256 = ?1)
             AND NOT EXISTS (SELECT 1 FROM ai_cache WHERE record_sha256 = ?1)
             AND NOT EXISTS (SELECT 1 FROM artifact_owners WHERE sha256 = ?1)
             AND NOT EXISTS (SELECT 1 FROM documents WHERE sha256 = ?1)
             AND NOT EXISTS (SELECT 1 FROM version_snapshots WHERE manifest_sha256 = ?1)",
        )
        .bind(&sha)
        .execute(&mut **tx)
        .await?;
        if deleted.rows_affected() == 1 {
            removed.push(artifact_ref(sha)?);
        }
    }
    Ok(removed)
}
