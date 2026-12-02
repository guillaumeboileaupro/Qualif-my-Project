//! API REST locale v1 (Axum).
//!
//! Garde-fous en place dès T02 (SECURITY.md) : jeton local comparé en temps constant,
//! refus des origines navigateur non autorisées, limite de taille, `Content-Type` JSON obligatoire,
//! validation JSON Schema puis typage strict, erreurs sans écho du contenu reçu.
//! Les opérations métier répondent `501 not_implemented` jusqu'aux tâches T03 et suivantes.

mod error;
mod validation;

use std::{fmt, sync::Arc};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Request, State, rejection::BytesRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use qmp_contracts::{
    MAX_API_BODY_BYTES,
    api::{
        CreateCampaignRequest, ErrorCode, Health, RegisterProjectRequest, SubmitDocumentsRequest,
    },
};
use subtle::ConstantTimeEq;
use uuid::Uuid;

pub use error::Failure;

/// Jeton d'accès local. Jamais affiché ni journalisé.
#[derive(Clone)]
pub struct ApiToken(Arc<[u8]>);

impl ApiToken {
    pub const MIN_LEN: usize = 32;

    /// # Errors
    /// Refuse un jeton de moins de [`Self::MIN_LEN`] octets.
    pub fn new(secret: &str) -> Result<Self, &'static str> {
        if secret.len() < Self::MIN_LEN {
            return Err("jeton trop court (32 octets minimum)");
        }
        Ok(Self(secret.as_bytes().into()))
    }

    fn matches(&self, candidate: &[u8]) -> bool {
        self.0.ct_eq(candidate).into()
    }
}

impl fmt::Debug for ApiToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiToken(<masque>)")
    }
}

/// Configuration de l'API.
#[derive(Debug, Clone)]
pub struct ApiConfig {
    pub token: ApiToken,
    /// Origines navigateur autorisées (ex. `http://127.0.0.1:8787` pour le dashboard).
    /// Une requête sans en-tête `Origin` (CLI, skill) n'est pas concernée.
    pub allowed_origins: Vec<HeaderValue>,
}

/// Construit le routeur de l'API.
///
/// # Errors
/// Un schéma publié ne compile pas : l'API refuse de démarrer plutôt que de répondre 500.
pub fn router(config: ApiConfig) -> Result<Router, String> {
    validation::ensure_ready()?;
    let config = Arc::new(config);
    let protected = Router::new()
        .route("/v1/projects", post(register_project))
        .route("/v1/projects/{id}/documents", post(submit_documents))
        .route("/v1/campaigns", post(create_campaign))
        .route("/v1/campaigns/{id}", get(campaign_op).delete(campaign_op))
        .route("/v1/campaigns/{id}/approve", post(campaign_op))
        .route("/v1/campaigns/{id}/resume", post(campaign_op))
        .route("/v1/campaigns/{id}/cancel", post(campaign_op))
        .route("/v1/campaigns/{id}/export", get(campaign_op))
        .fallback(|| async {
            Failure::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "ressource inconnue",
            )
        })
        .layer(middleware::from_fn_with_state(
            config.clone(),
            require_token,
        ));

    Ok(Router::new()
        .route("/v1/health", get(health))
        .merge(protected)
        .layer(middleware::from_fn_with_state(config, check_origin))
        .layer(DefaultBodyLimit::max(MAX_API_BODY_BYTES)))
}

/// Jeton d'un en-tête `Authorization: Bearer <jeton>` ; le schéma est insensible à la casse
/// (RFC 9110 §11.1).
fn bearer_token(value: &[u8]) -> Option<&[u8]> {
    let (scheme, token) = value.split_at_checked(7)?;
    scheme.eq_ignore_ascii_case(b"bearer ").then_some(token)
}

async fn check_origin(
    State(config): State<Arc<ApiConfig>>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    match request.headers().get(header::ORIGIN) {
        Some(origin) if !config.allowed_origins.contains(origin) => Err(Failure::new(
            StatusCode::FORBIDDEN,
            ErrorCode::ForbiddenOrigin,
            "origine non autorisee",
        )),
        _ => Ok(next.run(request).await),
    }
}

async fn require_token(
    State(config): State<Arc<ApiConfig>>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| bearer_token(v.as_bytes()));
    match presented {
        Some(token) if config.token.matches(token) => Ok(next.run(request).await),
        _ => Err(Failure::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "jeton absent ou invalide",
        )),
    }
}

async fn health() -> Json<Health> {
    Json(Health {
        status: "ok".to_owned(),
        api_version: qmp_contracts::CONTRACT_VERSION.to_owned(),
    })
}

fn not_implemented(task: &str) -> Failure {
    Failure::new(
        StatusCode::NOT_IMPLEMENTED,
        ErrorCode::NotImplemented,
        &format!("operation prevue en {task}"),
    )
}

async fn register_project(headers: HeaderMap, body: Result<Bytes, BytesRejection>) -> Failure {
    match validation::parse::<RegisterProjectRequest>("register-project-request", &headers, body) {
        Ok(_) => not_implemented("T04"),
        Err(failure) => failure,
    }
}

async fn submit_documents(
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Failure {
    if Uuid::parse_str(&id).is_err() {
        return Failure::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "projet inconnu");
    }
    match validation::parse::<SubmitDocumentsRequest>("submit-documents-request", &headers, body) {
        Ok(_) => not_implemented("T04"),
        Err(failure) => failure,
    }
}

async fn create_campaign(headers: HeaderMap, body: Result<Bytes, BytesRejection>) -> Failure {
    match validation::parse::<CreateCampaignRequest>("create-campaign-request", &headers, body) {
        Ok(_) => not_implemented("T05"),
        Err(failure) => failure,
    }
}

async fn campaign_op(Path(id): Path<String>) -> Failure {
    if Uuid::parse_str(&id).is_err() {
        return Failure::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "campagne inconnue",
        );
    }
    not_implemented("T03-T14")
}
