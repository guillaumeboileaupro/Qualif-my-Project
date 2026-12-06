//! Projets, versions (SHA figé) et campagnes ; transitions d'état persistées selon le domaine.

use qmp_contracts::api::{CampaignId, CampaignScope, ProjectId, ProjectSource};
use qmp_domain::{CampaignState, CommitSha};
use sqlx::{Row, SqliteConnection};
use uuid::Uuid;

use crate::{Storage, StorageError, now};

/// Identifiant interne d'une version (projet + SHA).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VersionId(pub(crate) i64);

/// Campagne telle que persistée (le plan se lit avec [`Storage::campaign_plan`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignRecord {
    pub id: CampaignId,
    pub project_id: ProjectId,
    pub commit_sha: CommitSha,
    pub version: VersionId,
    pub scope: CampaignScope,
    pub state: CampaignState,
}

fn corrupted(what: &str) -> impl FnOnce(serde_json::Error) -> StorageError + '_ {
    move |e| StorageError::Corrupted(format!("{what} : {e}"))
}

pub(crate) async fn load_state(
    conn: &mut SqliteConnection,
    id: CampaignId,
) -> Result<CampaignState, StorageError> {
    let state: Option<String> = sqlx::query_scalar("SELECT state FROM campaigns WHERE id = ?")
        .bind(id.0.to_string())
        .fetch_optional(&mut *conn)
        .await?;
    let state = state.ok_or_else(|| StorageError::NotFound(format!("campagne {}", id.0)))?;
    CampaignState::parse(&state).ok_or_else(|| StorageError::Corrupted(format!("etat {state}")))
}

/// Applique une transition autorisée par le domaine ; échoue si l'état a changé entre-temps.
pub(crate) async fn apply_transition(
    conn: &mut SqliteConnection,
    id: CampaignId,
    to: CampaignState,
) -> Result<CampaignState, StorageError> {
    let from = load_state(conn, id).await?;
    let to = from.transition_to(to)?;
    let updated =
        sqlx::query("UPDATE campaigns SET state = ?, updated_at = ? WHERE id = ? AND state = ?")
            .bind(to.as_str())
            .bind(now())
            .bind(id.0.to_string())
            .bind(from.as_str())
            .execute(&mut *conn)
            .await?;
    if updated.rows_affected() == 1 {
        Ok(to)
    } else {
        Err(StorageError::Conflict(id.0.to_string()))
    }
}

pub(crate) async fn require_state(
    conn: &mut SqliteConnection,
    id: CampaignId,
    expected: CampaignState,
) -> Result<(), StorageError> {
    let actual = load_state(conn, id).await?;
    if actual == expected {
        Ok(())
    } else {
        Err(StorageError::WrongState { expected, actual })
    }
}

impl Storage {
    /// Enregistre un projet.
    ///
    /// # Errors
    /// [`StorageError::AlreadyExists`] si l'identifiant existe déjà.
    pub async fn insert_project(
        &self,
        id: ProjectId,
        source: &ProjectSource,
    ) -> Result<(), StorageError> {
        let source = serde_json::to_string(source).map_err(corrupted("source"))?;
        let inserted = sqlx::query(
            "INSERT INTO projects (id, source_json, created_at) VALUES (?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(id.0.to_string())
        .bind(source)
        .bind(now())
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() == 1 {
            Ok(())
        } else {
            Err(StorageError::AlreadyExists(format!("projet {}", id.0)))
        }
    }

    /// Fige un SHA pour un projet ; renvoie la version existante si elle l'est déjà.
    ///
    /// # Errors
    /// [`StorageError::NotFound`] si le projet est inconnu.
    pub async fn ensure_version(
        &self,
        project: ProjectId,
        sha: &CommitSha,
    ) -> Result<VersionId, StorageError> {
        let mut tx = self.write_tx().await?;
        let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM projects WHERE id = ?")
            .bind(project.0.to_string())
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_none() {
            return Err(StorageError::NotFound(format!("projet {}", project.0)));
        }
        sqlx::query(
            "INSERT INTO versions (project_id, commit_sha, created_at) VALUES (?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(project.0.to_string())
        .bind(sha.as_str())
        .bind(now())
        .execute(&mut *tx)
        .await?;
        let id: i64 =
            sqlx::query_scalar("SELECT id FROM versions WHERE project_id = ? AND commit_sha = ?")
                .bind(project.0.to_string())
                .bind(sha.as_str())
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(VersionId(id))
    }

    /// Crée une campagne à l'état `prepared`.
    ///
    /// # Errors
    /// [`StorageError::AlreadyExists`] si l'identifiant existe, [`StorageError::NotFound`] si la
    /// version est inconnue.
    pub async fn create_campaign(
        &self,
        id: CampaignId,
        version: VersionId,
        scope: &CampaignScope,
    ) -> Result<(), StorageError> {
        let scope = serde_json::to_string(scope).map_err(corrupted("scope"))?;
        let at = now();
        let result = sqlx::query(
            "INSERT INTO campaigns (id, version_id, scope_json, state, created_at, updated_at)
             SELECT ?, id, ?, ?, ?, ? FROM versions WHERE id = ?
             ON CONFLICT DO NOTHING",
        )
        .bind(id.0.to_string())
        .bind(scope)
        .bind(CampaignState::Prepared.as_str())
        .bind(at)
        .bind(at)
        .bind(version.0)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 1 {
            return Ok(());
        }
        let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM campaigns WHERE id = ?")
            .bind(id.0.to_string())
            .fetch_optional(&self.pool)
            .await?;
        Err(if exists.is_some() {
            StorageError::AlreadyExists(format!("campagne {}", id.0))
        } else {
            StorageError::NotFound("version".to_owned())
        })
    }

    /// Lit une campagne.
    ///
    /// # Errors
    /// [`StorageError::NotFound`] si elle est inconnue.
    pub async fn campaign(&self, id: CampaignId) -> Result<CampaignRecord, StorageError> {
        let row = sqlx::query(
            "SELECT v.project_id, v.commit_sha, c.scope_json, c.state, v.id
             FROM campaigns c JOIN versions v ON v.id = c.version_id WHERE c.id = ?",
        )
        .bind(id.0.to_string())
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StorageError::NotFound(format!("campagne {}", id.0)))?;
        let project: String = row.try_get(0)?;
        let sha: String = row.try_get(1)?;
        let scope: String = row.try_get(2)?;
        let state: String = row.try_get(3)?;
        Ok(CampaignRecord {
            id,
            version: VersionId(row.try_get(4)?),
            project_id: ProjectId(
                Uuid::parse_str(&project).map_err(|e| StorageError::Corrupted(e.to_string()))?,
            ),
            commit_sha: CommitSha::try_from(sha)
                .map_err(|e| StorageError::Corrupted(e.to_string()))?,
            scope: serde_json::from_str(&scope).map_err(corrupted("scope"))?,
            state: CampaignState::parse(&state)
                .ok_or_else(|| StorageError::Corrupted(format!("etat {state}")))?,
        })
    }

    /// Résumé conservé après purge (F13), s'il a été demandé.
    ///
    /// # Errors
    /// [`StorageError::NotFound`] si la campagne est inconnue.
    pub async fn campaign_summary(
        &self,
        id: CampaignId,
    ) -> Result<Option<serde_json::Value>, StorageError> {
        let row: Option<Option<String>> =
            sqlx::query_scalar("SELECT summary_json FROM campaigns WHERE id = ?")
                .bind(id.0.to_string())
                .fetch_optional(&self.pool)
                .await?;
        let summary = row.ok_or_else(|| StorageError::NotFound(format!("campagne {}", id.0)))?;
        summary
            .map(|s| serde_json::from_str(&s).map_err(corrupted("resume")))
            .transpose()
    }

    /// Fait passer une campagne dans un nouvel état, si le diagramme d'états l'autorise.
    ///
    /// # Errors
    /// [`StorageError::Transition`] pour une transition interdite, [`StorageError::ReservedTransition`]
    /// vers `exported` ou `purged` (voir [`Storage::record_verified_export`] et
    /// [`Storage::purge_campaign`]), [`StorageError::Conflict`] si l'état a changé entre-temps.
    pub async fn transition_campaign(
        &self,
        id: CampaignId,
        to: CampaignState,
    ) -> Result<CampaignState, StorageError> {
        if matches!(to, CampaignState::Exported | CampaignState::Purged) {
            return Err(StorageError::ReservedTransition(to));
        }
        let mut tx = self.write_tx().await?;
        let state = apply_transition(&mut tx, id, to).await?;
        tx.commit().await?;
        Ok(state)
    }
}
