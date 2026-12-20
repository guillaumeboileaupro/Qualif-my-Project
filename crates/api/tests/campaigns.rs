//! T05 de bout en bout : détection d'un dépôt mixte, plan explicite, approbation unique,
//! révision et reprise sans élargissement implicite (F03, F04).

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::{Env, assert_valid, commit, env, get, post, register, settled, silent_gateway};
use serde_json::{Value, json};
use uuid::Uuid;

/// Dépôt mixte Rust + TypeScript + Python, avec du Java non pris en charge.
async fn mixed_project(env: &Env) -> (String, String) {
    commit(
        &env.repo,
        &[
            ("Cargo.toml", "[package]\nname = \"x\"\n"),
            ("Cargo.lock", ""),
            ("src/main.rs", "fn main() {}\n"),
            ("web/package.json", "{}\n"),
            ("web/tsconfig.json", "{}\n"),
            ("web/src/app.ts", "export {};\n"),
            ("api/pyproject.toml", "[project]\nname = \"api\"\n"),
            ("api/app.py", "print(1)\n"),
            ("legacy/Main.java", "class Main {}\n"),
        ],
    );
    let (status, body) = post(&env.app, "/v1/projects", &register(&env.repo, "main")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    (
        body["id"].as_str().unwrap_or_default().to_owned(),
        body["commit_sha"].as_str().unwrap_or_default().to_owned(),
    )
}

async fn create(env: &Env, body: &Value) -> (StatusCode, Value) {
    post(&env.app, "/v1/campaigns", body).await
}

fn uri(campaign: &Value, action: &str) -> String {
    let id = campaign["id"].as_str().unwrap_or_default();
    if action.is_empty() {
        format!("/v1/campaigns/{id}")
    } else {
        format!("/v1/campaigns/{id}/{action}")
    }
}

async fn approve(env: &Env, campaign: &Value, sha: &Value) -> (StatusCode, Value) {
    post(
        &env.app,
        &uri(campaign, "approve"),
        &json!({"plan_sha256": sha}),
    )
    .await
}

#[tokio::test]
async fn a_mixed_repository_gets_an_explicit_deterministic_plan_awaiting_approval() {
    let env = env(true).await;
    let (project, sha) = mixed_project(&env).await;
    let request = json!({"project_id": project, "commit_sha": sha, "scope": {"mode": "automatic"}});
    let (status, campaign) = create(&env, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{campaign}");
    assert_valid("campaign", &campaign);
    assert_eq!(campaign["state"], "awaiting_approval");
    assert_eq!(campaign["planning"]["approval"]["required"], true);
    let plan = &campaign["planning"]["plan"];
    let components: Vec<(&str, &str)> = plan["components"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            (
                c["root"].as_str().unwrap_or_default(),
                c["language"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        components,
        vec![(".", "rust"), ("api", "python"), ("web", "typescript")]
    );
    assert_eq!(
        plan["unverified"],
        json!([{"language": "jvm", "reason": "unsupported_language",
                "evidence": ["legacy/Main.java"], "file_count": 1}])
    );
    assert_eq!(
        plan["network"],
        json!({"preparation": true, "tests": false})
    );
    assert_eq!(plan["ai"], json!({"providers": [], "cloud_data": false}));

    // Même dépôt, même demande : même plan, même empreinte.
    let (_, again) = create(&env, &request).await;
    assert_ne!(again["id"], campaign["id"]);
    assert_eq!(again["planning"]["sha256"], campaign["planning"]["sha256"]);
    let (status, read) = get(&env.app, &uri(&campaign, "")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read, campaign);
}

#[tokio::test]
async fn invalid_scope_and_missing_consent_are_refused_before_any_campaign_exists() {
    let env = env(true).await;
    let (project, sha) = mixed_project(&env).await;
    let cases = [
        (
            json!({"mode": "custom", "axes": ["security"], "components": ["legacy"]}),
            json!({"providers": []}),
            "/scope/components",
        ),
        (
            json!({"mode": "automatic"}),
            json!({"providers": ["codex"]}),
            "/ai/cloud_data_consent",
        ),
    ];
    for (scope, ai, field) in cases {
        let (status, body) = create(
            &env,
            &json!({"project_id": project, "commit_sha": sha, "scope": scope, "ai": ai}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["code"], "invalid_value");
        assert_eq!(body["fields"], json!([field]));
    }
    let (status, body) = create(
        &env,
        &json!({"project_id": Uuid::new_v4(), "commit_sha": sha, "scope": {"mode": "automatic"}}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn only_the_exact_plan_read_can_be_approved_once() {
    let mut env = env(true).await;
    let (project, sha) = mixed_project(&env).await;
    // Instantané déjà pris : seule l'exécution attend une réponse.
    let _silent = silent_gateway(&mut env);
    let (_, campaign) = create(
        &env,
        &json!({"project_id": project, "commit_sha": sha,
                "scope": {"mode": "custom", "axes": ["functional"], "components": ["api"]}}),
    )
    .await;
    let read_sha = campaign["planning"]["sha256"].clone();

    // Le plan change entre la lecture et l'approbation : l'ancienne empreinte est refusée.
    let (status, revised) = post(
        &env.app,
        &uri(&campaign, "plan"),
        &json!({"scope": {"mode": "custom", "axes": ["functional", "security"], "components": ["api"]}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{revised}");
    assert_ne!(revised["planning"]["sha256"], read_sha);
    let (status, body) = approve(&env, &campaign, &read_sha).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "plan_mismatch");

    let (status, approved) = approve(&env, &campaign, &revised["planning"]["sha256"]).await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_valid("campaign", &approved);
    assert_eq!(approved["state"], "running");
    // Approbation répétée pendant l'exécution : sans effet, et l'API reste disponible.
    let (status, again) = approve(&env, &campaign, &revised["planning"]["sha256"]).await;
    assert_eq!(
        (status, &again["state"]),
        (StatusCode::OK, &json!("running"))
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(approved["planning"]["approval"]["required"], false);
    assert_eq!(
        approved["planning"]["approval"]["approved_plan_sha256"],
        revised["planning"]["sha256"]
    );
    // En cours : plus de révision, et la reprise n'a pas de sens.
    let (status, body) = post(
        &env.app,
        &uri(&campaign, "plan"),
        &json!({"scope": {"mode": "automatic"}}),
    )
    .await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!("invalid_state"))
    );
    let (status, body) = post(&env.app, &uri(&campaign, "resume"), &json!({})).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!("invalid_state"))
    );
}

#[tokio::test]
async fn resuming_after_a_widening_revision_requires_a_new_approval() {
    let env = env(true).await;
    let (project, sha) = mixed_project(&env).await;
    let (_, campaign) = create(
        &env,
        &json!({"project_id": project, "commit_sha": sha,
                "scope": {"mode": "custom", "axes": ["functional"], "components": ["api"]}}),
    )
    .await;
    let (status, _) = approve(&env, &campaign, &campaign["planning"]["sha256"]).await;
    assert_eq!(status, StatusCode::OK);
    // Pas de moteur de conteneurs derrière la passerelle : le moteur met la campagne en pause.
    let id = campaign["id"].as_str().unwrap_or_default();
    assert_eq!(settled(&env, id, Duration::from_secs(30)).await, "paused");

    // Révision qui ajoute Ollama et un composant : permissions élargies, nommées.
    let (status, revised) = post(
        &env.app,
        &uri(&campaign, "plan"),
        &json!({"scope": {"mode": "custom", "axes": ["functional"], "components": ["api", "web"]},
                "ai": {"providers": ["ollama"]}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{revised}");
    assert_eq!(revised["state"], "paused");
    assert_eq!(revised["planning"]["approval"]["required"], true);
    assert_eq!(
        revised["planning"]["approval"]["widened"],
        json!(["scope", "tools", "images", "downloads", "ai_providers"])
    );
    let (status, body) = post(&env.app, &uri(&campaign, "resume"), &json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "approval_required");

    // Nouvelle approbation : la campagne reste en pause, la reprise est un acte distinct.
    let (status, approved) = approve(&env, &campaign, &revised["planning"]["sha256"]).await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["state"], "paused");
    let (status, resumed) = post(&env.app, &uri(&campaign, "resume"), &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["state"], "running");
}

#[tokio::test]
async fn a_supplementary_batch_is_validated_kept_on_revision_and_approved_again() {
    let env = env(true).await;
    let (project, sha) = mixed_project(&env).await;
    let scope = json!({"mode": "custom", "axes": ["functional"], "components": ["api"]});
    let (_, campaign) = create(
        &env,
        &json!({"project_id": project, "commit_sha": sha, "scope": scope}),
    )
    .await;
    let (status, _) = approve(&env, &campaign, &campaign["planning"]["sha256"]).await;
    assert_eq!(status, StatusCode::OK);
    let id = campaign["id"].as_str().unwrap_or_default();
    assert_eq!(settled(&env, id, Duration::from_secs(30)).await, "paused");
    let batch = |files: Value| json!({"component": "api", "tool": "pytest", "files": files});
    let file = |path: &str| json!([{"path": path, "content": "def test_f01(): pass\n"}]);
    // Refus : fichier existant, hors du composant, outil sans tests nommés, contrôle non prévu.
    for (body, field) in [
        (batch(file("api/app.py")), "/files"),
        (batch(file("web/test_x.py")), "/files"),
        (
            json!({"component": "web", "tool": "npm_test", "files": file("web/x.test.ts")}),
            "/tool",
        ),
        (
            json!({"component": ".", "tool": "cargo_test", "files": file("tests/it.rs")}),
            "/tool",
        ),
        (
            json!({"component": ".", "tool": "pytest", "files": file("tests/test_x.py")}),
            "/component",
        ),
    ] {
        let (status, error) = post(&env.app, &uri(&campaign, "supplements"), &body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body} {error}");
        assert_eq!(error["fields"], json!([field]), "{error}");
    }
    // Lot accepté pendant la pause : nouvelle approbation exigée avant la reprise.
    let (status, with) = post(
        &env.app,
        &uri(&campaign, "supplements"),
        &batch(file("api/tests/test_new.py")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{with}");
    assert_eq!(
        with["planning"]["approval"]["widened"],
        json!(["supplements"])
    );
    let (status, body) = post(&env.app, &uri(&campaign, "resume"), &json!({})).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!("approval_required"))
    );
    // Une révision du même périmètre garde le lot ; sans l'axe fonctionnel, il disparaît.
    let (status, kept) = post(&env.app, &uri(&campaign, "plan"), &json!({"scope": scope})).await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(kept["planning"]["sha256"], with["planning"]["sha256"]);
    let security =
        json!({"scope": {"mode": "custom", "axes": ["security"], "components": ["api"]}});
    let (_, dropped) = post(&env.app, &uri(&campaign, "plan"), &security).await;
    assert!(
        dropped["planning"]["plan"].get("supplements").is_none(),
        "{dropped}"
    );
    // Retrait d'un lot : restriction, aucune nouvelle approbation.
    post(&env.app, &uri(&campaign, "plan"), &json!({"scope": scope})).await;
    let (status, removed) = post(&env.app, &uri(&campaign, "supplements"), &batch(json!([]))).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(
        removed["planning"]["approval"]["required"], false,
        "{removed}"
    );
}

#[tokio::test]
async fn a_running_campaign_can_be_cancelled_and_never_yields_results() {
    let mut env = env(true).await;
    let (project, sha) = mixed_project(&env).await;
    let silent = silent_gateway(&mut env);
    let (_, campaign) = create(
        &env,
        &json!({"project_id": project, "commit_sha": sha, "scope": {"mode": "automatic"}}),
    )
    .await;
    let conflict = (StatusCode::CONFLICT, json!("invalid_state"));
    // Campagne non terminée : pas de requalification, et pas de patch à exporter.
    let patch = json!({"files": [{"path": "api/app.py", "content": "x = 1\n"}]});
    let (status, body) = post(&env.app, &uri(&campaign, "requalifications"), &patch).await;
    assert_eq!((status, body["code"].clone()), conflict);
    let (status, _) = get(&env.app, &uri(&campaign, "patch")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Pas encore approuvée : rien à annuler, aucun résultat.
    let (status, body) = post(&env.app, &uri(&campaign, "cancel"), &json!({})).await;
    assert_eq!((status, body["code"].clone()), conflict);
    let (status, body) = get(&env.app, &uri(&campaign, "results")).await;
    assert_eq!((status, body["code"].clone()), conflict);

    let (status, _) = approve(&env, &campaign, &campaign["planning"]["sha256"]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = post(&env.app, &uri(&campaign, "cancel"), &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_valid("campaign", &body);
    assert_eq!(body["state"], "cancelled");
    // L'exécution en attente échoue ensuite : la campagne reste annulée.
    drop(silent);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, body) = get(&env.app, &uri(&campaign, "")).await;
    assert_eq!(body["state"], "cancelled");
    for action in ["cancel", "resume"] {
        let (status, body) = post(&env.app, &uri(&campaign, action), &json!({})).await;
        assert_eq!((status, body["code"].clone()), conflict, "{action}");
    }
    let (status, body) = get(&env.app, &uri(&campaign, "results")).await;
    assert_eq!((status, body["code"].clone()), conflict);
}

#[tokio::test]
async fn projects_and_campaigns_are_listed() {
    let env = env(true).await;
    let (_, empty) = get(&env.app, "/v1/campaigns").await;
    assert_eq!(empty, json!({"campaigns": [], "truncated": false}));
    let (project, sha) = mixed_project(&env).await;
    let (_, campaign) = create(
        &env,
        &json!({"project_id": project, "commit_sha": sha, "scope": {"mode": "automatic"}}),
    )
    .await;
    let (status, list) = get(&env.app, "/v1/campaigns").await;
    assert_eq!(status, StatusCode::OK);
    assert_valid("campaign-list", &list);
    let listed = &list["campaigns"][0];
    for key in ["id", "project_id", "commit_sha", "state"] {
        assert_eq!(listed[key], campaign[key], "{key}");
    }
    let (status, projects) = get(&env.app, "/v1/projects").await;
    assert_eq!(status, StatusCode::OK);
    assert_valid("project-list", &projects);
    assert_eq!(projects["projects"][0]["id"], json!(project));
    assert_eq!(projects["projects"][0]["source"], listed["source"]);
}

#[tokio::test]
async fn unknown_campaigns_are_not_found() {
    let env = env(true).await;
    let missing = json!({"id": Uuid::new_v4()});
    let (status, _) = get(&env.app, &uri(&missing, "")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = approve(&env, &missing, &json!("a".repeat(64))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for action in ["resume", "cancel"] {
        let (status, _) = post(&env.app, &uri(&missing, action), &json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
    }
    for read in ["results", "patch"] {
        let (status, _) = get(&env.app, &uri(&missing, read)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{read}");
    }
    let patch = json!({"files": [{"path": "a.py", "content": "x"}]});
    let (status, _) = post(&env.app, &uri(&missing, "requalifications"), &patch).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
