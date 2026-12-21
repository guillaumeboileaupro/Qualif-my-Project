//! Campagnes : plan, approbation unique, reprise, annulation et résultats (F03-F07 ; T05, T10).
//!
//! - `POST /v1/campaigns` détecte les technologies de l'instantané et présente un plan explicite ;
//!   la campagne attend l'approbation, rien ne s'exécute.
//! - `POST /v1/campaigns/{id}/approve` approuve exactement le plan lu (empreinte `plan_sha256`).
//! - `POST /v1/campaigns/{id}/plan` révise le plan ; `POST /v1/campaigns/{id}/resume` refuse un
//!   plan qui élargit les permissions approuvées.
//! - `POST /v1/campaigns/{id}/supplements` dépose un lot de tests complémentaires (T12), validé
//!   contre l'instantané et conservé en artefact ; le plan change et doit être réapprouvé.
//! - Approuvée ou reprise, la campagne s'exécute en arrière-plan ; `POST .../cancel` l'arrête et
//!   `GET .../results` donne les verdicts, une fois la campagne terminée.
//! - `POST /v1/campaigns/{id}/requalifications` crée, pour une campagne terminée, une campagne de
//!   requalification d'un patch candidat ; `GET /v1/campaigns/{id}/patch` exporte le patch si la
//!   comparaison le juge `improves` (T12).

use std::sync::Arc;

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use qmp_contracts::{
    api::{
        AiRequest, ApproveCampaignRequest, Campaign, CampaignId, CampaignList, CampaignScope,
        CampaignSteps, CreateCampaignRequest, ErrorCode, ExportedFile, PatchExport, PlanView,
        ProjectId, RequalifyRequest, RevisePlanRequest, SupplementRequest,
    },
    gateway::{ArtifactRef, OverlayFile, SnapshotManifest},
    plan::{CampaignPlan, ResourceBudget},
    result::{CampaignResult, PatchOutcome},
};
use qmp_domain::{CampaignState, CommitSha};
use qmp_engine::{
    PlanError,
    patches::{self, PatchError},
    supplements::{self, SupplementError},
};
use qmp_storage::{CampaignRecord, StorageError};
use uuid::Uuid;

use crate::{
    AppState, Failure, execution,
    projects::{ensure_snapshot, internal, internal_from, storage_failure},
    validation,
};

fn not_found() -> Failure {
    Failure::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "campagne inconnue",
    )
}

pub(crate) fn campaign_id(raw: &str) -> Result<CampaignId, Failure> {
    Uuid::parse_str(raw)
        .map(CampaignId)
        .map_err(|_| not_found())
}

/// Erreur de stockage d'une opération de campagne, en réponse API.
pub(crate) fn campaign_failure(error: StorageError) -> Failure {
    match error {
        StorageError::NotFound(_) => not_found(),
        StorageError::WrongState { .. } | StorageError::Transition(_) => Failure::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "operation impossible dans l'etat actuel de la campagne",
        ),
        StorageError::Conflict(_) => Failure::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "campagne modifiee simultanement, reessayer",
        ),
        StorageError::PlanMismatch => Failure::new(
            StatusCode::CONFLICT,
            ErrorCode::PlanMismatch,
            "le plan a change : le relire avant de l'approuver",
        ),
        StorageError::ApprovalRequired(_) => Failure::new(
            StatusCode::CONFLICT,
            ErrorCode::ApprovalRequired,
            "permissions elargies : nouvelle approbation du plan requise",
        ),
        other => storage_failure(&other),
    }
}

fn plan_failure(error: &PlanError) -> Failure {
    let (field, message) = match error {
        PlanError::UnknownComponent(_) => (
            "/scope/components",
            "composant absent de la detection pour ce SHA",
        ),
        PlanError::CloudConsentMissing => (
            "/ai/cloud_data_consent",
            "fournisseur IA cloud sans consentement explicite",
        ),
        PlanError::InvalidResources => ("/resources", "budget hors bornes"),
        PlanError::Serialization => return internal(),
    };
    Failure::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::InvalidValue,
        message,
    )
    .with_fields(vec![field.to_owned()])
}

fn supplement_failure(error: &SupplementError) -> Failure {
    let field = match error {
        SupplementError::Serialization => return internal(),
        SupplementError::UnsupportedTool => "/tool",
        SupplementError::NotPlanned => "/component",
        SupplementError::TooLarge
        | SupplementError::Duplicate(_)
        | SupplementError::OutsideComponent(_)
        | SupplementError::NotATestFile(_)
        | SupplementError::Exists(_) => "/files",
    };
    Failure::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::InvalidValue,
        "lot de tests complementaires refuse",
    )
    .with_fields(vec![field.to_owned()])
}

/// Construit le plan d'une version (instantané créé au besoin).
async fn plan_for(
    state: &AppState,
    project: ProjectId,
    sha: &CommitSha,
    scope: &CampaignScope,
    ai: &AiRequest,
    resources: Option<ResourceBudget>,
) -> Result<(qmp_storage::VersionId, CampaignPlan), Failure> {
    let record = state
        .storage
        .project(project)
        .await
        .map_err(|e| storage_failure(&e))?
        .ok_or_else(|| {
            Failure::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "projet inconnu")
        })?;
    let (version, manifest) = ensure_snapshot(state, project, &record.source, sha).await?;
    let plan =
        qmp_engine::build_plan(&manifest, scope, ai, resources).map_err(|e| plan_failure(&e))?;
    Ok((version, plan))
}

/// Vue publique : campagne, plan courant et état d'approbation (absents après purge).
async fn view(state: &AppState, record: CampaignRecord) -> Result<Campaign, Failure> {
    let mut summary = None;
    let planning = if record.state == CampaignState::Purged {
        let kept = state.storage.campaign_summary(record.id).await;
        summary = kept
            .map_err(campaign_failure)?
            .map(|s| serde_json::from_value(s).map_err(|_| internal()))
            .transpose()?;
        None
    } else {
        let stored = state
            .storage
            .campaign_plan(record.id)
            .await
            .map_err(campaign_failure)?;
        let approval = qmp_engine::approval(
            &stored.plan,
            stored.approved.as_ref().map(|(plan, sha)| (plan, sha)),
        );
        Some(PlanView {
            plan: stored.plan,
            sha256: stored.sha256,
            approval,
        })
    };
    Ok(Campaign {
        id: record.id,
        project_id: record.project_id,
        commit_sha: record.commit_sha,
        scope: record.scope,
        state: record.state,
        planning,
        summary,
    })
}

pub(crate) async fn current(state: &AppState, id: CampaignId) -> Result<Campaign, Failure> {
    let record = state.storage.campaign(id).await.map_err(campaign_failure)?;
    view(state, record).await
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Failure> {
    let request: CreateCampaignRequest =
        validation::parse("create-campaign-request", &headers, body)?;
    let (version, plan) = plan_for(
        &state,
        request.project_id,
        &request.commit_sha,
        &request.scope,
        &request.ai,
        request.resources,
    )
    .await?;
    let id = CampaignId(Uuid::new_v4());
    state
        .storage
        .create_planned_campaign(id, version, &request.scope, &plan)
        .await
        .map_err(campaign_failure)?;
    Ok((StatusCode::CREATED, Json(current(&state, id).await?)).into_response())
}

pub async fn list(State(state): State<Arc<AppState>>) -> Result<Json<CampaignList>, Failure> {
    let list = state.storage.campaigns().await;
    list.map(Json).map_err(campaign_failure)
}

pub async fn get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Campaign>, Failure> {
    Ok(Json(current(&state, campaign_id(&id)?).await?))
}

pub async fn revise(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Campaign>, Failure> {
    let id = campaign_id(&id)?;
    let request: RevisePlanRequest = validation::parse("revise-plan-request", &headers, body)?;
    let record = state.storage.campaign(id).await.map_err(campaign_failure)?;
    let (_, plan) = plan_for(
        &state,
        record.project_id,
        &record.commit_sha,
        &request.scope,
        &request.ai,
        request.resources,
    )
    .await?;
    // Les lots complémentaires restent tant que leur contrôle fonctionnel est prévu.
    let previous = state
        .storage
        .campaign_plan(id)
        .await
        .map_err(campaign_failure)?;
    let plan = supplements::carry_over(&previous.plan, plan);
    state
        .storage
        .revise_plan(id, &request.scope, &plan)
        .await
        .map_err(campaign_failure)?;
    Ok(Json(current(&state, id).await?))
}

/// Manifeste de l'instantané de la campagne.
async fn manifest_of(
    state: &AppState,
    record: &CampaignRecord,
) -> Result<SnapshotManifest, Failure> {
    let project = state
        .storage
        .project(record.project_id)
        .await
        .map_err(|e| storage_failure(&e))?
        .ok_or_else(internal)?;
    let (_, manifest) = ensure_snapshot(
        state,
        record.project_id,
        &project.source,
        &record.commit_sha,
    )
    .await?;
    Ok(manifest)
}

pub async fn supplement(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Campaign>, Failure> {
    let id = campaign_id(&id)?;
    let request: SupplementRequest = validation::parse("supplement-request", &headers, body)?;
    let record = state.storage.campaign(id).await.map_err(campaign_failure)?;
    // Vérifié avant de conserver l'artefact ; la révision le vérifie à nouveau.
    if !matches!(
        record.state,
        CampaignState::AwaitingApproval | CampaignState::Paused
    ) {
        return Err(campaign_failure(StorageError::WrongState {
            expected: CampaignState::AwaitingApproval,
            actual: record.state,
        }));
    }
    let stored = state
        .storage
        .campaign_plan(id)
        .await
        .map_err(campaign_failure)?;
    let manifest = manifest_of(&state, &record).await?;
    let planned = match supplements::validate(&stored.plan, &manifest, &request)
        .map_err(|e| supplement_failure(&e))?
    {
        None => None,
        Some(valid) => {
            let stored = state
                .storage
                .put_artifact(id, valid.bytes.as_slice())
                .await
                .map_err(campaign_failure)?;
            if stored != valid.planned.overlay {
                return Err(internal());
            }
            Some(valid.planned)
        }
    };
    let plan = supplements::with_supplement(&stored.plan, &request, planned);
    state
        .storage
        .revise_plan(id, &record.scope, &plan)
        .await
        .map_err(campaign_failure)?;
    Ok(Json(current(&state, id).await?))
}

fn patch_failure(error: &PatchError) -> Failure {
    let message = match error {
        PatchError::Serialization => return internal(),
        PatchError::TooLarge => "patch trop volumineux, avec les lots de tests repris",
        PatchError::Duplicate(_) => "fichier en double dans le patch",
        PatchError::TestFile(_) => "un patch ne modifie jamais un fichier de test",
        PatchError::Conflict(_) => "fichier en conflit avec le depot ou un lot de tests",
        PatchError::Unchanged(_) => "fichier identique a l'original",
    };
    Failure::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::InvalidValue,
        message,
    )
    .with_fields(vec!["/files".to_owned()])
}

pub(crate) fn invalid_state(message: &str) -> Failure {
    Failure::new(StatusCode::CONFLICT, ErrorCode::InvalidState, message)
}

pub async fn requalify(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Failure> {
    let base = campaign_id(&id)?;
    let request: RequalifyRequest = validation::parse("requalify-request", &headers, body)?;
    let storage = &state.storage;
    let record = storage.campaign(base).await.map_err(campaign_failure)?;
    if record.state != CampaignState::Completed {
        return Err(invalid_state(
            "seule une campagne terminee peut etre requalifiee",
        ));
    }
    // Le plan exécuté : celui qui a produit le résultat d'origine.
    let (mut plan, _) = storage
        .campaign_plan(base)
        .await
        .map_err(campaign_failure)?
        .approved
        .ok_or_else(internal)?;
    if plan.patch.is_some() {
        return Err(invalid_state(
            "campagne de requalification : soumettre le patch complet sur la campagne d'origine",
        ));
    }
    let manifest = manifest_of(&state, &record).await?;
    let batches = plan
        .supplements
        .iter()
        .map(|s| storage.artifacts().read(&s.overlay))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| storage_failure(&e))?;
    let largest = batches.iter().map(Vec::len).max().unwrap_or(0);
    let valid = patches::validate(base, &plan, &manifest, &request.files, largest)
        .map_err(|e| patch_failure(&e))?;
    let overlay = valid.planned.overlay.clone();
    plan.patch = Some(valid.planned);
    let id = CampaignId(Uuid::new_v4());
    storage
        .create_planned_campaign(id, record.version, &record.scope, &plan)
        .await
        .map_err(campaign_failure)?;
    let stored = storage
        .put_artifact(id, valid.bytes.as_slice())
        .await
        .map_err(campaign_failure)?;
    if stored != overlay {
        return Err(internal());
    }
    // La nouvelle campagne référence aussi les lots repris.
    for bytes in &batches {
        storage
            .put_artifact(id, bytes.as_slice())
            .await
            .map_err(campaign_failure)?;
    }
    Ok((StatusCode::CREATED, Json(current(&state, id).await?)).into_response())
}

pub async fn patch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<PatchExport>, Failure> {
    let id = campaign_id(&id)?;
    let storage = &state.storage;
    let record = storage.campaign(id).await.map_err(campaign_failure)?;
    let stored = storage.campaign_plan(id).await.map_err(campaign_failure)?;
    // Le patch exécuté ; avant approbation, celui du plan courant.
    let plan = stored.approved.map_or(stored.plan, |(plan, _)| plan);
    let planned = plan.patch.ok_or_else(|| {
        Failure::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "campagne sans patch",
        )
    })?;
    let outcome = storage
        .campaign_result(id)
        .await
        .map_err(campaign_failure)?
        .and_then(|r| r.comparison)
        .map(|c| c.outcome);
    // Un patch qui affaiblit les tests, régresse ou ne prouve rien n'est jamais exporté (F10).
    if outcome != Some(PatchOutcome::Improves) {
        return Err(invalid_state(
            "patch non verifie : seul un patch juge improves est exporte",
        ));
    }
    let bytes = storage
        .artifacts()
        .read(&planned.overlay)
        .map_err(|e| storage_failure(&e))?;
    let contents: Vec<OverlayFile> = serde_json::from_slice(&bytes).map_err(|_| internal())?;
    if contents.len() != planned.files.len() {
        return Err(internal());
    }
    let files = planned
        .files
        .into_iter()
        .zip(contents)
        .map(|(p, f)| ExportedFile {
            path: p.path,
            base_sha256: p.base_sha256,
            content: f.content,
        })
        .collect();
    Ok(Json(PatchExport {
        campaign_id: id,
        base_campaign: planned.base_campaign,
        commit_sha: record.commit_sha,
        outcome: PatchOutcome::Improves,
        files,
    }))
}

pub async fn approve(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Campaign>, Failure> {
    let id = campaign_id(&id)?;
    let request: ApproveCampaignRequest =
        validation::parse("approve-campaign-request", &headers, body)?;
    uninterrupted(async move {
        state
            .storage
            .approve_plan(id, &request.plan_sha256)
            .await
            .map_err(campaign_failure)?;
        launched(&state, id).await
    })
    .await
}

pub async fn resume(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Campaign>, Failure> {
    let id = campaign_id(&id)?;
    uninterrupted(async move {
        state
            .storage
            .resume_campaign(id)
            .await
            .map_err(campaign_failure)?;
        launched(&state, id).await
    })
    .await
}

/// Mène une opération à son terme même si le client se déconnecte : un changement d'état en base
/// ne doit jamais rester sans l'exécution ou l'arrêt qui l'accompagne.
pub(crate) async fn uninterrupted<T: Send + 'static>(
    operation: impl Future<Output = Result<T, Failure>> + Send + 'static,
) -> Result<T, Failure> {
    tokio::spawn(operation)
        .await
        .map_err(|e| internal_from(&e))?
}

/// Lance la campagne si elle est en cours, et renvoie son état au lancement. Approuvée pendant
/// une pause, elle attend une reprise explicite.
async fn launched(state: &Arc<AppState>, id: CampaignId) -> Result<Json<Campaign>, Failure> {
    let record = state.storage.campaign(id).await.map_err(campaign_failure)?;
    let running = record.state == CampaignState::Running;
    let campaign = view(state, record).await;
    if running {
        // Même si la réponse échoue : sinon la campagne resterait `running` sans exécution.
        execution::launch(state, id);
    }
    campaign.map(Json)
}

pub async fn cancel(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Campaign>, Failure> {
    let id = campaign_id(&id)?;
    uninterrupted(async move {
        state
            .storage
            .transition_campaign(id, CampaignState::Cancelled)
            .await
            .map_err(campaign_failure)?;
        execution::stop(&state, id);
        Ok(Json(current(&state, id).await?))
    })
    .await
}

pub async fn steps(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<CampaignSteps>, Failure> {
    let id = campaign_id(&id)?;
    state.storage.campaign(id).await.map_err(campaign_failure)?;
    let steps = state.storage.campaign_steps(id).await;
    steps.map(Json).map_err(campaign_failure)
}

/// Preuve d'une campagne, en JSON, telle qu'enregistrée.
pub async fn artifact(
    State(state): State<Arc<AppState>>,
    Path((id, digest)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, Failure> {
    let unknown = || {
        Failure::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "preuve inconnue pour cette campagne",
        )
    };
    let id = campaign_id(&id)?;
    let digest = ArtifactRef::try_from(digest).map_err(|_| unknown())?;
    let bytes = state
        .storage
        .campaign_artifact(id, &digest)
        .await
        .map_err(campaign_failure)?
        .ok_or_else(unknown)?;
    // Un artefact d'une autre nature (document soumis) n'est pas une preuve.
    serde_json::from_slice(&bytes)
        .map(Json)
        .map_err(|_| unknown())
}

pub async fn results(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<CampaignResult>, Failure> {
    let id = campaign_id(&id)?;
    state.storage.campaign(id).await.map_err(campaign_failure)?;
    let result = state
        .storage
        .campaign_result(id)
        .await
        .map_err(campaign_failure)?;
    result.map(Json).ok_or_else(|| {
        Failure::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "aucun resultat : campagne non terminee ou purgee",
        )
    })
}
