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
        AiRequest, ApproveCampaignRequest, Campaign, CampaignId, CampaignScope,
        CreateCampaignRequest, ErrorCode, PlanView, ProjectId, RevisePlanRequest,
        SupplementRequest,
    },
    plan::{CampaignPlan, ResourceBudget},
    result::CampaignResult,
};
use qmp_domain::{CampaignState, CommitSha};
use qmp_engine::{
    PlanError,
    supplements::{self, SupplementError},
};
use qmp_storage::{CampaignRecord, StorageError};
use uuid::Uuid;

use crate::{
    AppState, Failure, execution,
    projects::{ensure_snapshot, internal, storage_failure},
    validation,
};

fn not_found() -> Failure {
    Failure::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "campagne inconnue",
    )
}

fn campaign_id(raw: &str) -> Result<CampaignId, Failure> {
    Uuid::parse_str(raw)
        .map(CampaignId)
        .map_err(|_| not_found())
}

/// Erreur de stockage d'une opération de campagne, en réponse API.
fn campaign_failure(error: StorageError) -> Failure {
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
    let planning = if record.state == CampaignState::Purged {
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
    })
}

async fn current(state: &AppState, id: CampaignId) -> Result<Campaign, Failure> {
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
    let project = state
        .storage
        .project(record.project_id)
        .await
        .map_err(|e| storage_failure(&e))?
        .ok_or_else(internal)?;
    let (_, manifest) = ensure_snapshot(
        &state,
        record.project_id,
        &project.source,
        &record.commit_sha,
    )
    .await?;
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
async fn uninterrupted<T: Send + 'static>(
    operation: impl Future<Output = Result<T, Failure>> + Send + 'static,
) -> Result<T, Failure> {
    tokio::spawn(operation).await.map_err(|_| internal())?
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
