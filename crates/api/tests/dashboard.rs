//! Dashboard : pages servies et politique de contenu, étapes et preuves, parcours dans un navigateur.

mod common;

use std::{env::var, net::SocketAddr, path::PathBuf, process::Command};

use axum::{
    body::Body,
    http::{HeaderValue, Request, StatusCode, header},
};
use common::{
    Env, TOKEN, env, evidence, finished, get, launched, parsed, python_project, settled,
    silent_gateway,
};
use http_body_util::BodyExt;
use qmp_api::{ApiConfig, ApiToken, router};
use serde_json::json;
use tower::ServiceExt;

const PAGES: [(&str, &str); 9] = [
    ("/", "text/html; charset=utf-8"),
    ("/favicon.svg", "image/svg+xml"),
    ("/ui/style.css", "text/css; charset=utf-8"),
    ("/ui/app.js", "text/javascript; charset=utf-8"),
    ("/ui/api.js", "text/javascript; charset=utf-8"),
    ("/ui/dom.js", "text/javascript; charset=utf-8"),
    ("/ui/campaign.js", "text/javascript; charset=utf-8"),
    ("/ui/mono-regular.woff2", "font/woff2"),
    ("/ui/mono-bold.woff2", "font/woff2"),
];

#[tokio::test]
async fn pages_are_public_but_locked_down() {
    let env = env(false).await;
    for (uri, content_type) in PAGES {
        let request = Request::get(uri).body(Body::empty());
        let request = request.unwrap_or_else(|e| panic!("{e}"));
        let response = env.app.clone().oneshot(request).await;
        let response = response.unwrap_or_else(|e| match e {});
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        let head = |name: header::HeaderName| {
            let value = response.headers().get(name).and_then(|v| v.to_str().ok());
            value.unwrap_or_default().to_owned()
        };
        assert_eq!(head(header::CONTENT_TYPE), content_type, "{uri}");
        assert_eq!(head(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
        assert_eq!(head(header::REFERRER_POLICY), "no-referrer");
        let csp = head(header::CONTENT_SECURITY_POLICY);
        for rule in [
            "default-src 'none'",
            "script-src 'self'",
            "connect-src 'self'",
            "frame-ancestors 'none'",
            "require-trusted-types-for 'script'",
        ] {
            assert!(csp.contains(rule), "{uri} : {rule}");
        }
        assert!(!csp.contains("unsafe"), "{csp}");
        let body = response.into_body().collect().await;
        let body = body.unwrap_or_else(|e| panic!("{e}")).to_bytes();
        assert!(!body.is_empty(), "{uri}");
        if !content_type.starts_with("font/") {
            let text = String::from_utf8_lossy(&body).replace("http://www.w3.org/2000/svg", "");
            for banned in ["http://", "https://", "innerHTML", "eval(", " style="] {
                assert!(!text.contains(banned), "{uri} : {banned}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steps_and_evidence_belong_to_their_campaign() {
    let mut env = env(true).await;
    python_project(&env);
    let paused_app = env.app.clone();
    let other = launched(&env, &paused_app).await;
    assert_eq!(
        settled(&env, &other, std::time::Duration::from_secs(20)).await,
        "paused"
    );
    let (_, steps) = get(&env.app, &format!("/v1/campaigns/{other}/steps")).await;
    assert_eq!(steps["steps"][0]["state"], "started", "{steps}");

    let first_app = env.app.clone();
    let _silent = silent_gateway(&mut env);
    let silent_app = std::mem::replace(&mut env.app, first_app);
    let id = launched(&env, &silent_app).await;
    let digest = evidence(&env, &id, "proof").await;
    let (status, steps) = get(&env.app, &format!("/v1/campaigns/{id}/steps")).await;
    assert_eq!(status, StatusCode::OK);
    let all = steps["steps"].as_array().cloned().unwrap_or_default();
    let step = all.iter().find(|s| s["step"] == "proof");
    let step = step.unwrap_or_else(|| panic!("{steps}"));
    assert_eq!(step["state"], "completed");
    assert_eq!(step["attempt"], 1);
    assert_eq!(step["evidence"], json!([digest]));

    let uri = |id: &str, sha: &str| format!("/v1/campaigns/{id}/artifacts/{sha}");
    let (status, body) = get(&env.app, &uri(&id, &digest)).await;
    assert_eq!(
        (status, &body["note"]),
        (StatusCode::OK, &json!("preuve de test"))
    );
    // Preuve d'une autre campagne, empreinte inconnue ou mal formée, campagne inconnue.
    let nobody = "00000000-0000-4000-8000-000000000000";
    for uri in [
        uri(&other, &digest),
        uri(&id, &"a".repeat(64)),
        uri(&id, "..%2F..%2Fapi-token"),
        uri(nobody, &digest),
        format!("/v1/campaigns/{nobody}/steps"),
    ] {
        assert_eq!(get(&env.app, &uri).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
    // Un document, même possédé par la campagne, n'est pas une preuve.
    let raw = env.storage.put_artifact(parsed(&id), b"# texte".as_slice());
    let raw = raw.await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        get(&env.app, &uri(&id, raw.as_str())).await.0,
        StatusCode::NOT_FOUND
    );
    // Sans jeton, rien.
    for uri in [uri(&id, &digest), format!("/v1/campaigns/{id}/steps")] {
        let request = Request::get(&uri).body(Body::empty());
        let request = request.unwrap_or_else(|e| panic!("{e}"));
        let response = env.app.clone().oneshot(request).await;
        let response = response.unwrap_or_else(|e| match e {});
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
}

/// Sert l'API sur un port libre, dont l'origine est admise, comme `qmp-server`.
async fn serve(env: &Env, socket: PathBuf) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await;
    let listener = listener.unwrap_or_else(|e| panic!("{e}"));
    let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
    let origin = HeaderValue::from_str(&format!("http://{addr}"));
    let config = ApiConfig {
        token: ApiToken::new(TOKEN).unwrap_or_else(|e| panic!("{e}")),
        allowed_origins: vec![origin.unwrap_or_else(|e| panic!("{e}"))],
        signing_key: common::signing_key(&socket),
        gateway_socket: socket,
        ollama: None,
    };
    let app = router(config, env.storage.clone()).unwrap_or_else(|e| panic!("{e}"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

fn found(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Navigateur installé ; `None` sans navigateur ou sans Node, sauf si la CI les exige.
fn browser() -> Option<String> {
    let asked = var("QMP_BROWSER").ok();
    let known = ["google-chrome", "chromium", "chromium-browser"];
    let browser = asked
        .into_iter()
        .chain(known.map(str::to_owned))
        .find(|b| found(b));
    let browser = browser.filter(|_| found("node"));
    let required = var("QMP_REQUIRE_BROWSER").is_ok_and(|v| v == "1");
    assert!(browser.is_some() || !required, "Chromium et Node exigés");
    browser
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_user_drives_campaigns_from_the_browser() {
    let Some(browser) = browser() else {
        eprintln!("ignore : ni Chromium ni Node (QMP_REQUIRE_BROWSER=1 pour les exiger)");
        return;
    };
    let mut env = env(true).await;
    python_project(&env);
    let first_app = env.app.clone();
    let _silent = silent_gateway(&mut env);
    let silent_app = std::mem::replace(&mut env.app, first_app);
    let running = launched(&env, &silent_app).await;
    let watched = launched(&env, &silent_app).await;
    let completed = finished(&env, &silent_app).await;

    let addr = serve(&env, env.tmp.path().join("sock/gw.sock")).await;
    let silent_addr = serve(&env, env.tmp.path().join("silent.sock")).await;
    let config = json!({
        "url": format!("http://{addr}"), "silent_url": format!("http://{silent_addr}"),
        "token": TOKEN, "repo": env.repo, "outside": env.outside,
        "running": running, "watched": watched, "completed": completed,
    });
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/dashboard/e2e.mjs");
    let mut command = Command::new("node");
    command
        .arg(script)
        .env("QMP_E2E", config.to_string())
        .env("QMP_BROWSER", browser);
    let out = tokio::task::spawn_blocking(move || command.output()).await;
    let out = out
        .unwrap_or_else(|e| panic!("{e}"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
