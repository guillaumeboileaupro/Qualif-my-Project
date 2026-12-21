//! Contrats JSON versionnés : API REST locale v1 et protocole de la passerelle hôte.
//!
//! Les schémas publiés dans `schemas/v1/` sont générés depuis ces types
//! (`qmp schema export`) ; un test vérifie qu'ils ne divergent pas.

pub mod api;
pub mod gateway;
pub mod local;
pub mod observation;
pub mod plan;
pub mod result;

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
        (
            "project-list",
            schema_for::<api::ProjectList>("project-list"),
        ),
        (
            "campaign-list",
            schema_for::<api::CampaignList>("campaign-list"),
        ),
        (
            "campaign-steps",
            schema_for::<api::CampaignSteps>("campaign-steps"),
        ),
        (
            "campaign-result",
            schema_for::<result::CampaignResult>("campaign-result"),
        ),
        (
            "revise-plan-request",
            schema_for::<api::RevisePlanRequest>("revise-plan-request"),
        ),
        (
            "requalify-request",
            schema_for::<api::RequalifyRequest>("requalify-request"),
        ),
        (
            "patch-export",
            schema_for::<api::PatchExport>("patch-export"),
        ),
        (
            "record-export-request",
            schema_for::<api::RecordExportRequest>("record-export-request"),
        ),
        (
            "purge-request",
            schema_for::<api::PurgeRequest>("purge-request"),
        ),
        (
            "public-signing-key",
            schema_for::<api::PublicSigningKey>("public-signing-key"),
        ),
        (
            "export-manifest",
            schema_for::<api::ExportManifest>("export-manifest"),
        ),
        (
            "supplement-request",
            schema_for::<api::SupplementRequest>("supplement-request"),
        ),
        (
            "approve-campaign-request",
            schema_for::<api::ApproveCampaignRequest>("approve-campaign-request"),
        ),
        ("api-error", schema_for::<api::ApiError>("api-error")),
        ("health", schema_for::<api::Health>("health")),
        (
            "submit-documents-response",
            schema_for::<api::SubmitDocumentsResponse>("submit-documents-response"),
        ),
        (
            "gateway-request",
            schema_for::<gateway::GatewayRequest>("gateway-request"),
        ),
        (
            "gateway-response",
            schema_for::<gateway::GatewayResponse>("gateway-response"),
        ),
    ]
}

/// Validateur d'un schéma publié, tel qu'appliqué en entrée de l'API et de la passerelle.
///
/// Les `format` (`uuid`, ...) sont vérifiés : en JSON Schema 2020-12 ils ne sont sinon que des
/// annotations, et le contrat publié ne serait pas celui réellement appliqué. Les tests de contrat
/// utilisent ce même validateur.
///
/// # Errors
/// Schéma inconnu ou non compilable.
pub fn validator(name: &str) -> Result<jsonschema::Validator, String> {
    let (_, schema) = all_schemas()
        .into_iter()
        .find(|(n, _)| *n == name)
        .ok_or_else(|| format!("schema inconnu : {name}"))?;
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(schema.as_value())
        .map_err(|e| format!("schema {name} non compilable : {e}"))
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
