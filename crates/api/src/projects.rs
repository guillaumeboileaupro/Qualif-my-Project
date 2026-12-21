//! Enregistrement de dépôts et ingestion documentaire (F01, F02 ; T04).
//!
//! - `POST /v1/projects` : la passerelle résout la ref en SHA, l'instantané est créé, son manifeste
//!   est conservé comme preuve de provenance. Réenregistrer la même source est idempotent.
//! - `POST /v1/projects/{id}/documents` : tous les documents sont vérifiés avant d'en stocker un
//!   seul. Un document `documented` doit être identique, octet pour octet, au fichier du même chemin
//!   dans l'instantané du SHA. Les documents `inferred` restent à valider par l'utilisateur.

use std::{sync::Arc, time::Duration};

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use qmp_contracts::{
    api::{
        DocumentReceipt, ErrorCode, Project, ProjectId, ProjectList, ProjectSource,
        RegisterProjectRequest, SubmitDocumentsRequest, SubmitDocumentsResponse,
    },
    gateway::{
        GatewayErrorCode, GatewayOperation, GatewayOutcome, GatewayResult, SnapshotManifest,
    },
};
use qmp_domain::{CommitSha, DocumentKind, Provenance};
use qmp_gateway::client::ClientError;
use qmp_storage::{NewDocument, StorageError, VersionId};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{AppState, Failure, execution::exchange, validation};

/// Natures attendues d'un référentiel complet (F02).
const EXPECTED_KINDS: [DocumentKind; 4] = [
    DocumentKind::Specification,
    DocumentKind::Architecture,
    DocumentKind::Agents,
    DocumentKind::Readme,
];

/// Erreur 500. La réponse ne dit rien de plus ; le journal garde l'endroit du code.
#[track_caller]
pub(crate) fn internal() -> Failure {
    internal_from(&"etat inattendu")
}

/// Comme [`internal`], avec la cause dans le journal.
#[track_caller]
pub(crate) fn internal_from(cause: &dyn std::fmt::Display) -> Failure {
    let at = std::panic::Location::caller();
    tracing::error!("erreur interne, {}:{} : {cause}", at.file(), at.line());
    Failure::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        ErrorCode::Internal,
        "erreur interne",
    )
}

#[track_caller]
pub(crate) fn storage_failure(error: &StorageError) -> Failure {
    internal_from(&format_args!("stockage : {error}"))
}

fn gateway_failure(code: GatewayErrorCode) -> Failure {
    let (status, code, message) = match code {
        GatewayErrorCode::PathNotAllowed => (
            StatusCode::FORBIDDEN,
            ErrorCode::PathNotAllowed,
            "dossier local hors des racines autorisees",
        ),
        GatewayErrorCode::RepoUnavailable => (
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::RepoUnavailable,
            "depot introuvable ou inaccessible",
        ),
        GatewayErrorCode::RefNotFound => (
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::RefNotFound,
            "reference ou SHA introuvable dans le depot",
        ),
        GatewayErrorCode::SnapshotTooLarge => (
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::SnapshotTooLarge,
            "depot trop volumineux pour un instantane",
        ),
        GatewayErrorCode::Busy => (
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::GatewayUnavailable,
            "passerelle occupee, reessayer",
        ),
        GatewayErrorCode::Timeout => (
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::GatewayUnavailable,
            "passerelle : delai depasse, reessayer",
        ),
        // Codes du runner : les opérations de conteneur passent par le moteur (`execution`).
        GatewayErrorCode::InvalidRequest
        | GatewayErrorCode::Unsupported
        | GatewayErrorCode::ImageNotAllowed
        | GatewayErrorCode::ImageUnavailable
        | GatewayErrorCode::UnknownStep
        | GatewayErrorCode::RunnerUnavailable
        | GatewayErrorCode::Internal => {
            return internal_from(&format_args!("passerelle : {code:?}"));
        }
    };
    Failure::new(status, code, message)
}

/// Appelle la passerelle hors du fil asynchrone.
async fn gateway_call(
    state: &AppState,
    operation: GatewayOperation,
) -> Result<GatewayResult, Failure> {
    let socket = state.config.gateway_socket.clone();
    match exchange(socket, operation, Duration::from_mins(15)).await {
        Ok(GatewayOutcome::Ok { result }) => Ok(result),
        Ok(GatewayOutcome::Error { code, .. }) => Err(gateway_failure(code)),
        Err(ClientError::Unavailable(kind)) => {
            tracing::warn!(?kind, "passerelle injoignable");
            Err(Failure::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::GatewayUnavailable,
                "passerelle hote injoignable, reessayer",
            ))
        }
        Err(ClientError::Protocol) => Err(internal_from(&ClientError::Protocol)),
    }
}

/// Version (projet, SHA) avec instantané ; le crée au besoin. Renvoie le manifeste.
pub(crate) async fn ensure_snapshot(
    state: &AppState,
    project: ProjectId,
    source: &ProjectSource,
    sha: &CommitSha,
) -> Result<(VersionId, SnapshotManifest), Failure> {
    let storage = &state.storage;
    let found = storage
        .version_snapshot(project, sha)
        .await
        .map_err(|e| storage_failure(&e))?;
    let (version, digest) = if let Some(found) = found {
        found
    } else {
        let result = gateway_call(
            state,
            GatewayOperation::GitSnapshot {
                source: source.clone(),
                commit_sha: sha.clone(),
            },
        )
        .await?;
        let GatewayResult::GitSnapshot { manifest } = result else {
            return Err(internal());
        };
        if manifest.commit_sha != *sha {
            return Err(internal());
        }
        let bytes = serde_json::to_vec(&manifest).map_err(|_| internal())?;
        let version = storage
            .ensure_version(project, sha)
            .await
            .map_err(|e| storage_failure(&e))?;
        let digest = storage
            .attach_snapshot(version, &bytes)
            .await
            .map_err(|e| storage_failure(&e))?;
        (version, digest)
    };
    let bytes = storage
        .artifacts()
        .read(&digest)
        .map_err(|e| storage_failure(&e))?;
    let manifest = serde_json::from_slice(&bytes).map_err(|_| internal())?;
    Ok((version, manifest))
}

pub async fn list(State(state): State<Arc<AppState>>) -> Result<Json<ProjectList>, Failure> {
    let list = state.storage.projects().await;
    list.map(Json).map_err(|e| storage_failure(&e))
}

pub async fn register_project(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Failure> {
    let request: RegisterProjectRequest =
        validation::parse("register-project-request", &headers, body)?;
    let result = gateway_call(
        &state,
        GatewayOperation::GitResolve {
            source: request.source.clone(),
            git_ref: request.git_ref.clone(),
        },
    )
    .await?;
    let GatewayResult::GitResolved {
        commit_sha,
        github_id,
    } = result
    else {
        return Err(internal());
    };
    let (id, created) = state
        .storage
        .register_project(&request.source, &request.git_ref, github_id)
        .await
        .map_err(|e| storage_failure(&e))?;
    ensure_snapshot(&state, id, &request.source, &commit_sha).await?;
    let record = state
        .storage
        .project(id)
        .await
        .map_err(|e| storage_failure(&e))?
        .ok_or_else(internal)?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(Project {
            id,
            source: record.source,
            git_ref: request.git_ref,
            commit_sha,
            github_id: record.github_id,
        }),
    )
        .into_response())
}

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

pub async fn submit_documents(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<SubmitDocumentsResponse>, Failure> {
    let not_found = || Failure::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "projet inconnu");
    let id = ProjectId(Uuid::parse_str(&id).map_err(|_| not_found())?);
    let request: SubmitDocumentsRequest =
        validation::parse("submit-documents-request", &headers, body)?;
    let project = state
        .storage
        .project(id)
        .await
        .map_err(|e| storage_failure(&e))?
        .ok_or_else(not_found)?;
    let (version, manifest) =
        ensure_snapshot(&state, id, &project.source, &request.commit_sha).await?;

    // Vérification complète avant tout stockage : une soumission est acceptée en entier ou pas du tout.
    let mut fields = Vec::new();
    for (i, doc) in request.documents.iter().enumerate() {
        if doc.provenance != qmp_domain::SubmittedProvenance::Documented {
            continue;
        }
        match manifest.file(&doc.path) {
            None => fields.push(format!("/documents/{i}/path")),
            Some(file) if file.sha256.as_str() != sha256_hex(doc.content.as_bytes()) => {
                fields.push(format!("/documents/{i}/content"));
            }
            Some(_) => {}
        }
    }
    if !fields.is_empty() {
        return Err(Failure::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::DocumentMismatch,
            "document declare documente absent de l'instantane ou different",
        )
        .with_fields(fields));
    }

    // Un seul lot transactionnel : un conflit sur un document validé n'enregistre aucun document.
    let provenances: Vec<Provenance> = request
        .documents
        .iter()
        .map(|doc| Provenance::from(doc.provenance))
        .collect();
    let batch: Vec<NewDocument<'_>> = request
        .documents
        .iter()
        .zip(&provenances)
        .map(|(doc, provenance)| NewDocument {
            path: &doc.path,
            kind: doc.kind,
            provenance: *provenance,
            content: doc.content.as_bytes(),
        })
        .collect();
    let statuses = state
        .storage
        .put_documents(version, &batch)
        .await
        .map_err(|e| match e {
            StorageError::AlreadyExists(_) => Failure::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "document deja valide par l'utilisateur : modification refusee",
            ),
            other => storage_failure(&other),
        })?;
    let receipts = request
        .documents
        .iter()
        .zip(provenances)
        .zip(statuses)
        .map(|((doc, provenance), status)| DocumentReceipt {
            path: doc.path.clone(),
            status,
            provenance,
        })
        .collect();

    let summary = state
        .storage
        .document_summary(version)
        .await
        .map_err(|e| storage_failure(&e))?;
    let missing_kinds = EXPECTED_KINDS
        .into_iter()
        .filter(|kind| !summary.iter().any(|(k, _)| k == kind))
        .collect();
    let requires_validation = summary.iter().any(|(_, p)| *p == Provenance::Inferred);
    Ok(Json(SubmitDocumentsResponse {
        commit_sha: request.commit_sha,
        documents: receipts,
        missing_kinds,
        requires_validation,
    }))
}
