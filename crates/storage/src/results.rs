//! Résultat d'une campagne et reprise après l'arrêt du processus (T10).

use qmp_contracts::{api::CampaignId, gateway::ArtifactRef, result::CampaignResult};
use qmp_domain::CampaignState;
use uuid::Uuid;

use crate::{
    Storage, StorageError, artifact_ref,
    campaigns::{apply_transition, require_state},
    now,
};

impl Storage {
    /// Enregistre le résultat d'une campagne en cours et la termine (`running` -> `completed`),
    /// en une seule transaction.
    ///
    /// # Errors
    /// [`StorageError::WrongState`] si la campagne n'est plus en cours, erreurs d'E/S ou de base.
    pub async fn complete_campaign(
        &self,
        id: CampaignId,
        result: &CampaignResult,
    ) -> Result<ArtifactRef, StorageError> {
        let bytes =
            serde_json::to_vec(result).map_err(|e| StorageError::Corrupted(e.to_string()))?;
        let digest = self.put_artifact(id, bytes.as_slice()).await?;
        let mut tx = self.write_tx().await?;
        require_state(&mut tx, id, CampaignState::Running).await?;
        sqlx::query(
            "INSERT INTO campaign_results (campaign_id, result_sha256, completed_at) VALUES (?, ?, ?)",
        )
        .bind(id.0.to_string())
        .bind(digest.as_str())
        .bind(now())
        .execute(&mut *tx)
        .await?;
        apply_transition(&mut tx, id, CampaignState::Completed).await?;
        tx.commit().await?;
        Ok(digest)
    }

    /// Résultat d'une campagne terminée ; `None` tant qu'elle ne l'est pas, ou après purge.
    ///
    /// # Errors
    /// Artefact absent ou corrompu, erreur de base de données.
    pub async fn campaign_result(
        &self,
        id: CampaignId,
    ) -> Result<Option<CampaignResult>, StorageError> {
        let sha: Option<String> =
            sqlx::query_scalar("SELECT result_sha256 FROM campaign_results WHERE campaign_id = ?")
                .bind(id.0.to_string())
                .fetch_optional(&self.pool)
                .await?;
        let Some(sha) = sha else {
            return Ok(None);
        };
        let bytes = self.artifacts.read(&artifact_ref(sha)?)?;
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| StorageError::Corrupted(format!("resultat : {e}")))
    }

    /// Met en pause les campagnes restées `running` après l'arrêt du processus qui les exécutait.
    /// À appeler au démarrage, avant de lancer une campagne : la reprise reste explicite.
    ///
    /// # Errors
    /// Erreur de base de données.
    pub async fn pause_interrupted(&self) -> Result<Vec<CampaignId>, StorageError> {
        let mut tx = self.write_tx().await?;
        let ids: Vec<String> =
            sqlx::query_scalar("SELECT id FROM campaigns WHERE state = ? ORDER BY id")
                .bind(CampaignState::Running.as_str())
                .fetch_all(&mut *tx)
                .await?;
        let mut paused = Vec::with_capacity(ids.len());
        for id in ids {
            let id = Uuid::parse_str(&id)
                .map(CampaignId)
                .map_err(|e| StorageError::Corrupted(e.to_string()))?;
            apply_transition(&mut tx, id, CampaignState::Paused).await?;
            paused.push(id);
        }
        tx.commit().await?;
        Ok(paused)
    }
}
