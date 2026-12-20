//! Listes bornées des projets et des campagnes, du plus récent au plus ancien.

use qmp_contracts::api::{
    CampaignId, CampaignList, CampaignSummary, MAX_LISTED, ProjectId, ProjectList, ProjectSummary,
};
use qmp_domain::{CampaignState, CommitSha, GitRef};
use sqlx::Row;
use uuid::Uuid;

use crate::{Storage, StorageError};

fn corrupted(e: impl std::fmt::Display) -> StorageError {
    StorageError::Corrupted(e.to_string())
}

/// Une ligne de plus que la limite révèle une liste tronquée.
fn limit() -> i64 {
    i64::try_from(MAX_LISTED + 1).unwrap_or(i64::MAX)
}

impl Storage {
    /// Projets enregistrés, [`MAX_LISTED`] au plus.
    ///
    /// # Errors
    /// Erreur de base de données ou donnée persistée invalide.
    pub async fn projects(&self) -> Result<ProjectList, StorageError> {
        let rows = sqlx::query(
            "SELECT id, source_json, git_ref, created_at FROM projects
             ORDER BY created_at DESC, rowid DESC LIMIT ?",
        )
        .bind(limit())
        .fetch_all(&self.pool)
        .await?;
        let truncated = rows.len() > MAX_LISTED;
        let projects = rows
            .iter()
            .take(MAX_LISTED)
            .map(|row| {
                let git_ref: Option<String> = row.try_get(2)?;
                Ok(ProjectSummary {
                    id: ProjectId(Uuid::parse_str(row.try_get(0)?).map_err(corrupted)?),
                    source: serde_json::from_str(row.try_get(1)?).map_err(corrupted)?,
                    git_ref: git_ref
                        .map(GitRef::try_from)
                        .transpose()
                        .map_err(corrupted)?,
                    created_at: row.try_get(3)?,
                })
            })
            .collect::<Result<_, StorageError>>()?;
        Ok(ProjectList {
            projects,
            truncated,
        })
    }

    /// Campagnes, [`MAX_LISTED`] au plus.
    ///
    /// # Errors
    /// Erreur de base de données ou donnée persistée invalide.
    pub async fn campaigns(&self) -> Result<CampaignList, StorageError> {
        let rows = sqlx::query(
            "SELECT c.id, p.id, p.source_json, v.commit_sha, c.state, c.created_at, c.updated_at
             FROM campaigns c JOIN versions v ON v.id = c.version_id
             JOIN projects p ON p.id = v.project_id
             ORDER BY c.created_at DESC, c.rowid DESC LIMIT ?",
        )
        .bind(limit())
        .fetch_all(&self.pool)
        .await?;
        let truncated = rows.len() > MAX_LISTED;
        let campaigns = rows
            .iter()
            .take(MAX_LISTED)
            .map(|row| {
                let state: &str = row.try_get(4)?;
                Ok(CampaignSummary {
                    id: CampaignId(Uuid::parse_str(row.try_get(0)?).map_err(corrupted)?),
                    project_id: ProjectId(Uuid::parse_str(row.try_get(1)?).map_err(corrupted)?),
                    source: serde_json::from_str(row.try_get(2)?).map_err(corrupted)?,
                    commit_sha: CommitSha::try_from(row.try_get::<String, _>(3)?)
                        .map_err(corrupted)?,
                    state: CampaignState::parse(state)
                        .ok_or_else(|| corrupted(format!("etat {state}")))?,
                    created_at: row.try_get(5)?,
                    updated_at: row.try_get(6)?,
                })
            })
            .collect::<Result<_, StorageError>>()?;
        Ok(CampaignList {
            campaigns,
            truncated,
        })
    }
}
