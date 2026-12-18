//! Cache des avis IA (T11), partagé entre campagnes d'un même SHA et contexte.

use qmp_contracts::{api::CampaignId, gateway::ArtifactRef};

use crate::{Storage, StorageError, artifact_ref, now};

impl Storage {
    /// Enregistrement en cache pour une clé, relu et vérifié. `None` si absent, ou si l'artefact
    /// manque ou est altéré : l'appel est alors refait.
    ///
    /// # Errors
    /// Erreur de base de données.
    pub async fn ai_cached(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        let sha: Option<String> =
            sqlx::query_scalar("SELECT record_sha256 FROM ai_cache WHERE cache_key = ?")
                .bind(key)
                .fetch_optional(&self.pool)
                .await?;
        let Some(sha) = sha else {
            return Ok(None);
        };
        match self.artifacts.read(&artifact_ref(sha)?) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(
                StorageError::ArtifactMissing(_)
                | StorageError::ArtifactCorrupt(_)
                | StorageError::UnsafePath(_),
            ) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Met en cache l'enregistrement d'un appel réussi. Une clé déjà présente est conservée.
    ///
    /// # Errors
    /// Clé invalide, artefact inconnu, erreur de base de données.
    pub async fn remember_ai(
        &self,
        campaign: CampaignId,
        key: &str,
        record: &ArtifactRef,
    ) -> Result<(), StorageError> {
        let mut tx = self.write_tx().await?;
        sqlx::query(
            // `ON CONFLICT` et non `OR IGNORE`, qui passerait aussi sous silence les contraintes.
            "INSERT INTO ai_cache (cache_key, campaign_id, record_sha256, created_at)
             VALUES (?, ?, ?, ?) ON CONFLICT (cache_key) DO NOTHING",
        )
        .bind(key)
        .bind(campaign.0.to_string())
        .bind(record.as_str())
        .bind(now())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
