//! T04 de bout en bout : dépôt Git synthétique, passerelle réelle sur socket Unix, stockage,
//! API. Enregistrement (F01) et ingestion documentaire avec provenance (F02).

mod common;

use axum::{Router, http::StatusCode};
use common::{Env, assert_valid, commit, doc, env, post, register, registered};
use serde_json::json;

// --- Enregistrement (F01) ---

#[tokio::test]
async fn registering_freezes_the_sha_and_is_idempotent() {
    let env = env(true).await;
    let head = commit(&env.repo, &[("README.md", "lisez-moi\n")]);
    let (status, body) = post(&env.app, "/v1/projects", &register(&env.repo, "main")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_valid("project", &body);
    assert_eq!(body["commit_sha"], head);
    assert_eq!(body["git_ref"], "main");

    // La ref avance : réenregistrer renvoie le même projet, figé sur le nouveau SHA.
    let next = commit(&env.repo, &[("README.md", "v2\n")]);
    let (status, again) = post(&env.app, "/v1/projects", &register(&env.repo, "main")).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["id"], body["id"]);
    assert_eq!(again["commit_sha"], next);
}

#[tokio::test]
async fn registration_errors_are_explicit_and_recoverable() {
    let env = env(true).await;
    commit(&env.repo, &[("a", "a")]);
    let cases = [
        (
            register(&env.outside, "main"),
            StatusCode::FORBIDDEN,
            "path_not_allowed",
        ),
        (
            register(&env.repo, "absente"),
            StatusCode::UNPROCESSABLE_ENTITY,
            "ref_not_found",
        ),
    ];
    for (body, status, code) in cases {
        let (got, reply) = post(&env.app, "/v1/projects", &body).await;
        assert_eq!(got, status, "{reply}");
        assert_eq!(reply["code"], code);
        assert_valid("api-error", &reply);
        assert!(
            !reply.to_string().contains(&*env.outside.to_string_lossy()),
            "chemin hote renvoye : {reply}"
        );
    }
    // Passerelle arrêtée : erreur temporaire, la même requête aboutit une fois relancée.
    let down = env_with_repo_of(&env, false).await;
    let (status, reply) = post(&down, "/v1/projects", &register(&env.repo, "main")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply["code"], "gateway_unavailable");
    let (status, _) = post(&env.app, "/v1/projects", &register(&env.repo, "main")).await;
    assert_eq!(status, StatusCode::CREATED);
}

/// API sans passerelle à l'écoute, pour simuler un arrêt de la passerelle.
async fn env_with_repo_of(_env: &Env, gateway_running: bool) -> Router {
    env(gateway_running).await.app
}

// --- Ingestion documentaire (F02) ---

#[tokio::test]
async fn documented_files_must_match_the_snapshot_byte_for_byte() {
    let env = env(true).await;
    commit(
        &env.repo,
        &[
            ("README.md", "lisez-moi\n"),
            ("docs/SPEC.md", "F1 : exigence\n"),
        ],
    );
    let (id, sha) = registered(&env).await;
    let uri = format!("/v1/projects/{id}/documents");

    let good = json!({"commit_sha": sha, "documents": [
        doc("docs/SPEC.md", "specification", "documented", "F1 : exigence\n"),
        doc("README.md", "readme", "documented", "lisez-moi\n"),
    ]});
    let (status, body) = post(&env.app, &uri, &good).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_valid("submit-documents-response", &body);
    assert_eq!(body["documents"][0]["status"], "created");
    assert_eq!(body["missing_kinds"], json!(["architecture", "agents"]));
    assert_eq!(body["requires_validation"], false);

    // Rejouer la même soumission : sans effet.
    let (_, replay) = post(&env.app, &uri, &good).await;
    assert_eq!(replay["documents"][0]["status"], "unchanged");
    assert_eq!(replay["documents"][1]["status"], "unchanged");

    // Contenu altéré ou chemin absent de l'instantané : refus de toute la soumission.
    let bad = json!({"commit_sha": sha, "documents": [
        doc("ARCHITECTURE.md", "architecture", "inferred", "proposition"),
        doc("docs/SPEC.md", "specification", "documented", "F1 : exigence modifiee\n"),
        doc("AGENTS.md", "agents", "documented", "absent du depot"),
    ]});
    let (status, body) = post(&env.app, &uri, &bad).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "document_mismatch");
    assert_eq!(
        body["fields"],
        json!(["/documents/1/content", "/documents/2/path"])
    );
    assert!(
        !body.to_string().contains("modifiee"),
        "contenu renvoye : {body}"
    );
    // Rien n'a été stocké, pas même le document inféré valide de la même soumission.
    let (_, after) = post(&env.app, &uri, &good).await;
    assert_eq!(after["missing_kinds"], json!(["architecture", "agents"]));
}

#[tokio::test]
async fn missing_specifications_yield_a_partial_referential_to_validate() {
    let env = env(true).await;
    commit(&env.repo, &[("main.py", "print('x')\n")]);
    let (id, sha) = registered(&env).await;
    let uri = format!("/v1/projects/{id}/documents");
    // Skill : aucune spécification dans le dépôt, référentiel reconstruit et marqué inféré.
    let skill = json!({"commit_sha": sha, "documents": [
        doc("SPECIFICATIONS.md", "specification", "inferred", "Hypothese : le script affiche x."),
        doc("ARCHITECTURE.md", "architecture", "inferred", "Un script unique."),
    ]});
    let (status, body) = post(&env.app, &uri, &skill).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["requires_validation"], true);
    assert_eq!(body["missing_kinds"], json!(["agents", "readme"]));
    assert!(
        body["documents"]
            .as_array()
            .is_some_and(|d| d.iter().all(|r| r["provenance"] == "inferred"))
    );
    // Révision du document inféré : remplacé, toujours à valider.
    let revised = json!({"commit_sha": sha, "documents": [
        doc("SPECIFICATIONS.md", "specification", "inferred", "Hypothese revue."),
    ]});
    let (_, body) = post(&env.app, &uri, &revised).await;
    assert_eq!(body["documents"][0]["status"], "replaced");
    assert_eq!(body["requires_validation"], true);
}

#[tokio::test]
async fn documents_for_another_existing_sha_are_snapshotted_on_demand() {
    let env = env(true).await;
    let old = commit(&env.repo, &[("SPEC.md", "ancienne\n")]);
    commit(&env.repo, &[("SPEC.md", "nouvelle\n")]);
    let (id, _) = registered(&env).await;
    let uri = format!("/v1/projects/{id}/documents");
    let body = json!({"commit_sha": old, "documents": [
        doc("SPEC.md", "specification", "documented", "ancienne\n"),
    ]});
    let (status, reply) = post(&env.app, &uri, &body).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["commit_sha"], old);

    let unknown = json!({"commit_sha": "a".repeat(40), "documents": [
        doc("SPEC.md", "specification", "inferred", "x"),
    ]});
    let (status, reply) = post(&env.app, &uri, &unknown).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    assert_eq!(reply["code"], "ref_not_found");
}

#[tokio::test]
async fn unknown_project_is_not_found() {
    let env = env(true).await;
    let uri = format!("/v1/projects/{}/documents", uuid::Uuid::new_v4());
    let body = json!({"commit_sha": "a".repeat(40), "documents": [
        doc("SPEC.md", "specification", "inferred", "x"),
    ]});
    let (status, reply) = post(&env.app, &uri, &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(reply["code"], "not_found");
}
