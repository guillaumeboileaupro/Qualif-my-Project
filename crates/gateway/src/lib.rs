//! Passerelle hôte `qmp-gateway` (décision D2).
//!
//! - Décodage strict des requêtes : taille, JSON, schéma (bornes incluses), types Rust, version.
//! - Opérations Git typées ([`git`], T04), sérialisées : elles partagent miroirs et instantanés.
//! - Conteneurs (T06) : étapes du registre figé, exécutées par [`qmp_runner`] sur l'instantané du
//!   SHA ; plusieurs étapes et un arrêt de campagne peuvent avancer en parallèle.
//! - Dépendances préparées (T07) : l'archive d'une étape de préparation est rangée sous
//!   `<données>/deps/<campagne>/<sha>/<composant>.tar` (dossiers 0700), jamais extraite sur l'hôte ;
//!   `runner_release` la supprime.
//! - Tests complémentaires (T12) : fichiers nouveaux validés contre l'instantané, écrits sous
//!   `<données>/overlays/<uuid>` le temps de l'étape et montés en lecture seule ([`overlay`]).
//! - CLI IA (T11) : `unsupported`.
//! - Transport : socket Unix, une requête JSON par connexion ([`server`], [`client`]).

pub mod client;
pub mod git;
mod overlay;
mod process;
mod runs;
pub mod server;

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::Duration,
};

use qmp_contracts::{
    api::CampaignId,
    gateway::{
        GATEWAY_PROTOCOL_VERSION, GatewayErrorCode, GatewayOperation, GatewayRequest,
        GatewayResponse, GatewayResult, MAX_GATEWAY_MESSAGE_BYTES,
    },
    plan::ComponentRoot,
};
use qmp_domain::{CommitSha, ImageDigest, redact::log_line};
use qmp_runner::{Deps, Job, Runner, RunnerError, StepRegistry};
use sha2::{Digest, Sha256};

use crate::git::{GitError, GitOps};

/// État de la passerelle partagé par les connexions.
#[derive(Debug)]
pub struct Gateway {
    git: Mutex<GitOps>,
    runner: Option<Runner>,
    steps: StepRegistry,
    /// Archives des dépendances préparées.
    deps_dir: PathBuf,
    /// Fichiers complémentaires, le temps d'une étape.
    overlays_dir: PathBuf,
    runs: runs::Runs,
}

/// Attente de la fin d'une étape orpheline de la même campagne.
const ORPHAN_WAIT: Duration = Duration::from_mins(1);

impl Gateway {
    /// Passerelle Git seule : les opérations de conteneur répondent `runner_unavailable`.
    #[must_use]
    pub fn new(git: GitOps) -> Self {
        let deps_dir = git.data_dir().join("deps");
        let overlays_dir = git.data_dir().join("overlays");
        Self {
            git: Mutex::new(git),
            runner: None,
            steps: StepRegistry::default(),
            deps_dir,
            overlays_dir,
            runs: runs::Runs::default(),
        }
    }

    /// Ajoute l'exécuteur et son registre figé d'étapes.
    #[must_use]
    pub fn with_runner(mut self, runner: Runner, steps: StepRegistry) -> Self {
        self.runner = Some(runner);
        self.steps = steps;
        self
    }

    fn git<T>(&self, f: impl FnOnce(&GitOps) -> Result<T, GitError>) -> Result<T, Failure> {
        let ops = self
            .git
            .lock()
            .map_err(|_| Failure::internal("verrou Git"))?;
        f(&ops).map_err(Failure::from)
    }

    fn campaign_deps(&self, campaign: CampaignId) -> PathBuf {
        self.deps_dir.join(campaign.0.to_string())
    }

    /// Archive des dépendances d'un composant pour un SHA et une image ; dossiers créés privés au
    /// besoin. L'image distingue les écosystèmes d'un même dossier (`pyproject.toml` et
    /// `package.json` côte à côte) : une préparation n'écrase jamais celle d'un autre.
    fn deps_archive(
        &self,
        campaign: CampaignId,
        sha: &CommitSha,
        component: &ComponentRoot,
        image: &ImageDigest,
    ) -> Result<PathBuf, Failure> {
        let dir = self.campaign_deps(campaign).join(sha.as_str());
        for d in [self.deps_dir.as_path(), &self.campaign_deps(campaign), &dir] {
            git::create_private_dir(d).map_err(Failure::from)?;
        }
        let mut hasher = Sha256::new();
        hasher.update(component.as_str().as_bytes());
        hasher.update([0]);
        hasher.update(image.as_str().as_bytes());
        let key = hex(&hasher.finalize());
        Ok(dir.join(format!("{key}.tar")))
    }

    fn runner(&self) -> Result<&Runner, Failure> {
        self.runner.as_ref().ok_or(Failure {
            code: GatewayErrorCode::RunnerUnavailable,
            message: "moteur Docker non configure ou injoignable".to_owned(),
            detail: None,
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Le composant doit être un dossier de l'instantané (qui ne contient aucun lien).
fn component_dir(tree: &Path, component: &ComponentRoot) -> Result<(), Failure> {
    match std::fs::symlink_metadata(tree.join(component.as_str())) {
        Ok(meta) if meta.is_dir() => Ok(()),
        _ => Err(Failure {
            code: GatewayErrorCode::InvalidRequest,
            message: "composant absent de l'instantane".to_owned(),
            detail: None,
        }),
    }
}

/// Échec d'une opération : code stable, message public, détail réservé au journal local.
struct Failure {
    code: GatewayErrorCode,
    message: String,
    detail: Option<String>,
}

impl Failure {
    fn internal(detail: &str) -> Self {
        Self {
            code: GatewayErrorCode::Internal,
            message: "erreur interne de la passerelle".to_owned(),
            detail: Some(detail.to_owned()),
        }
    }
}

impl From<GitError> for Failure {
    fn from(error: GitError) -> Self {
        let detail = match &error {
            GitError::Internal(d) => Some(d.clone()),
            _ => None,
        };
        Self {
            code: error.code(),
            message: error.to_string(),
            detail,
        }
    }
}

impl From<RunnerError> for Failure {
    fn from(error: RunnerError) -> Self {
        let (code, detail) = match &error {
            RunnerError::ImageNotAllowed => (GatewayErrorCode::ImageNotAllowed, None),
            RunnerError::ImageUnavailable => (GatewayErrorCode::ImageUnavailable, None),
            RunnerError::Unavailable => (GatewayErrorCode::RunnerUnavailable, None),
            RunnerError::Timeout => (GatewayErrorCode::Timeout, None),
            RunnerError::Internal(d) => (GatewayErrorCode::Internal, Some(d.clone())),
        };
        Self {
            code,
            message: error.to_string(),
            detail,
        }
    }
}

fn execute(gateway: &Gateway, operation: &GatewayOperation) -> Result<GatewayResult, Failure> {
    match operation {
        GatewayOperation::GitResolve { source, git_ref } => gateway
            .git(|ops| ops.resolve(source, git_ref))
            .map(|(commit_sha, github_id)| GatewayResult::GitResolved {
                commit_sha,
                github_id,
            }),
        GatewayOperation::GitSnapshot { source, commit_sha } => gateway
            .git(|ops| ops.snapshot(source, commit_sha))
            .map(|manifest| GatewayResult::GitSnapshot { manifest }),
        GatewayOperation::RunnerRun {
            campaign_id,
            source,
            commit_sha,
            component,
            image,
            step,
            limits,
            overlay,
            patch,
        } => {
            let runner = gateway.runner()?;
            let step = gateway.steps.get(step).ok_or(Failure {
                code: GatewayErrorCode::UnknownStep,
                message: "etape absente du registre".to_owned(),
                detail: None,
            })?;
            // L'instantané (et l'historique, pour l'étape qui le demande) est validé pour ce
            // dépôt, et créé au besoin, avant d'être monté.
            let (tree, history) = gateway.git(|ops| {
                ops.snapshot(source, commit_sha)?;
                let history = if step.history {
                    Some(ops.history(source, commit_sha)?)
                } else {
                    None
                };
                Ok((ops.snapshot_dir(commit_sha).join("tree"), history))
            })?;
            component_dir(&tree, component)?;
            overlay::check(&tree, component, patch, overlay)?;
            let added: Vec<&_> = patch.iter().chain(overlay).collect();
            let overlay = if added.is_empty() {
                None
            } else {
                Some(overlay::write(&gateway.overlays_dir, &added)?)
            };
            // Tenue jusqu'à la fin de l'étape, publication de l'archive comprise.
            let _claim = gateway.runs.claim(*campaign_id, ORPHAN_WAIT, || {
                runner.kill_campaign(*campaign_id)?;
                Ok(())
            })?;
            let deps_archive = match step.deps {
                Deps::None => None,
                Deps::Produce | Deps::Consume => {
                    Some(gateway.deps_archive(*campaign_id, commit_sha, component, image)?)
                }
            };
            let report = runner.run(&Job {
                campaign: *campaign_id,
                image,
                source: &tree,
                component,
                step,
                limits: *limits,
                deps_archive: deps_archive.as_deref(),
                overlay: overlay.as_ref().map(overlay::OverlayDir::path),
                history: history.as_deref(),
            })?;
            Ok(GatewayResult::RunnerFinished { report })
        }
        GatewayOperation::RunnerKill { campaign_id } => {
            let removed = gateway.runner()?.kill_campaign(*campaign_id)?;
            Ok(GatewayResult::RunnerKilled { removed })
        }
        GatewayOperation::RunnerRelease { campaign_id } => {
            let dir = gateway.campaign_deps(*campaign_id);
            let removed = dir.exists();
            git::remove_tree(&dir).map_err(Failure::from)?;
            Ok(GatewayResult::RunnerReleased { removed })
        }
        GatewayOperation::RunnerPull { image } => {
            let env_names = gateway.runner()?.pull(image)?;
            Ok(GatewayResult::RunnerPulled { env_names })
        }
        // Décision D1 non confirmée : l'usage automatisé des CLI par abonnement n'est pas
        // autorisé. Aucune CLI IA n'est lancée par la passerelle.
        GatewayOperation::AiInvoke { .. } => Err(Failure {
            code: GatewayErrorCode::Unsupported,
            message: "operation non disponible dans cette version".to_owned(),
            detail: None,
        }),
    }
}

/// Écrit une ligne de diagnostic sur la sortie d'erreur. Une sortie fermée n'arrête rien,
/// contrairement à `eprintln!`, qui panique.
pub fn log(message: &str) {
    let _ = writeln!(std::io::stderr(), "{}", log_line(message));
}

/// Exécute une requête décodée.
#[must_use]
pub fn handle(gateway: &Gateway, request: &GatewayRequest) -> GatewayResponse {
    match execute(gateway, &request.operation) {
        Ok(result) => GatewayResponse::ok(result),
        Err(failure) => {
            if let Some(detail) = failure.detail {
                // Diagnostic local de la passerelle ; jamais renvoyé au client.
                log(&format!("qmp-gateway: erreur interne : {detail}"));
            }
            GatewayResponse::error(failure.code, &failure.message)
        }
    }
}

/// Refus d'une requête. Les messages ne reprennent jamais le contenu reçu.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("message trop volumineux")]
    TooLarge,
    #[error("JSON invalide")]
    MalformedJson,
    #[error("requete non conforme au schema : {0:?}")]
    SchemaViolation(Vec<String>),
    #[error("valeur refusee par les types")]
    InvalidValue,
    #[error("version de protocole non supportee")]
    UnsupportedVersion,
    #[error("schema de la passerelle indisponible")]
    SchemaUnavailable,
}

static VALIDATOR: LazyLock<Option<jsonschema::Validator>> =
    LazyLock::new(|| qmp_contracts::validator("gateway-request").ok());

/// Décode et valide une requête.
///
/// # Errors
/// Voir [`DecodeError`] : toute requête non strictement conforme est refusée.
pub fn decode_request(bytes: &[u8]) -> Result<GatewayRequest, DecodeError> {
    if bytes.len() > MAX_GATEWAY_MESSAGE_BYTES {
        return Err(DecodeError::TooLarge);
    }
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| DecodeError::MalformedJson)?;
    let validator = VALIDATOR.as_ref().ok_or(DecodeError::SchemaUnavailable)?;
    let fields: Vec<String> = validator
        .iter_errors(&value)
        .map(|e| e.instance_path().to_string())
        .collect();
    if !fields.is_empty() {
        return Err(DecodeError::SchemaViolation(fields));
    }
    let request: GatewayRequest =
        serde_json::from_value(value).map_err(|_| DecodeError::InvalidValue)?;
    if request.protocol_version != GATEWAY_PROTOCOL_VERSION {
        return Err(DecodeError::UnsupportedVersion);
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KILL: &str = r#"{"protocol_version":1,"operation":{"op":"runner_kill","campaign_id":"0b6f4a8e-3c1d-4f6a-9b2e-7d5c8a1f2e3b"}}"#;

    #[test]
    fn gateway_schema_compiles() {
        assert!(VALIDATOR.is_some());
    }

    #[test]
    fn accepts_a_typed_operation() {
        assert!(decode_request(KILL.as_bytes()).is_ok());
    }

    #[test]
    fn rejects_oversized_message_before_parsing() {
        let big = vec![b' '; MAX_GATEWAY_MESSAGE_BYTES + 1];
        assert_eq!(decode_request(&big), Err(DecodeError::TooLarge));
    }

    #[test]
    fn rejects_malformed_json() {
        assert_eq!(decode_request(b"{"), Err(DecodeError::MalformedJson));
    }

    #[test]
    fn rejects_free_command_and_unknown_operation() {
        let extra = KILL.replace(r#""runner_kill","#, r#""runner_kill","command":"id","#);
        assert!(matches!(
            decode_request(extra.as_bytes()),
            Err(DecodeError::SchemaViolation(_))
        ));
        let exec = r#"{"protocol_version":1,"operation":{"op":"exec","argv":["id"]}}"#;
        assert!(matches!(
            decode_request(exec.as_bytes()),
            Err(DecodeError::SchemaViolation(_))
        ));
    }

    #[test]
    fn rejects_non_canonical_uuid_by_schema() {
        for id in [
            "0b6f4a8e3c1d4f6a9b2e7d5c8a1f2e3b",
            "urn:uuid:0b6f4a8e-3c1d-4f6a-9b2e-7d5c8a1f2e3b",
        ] {
            let req = KILL.replace("0b6f4a8e-3c1d-4f6a-9b2e-7d5c8a1f2e3b", id);
            // Erreur rapportée sur `/operation` (oneOf des opérations), avant le typage Rust
            // qui, lui, accepterait ces formes.
            assert!(
                matches!(
                    decode_request(req.as_bytes()),
                    Err(DecodeError::SchemaViolation(_))
                ),
                "{id}"
            );
        }
    }

    #[test]
    fn rejects_other_protocol_versions() {
        let v2 = KILL.replace(r#""protocol_version":1"#, r#""protocol_version":2"#);
        assert!(decode_request(v2.as_bytes()).is_err());
    }

    #[test]
    fn error_messages_do_not_echo_input() {
        let secret = r#"{"protocol_version":1,"operation":{"op":"runner_kill","campaign_id":"SECRET-TOKEN-123"}}"#;
        let err = decode_request(secret.as_bytes())
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(!err.contains("SECRET"), "{err}");
    }
}
