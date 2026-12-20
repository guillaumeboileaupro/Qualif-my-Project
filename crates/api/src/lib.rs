//! API REST locale v1 (Axum).
//!
//! Garde-fous en place dès T02 (SECURITY.md) : jeton local comparé en temps constant,
//! refus des origines navigateur non autorisées, limite de taille, `Content-Type` JSON obligatoire,
//! validation JSON Schema puis typage strict, erreurs sans écho du contenu reçu.
//! Export et suppression de campagne répondent `501 not_implemented` jusqu'à T14.

mod campaigns;
mod dashboard;
mod error;
mod execution;
mod projects;
mod validation;

use std::{fmt, sync::Arc};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use qmp_contracts::{
    MAX_API_BODY_BYTES,
    api::{ErrorCode, Health},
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
    /// Socket Unix de la passerelle hôte (`qmp-gateway`).
    pub gateway_socket: std::path::PathBuf,
    /// Serveur Ollama local et modèle, pour l'analyse IA consultative (T11). Absent : seules les
    /// campagnes sans fournisseur IA obtiennent une analyse complète.
    pub ollama: Option<qmp_ai::ollama::Ollama>,
}

/// État partagé des requêtes.
#[derive(Debug)]
pub struct AppState {
    pub config: ApiConfig,
    pub storage: Arc<qmp_storage::Storage>,
    executions: execution::Executions,
}

/// Construit le routeur de l'API. À appeler dans un runtime Tokio : les campagnes approuvées
/// s'exécutent en arrière-plan. Au démarrage du processus, appeler d'abord
/// [`qmp_storage::Storage::pause_interrupted`] : une campagne interrompue redevient reprenable.
///
/// # Errors
/// Un schéma publié ne compile pas : l'API refuse de démarrer plutôt que de répondre 500.
pub fn router(config: ApiConfig, storage: Arc<qmp_storage::Storage>) -> Result<Router, String> {
    validation::ensure_ready()?;
    let state = Arc::new(AppState {
        config,
        storage,
        executions: execution::Executions::default(),
    });
    let protected = Router::new()
        .route(
            "/v1/projects",
            post(projects::register_project).get(projects::list),
        )
        .route(
            "/v1/projects/{id}/documents",
            post(projects::submit_documents),
        )
        .route(
            "/v1/campaigns",
            post(campaigns::create).get(campaigns::list),
        )
        .route(
            "/v1/campaigns/{id}",
            get(campaigns::get).delete(campaign_op),
        )
        .route("/v1/campaigns/{id}/plan", post(campaigns::revise))
        .route(
            "/v1/campaigns/{id}/supplements",
            post(campaigns::supplement),
        )
        .route(
            "/v1/campaigns/{id}/requalifications",
            post(campaigns::requalify),
        )
        .route("/v1/campaigns/{id}/patch", get(campaigns::patch))
        .route("/v1/campaigns/{id}/approve", post(campaigns::approve))
        .route("/v1/campaigns/{id}/resume", post(campaigns::resume))
        .route("/v1/campaigns/{id}/cancel", post(campaigns::cancel))
        .route("/v1/campaigns/{id}/results", get(campaigns::results))
        .route("/v1/campaigns/{id}/steps", get(campaigns::steps))
        .route(
            "/v1/campaigns/{id}/artifacts/{sha256}",
            get(campaigns::artifact),
        )
        .route("/v1/campaigns/{id}/export", get(campaign_op))
        .fallback(|| async {
            Failure::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "ressource inconnue",
            )
        })
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(state.clone(), require_token));

    Ok(Router::new()
        .route("/v1/health", get(health))
        .merge(dashboard::routes())
        .merge(protected)
        .layer(middleware::from_fn_with_state(state, check_origin))
        .layer(DefaultBodyLimit::max(MAX_API_BODY_BYTES)))
}

/// Jeton d'un en-tête `Authorization: Bearer <jeton>` ; le schéma est insensible à la casse
/// (RFC 9110 §11.1).
fn bearer_token(value: &[u8]) -> Option<&[u8]> {
    let (scheme, token) = value.split_at_checked(7)?;
    scheme.eq_ignore_ascii_case(b"bearer ").then_some(token)
}

async fn check_origin(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    match request.headers().get(header::ORIGIN) {
        Some(origin) if !state.config.allowed_origins.contains(origin) => Err(Failure::new(
            StatusCode::FORBIDDEN,
            ErrorCode::ForbiddenOrigin,
            "origine non autorisee",
        )),
        _ => Ok(next.run(request).await),
    }
}

async fn require_token(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| bearer_token(v.as_bytes()));
    match presented {
        Some(token) if state.config.token.matches(token) => Ok(next.run(request).await),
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

async fn campaign_op(Path(id): Path<String>) -> Failure {
    if Uuid::parse_str(&id).is_err() {
        return Failure::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "campagne inconnue",
        );
    }
    not_implemented("T14")
}
