use std::{collections::HashMap, sync::LazyLock};

use axum::{
    body::Bytes,
    extract::rejection::BytesRejection,
    http::{HeaderMap, StatusCode, header},
};
use qmp_contracts::api::ErrorCode;
use serde::de::DeserializeOwned;

use crate::Failure;

type Validators = HashMap<&'static str, jsonschema::Validator>;

/// Tous les schémas compilés une fois. Une erreur est conservée pour que [`ensure_ready`]
/// la remonte au démarrage, au lieu d'un 500 découvert à la première requête.
static VALIDATORS: LazyLock<Result<Validators, String>> = LazyLock::new(|| {
    qmp_contracts::all_schemas()
        .into_iter()
        .map(|(name, _)| qmp_contracts::validator(name).map(|v| (name, v)))
        .collect()
});

/// # Errors
/// Premier schéma inconnu ou non compilable.
pub fn ensure_ready() -> Result<(), String> {
    VALIDATORS.as_ref().map(|_| ()).map_err(Clone::clone)
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

/// Contrôles d'entrée : type de contenu, taille, JSON, schéma, puis types Rust.
/// Les erreurs indiquent les champs fautifs (pointeurs JSON), jamais leurs valeurs.
pub fn parse<T: DeserializeOwned>(
    schema: &str,
    headers: &HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<T, Failure> {
    if !is_json(headers) {
        return Err(Failure::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ErrorCode::UnsupportedMediaType,
            "Content-Type application/json attendu",
        ));
    }
    let body = body.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Failure::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::PayloadTooLarge,
                "corps trop volumineux",
            )
        } else {
            Failure::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::MalformedJson,
                "corps illisible",
            )
        }
    })?;
    let value: serde_json::Value = serde_json::from_slice(&body).map_err(|_| {
        Failure::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::MalformedJson,
            "JSON invalide",
        )
    })?;
    let validator = VALIDATORS
        .as_ref()
        .ok()
        .and_then(|v| v.get(schema))
        .ok_or_else(|| {
            tracing::error!(schema, "schema introuvable");
            Failure::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                "erreur interne",
            )
        })?;
    let mut fields: Vec<String> = validator
        .iter_errors(&value)
        .map(|e| e.instance_path().to_string())
        .collect();
    if !fields.is_empty() {
        fields.sort();
        fields.dedup();
        return Err(Failure::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::SchemaViolation,
            "requete non conforme au schema",
        )
        .with_fields(fields));
    }
    serde_json::from_value(value).map_err(|_| {
        Failure::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::InvalidValue,
            "valeur refusee",
        )
    })
}
