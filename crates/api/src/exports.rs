//! Export et purge d'une campagne (F13, F14).
//!
//! - `GET /v1/campaigns/{id}/export` : archive ZIP déterministe, sans changement d'état.
//! - `POST /v1/campaigns/{id}/export` : le client a vérifié l'archive reçue ; son empreinte doit
//!   être celle que le serveur recalcule. La campagne passe à `exported`.
//! - `GET /v1/signing-key` : clé publique qui vérifie la signature des archives.
//! - `DELETE /v1/campaigns/{id}` : purge définitive, seulement d'une campagne exportée et sur
//!   présentation de l'empreinte de l'archive détenue.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State, rejection::BytesRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use qmp_contracts::{
    api::{Campaign, CampaignId, ErrorCode, PublicSigningKey, PurgeRequest, RecordExportRequest},
    gateway::{ArtifactRef, OverlayFile},
    result::PatchOutcome,
};
use qmp_domain::CampaignState;
use qmp_report::{Archive, BuildError, Input, signing::Signer};
use qmp_storage::PurgeOptions;

use crate::{
    AppState, Failure,
    campaigns::{campaign_failure, campaign_id, current, invalid_state, uninterrupted},
    projects::{internal, internal_from, storage_failure},
    validation,
};

/// Clé de signature, créée au premier usage. Bloquant.
fn signer(state: &AppState) -> Result<Signer, Failure> {
    let path = &state.config.signing_key;
    Signer::load_or_create(path).map_err(|e| {
        tracing::error!("cle de signature {} : {e}", path.display());
        Failure::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "cle de signature inutilisable : signing-key.pem doit etre une cle Ed25519 en mode 600",
        )
    })
}

pub async fn public_key(
    State(state): State<Arc<AppState>>,
) -> Result<Json<PublicSigningKey>, Failure> {
    let signer = tokio::task::spawn_blocking(move || signer(&state)).await;
    let key = signer.map_err(|e| internal_from(&e))??.public_key();
    Ok(Json(PublicSigningKey {
        public_key_pem: key.to_pem().map_err(|_| internal())?,
        sha256: ArtifactRef::try_from(key.fingerprint()).map_err(|_| internal())?,
    }))
}

/// Construit l'archive d'une campagne terminée ou déjà exportée.
async fn archive(state: &Arc<AppState>, id: CampaignId) -> Result<Archive, Failure> {
    let storage = &state.storage;
    let record = storage.campaign(id).await.map_err(campaign_failure)?;
    if !matches!(
        record.state,
        CampaignState::Completed | CampaignState::Exported
    ) {
        return Err(invalid_state("export impossible : campagne non terminee"));
    }
    let result = storage
        .campaign_result(id)
        .await
        .map_err(campaign_failure)?;
    let result = result.ok_or_else(internal)?;
    let steps = storage.campaign_steps(id).await.map_err(campaign_failure)?;
    let stored = storage.campaign_plan(id).await.map_err(campaign_failure)?;
    let (plan, _) = stored.approved.ok_or_else(internal)?;
    let state = state.clone();
    // Lectures vérifiées et empreintes : hors des fils de l'exécuteur asynchrone.
    let built = tokio::task::spawn_blocking(move || {
        let read = |digest: &ArtifactRef| {
            let bytes = state.storage.artifacts().read(digest);
            bytes.map_err(|e| storage_failure(&e))
        };
        let overlay = |digest: &ArtifactRef| -> Result<Vec<OverlayFile>, Failure> {
            serde_json::from_slice(&read(digest)?).map_err(|_| internal())
        };
        let advice = result.ai.iter().flat_map(|ai| &ai.assessments);
        let advice = advice.flat_map(|a| std::iter::once(&a.primary).chain(&a.confrontation));
        let cited = steps
            .steps
            .iter()
            .flat_map(|s| &s.evidence)
            .chain(result.controls.iter().flat_map(|c| &c.evidence))
            .chain(advice.map(|v| &v.evidence));
        let mut evidence = BTreeMap::new();
        for digest in cited {
            if !evidence.contains_key(digest.as_str()) {
                evidence.insert(digest.as_str().to_owned(), read(digest)?);
            }
        }
        let tests = plan.supplements.iter().map(|s| overlay(&s.overlay));
        let tests = tests.collect::<Result<_, _>>()?;
        // Comme `GET .../patch` : un patch qui n'est pas jugé `improves` ne sort jamais (F10).
        let improves =
            result.comparison.as_ref().map(|c| c.outcome) == Some(PatchOutcome::Improves);
        let patch = match plan.patch.as_ref().filter(|_| improves) {
            Some(patch) => overlay(&patch.overlay)?,
            None => Vec::new(),
        };
        let input = Input {
            result,
            plan,
            steps,
            evidence,
            tests,
            patch,
        };
        qmp_report::build(&input, &signer(&state)?).map_err(|e| match e {
            BuildError::TooLarge => Failure::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::PayloadTooLarge,
                "archive trop volumineuse",
            ),
            e @ BuildError::Invalid(_) => internal_from(&e),
        })
    });
    built.await.map_err(|e| internal_from(&e))?
}

/// Archive actuelle, si c'est bien celle que le client détient.
async fn held(
    state: &Arc<AppState>,
    id: CampaignId,
    sha256: &ArtifactRef,
) -> Result<Archive, Failure> {
    let archive = archive(state, id).await?;
    if archive.sha256 == *sha256 {
        return Ok(archive);
    }
    Err(Failure::new(
        StatusCode::CONFLICT,
        ErrorCode::Conflict,
        "cette archive n'est pas l'export actuel de la campagne : l'exporter a nouveau",
    ))
}

pub async fn download(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    let id = campaign_id(&id)?;
    let archive = archive(&state, id).await?;
    let name = format!("attachment; filename=\"qmp-{}.zip\"", id.0);
    let name = HeaderValue::from_str(&name).map_err(|_| internal())?;
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        ),
        (header::CONTENT_DISPOSITION, name),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
    ];
    Ok((headers, archive.bytes).into_response())
}

pub async fn record(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Campaign>, Failure> {
    let id = campaign_id(&id)?;
    let request: RecordExportRequest = validation::parse("record-export-request", &headers, body)?;
    uninterrupted(async move {
        let archive = held(&state, id, &request.archive_sha256).await?;
        let storage = &state.storage;
        let record = storage.campaign(id).await.map_err(campaign_failure)?;
        // Déjà enregistré : confirmer deux fois la même archive ne change rien.
        if record.state != CampaignState::Exported {
            let manifest = storage.put_artifact(id, archive.manifest.as_slice()).await;
            let manifest = manifest.map_err(campaign_failure)?;
            let recorded = storage.record_verified_export(id, &manifest).await;
            recorded.map_err(campaign_failure)?;
        }
        current(&state, id).await.map(Json)
    })
    .await
}

pub async fn purge(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Campaign>, Failure> {
    let id = campaign_id(&id)?;
    let request: PurgeRequest = validation::parse("purge-request", &headers, body)?;
    uninterrupted(async move {
        held(&state, id, &request.archive_sha256).await?;
        let options = PurgeOptions {
            keep_summary: request.keep_summary,
        };
        let purged = state.storage.purge_campaign(id, options).await;
        purged.map_err(campaign_failure)?;
        current(&state, id).await.map(Json)
    })
    .await
}
