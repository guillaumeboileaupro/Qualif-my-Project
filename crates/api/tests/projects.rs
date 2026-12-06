//! T04 de bout en bout : dépôt Git synthétique, passerelle réelle sur socket Unix, stockage,
//! API. Enregistrement (F01) et ingestion documentaire avec provenance (F02).

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use qmp_api::{ApiConfig, ApiToken, router};
use qmp_gateway::{
    git::{GitConfig, GitOps},
    server,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "test-token-0123456789abcdef0123456789";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn commit(dir: &Path, files: &[(&str, &str)]) -> String {
    for (path, content) in files {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().unwrap_or(dir)).unwrap_or_else(|e| panic!("{e}"));
        fs::write(&p, content).unwrap_or_else(|e| panic!("{e}"));
        git(dir, &["add", "--", path]);
    }
    git(dir, &["commit", "-q", "--allow-empty", "-m", "c"]);
    git(dir, &["rev-parse", "HEAD"])
}

struct Env {
    _tmp: TempDir,
    app: Router,
    repo: PathBuf,
    outside: PathBuf,
}

/// Dépôt local sous une racine autorisée, passerelle sur un socket privé, API branchée dessus.
async fn env(gateway_running: bool) -> Env {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let base = fs::canonicalize(tmp.path()).unwrap_or_else(|e| panic!("{e}"));
    let root = base.join("repos");
    let repo = root.join("app");
    fs::create_dir_all(&repo).unwrap_or_else(|e| panic!("{e}"));
    git(&repo, &["init", "-q", "-b", "main"]);
    let outside = base.join("outside");
    fs::create_dir_all(&outside).unwrap_or_else(|e| panic!("{e}"));
    git(&outside, &["init", "-q", "-b", "main"]);
    commit(&outside, &[("a", "a")]);

    let sock_dir = base.join("sock");
    fs::create_dir_all(&sock_dir).unwrap_or_else(|e| panic!("{e}"));
    fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("{e}"));
    let socket = sock_dir.join("gw.sock");
    if gateway_running {
        let ops = GitOps::new(GitConfig::new(base.join("gateway"), vec![root.clone()]))
            .unwrap_or_else(|e| panic!("{e}"));
        let listener = server::bind(&socket).unwrap_or_else(|e| panic!("{e}"));
        // Fil détaché : il se termine avec le processus de test.
        std::thread::spawn(move || {
            let _ = server::serve(&listener, &ops);
        });
    }
    let storage = qmp_storage::Storage::open(&base.join("data"))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let app = router(
        ApiConfig {
            token: ApiToken::new(TOKEN).unwrap_or_else(|e| panic!("{e}")),
            allowed_origins: Vec::new(),
            gateway_socket: socket,
        },
        Arc::new(storage),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    Env {
        _tmp: tmp,
        app,
        repo,
        outside,
    }
}

async fn post(app: &Router, uri: &str, body: &Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap_or_else(|e| panic!("{e}"));
    let response = app
        .clone()
        .oneshot(request)
        .await
        .unwrap_or_else(|e| match e {});
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .unwrap_or_else(|e| panic!("{e}"))
        .to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn assert_valid(schema: &str, value: &Value) {
    let validator = qmp_contracts::validator(schema).unwrap_or_else(|e| panic!("{e}"));
    assert!(validator.is_valid(value), "{schema} : {value}");
}

fn register(repo: &Path, git_ref: &str) -> Value {
    json!({"source": {"kind": "local", "path": repo.display().to_string()}, "git_ref": git_ref})
}

async fn registered(env: &Env) -> (String, String) {
    let (status, body) = post(&env.app, "/v1/projects", &register(&env.repo, "main")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    (
        body["id"].as_str().unwrap_or_default().to_owned(),
        body["commit_sha"].as_str().unwrap_or_default().to_owned(),
    )
}

fn doc(path: &str, kind: &str, provenance: &str, content: &str) -> Value {
    json!({"path": path, "kind": kind, "provenance": provenance, "content": content})
}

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
