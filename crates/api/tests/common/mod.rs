//! Banc de test partagé : dépôt Git synthétique, passerelle réelle sur socket Unix, stockage, API.
#![allow(dead_code)]

use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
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

pub const TOKEN: &str = "test-token-0123456789abcdef0123456789";

pub fn git(dir: &Path, args: &[&str]) -> String {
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

pub fn commit(dir: &Path, files: &[(&str, &str)]) -> String {
    for (path, content) in files {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().unwrap_or(dir)).unwrap_or_else(|e| panic!("{e}"));
        fs::write(&p, content).unwrap_or_else(|e| panic!("{e}"));
        git(dir, &["add", "--", path]);
    }
    git(dir, &["commit", "-q", "--allow-empty", "-m", "c"]);
    git(dir, &["rev-parse", "HEAD"])
}

pub struct Env {
    pub tmp: TempDir,
    pub app: Router,
    pub repo: PathBuf,
    pub outside: PathBuf,
    pub storage: Arc<qmp_storage::Storage>,
}

/// Dépôt local sous une racine autorisée, passerelle sur un socket privé, API branchée dessus.
/// La passerelle n'a pas de moteur de conteneurs : une campagne lancée se met en pause.
pub async fn env(gateway_running: bool) -> Env {
    env_with(gateway_running, None, None).await
}

/// Comme [`env`], avec un moteur de conteneurs et les étapes des adaptateurs.
pub async fn env_with(
    gateway_running: bool,
    runner: Option<qmp_runner::Runner>,
    ollama: Option<qmp_ai::ollama::Ollama>,
) -> Env {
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
        let mut gateway = qmp_gateway::Gateway::new(ops);
        if let Some(runner) = runner {
            gateway = gateway.with_runner(runner, qmp_adapters::step_registry());
        }
        let listener = server::bind(&socket).unwrap_or_else(|e| panic!("{e}"));
        // Fil détaché : il se termine avec le processus de test.
        std::thread::spawn(move || {
            let _ = server::serve(&listener, &gateway);
        });
    }
    let storage = qmp_storage::Storage::open(&base.join("data"))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let storage = Arc::new(storage);
    let app = api_with(socket, storage.clone(), ollama);
    Env {
        tmp,
        app,
        repo,
        outside,
        storage,
    }
}

pub fn api(gateway_socket: PathBuf, storage: Arc<qmp_storage::Storage>) -> Router {
    api_with(gateway_socket, storage, None)
}

pub fn api_with(
    gateway_socket: PathBuf,
    storage: Arc<qmp_storage::Storage>,
    ollama: Option<qmp_ai::ollama::Ollama>,
) -> Router {
    router(
        ApiConfig {
            token: ApiToken::new(TOKEN).unwrap_or_else(|e| panic!("{e}")),
            allowed_origins: Vec::new(),
            gateway_socket,
            ollama,
        },
        storage,
    )
    .unwrap_or_else(|e| panic!("{e}"))
}

/// Même stockage, derrière une passerelle qui ne répond jamais : les campagnes lancées restent en
/// cours tant que l'écoute renvoyée est ouverte.
pub fn silent_gateway(env: &mut Env) -> UnixListener {
    let socket = env.tmp.path().join("silent.sock");
    let listener = UnixListener::bind(&socket).unwrap_or_else(|e| panic!("{e}"));
    env.app = api(socket, env.storage.clone());
    listener
}

/// Attend que la campagne quitte l'état `running`.
pub async fn settled(env: &Env, id: &str, limit: Duration) -> String {
    let start = Instant::now();
    loop {
        let (status, body) = get(&env.app, &format!("/v1/campaigns/{id}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let state = body["state"].as_str().unwrap_or_default().to_owned();
        if state != "running" {
            return state;
        }
        assert!(start.elapsed() < limit, "campagne toujours en cours");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub async fn post(app: &Router, uri: &str, body: &Value) -> (StatusCode, Value) {
    send(app, Method::POST, uri, Some(body)).await
}

pub async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    send(app, Method::GET, uri, None).await
}

/// Requête authentifiée ; corps JSON facultatif.
pub async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"));
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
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

pub fn assert_valid(schema: &str, value: &Value) {
    let validator = qmp_contracts::validator(schema).unwrap_or_else(|e| panic!("{e}"));
    assert!(validator.is_valid(value), "{schema} : {value}");
}

pub fn register(repo: &Path, git_ref: &str) -> Value {
    json!({"source": {"kind": "local", "path": repo.display().to_string()}, "git_ref": git_ref})
}

pub async fn registered(env: &Env) -> (String, String) {
    let (status, body) = post(&env.app, "/v1/projects", &register(&env.repo, "main")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    (
        body["id"].as_str().unwrap_or_default().to_owned(),
        body["commit_sha"].as_str().unwrap_or_default().to_owned(),
    )
}

pub fn doc(path: &str, kind: &str, provenance: &str, content: &str) -> Value {
    json!({"path": path, "kind": kind, "provenance": provenance, "content": content})
}
