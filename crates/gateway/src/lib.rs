//! Passerelle hôte `qmp-gateway` (décision D2).
//!
//! - Décodage strict des requêtes : taille, JSON, schéma (bornes incluses), types Rust, version.
//! - Opérations Git typées ([`git`], T04) ; conteneurs (T06) et CLI IA (T11) répondent `unsupported`.
//! - Transport : socket Unix, une requête JSON par connexion ([`server`], [`client`]).

pub mod client;
pub mod git;
mod process;
pub mod server;

use std::sync::LazyLock;

use qmp_contracts::gateway::{
    GATEWAY_PROTOCOL_VERSION, GatewayErrorCode, GatewayOperation, GatewayRequest, GatewayResponse,
    GatewayResult, MAX_GATEWAY_MESSAGE_BYTES,
};

use crate::git::GitOps;

/// Exécute une requête décodée.
#[must_use]
pub fn handle(ops: &GitOps, request: &GatewayRequest) -> GatewayResponse {
    let result = match &request.operation {
        GatewayOperation::GitResolve { source, git_ref } => {
            ops.resolve(source, git_ref)
                .map(|(commit_sha, github_id)| GatewayResult::GitResolved {
                    commit_sha,
                    github_id,
                })
        }
        GatewayOperation::GitSnapshot { source, commit_sha } => ops
            .snapshot(source, commit_sha)
            .map(|manifest| GatewayResult::GitSnapshot { manifest }),
        GatewayOperation::RunnerStart { .. }
        | GatewayOperation::RunnerKill { .. }
        | GatewayOperation::AiInvoke { .. } => {
            return GatewayResponse::error(
                GatewayErrorCode::Unsupported,
                "operation non disponible dans cette version",
            );
        }
    };
    match result {
        Ok(result) => GatewayResponse::ok(result),
        Err(error) => {
            if let git::GitError::Internal(detail) = &error {
                // Diagnostic local de la passerelle ; jamais renvoyé au client.
                eprintln!("qmp-gateway: erreur interne : {detail}");
            }
            GatewayResponse::error(error.code(), &error.to_string())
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
