//! Export vérifié et purge par l'API : la campagne ne disparaît que sur présentation de son archive.

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode, header};
use common::{
    assert_valid, env, exported, finished, get, launched, post, python_project, raw, send, settled,
    silent_gateway,
};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_campaign_is_purged_only_against_its_exported_archive() {
    let mut env = env(true).await;
    python_project(&env);
    // Les projets passent par la vraie passerelle, les campagnes par une passerelle muette.
    let app = env.app.clone();
    let _silent = silent_gateway(&mut env);
    let silent = std::mem::replace(&mut env.app, app);
    let id = finished(&env, &silent).await;
    // Même preuve, autre campagne : elle ne doit rien perdre.
    let other = finished(&env, &silent).await;
    let app = env.app.clone();
    let uri = format!("/v1/campaigns/{id}");
    let export = format!("{uri}/export");
    let state = || async { get(&app, &uri).await.1["state"].clone() };
    let delete = |body: Value| {
        let (app, uri) = (app.clone(), uri.clone());
        async move { send(&app, Method::DELETE, &uri, Some(&body)).await }
    };

    let (status, headers, bytes) = raw(&app, &export).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/zip");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        format!("attachment; filename=\"qmp-{id}.zip\"")
    );
    let (archive, again) = exported(&app, &id).await;
    assert_eq!(bytes, again);
    assert_eq!(archive.manifest.campaign_id, common::parsed(&id));
    assert!(!String::from_utf8_lossy(&bytes).contains(&env.repo.display().to_string()));
    // Signée par la clé que l'API publie ; la clé privée ne sort jamais.
    let (status, key) = get(&app, "/v1/signing-key").await;
    assert_eq!(status, StatusCode::OK, "{key}");
    assert_valid("public-signing-key", &key);
    let pem = key["public_key_pem"].as_str().unwrap_or_default();
    let public = qmp_report::signing::PublicKey::from_pem(pem).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(archive.check_signature(&public), Ok(()));
    assert_eq!(key["sha256"], public.fingerprint());
    let private = env.tmp.path().join("data/signing-key.pem");
    let private = std::fs::read_to_string(private).unwrap_or_else(|e| panic!("{e}"));
    let secret = private.lines().nth(1).unwrap_or_default();
    assert!(!secret.is_empty() && !key.to_string().contains(secret));
    assert!(!String::from_utf8_lossy(&bytes).contains(secret));
    // Télécharger n'enregistre rien, et ne permet pas encore de purger.
    assert_eq!(state().await, "completed");
    let good = json!({"archive_sha256": archive.sha256});
    let wrong = json!({"archive_sha256": "a".repeat(64)});
    assert_eq!(delete(good.clone()).await.0, StatusCode::CONFLICT);
    assert_eq!(post(&app, &export, &wrong).await.0, StatusCode::CONFLICT);
    assert_eq!(state().await, "completed");

    for _ in 0..2 {
        let (status, body) = post(&app, &export, &good).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "exported");
    }
    // Exportée, elle se relit et donne la même archive.
    assert_eq!(exported(&app, &id).await.1, bytes);
    assert_eq!(delete(wrong).await.0, StatusCode::CONFLICT);
    let (status, _) = delete(json!({"keep_summary": true})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let foreign = exported(&app, &other).await.0.sha256;
    let foreign = delete(json!({"archive_sha256": foreign})).await;
    assert_eq!(foreign.0, StatusCode::CONFLICT);
    assert_eq!(state().await, "exported");

    let confirmed = json!({"archive_sha256": archive.sha256, "keep_summary": true});
    let (status, body) = delete(confirmed.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_valid("campaign", &body);
    assert_eq!(body["state"], "purged");
    assert_eq!(body["summary"]["campaign_id"], id.as_str());
    assert!(body.get("planning").is_none(), "{body}");
    for gone in [export.clone(), format!("{uri}/results")] {
        assert_eq!(get(&app, &gone).await.0, StatusCode::CONFLICT, "{gone}");
    }
    assert_eq!(delete(confirmed).await.0, StatusCode::CONFLICT);
    // L'autre campagne garde tout ; purgée sans option, elle ne laisse aucun résumé.
    let kept = exported(&app, &other).await.0.sha256;
    let kept = json!({"archive_sha256": kept});
    let uri = format!("/v1/campaigns/{other}");
    let (status, _) = post(&app, &format!("{uri}/export"), &kept).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send(&app, Method::DELETE, &uri, Some(&kept)).await;
    assert_eq!((status, &body["state"]), (StatusCode::OK, &json!("purged")));
    assert!(body.get("summary").is_none(), "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unfinished_or_damaged_campaign_is_not_exported() {
    let mut env = env(true).await;
    python_project(&env);
    let app = env.app.clone();
    let paused = launched(&env, &app).await;
    assert_eq!(
        settled(&env, &paused, Duration::from_secs(20)).await,
        "paused"
    );
    let nobody = "00000000-0000-4000-8000-000000000000";
    for (id, expected) in [
        (paused.as_str(), StatusCode::CONFLICT),
        (nobody, StatusCode::NOT_FOUND),
        ("x", StatusCode::NOT_FOUND),
    ] {
        let uri = format!("/v1/campaigns/{id}");
        let body = json!({"archive_sha256": "a".repeat(64)});
        let export = format!("{uri}/export");
        assert_eq!(get(&app, &export).await.0, expected, "{id}");
        assert_eq!(post(&app, &export, &body).await.0, expected, "{id}");
        let (status, _) = send(&app, Method::DELETE, &uri, Some(&body)).await;
        assert_eq!(status, expected, "{id}");
    }
    let _silent = silent_gateway(&mut env);
    let silent = std::mem::replace(&mut env.app, app);
    let id = finished(&env, &silent).await;
    let export = format!("/v1/campaigns/{id}/export");
    // Clé inutilisable : ni archive, ni clé publique, ni remplacement.
    let key = env.tmp.path().join("data/signing-key.pem");
    std::fs::write(&key, "abimee").unwrap_or_else(|e| panic!("{e}"));
    for uri in ["/v1/signing-key", &export] {
        let (status, body) = get(&env.app, uri).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
        assert!(body.to_string().contains("signing-key.pem"), "{body}");
        assert!(!body.to_string().contains("abimee"), "{body}");
    }
    assert_eq!(std::fs::read(&key).ok(), Some(b"abimee".to_vec()));
    std::fs::remove_file(&key).unwrap_or_else(|e| panic!("{e}"));
    // Preuve altérée sur le disque : aucune archive incomplète.
    let (_, steps) = get(&env.app, &format!("/v1/campaigns/{id}/steps")).await;
    let mut all = steps["steps"].as_array().into_iter().flatten();
    let sha = all.find_map(|s| s["evidence"][0].as_str());
    let sha = sha.unwrap_or_else(|| panic!("{steps}"));
    let object = format!("data/artifacts/objects/{}/{}", &sha[..2], &sha[2..]);
    let object = env.tmp.path().join(object);
    assert!(object.exists(), "{}", object.display());
    std::fs::write(&object, b"{}").unwrap_or_else(|e| panic!("{e}"));
    let (status, _, body) = raw(&env.app, &export).await;
    assert!(status.is_server_error(), "{status}");
    assert!(!body.starts_with(b"PK"));
}
