//! Contrats JSON versionnés : API REST locale v1 et protocole de la passerelle hôte.
//!
//! Les schémas publiés dans `schemas/v1/` sont générés depuis ces types
//! (`qmp schema export`) ; un test vérifie qu'ils ne divergent pas.

pub mod api;
pub mod gateway;

use schemars::{JsonSchema, Schema, generate::SchemaSettings};

/// Version des contrats, portée par le chemin `/v1` et par `schemas/v1`.
pub const CONTRACT_VERSION: &str = "v1";

/// Taille maximale d'un corps de requête API (octets).
pub const MAX_API_BODY_BYTES: usize = 16 * 1024 * 1024;

fn schema_for<T: JsonSchema>(id: &str) -> Schema {
    let mut schema = SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<T>();
    schema.insert(
        "$id".to_owned(),
        format!("https://qualif-my-project.local/schemas/{CONTRACT_VERSION}/{id}.json").into(),
    );
    schema
}

/// Tous les schémas publiés, par nom de fichier (sans extension).
#[must_use]
pub fn all_schemas() -> Vec<(&'static str, Schema)> {
    vec![
        (
            "register-project-request",
            schema_for::<api::RegisterProjectRequest>("register-project-request"),
        ),
        ("project", schema_for::<api::Project>("project")),
        (
            "submit-documents-request",
            schema_for::<api::SubmitDocumentsRequest>("submit-documents-request"),
        ),
        (
            "create-campaign-request",
            schema_for::<api::CreateCampaignRequest>("create-campaign-request"),
        ),
        ("campaign", schema_for::<api::Campaign>("campaign")),
        ("api-error", schema_for::<api::ApiError>("api-error")),
        ("health", schema_for::<api::Health>("health")),
        (
            "gateway-request",
            schema_for::<gateway::GatewayRequest>("gateway-request"),
        ),
    ]
}

/// Sérialisation canonique d'un schéma (JSON indenté, saut de ligne final).
///
/// # Errors
/// Erreur de sérialisation `serde_json` (non attendue pour un schéma généré).
pub fn render(schema: &Schema) -> serde_json::Result<String> {
    let mut out = serde_json::to_string_pretty(schema)?;
    out.push('\n');
    Ok(out)
}
