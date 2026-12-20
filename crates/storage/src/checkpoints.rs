//! Checkpoints idempotents (ARCHITECTURE.md, Flux) : une étape terminée dont toutes les preuves sont
//! intactes n'est pas rejouée ; une étape interrompue, ou dont une preuve manque ou est corrompue,
//! est rejouée avec un numéro de tentative incrémenté.

use qmp_contracts::{
    api::{CampaignId, CampaignStep, CampaignSteps, StepState},
    gateway::{ArtifactRef, StepId},
};
use qmp_domain::CampaignState;
use sqlx::Row;

use crate::{Storage, StorageError, artifact_ref, campaigns::require_state, now};

/// État persistant d'une étape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
    Started,
    Completed,
}

impl StepStatus {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Completed => "completed",
        }
    }

    fn parse(value: &str) -> Result<Self, StorageError> {
        match value {
            "started" => Ok(Self::Started),
            "completed" => Ok(Self::Completed),
            other => Err(StorageError::Corrupted(format!("statut d'etape {other}"))),
        }
    }
}

/// Pourquoi une étape déjà vue est rejouée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replay {
    /// Commencée sans être terminée (arrêt, plantage).
    Interrupted,
    /// Terminée, mais au moins une preuve est absente ou corrompue.
    EvidenceIncomplete,
}

/// Décision prise à l'entrée d'une étape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepDecision {
    /// Exécuter l'étape. `replay` vaut `None` pour une première tentative.
    Run {
        attempt: u32,
        replay: Option<Replay>,
    },
    /// Déjà terminée, preuves intactes : ne pas rejouer.
    AlreadyDone { evidence: Vec<ArtifactRef> },
}

impl Storage {
    /// Entrée dans une étape d'une campagne `running`.
    ///
    /// # Errors
    /// [`StorageError::WrongState`] si la campagne n'est pas `running`, erreurs de base ou d'E/S.
    pub async fn begin_step(
        &self,
        campaign: CampaignId,
        step: &StepId,
    ) -> Result<StepDecision, StorageError> {
        let id = campaign.0.to_string();
        let mut tx = self.write_tx().await?;
        require_state(&mut tx, campaign, CampaignState::Running).await?;
        let row = sqlx::query(
            "SELECT status, attempt FROM checkpoints WHERE campaign_id = ? AND step = ?",
        )
        .bind(&id)
        .bind(step.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        let (attempt, replay) = match row {
            None => {
                sqlx::query(
                    "INSERT INTO checkpoints (campaign_id, step, status, attempt, updated_at)
                     VALUES (?, ?, 'started', 1, ?)",
                )
                .bind(&id)
                .bind(step.as_str())
                .bind(now())
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                return Ok(StepDecision::Run {
                    attempt: 1,
                    replay: None,
                });
            }
            Some(row) => {
                let status = StepStatus::parse(row.try_get::<&str, _>(0)?)?;
                let attempt: i64 = row.try_get(1)?;
                (attempt, status)
            }
        };
        let replay = match replay {
            StepStatus::Started => Replay::Interrupted,
            StepStatus::Completed => {
                let evidence = load_evidence(&mut tx, &id, step).await?;
                if evidence.iter().all(|d| self.artifacts.verify(d).is_ok()) {
                    tx.commit().await?;
                    return Ok(StepDecision::AlreadyDone { evidence });
                }
                Replay::EvidenceIncomplete
            }
        };
        sqlx::query("DELETE FROM checkpoint_evidence WHERE campaign_id = ? AND step = ?")
            .bind(&id)
            .bind(step.as_str())
            .execute(&mut *tx)
            .await?;
        let attempt = attempt + 1;
        sqlx::query(
            "UPDATE checkpoints SET status = 'started', attempt = ?, updated_at = ?
             WHERE campaign_id = ? AND step = ?",
        )
        .bind(attempt)
        .bind(now())
        .bind(&id)
        .bind(step.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let attempt =
            u32::try_from(attempt).map_err(|_| StorageError::Corrupted("tentative".to_owned()))?;
        Ok(StepDecision::Run {
            attempt,
            replay: Some(replay),
        })
    }

    /// Marque une étape terminée avec ses preuves, toutes revérifiées sur disque.
    ///
    /// # Errors
    /// [`StorageError::StepNotStarted`] si l'étape n'est pas en cours, [`StorageError::NotFound`]
    /// pour une preuve non enregistrée, [`StorageError::ArtifactMissing`] ou
    /// [`StorageError::ArtifactCorrupt`] pour une preuve altérée. Rien n'est écrit en cas d'erreur.
    pub async fn complete_step(
        &self,
        campaign: CampaignId,
        step: &StepId,
        evidence: &[ArtifactRef],
    ) -> Result<(), StorageError> {
        let id = campaign.0.to_string();
        let mut tx = self.write_tx().await?;
        require_state(&mut tx, campaign, CampaignState::Running).await?;
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM checkpoints WHERE campaign_id = ? AND step = ?")
                .bind(&id)
                .bind(step.as_str())
                .fetch_optional(&mut *tx)
                .await?;
        if status.as_deref() != Some(StepStatus::Started.as_str()) {
            return Err(StorageError::StepNotStarted(step.as_str().to_owned()));
        }
        for digest in evidence {
            let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM artifacts WHERE sha256 = ?")
                .bind(digest.as_str())
                .fetch_optional(&mut *tx)
                .await?;
            if known.is_none() {
                return Err(StorageError::NotFound(format!(
                    "artefact {}",
                    digest.as_str()
                )));
            }
            self.artifacts.verify(digest)?;
            sqlx::query(
                "INSERT INTO checkpoint_evidence (campaign_id, step, sha256) VALUES (?, ?, ?)
                 ON CONFLICT DO NOTHING",
            )
            .bind(&id)
            .bind(step.as_str())
            .bind(digest.as_str())
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "UPDATE checkpoints SET status = 'completed', updated_at = ? WHERE campaign_id = ? AND step = ?",
        )
        .bind(now())
        .bind(&id)
        .bind(step.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Statut et tentative d'une étape, si elle a déjà été vue.
    ///
    /// # Errors
    /// Erreur de base de données.
    pub async fn step_status(
        &self,
        campaign: CampaignId,
        step: &StepId,
    ) -> Result<Option<(StepStatus, u32)>, StorageError> {
        let row = sqlx::query(
            "SELECT status, attempt FROM checkpoints WHERE campaign_id = ? AND step = ?",
        )
        .bind(campaign.0.to_string())
        .bind(step.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            let status = StepStatus::parse(row.try_get::<&str, _>(0)?)?;
            let attempt: i64 = row.try_get(1)?;
            let attempt = u32::try_from(attempt)
                .map_err(|_| StorageError::Corrupted("tentative".to_owned()))?;
            Ok((status, attempt))
        })
        .transpose()
    }

    /// Étapes déjà vues d'une campagne et leurs preuves, de la plus ancienne à la plus récente.
    ///
    /// # Errors
    /// Erreur de base de données ou donnée persistée invalide.
    pub async fn campaign_steps(
        &self,
        campaign: CampaignId,
    ) -> Result<CampaignSteps, StorageError> {
        let id = campaign.0.to_string();
        // Étapes et preuves lues dans le même état de la base.
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query(
            "SELECT step, status, attempt, updated_at FROM checkpoints
             WHERE campaign_id = ? ORDER BY rowid",
        )
        .bind(&id)
        .fetch_all(&mut *tx)
        .await?;
        let mut steps = Vec::with_capacity(rows.len());
        for row in rows {
            let step = StepId::try_from(row.try_get::<String, _>(0)?)
                .map_err(|e| StorageError::Corrupted(e.to_string()))?;
            let attempt: i64 = row.try_get(2)?;
            steps.push(CampaignStep {
                state: match StepStatus::parse(row.try_get::<&str, _>(1)?)? {
                    StepStatus::Started => StepState::Started,
                    StepStatus::Completed => StepState::Completed,
                },
                attempt: u32::try_from(attempt)
                    .map_err(|_| StorageError::Corrupted("tentative".to_owned()))?,
                updated_at: row.try_get(3)?,
                evidence: load_evidence(&mut tx, &id, &step).await?,
                step,
            });
        }
        Ok(CampaignSteps { steps })
    }

    /// Contenu d'un artefact, vérifié, si la campagne le possède ou s'en sert de preuve ; `None`
    /// sinon.
    ///
    /// # Errors
    /// Artefact absent ou corrompu, erreur de base de données.
    pub async fn campaign_artifact(
        &self,
        campaign: CampaignId,
        digest: &ArtifactRef,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        let linked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM artifact_owners WHERE campaign_id = ?1 AND sha256 = ?2)
                 OR EXISTS (SELECT 1 FROM checkpoint_evidence WHERE campaign_id = ?1 AND sha256 = ?2)",
        )
        .bind(campaign.0.to_string())
        .bind(digest.as_str())
        .fetch_one(&self.pool)
        .await?;
        linked.then(|| self.artifacts().read(digest)).transpose()
    }

    /// Étapes commencées et non terminées : à rejouer à la reprise.
    ///
    /// # Errors
    /// Erreur de base de données.
    pub async fn interrupted_steps(
        &self,
        campaign: CampaignId,
    ) -> Result<Vec<StepId>, StorageError> {
        let steps: Vec<String> = sqlx::query_scalar(
            "SELECT step FROM checkpoints WHERE campaign_id = ? AND status = 'started' ORDER BY step",
        )
        .bind(campaign.0.to_string())
        .fetch_all(&self.pool)
        .await?;
        steps
            .into_iter()
            .map(|s| StepId::try_from(s).map_err(|e| StorageError::Corrupted(e.to_string())))
            .collect()
    }
}

async fn load_evidence(
    conn: &mut sqlx::SqliteConnection,
    campaign: &str,
    step: &StepId,
) -> Result<Vec<ArtifactRef>, StorageError> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT sha256 FROM checkpoint_evidence WHERE campaign_id = ? AND step = ? ORDER BY sha256",
    )
    .bind(campaign)
    .bind(step.as_str())
    .fetch_all(&mut *conn)
    .await?;
    rows.into_iter().map(artifact_ref).collect()
}
