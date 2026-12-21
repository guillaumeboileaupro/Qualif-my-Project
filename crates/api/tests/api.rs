//! Tests de frontière de l'API : authentification, origine, type de contenu, taille, schéma.

use axum::{
    Router,
    body::Body,
    http::{HeaderValue, Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use qmp_api::{ApiConfig, ApiToken, router};
use serde_json::Value;
use tower::ServiceExt;

const TOKEN: &str = "test-token-0123456789abcdef0123456789";
const DASHBOARD: &str = "http://127.0.0.1:8787";
const SHA: &str = "460bbbb847ee2fdaa06fdfce7432c12e6a270383";
const PROJECT: &str = "0b6f4a8e-3c1d-4f6a-9b2e-7d5c8a1f2e3b";

/// Application avec stockage jetable ; aucune passerelle à l'écoute (socket absent).
async fn app() -> (Router, tempfile::TempDir) {
    let dir = tempfile::TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = qmp_storage::Storage::open(&dir.path().join("data"))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let token = ApiToken::new(TOKEN).unwrap_or_else(|e| panic!("{e}"));
    let router = router(
        ApiConfig {
            token,
            allowed_origins: vec![HeaderValue::from_static(DASHBOARD)],
            gateway_socket: dir.path().join("absent.sock"),
            ollama: None,
            signing_key: "/nonexistent/key".into(),
        },
        std::sync::Arc::new(storage),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    (router, dir)
}

struct Call<'a> {
    method: Method,
    uri: &'a str,
    token: Option<&'a str>,
    /// En-tête `Authorization` brut ; remplace `token` s'il est fourni.
    authorization: Option<&'a str>,
    origin: Option<&'a str>,
    content_type: Option<&'a str>,
    body: Vec<u8>,
}

impl<'a> Call<'a> {
    fn new(method: Method, uri: &'a str) -> Self {
        Self {
            method,
            uri,
            token: Some(TOKEN),
            authorization: None,
            origin: None,
            content_type: Some("application/json"),
            body: Vec::new(),
        }
    }
    fn json(mut self, body: &str) -> Self {
        self.body = body.as_bytes().to_vec();
        self
    }
    async fn send(self) -> (StatusCode, Value) {
        let mut req = Request::builder().method(self.method).uri(self.uri);
        if let Some(raw) = self.authorization {
            req = req.header(header::AUTHORIZATION, raw);
        } else if let Some(t) = self.token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        if let Some(o) = self.origin {
            req = req.header(header::ORIGIN, o);
        }
        if let Some(c) = self.content_type {
            req = req.header(header::CONTENT_TYPE, c);
        }
        let request = req
            .body(Body::from(self.body))
            .unwrap_or_else(|e| panic!("{e}"));
        let (app, _dir) = app().await;
        let response = app.oneshot(request).await.unwrap_or_else(|e| match e {});
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .unwrap_or_else(|e| panic!("{e}"))
            .to_bytes();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }
}

fn assert_api_error(body: &Value, code: &str) {
    let validator = qmp_contracts::validator("api-error").unwrap_or_else(|e| panic!("{e}"));
    assert!(
        validator.is_valid(body),
        "erreur non conforme au schema : {body}"
    );
    assert_eq!(body["code"], code, "{body}");
}

fn register_body(git_ref: &str) -> String {
    format!(r#"{{"source":{{"kind":"github","repo":"a/b"}},"git_ref":"{git_ref}"}}"#)
}

#[tokio::test]
async fn health_is_public_and_matches_contract() {
    let mut call = Call::new(Method::GET, "/v1/health");
    call.token = None;
    let (status, body) = call.send().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        serde_json::json!({"status": "ok", "api_version": "v1"})
    );
}

#[tokio::test]
async fn missing_or_wrong_token_is_rejected() {
    for token in [
        None,
        Some("wrong-token-0123456789abcdef0123456789"),
        Some(""),
    ] {
        let mut call = Call::new(Method::POST, "/v1/projects").json(&register_body("main"));
        call.token = token;
        let (status, body) = call.send().await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{token:?}");
        assert_api_error(&body, "unauthorized");
    }
}

#[tokio::test]
async fn bearer_scheme_is_case_insensitive_other_schemes_are_rejected() {
    for (scheme, expected) in [
        ("Bearer", StatusCode::SERVICE_UNAVAILABLE),
        ("bearer", StatusCode::SERVICE_UNAVAILABLE),
        ("BEARER", StatusCode::SERVICE_UNAVAILABLE),
        ("Basic", StatusCode::UNAUTHORIZED),
        ("Bearer:", StatusCode::UNAUTHORIZED),
    ] {
        let raw = format!("{scheme} {TOKEN}");
        let mut call = Call::new(Method::POST, "/v1/projects").json(&register_body("main"));
        call.authorization = Some(&raw);
        let (status, _) = call.send().await;
        assert_eq!(status, expected, "{scheme}");
    }
}

#[tokio::test]
async fn git_ref_rules_are_enforced_by_the_published_schema() {
    for git_ref in ["a..b", "x.lock", "a/", "a/.b", "@"] {
        let (status, body) = Call::new(Method::POST, "/v1/projects")
            .json(&register_body(git_ref))
            .send()
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{git_ref}");
        assert_api_error(&body, "schema_violation");
        assert_eq!(body["fields"], serde_json::json!(["/git_ref"]), "{git_ref}");
    }
}

#[tokio::test]
async fn every_documented_route_requires_the_token() {
    let routes = [
        (Method::POST, "/v1/projects".to_owned()),
        (Method::POST, format!("/v1/projects/{PROJECT}/documents")),
        (Method::POST, "/v1/campaigns".to_owned()),
        (Method::GET, format!("/v1/campaigns/{PROJECT}")),
        (Method::POST, format!("/v1/campaigns/{PROJECT}/plan")),
        (Method::POST, format!("/v1/campaigns/{PROJECT}/approve")),
        (Method::POST, format!("/v1/campaigns/{PROJECT}/resume")),
        (Method::POST, format!("/v1/campaigns/{PROJECT}/cancel")),
        (Method::GET, format!("/v1/campaigns/{PROJECT}/results")),
        (Method::GET, format!("/v1/campaigns/{PROJECT}/export")),
        (Method::DELETE, format!("/v1/campaigns/{PROJECT}")),
        (Method::GET, "/v1/signing-key".to_owned()),
        (Method::GET, "/v1/unknown".to_owned()),
    ];
    for (method, uri) in routes {
        let mut call = Call::new(method.clone(), &uri);
        call.token = None;
        let (status, _) = call.send().await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test]
async fn valid_request_reaches_handler() {
    let (status, body) = Call::new(Method::POST, "/v1/projects")
        .json(&register_body("main"))
        .send()
        .await;
    // Le gestionnaire est atteint : sans passerelle à l'écoute, erreur temporaire explicite.
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_api_error(&body, "gateway_unavailable");
}

#[tokio::test]
async fn foreign_browser_origin_is_rejected_allowed_origin_passes() {
    let mut call = Call::new(Method::POST, "/v1/projects").json(&register_body("main"));
    call.origin = Some("http://evil.example");
    let (status, body) = call.send().await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_api_error(&body, "forbidden_origin");

    let mut call = Call::new(Method::POST, "/v1/projects").json(&register_body("main"));
    call.origin = Some(DASHBOARD);
    assert_eq!(call.send().await.0, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn non_json_content_type_is_rejected() {
    let mut call = Call::new(Method::POST, "/v1/projects").json(&register_body("main"));
    call.content_type = Some("text/plain");
    let (status, body) = call.send().await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_api_error(&body, "unsupported_media_type");
}

#[tokio::test]
async fn malformed_json_is_rejected() {
    let (status, body) = Call::new(Method::POST, "/v1/projects")
        .json("{")
        .send()
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_api_error(&body, "malformed_json");
}

#[tokio::test]
async fn oversized_body_is_rejected() {
    let big = format!(
        r#"{{"pad":"{}"}}"#,
        "a".repeat(qmp_contracts::MAX_API_BODY_BYTES + 1)
    );
    let (status, body) = Call::new(Method::POST, "/v1/projects")
        .json(&big)
        .send()
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_api_error(&body, "payload_too_large");
}

#[tokio::test]
async fn schema_violation_lists_fields_without_echoing_values() {
    let secret = "--upload-pack=SECRET-VALUE";
    let (status, body) = Call::new(Method::POST, "/v1/projects")
        .json(&register_body(secret))
        .send()
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_api_error(&body, "schema_violation");
    assert!(
        body["fields"]
            .as_array()
            .is_some_and(|f| f.contains(&Value::from("/git_ref"))),
        "{body}"
    );
    assert!(!body.to_string().contains("SECRET"), "{body}");
}

#[tokio::test]
async fn malformed_or_non_canonical_uuid_is_a_schema_violation() {
    for id in [
        "1",
        "0b6f4a8e3c1d4f6a9b2e7d5c8a1f2e3b",
        "urn:uuid:0b6f4a8e-3c1d-4f6a-9b2e-7d5c8a1f2e3b",
    ] {
        let body = format!(
            r#"{{"project_id":"{id}","commit_sha":"{SHA}","scope":{{"mode":"automatic"}}}}"#
        );
        let (status, body) = Call::new(Method::POST, "/v1/campaigns")
            .json(&body)
            .send()
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{id}");
        assert_api_error(&body, "schema_violation");
        assert_eq!(body["fields"], serde_json::json!(["/project_id"]), "{id}");
    }
}

#[tokio::test]
async fn skill_cannot_self_validate_documents() {
    let uri = format!("/v1/projects/{PROJECT}/documents");
    let doc = |prov: &str| {
        format!(
            r#"{{"commit_sha":"{SHA}","documents":[{{"path":"SPEC.md","kind":"specification","provenance":"{prov}","content":"x"}}]}}"#
        )
    };
    let (status, _) = Call::new(Method::POST, &uri)
        .json(&doc("validated"))
        .send()
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = Call::new(Method::POST, &uri)
        .json(&doc("inferred"))
        .send()
        .await;
    // Schéma accepté, gestionnaire atteint : projet inconnu.
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn traversal_in_document_path_is_rejected() {
    let uri = format!("/v1/projects/{PROJECT}/documents");
    let body = format!(
        r#"{{"commit_sha":"{SHA}","documents":[{{"path":"../../etc/passwd","kind":"other","provenance":"documented","content":""}}]}}"#
    );
    let (status, body) = Call::new(Method::POST, &uri).json(&body).send().await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_api_error(&body, "schema_violation");
}

#[tokio::test]
async fn malformed_identifiers_in_path_are_not_found() {
    let (status, body) = Call::new(Method::GET, "/v1/campaigns/not-a-uuid")
        .send()
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_api_error(&body, "not_found");
}

#[test]
fn short_token_is_refused_and_debug_is_masked() {
    assert!(ApiToken::new("short").is_err());
    let token = ApiToken::new(TOKEN).unwrap_or_else(|e| panic!("{e}"));
    assert!(!format!("{token:?}").contains(TOKEN));
}
