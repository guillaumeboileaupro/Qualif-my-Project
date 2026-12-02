//! Tests de contrat : schémas publiés à jour, fixtures valides acceptées, invalides refusées.
//! Les fixtures vivent dans `tests/fixtures/contracts/{valid,invalid}/<schema>.<cas>.json`.

use std::{fs, path::PathBuf};

use qmp_contracts::{all_schemas, render};
use serde_json::Value;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn validator(name: &str) -> jsonschema::Validator {
    let (_, schema) = all_schemas()
        .into_iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("schema inconnu : {name}"));
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(schema.as_value())
        .unwrap_or_else(|e| panic!("schema {name} non compilable : {e}"))
}

fn fixtures(kind: &str) -> Vec<(String, String, Value)> {
    let dir = repo_root().join("tests/fixtures/contracts").join(kind);
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap_or_else(|e| panic!("{e}")).path();
        let file = path
            .file_name()
            .and_then(|f| f.to_str())
            .unwrap_or_default()
            .to_owned();
        let schema = file.split('.').next().unwrap_or_default().to_owned();
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file}: {e}"));
        let value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
        out.push((file, schema, value));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(!out.is_empty(), "aucune fixture dans {}", dir.display());
    out
}

/// Désérialise dans le type Rust correspondant : vérifie que schéma et types sont d'accord.
fn rust_accepts(schema: &str, value: &Value) -> bool {
    use qmp_contracts::{api, gateway};
    let v = value.clone();
    match schema {
        "register-project-request" => {
            serde_json::from_value::<api::RegisterProjectRequest>(v).is_ok()
        }
        "project" => serde_json::from_value::<api::Project>(v).is_ok(),
        "submit-documents-request" => {
            serde_json::from_value::<api::SubmitDocumentsRequest>(v).is_ok()
        }
        "create-campaign-request" => {
            serde_json::from_value::<api::CreateCampaignRequest>(v).is_ok()
        }
        "campaign" => serde_json::from_value::<api::Campaign>(v).is_ok(),
        "api-error" => serde_json::from_value::<api::ApiError>(v).is_ok(),
        "health" => serde_json::from_value::<api::Health>(v).is_ok(),
        "gateway-request" => serde_json::from_value::<gateway::GatewayRequest>(v).is_ok(),
        other => panic!("schema sans type : {other}"),
    }
}

#[test]
fn published_schemas_are_up_to_date() {
    let dir = repo_root()
        .join("schemas")
        .join(qmp_contracts::CONTRACT_VERSION);
    let schemas = all_schemas();
    for (name, schema) in &schemas {
        let path = dir.join(format!("{name}.json"));
        let published = fs::read_to_string(&path).unwrap_or_default();
        let generated = render(schema).unwrap_or_else(|e| panic!("{e}"));
        assert!(
            published == generated,
            "{} obsolete : lancer `cargo run -p qmp-cli -- schema export`",
            path.display()
        );
    }
    let published_count = fs::read_dir(&dir).map_or(0, Iterator::count);
    assert_eq!(
        published_count,
        schemas.len(),
        "fichier de schema orphelin dans {}",
        dir.display()
    );
}

#[test]
fn valid_fixtures_pass_schema_and_types() {
    for (file, schema, value) in fixtures("valid") {
        let errors: Vec<String> = validator(&schema)
            .iter_errors(&value)
            .map(|e| e.to_string())
            .collect();
        assert!(
            errors.is_empty(),
            "{file} refuse par le schema : {errors:?}"
        );
        assert!(
            rust_accepts(&schema, &value),
            "{file} refuse par les types Rust"
        );
    }
}

#[test]
fn invalid_fixtures_are_rejected_by_schema() {
    for (file, schema, value) in fixtures("invalid") {
        assert!(
            !validator(&schema).is_valid(&value),
            "{file} accepte par le schema"
        );
    }
}

#[test]
fn invalid_fixtures_are_rejected_by_types_where_expressible() {
    // Limites portées uniquement par le schéma (bornes numériques, tailles de listes) :
    // le schéma est obligatoire en entrée de l'API et de la passerelle.
    const SCHEMA_ONLY: [&str; 3] = [
        "submit-documents-request.empty.json",
        "gateway-request.limits-over-cap.json",
        "gateway-request.version-2.json",
    ];
    for (file, schema, value) in fixtures("invalid") {
        if SCHEMA_ONLY.contains(&file.as_str()) {
            continue;
        }
        assert!(
            !rust_accepts(&schema, &value),
            "{file} accepte par les types Rust"
        );
    }
}
