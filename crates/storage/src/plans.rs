//! Plans de campagne et approbation unique (F04 ; T05).
//!
//! Chaque opération s'exécute dans une transaction `BEGIN IMMEDIATE` : la vérification de
//! l'état, de l'empreinte et des permissions se fait sur les données mêmes qu'elle modifie.

use std::fmt::Write as _;

use qmp_contracts::{
    api::{CampaignId, CampaignScope},
    gateway::ArtifactRef,
    plan::CampaignPlan,
};
use qmp_domain::CampaignState;
use sha2::{Digest, Sha256};
use sqlx::{Row, SqliteConnection};

use crate::{
    Storage, StorageError, VersionId,
    campaigns::{apply_transition, load_state},
    now,
};

/// Plan courant d'une campagne et dernier plan approuvé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPlan {
    pub plan: CampaignPlan,
    pub sha256: ArtifactRef,
    /// Numéro de révision, à partir de 1.
    pub revision: i64,
    pub approved: Option<(CampaignPlan, ArtifactRef)>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn corrupted(e: impl std::fmt::Display) -> StorageError {
    StorageError::Corrupted(e.to_string())
}

/// Forme canonique (JSON compact) et empreinte.
fn encode(plan: &CampaignPlan) -> Result<(String, String), StorageError> {
    let json = serde_json::to_string(plan).map_err(corrupted)?;
    let sha = sha256_hex(json.as_bytes());
    Ok((json, sha))
}

/// Décode un plan stocké après avoir revérifié son empreinte.
fn decode(json: &str, sha: String) -> Result<(CampaignPlan, ArtifactRef), StorageError> {
    if sha256_hex(json.as_bytes()) != sha {
        return Err(StorageError::Corrupted(format!("plan {sha}")));
    }
    let plan = serde_json::from_str(json).map_err(corrupted)?;
    Ok((plan, ArtifactRef::try_from(sha).map_err(corrupted)?))
}

async fn load(conn: &mut SqliteConnection, id: CampaignId) -> Result<StoredPlan, StorageError> {
    let row = sqlx::query(
        "SELECT plan_json, plan_sha256, revision, approved_json, approved_sha256
         FROM campaign_plans WHERE campaign_id = ?",
    )
    .bind(id.0.to_string())
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| StorageError::NotFound(format!("plan de la campagne {}", id.0)))?;
    let (plan, sha256) = decode(&row.try_get::<String, _>(0)?, row.try_get(1)?)?;
    let approved_json: Option<String> = row.try_get(3)?;
    let approved_sha: Option<String> = row.try_get(4)?;
    let approved = match (approved_json, approved_sha) {
        (Some(json), Some(sha)) => Some(decode(&json, sha)?),
        (None, None) => None,
        _ => return Err(StorageError::Corrupted("approbation incomplete".to_owned())),
    };
    Ok(StoredPlan {
        plan,
        sha256,
        revision: row.try_get(2)?,
        approved,
    })
}

impl Storage {
    /// Crée une campagne avec son plan, directement en attente d'approbation.
    ///
    /// # Errors
    /// [`StorageError::AlreadyExists`] si l'identifiant existe, [`StorageError::NotFound`] si la
    /// version est inconnue.
    pub async fn create_planned_campaign(
        &self,
        id: CampaignId,
        version: VersionId,
        scope: &CampaignScope,
        plan: &CampaignPlan,
    ) -> Result<ArtifactRef, StorageError> {
        let (json, sha) = encode(plan)?;
        let scope = serde_json::to_string(scope).map_err(corrupted)?;
        let at = now();
        let mut tx = self.write_tx().await?;
        let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM campaigns WHERE id = ?")
            .bind(id.0.to_string())
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_some() {
            return Err(StorageError::AlreadyExists(format!("campagne {}", id.0)));
        }
        let inserted = sqlx::query(
            "INSERT INTO campaigns (id, version_id, scope_json, state, created_at, updated_at)
             SELECT ?, id, ?, ?, ?, ? FROM versions WHERE id = ?",
        )
        .bind(id.0.to_string())
        .bind(scope)
        .bind(CampaignState::Prepared.as_str())
        .bind(at)
        .bind(at)
        .bind(version.0)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(StorageError::NotFound("version".to_owned()));
        }
        sqlx::query(
            "INSERT INTO campaign_plans (campaign_id, plan_json, plan_sha256, revision, updated_at)
             VALUES (?, ?, ?, 1, ?)",
        )
        .bind(id.0.to_string())
        .bind(json)
        .bind(&sha)
        .bind(at)
        .execute(&mut *tx)
        .await?;
        apply_transition(&mut tx, id, CampaignState::AwaitingApproval).await?;
        tx.commit().await?;
        ArtifactRef::try_from(sha).map_err(corrupted)
    }

    /// Plan courant et dernier plan approuvé.
    ///
    /// # Errors
    /// [`StorageError::NotFound`] sans plan, [`StorageError::Corrupted`] si une empreinte ne
    /// correspond plus.
    pub async fn campaign_plan(&self, id: CampaignId) -> Result<StoredPlan, StorageError> {
        let mut conn = self.pool.acquire().await?;
        load(&mut conn, id).await
    }

    /// Remplace le plan (et le périmètre) d'une campagne en attente d'approbation ou en pause.
    /// L'approbation existante est conservée : elle ne couvre le nouveau plan que s'il n'élargit
    /// aucune permission (vérifié à la reprise).
    ///
    /// # Errors
    /// [`StorageError::WrongState`] dans un autre état.
    pub async fn revise_plan(
        &self,
        id: CampaignId,
        scope: &CampaignScope,
        plan: &CampaignPlan,
    ) -> Result<CampaignState, StorageError> {
        let (json, sha) = encode(plan)?;
        let scope = serde_json::to_string(scope).map_err(corrupted)?;
        let mut tx = self.write_tx().await?;
        let state = load_state(&mut tx, id).await?;
        if !matches!(
            state,
            CampaignState::AwaitingApproval | CampaignState::Paused
        ) {
            return Err(StorageError::WrongState {
                expected: CampaignState::AwaitingApproval,
                actual: state,
            });
        }
        let at = now();
        let updated = sqlx::query(
            "UPDATE campaign_plans SET plan_json = ?, plan_sha256 = ?,
             revision = revision + (plan_sha256 <> ?), updated_at = ? WHERE campaign_id = ?",
        )
        .bind(json)
        .bind(&sha)
        .bind(&sha)
        .bind(at)
        .bind(id.0.to_string())
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(StorageError::NotFound(format!(
                "plan de la campagne {}",
                id.0
            )));
        }
        sqlx::query("UPDATE campaigns SET scope_json = ?, updated_at = ? WHERE id = ?")
            .bind(scope)
            .bind(at)
            .bind(id.0.to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(state)
    }

    /// Approuve exactement le plan d'empreinte `sha256`. En attente d'approbation, la campagne
    /// passe à `running` ; en pause, l'approbation est enregistrée et la reprise reste explicite.
    /// Réapprouver le plan déjà approuvé d'une campagne en cours est sans effet.
    ///
    /// # Errors
    /// [`StorageError::PlanMismatch`] si le plan courant a une autre empreinte,
    /// [`StorageError::WrongState`] dans un autre état.
    pub async fn approve_plan(
        &self,
        id: CampaignId,
        sha256: &ArtifactRef,
    ) -> Result<CampaignState, StorageError> {
        let mut tx = self.write_tx().await?;
        let state = load_state(&mut tx, id).await?;
        let stored = load(&mut tx, id).await?;
        if stored.sha256 != *sha256 {
            return Err(StorageError::PlanMismatch);
        }
        let already = stored.approved.as_ref().is_some_and(|(_, a)| a == sha256);
        let next = match state {
            CampaignState::AwaitingApproval => CampaignState::Running,
            CampaignState::Paused => CampaignState::Paused,
            CampaignState::Running if already => return Ok(state),
            actual => {
                return Err(StorageError::WrongState {
                    expected: CampaignState::AwaitingApproval,
                    actual,
                });
            }
        };
        let (json, _) = encode(&stored.plan)?;
        sqlx::query(
            "UPDATE campaign_plans SET approved_json = ?, approved_sha256 = ?, approved_at = ?
             WHERE campaign_id = ?",
        )
        .bind(json)
        .bind(sha256.as_str())
        .bind(now())
        .bind(id.0.to_string())
        .execute(&mut *tx)
        .await?;
        if next != state {
            apply_transition(&mut tx, id, next).await?;
        }
        tx.commit().await?;
        Ok(next)
    }

    /// Reprend une campagne en pause, si son plan courant reste couvert par l'approbation.
    ///
    /// # Errors
    /// [`StorageError::ApprovalRequired`] si le plan n'a jamais été approuvé ou élargit des
    /// permissions, [`StorageError::WrongState`] hors pause.
    pub async fn resume_campaign(&self, id: CampaignId) -> Result<CampaignState, StorageError> {
        let mut tx = self.write_tx().await?;
        let state = load_state(&mut tx, id).await?;
        if state != CampaignState::Paused {
            return Err(StorageError::WrongState {
                expected: CampaignState::Paused,
                actual: state,
            });
        }
        let stored = load(&mut tx, id).await?;
        let widened = match &stored.approved {
            None => Vec::new(),
            Some((approved, _)) => stored.plan.widenings(approved),
        };
        if stored.approved.is_none() || !widened.is_empty() {
            return Err(StorageError::ApprovalRequired(widened));
        }
        let next = apply_transition(&mut tx, id, CampaignState::Running).await?;
        tx.commit().await?;
        Ok(next)
    }
}
