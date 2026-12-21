//! Tests de contrat : schémas publiés à jour, fixtures valides acceptées, invalides refusées.
//! Les fixtures vivent dans `tests/fixtures/contracts/{valid,invalid}/<schema>.<cas>.json`.

use std::{fs, path::PathBuf};

use qmp_contracts::{all_schemas, render};
use serde_json::Value;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn validator(name: &str) -> jsonschema::Validator {
    qmp_contracts::validator(name).unwrap_or_else(|e| panic!("{e}"))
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
        "campaign-result" => {
            serde_json::from_value::<qmp_contracts::result::CampaignResult>(v).is_ok()
        }
        "revise-plan-request" => serde_json::from_value::<api::RevisePlanRequest>(v).is_ok(),
        "supplement-request" => serde_json::from_value::<api::SupplementRequest>(v).is_ok(),
        "requalify-request" => serde_json::from_value::<api::RequalifyRequest>(v).is_ok(),
        "project-list" => serde_json::from_value::<api::ProjectList>(v).is_ok(),
        "campaign-steps" => serde_json::from_value::<api::CampaignSteps>(v).is_ok(),
        "campaign-list" => serde_json::from_value::<api::CampaignList>(v).is_ok(),
        "record-export-request" => serde_json::from_value::<api::RecordExportRequest>(v).is_ok(),
        "purge-request" => serde_json::from_value::<api::PurgeRequest>(v).is_ok(),
        "public-signing-key" => serde_json::from_value::<api::PublicSigningKey>(v).is_ok(),
        "export-manifest" => serde_json::from_value::<api::ExportManifest>(v).is_ok(),
        "patch-export" => serde_json::from_value::<api::PatchExport>(v).is_ok(),
        "approve-campaign-request" => {
            serde_json::from_value::<api::ApproveCampaignRequest>(v).is_ok()
        }
        "api-error" => serde_json::from_value::<api::ApiError>(v).is_ok(),
        "health" => serde_json::from_value::<api::Health>(v).is_ok(),
        "gateway-request" => serde_json::from_value::<gateway::GatewayRequest>(v).is_ok(),
        "gateway-response" => serde_json::from_value::<gateway::GatewayResponse>(v).is_ok(),
        "submit-documents-response" => {
            serde_json::from_value::<api::SubmitDocumentsResponse>(v).is_ok()
        }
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
    // Le type `Uuid` accepte aussi les formes sans tirets ou `urn:uuid:` : seul le schéma les refuse.
    const SCHEMA_ONLY: [&str; 8] = [
        "create-campaign-request.uuid-simple.json",
        "supplement-request.too-many-files.json",
        "requalify-request.empty.json",
        "revise-plan-request.components-empty.json",
        "revise-plan-request.budget-over-cap.json",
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

/// Les motifs publiés et les `TryFrom` des types appliquent exactement les mêmes règles : un client
/// qui valide avec le schéma n'a pas de refus surprise côté serveur, et inversement.
fn assert_pattern_matches_type<T>(cases: &[&str], type_accepts: impl Fn(String) -> bool)
where
    T: schemars::JsonSchema,
{
    let schema = schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<T>();
    let validator = jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(schema.as_value())
        .unwrap_or_else(|e| panic!("{e}"));
    for case in cases {
        assert_eq!(
            validator.is_valid(&Value::from(*case)),
            type_accepts((*case).to_owned()),
            "schema et type divergent sur {case:?}"
        );
    }
}

#[test]
fn git_ref_schema_matches_type() {
    use qmp_domain::GitRef;
    assert_pattern_matches_type::<GitRef>(
        &[
            "main",
            "feat/t02-x",
            "v1.2.3",
            "refs/heads/main",
            "460bbbb",
            "a@b",
            "@x",
            "a.locked",
            "",
            "-x",
            ".x",
            "/a",
            "a/",
            "a.",
            "a..b",
            "a//b",
            "a/.b",
            "x.lock",
            "a/b.LOCK",
            "@",
            "a@{0}",
            "a b",
            "a~1",
            "a^",
            "a:b",
            "a\\b",
            "a\nb",
        ],
        |s| GitRef::try_from(s).is_ok(),
    );
}

#[test]
fn document_path_schema_matches_type() {
    use qmp_domain::RelativeDocPath;
    assert_pattern_matches_type::<RelativeDocPath>(
        &[
            "README.md",
            "docs/a.md",
            ".github/ci.yml",
            "a b/c.md",
            "..a/b",
            "a/...",
            "",
            "/etc/passwd",
            "../x",
            "a/./b",
            "a//b",
            "a/",
            "a\\b",
            "a\u{0}b",
            "a\nb",
            "a\u{7f}b",
            "a\u{85}b",
            "a\u{9f}b",
        ],
        |s| RelativeDocPath::try_from(s).is_ok(),
    );
}

#[test]
fn local_repo_path_schema_matches_type() {
    use qmp_contracts::api::LocalRepoPath;
    assert_pattern_matches_type::<LocalRepoPath>(
        &[
            "/home/u/repo",
            "/a",
            "/a b/c",
            "/",
            "a/b",
            "/a/",
            "/a//b",
            "/a/../b",
            "/a/.",
            "/a\u{85}b",
            "/a\nb",
            "/a\u{a0}b",
        ],
        |s| LocalRepoPath::try_from(s).is_ok(),
    );
}

/// Les exemples JSON du skill (SKILL.md) restent conformes aux schémas publiés (T04.06).
#[test]
fn skill_examples_match_the_published_schemas() {
    let skill = fs::read_to_string(repo_root().join("SKILL.md")).unwrap_or_else(|e| panic!("{e}"));
    let mut checked = 0;
    for span in skill.split('`').skip(1).step_by(2) {
        let schema = if span.starts_with(r#"{"source""#) {
            "register-project-request"
        } else if span.starts_with(r#"{"commit_sha""#) {
            "submit-documents-request"
        } else {
            continue;
        };
        let value: Value = serde_json::from_str(span).unwrap_or_else(|e| panic!("{span} : {e}"));
        assert!(validator(schema).is_valid(&value), "{schema} : {span}");
        assert!(rust_accepts(schema, &value), "{schema} : {span}");
        checked += 1;
    }
    assert_eq!(checked, 3, "exemples du skill introuvables");
}
