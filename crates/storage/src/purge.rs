//! Export vérifié et purge (F13) : la purge n'est possible qu'après un export enregistré dont le
//! manifeste est revérifié au moment de purger. Seuls les artefacts que plus rien ne référence sont
//! supprimés ; un résumé n'est conservé que sur choix de l'utilisateur.
//!
//! La confirmation explicite de l'utilisateur est recueillie par l'API et la CLI (T13, T14) avant
//! l'appel ; le stockage garantit les conditions vérifiables (état, export, intégrité).

use qmp_contracts::{api::CampaignId, gateway::ArtifactRef};
use qmp_domain::CampaignState;
use sqlx::Row;

use crate::{
    Storage, StorageError, artifact_ref,
    campaigns::{apply_transition, require_state},
    now,
};

/// Options de purge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PurgeOptions {
    /// Conserver un résumé (identifiants, SHA, périmètre, manifeste exporté, dates). Désactivé par
    /// défaut.
    pub keep_summary: bool,
}

/// Bilan d'une purge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeReport {
    /// Artefacts supprimés du disque (non référencés par une autre campagne).
    pub removed_artifacts: Vec<ArtifactRef>,
    pub summary_kept: bool,
}

impl Storage {
    /// Enregistre l'export vérifié d'une campagne terminée (`completed` -> `exported`).
    ///
    /// # Errors
    /// [`StorageError::WrongState`] hors `completed`, [`StorageError::NotFound`] si le manifeste
    /// n'est pas enregistré, erreur d'intégrité si son contenu ne correspond pas à l'empreinte.
    pub async fn record_verified_export(
        &self,
        campaign: CampaignId,
        manifest: &ArtifactRef,
    ) -> Result<(), StorageError> {
        let mut tx = self.write_tx().await?;
        require_state(&mut tx, campaign, CampaignState::Completed).await?;
        let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM artifacts WHERE sha256 = ?")
            .bind(manifest.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        if known.is_none() {
            return Err(StorageError::NotFound(format!(
                "manifeste {}",
                manifest.as_str()
            )));
        }
        self.artifacts.verify(manifest)?;
        sqlx::query(
            "INSERT INTO exports (campaign_id, manifest_sha256, verified_at) VALUES (?, ?, ?)",
        )
        .bind(campaign.0.to_string())
        .bind(manifest.as_str())
        .bind(now())
        .execute(&mut *tx)
        .await?;
        apply_transition(&mut tx, campaign, CampaignState::Exported).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Purge une campagne exportée (`exported` -> `purged`).
    ///
    /// # Errors
    /// [`StorageError::WrongState`] hors `exported` ; [`StorageError::PurgeRefused`] si aucun export
    /// n'est enregistré ou si le manifeste est absent ou corrompu. Rien n'est supprimé en cas d'erreur.
    pub async fn purge_campaign(
        &self,
        campaign: CampaignId,
        options: PurgeOptions,
    ) -> Result<PurgeReport, StorageError> {
        let id = campaign.0.to_string();
        // Tenu jusqu'à la suppression des fichiers (voir `Storage::artifact_lock`).
        let _guard = self.artifact_lock.lock().await;
        let mut tx = self.write_tx().await?;
        require_state(&mut tx, campaign, CampaignState::Exported).await?;
        let export =
            sqlx::query("SELECT manifest_sha256, verified_at FROM exports WHERE campaign_id = ?")
                .bind(&id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(StorageError::PurgeRefused("aucun export verifie"))?;
        let manifest = artifact_ref(export.try_get(0)?)?;
        let exported_at: i64 = export.try_get(1)?;
        if self.artifacts.verify(&manifest).is_err() {
            return Err(StorageError::PurgeRefused(
                "manifeste d'export absent ou corrompu",
            ));
        }

        // Artefacts écrits ou référencés par la campagne (y compris preuves remplacées par un
        // rejeu), candidats à la suppression s'ils ne servent plus ailleurs.
        let candidates: Vec<String> = sqlx::query_scalar(
            "SELECT sha256 FROM artifact_owners WHERE campaign_id = ?1
             UNION SELECT sha256 FROM checkpoint_evidence WHERE campaign_id = ?1
             UNION SELECT manifest_sha256 FROM exports WHERE campaign_id = ?1",
        )
        .bind(&id)
        .fetch_all(&mut *tx)
        .await?;

        let summary = if options.keep_summary {
            let row = sqlx::query(
                "SELECT v.project_id, v.commit_sha, c.scope_json, c.created_at
                 FROM campaigns c JOIN versions v ON v.id = c.version_id WHERE c.id = ?",
            )
            .bind(&id)
            .fetch_one(&mut *tx)
            .await?;
            let scope: String = row.try_get(2)?;
            let summary = serde_json::json!({
                "campaign_id": id,
                "project_id": row.try_get::<String, _>(0)?,
                "commit_sha": row.try_get::<String, _>(1)?,
                "scope": serde_json::from_str::<serde_json::Value>(&scope)
                    .map_err(|e| StorageError::Corrupted(e.to_string()))?,
                "created_at": row.try_get::<i64, _>(3)?,
                "export_manifest_sha256": manifest.as_str(),
                "exported_at": exported_at,
                "purged_at": now(),
            });
            Some(summary.to_string())
        } else {
            None
        };

        sqlx::query("DELETE FROM checkpoints WHERE campaign_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM exports WHERE campaign_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM campaign_results WHERE campaign_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        // Avis IA produits par la campagne : prompts tirés de ses résultats.
        sqlx::query("DELETE FROM ai_cache WHERE campaign_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM artifact_owners WHERE campaign_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        // Plan courant et plan approuvé : chemins du dépôt, budget, permissions IA (F13).
        sqlx::query("DELETE FROM campaign_plans WHERE campaign_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE campaigns SET summary_json = ? WHERE id = ?")
            .bind(&summary)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        apply_transition(&mut tx, campaign, CampaignState::Purged).await?;

        let removed = crate::collect_unreferenced(&mut tx, candidates).await?;
        tx.commit().await?;

        // Après validation seulement : une interruption ici laisse des fichiers orphelins, supprimés
        // à la prochaine ouverture, jamais une ligne pointant vers un fichier absent.
        for digest in &removed {
            self.artifacts.remove(digest)?;
        }
        Ok(PurgeReport {
            removed_artifacts: removed,
            summary_kept: summary.is_some(),
        })
    }
}
