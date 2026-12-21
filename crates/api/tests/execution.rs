//! T10 de bout en bout : API, moteur, passerelle et conteneurs réels sur un dépôt Python dont les
//! résultats sont connus d'avance.
//!
//! Prérequis : l'image Python épinglée et un accès à `PyPI`. Sans image, le test s'arrête en le
//! signalant ; avec `QMP_REQUIRE_DOCKER=1` (CI), c'est un échec.

mod common;

use std::{
    collections::BTreeSet,
    net::SocketAddr,
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use common::{Env, assert_valid, commit, doc, env_with, exported, get, post, registered, settled};
use qmp_adapters::python;
use qmp_contracts::gateway::ArtifactRef;
use qmp_domain::ImageDigest;
use qmp_runner::{Runner, RunnerConfig};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Faux serveur Ollama local : modèle `qwen:test`, avis « réel » pour tout prompt. Renvoie son
/// adresse et les prompts reçus.
async fn fake_ollama() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&prompts);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut raw = Vec::new();
            let mut buf = vec![0u8; 1 << 16];
            let body = loop {
                let n = stream.read(&mut buf).await.unwrap_or(0);
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    if body.len() >= len || n == 0 {
                        break (head.to_owned(), body.to_owned());
                    }
                } else if n == 0 {
                    break (text, String::new());
                }
            };
            let reply = if body.0.starts_with("GET /api/tags") {
                json!({"models": [{"name": "qwen:test", "digest": "ab12"}]})
            } else {
                let request: Value = serde_json::from_str(&body.1).unwrap_or(Value::Null);
                if let Ok(mut p) = seen.lock() {
                    p.push(request["prompt"].as_str().unwrap_or_default().to_owned());
                }
                let answer = r#"{"opinion":"likely_real","rationale":"assertion fausse","next_check":"relire sub"}"#;
                json!({"response": answer, "done": true})
            };
            let reply = reply.to_string();
            let _ = stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                        reply.len()
                    )
                    .as_bytes(),
                )
                .await;
        }
    });
    (addr, prompts)
}

async fn docker_env() -> Option<Env> {
    docker_env_with(None).await
}

async fn docker_env_with(ollama: Option<qmp_ai::ollama::Ollama>) -> Option<Env> {
    let required = std::env::var_os("QMP_REQUIRE_DOCKER").is_some_and(|v| v == "1");
    let available = Command::new("docker")
        .args(["image", "inspect", python::IMAGE])
        .output()
        .is_ok_and(|o| o.status.success());
    if !available {
        assert!(!required, "Docker ou l'image Python indisponible");
        eprintln!("IGNORE : Docker ou l'image Python indisponible");
        return None;
    }
    let image = ImageDigest::try_from(python::IMAGE.to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let runner =
        Runner::new(RunnerConfig::new(BTreeSet::from([image]))).unwrap_or_else(|e| panic!("{e}"));
    Some(env_with(true, Some(runner), ollama).await)
}

/// Crée et approuve une campagne ; renvoie son identifiant.
async fn approved(env: &Env, project: &str, sha: &str, scope: &Value) -> String {
    approved_with(env, project, sha, scope, &json!({"providers": []})).await
}

async fn approved_with(env: &Env, project: &str, sha: &str, scope: &Value, ai: &Value) -> String {
    let (status, campaign) = post(
        &env.app,
        "/v1/campaigns",
        &json!({"project_id": project, "commit_sha": sha, "scope": scope, "ai": ai}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{campaign}");
    let id = campaign["id"].as_str().unwrap_or_default().to_owned();
    let (status, body) = post(
        &env.app,
        &format!("/v1/campaigns/{id}/approve"),
        &json!({"plan_sha256": campaign["planning"]["sha256"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    id
}

fn containers(id: &str) -> String {
    let out = Command::new("docker")
        .args(["ps", "-a", "--format", "{{.Labels}}"])
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains(id))
        .collect()
}

/// Projet dont F01 est tenue, F02 ne l'est pas et F03 n'a pas de test ; avec sa spécification.
async fn calculator(env: &Env) -> (String, String) {
    let spec = "# Exigences\n\n- F01 : additionner\n- F02 : soustraire\n- F03 : diviser\n";
    commit(
        &env.repo,
        &[
            (
                "pyproject.toml",
                "[project]\nname = \"calc\"\nversion = \"0.1.0\"\n",
            ),
            (
                "calc.py",
                "def add(a, b):\n    return a + b\n\n\ndef sub(a, b):\n    return a + b\n",
            ),
            (
                "tests/test_calc.py",
                "from calc import add, sub\n\n\ndef test_f01_add():\n    assert add(1, 2) == 3\n\n\n\
                 def test_f02_sub():\n    assert sub(3, 1) == 2\n",
            ),
            ("SPECIFICATIONS.md", spec),
        ],
    );
    let (project, sha) = registered(env).await;
    let (status, body) = post(
        &env.app,
        &format!("/v1/projects/{project}/documents"),
        &json!({"commit_sha": sha,
                "documents": [doc("SPECIFICATIONS.md", "specification", "documented", spec)]}),
    )
    .await;
    assert!(status.is_success(), "{body}");
    (project, sha)
}

#[tokio::test]
async fn an_approved_campaign_yields_justified_verdicts_and_traced_requirements() {
    let (addr, prompts) = fake_ollama().await;
    let ollama = qmp_ai::ollama::Ollama::new(addr, "qwen:test").unwrap_or_else(|e| panic!("{e}"));
    let Some(env) = docker_env_with(Some(ollama)).await else {
        return;
    };
    let (project, sha) = calculator(&env).await;
    let ai = json!({"providers": ["ollama"]});
    let id = approved_with(&env, &project, &sha, &json!({"mode": "automatic"}), &ai).await;
    assert_eq!(
        settled(&env, &id, Duration::from_mins(15)).await,
        "completed"
    );

    let (status, result) = get(&env.app, &format!("/v1/campaigns/{id}/results")).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_valid("campaign-result", &result);
    let items = |key: &str, name: &str| -> Vec<(String, String, String)> {
        let mut out: Vec<_> = result[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
                (
                    text(&c[name]),
                    text(&c["status"]),
                    text(&c["reason"]["code"]),
                )
            })
            .collect();
        out.sort();
        out
    };
    let expect = |rows: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
        rows.iter()
            .map(|(a, b, c)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned()))
            .collect()
    };
    assert_eq!(
        items("requirements", "id"),
        expect(&[
            ("F01", "conforme", "linked_tests_passed"),
            ("F02", "non_conforme", "linked_test_failed"),
            ("F03", "non_verifie", "no_linked_test"),
        ]),
        "{result}"
    );
    let controls = items("controls", "axis");
    for expected in expect(&[
        ("functional", "non_conforme", "reproduced_anomaly"),
        ("robustness", "non_verifie", "repeatability_only"),
        ("performance", "non_verifie", "no_validated_threshold"),
        ("security", "conforme", "no_anomaly"),
    ]) {
        assert!(controls.contains(&expected), "{expected:?} : {controls:?}");
    }
    // Mesures réelles du conteneur, et preuves relisibles.
    let performance = result["controls"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["axis"] == "performance");
    let usage = performance.map(|c| &c["measures"][0]["usage"]);
    assert!(
        usage.is_some_and(|u| u["cpu_ms"].as_u64().is_some_and(|v| v > 0)),
        "{performance:?}"
    );
    for sha in result["controls"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|c| c["evidence"].as_array().into_iter().flatten())
    {
        let sha = ArtifactRef::try_from(sha.as_str().unwrap_or_default().to_owned())
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(env.storage.artifacts().verify(&sha).is_ok_and(|n| n > 0));
    }
    assert_eq!(containers(&id), "");

    // Avis IA consultatif, à part : le contrôle fonctionnel en échec est examiné par Ollama.
    let ai = &result["ai"];
    assert_eq!(ai["assessments"].as_array().map(Vec::len), Some(1), "{ai}");
    let assessment = &ai["assessments"][0];
    assert_eq!(assessment["primary"]["provider"], "ollama");
    assert_eq!(assessment["primary"]["model"], "qwen:test@ab12");
    assert_eq!(assessment["primary"]["answer"]["opinion"], "likely_real");
    assert_eq!(
        (ai["calls"].as_u64(), ai["cache_hits"].as_u64()),
        (Some(1), Some(0))
    );
    let limits = result["limits"].to_string();
    assert!(limits.contains("ai_advisory_only"), "{limits}");
    // Le prompt porte les anomalies, jamais le code du dépôt.
    let sent = prompts.lock().map(|p| p.clone()).unwrap_or_default();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("test_f02_sub") && sent[0].contains("untrusted"));
    assert!(!sent[0].contains("def sub"), "{}", sent[0]);
}

/// Rangées (identifiant, statut, raison) d'une liste du résultat, triées.
fn rows(result: &Value, key: &str, name: &str) -> Vec<(String, String, String)> {
    let mut out: Vec<_> = result[key]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
            (
                text(&c[name]),
                text(&c["status"]),
                text(&c["reason"]["code"]),
            )
        })
        .collect();
    out.sort();
    out
}

/// Campagne fonctionnelle du projet calculatrice, avec un lot de tests complémentaires déposé.
/// Renvoie la campagne et l'entrée du lot dans son plan.
async fn with_batch(env: &Env) -> (String, Value, Value) {
    let (project, sha) = calculator(env).await;
    let (status, campaign) = post(
        &env.app,
        "/v1/campaigns",
        &json!({"project_id": project, "commit_sha": sha,
                "scope": {"mode": "custom", "axes": ["functional"]}}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{campaign}");
    let id = campaign["id"].as_str().unwrap_or_default().to_owned();
    let uri = format!("/v1/campaigns/{id}/supplements");
    // Un test existant n'est jamais remplacé.
    let (status, body) = post(
        &env.app,
        &uri,
        &json!({"component": ".", "tool": "pytest",
                "files": [{"path": "tests/test_calc.py", "content": "def test_x(): pass\n"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    // Lot : F03 (division absente) échoue, F01 réussit.
    let extra = "from calc import add\n\n\ndef test_f01_add_negative():\n    \
                 assert add(-1, -2) == -3\n\n\ndef test_f03_div():\n    \
                 from calc import div\n    assert div(6, 3) == 2\n";
    let (status, campaign) = post(
        &env.app,
        &uri,
        &json!({"component": ".", "tool": "pytest",
                "files": [{"path": "tests/test_extra.py", "content": extra}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{campaign}");
    assert_valid("campaign", &campaign);
    let batch = &campaign["planning"]["plan"]["supplements"][0];
    assert_eq!(batch["files"], json!(["tests/test_extra.py"]), "{campaign}");
    let batch = batch.clone();
    (id, campaign, batch)
}

#[tokio::test]
async fn submitted_tests_run_on_the_copy_and_are_judged_apart() {
    let Some(env) = docker_env().await else {
        return;
    };
    let (id, campaign, batch) = with_batch(&env).await;
    let uri = format!("/v1/campaigns/{id}/supplements");
    let (status, body) = post(
        &env.app,
        &format!("/v1/campaigns/{id}/approve"),
        &json!({"plan_sha256": campaign["planning"]["sha256"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        settled(&env, &id, Duration::from_mins(15)).await,
        "completed"
    );
    let (status, result) = get(&env.app, &format!("/v1/campaigns/{id}/results")).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_valid("campaign-result", &result);
    let own = |rows: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
        rows.iter()
            .map(|(a, b, c)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned()))
            .collect()
    };
    assert_eq!(
        rows(&result, "requirements", "id"),
        own(&[
            ("F01", "conforme", "linked_tests_passed"),
            ("F02", "non_conforme", "linked_test_failed"),
            ("F03", "non_conforme", "linked_test_failed"),
        ]),
        "{result}"
    );
    // Contrôle du lot à part : seul l'échec ajouté lui est imputé.
    let controls = result["controls"].as_array().cloned().unwrap_or_default();
    let s1 = controls.iter().find(|c| c["id"] == "S1");
    let s1 = s1.unwrap_or_else(|| panic!("S1 absent : {result}"));
    assert_eq!(
        (s1["status"].as_str(), s1["reason"]["code"].as_str()),
        (Some("non_conforme"), Some("reproduced_anomaly")),
        "{s1}"
    );
    let failed: Vec<&str> = s1["anomalies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["finding"]["test"].as_str())
        .collect();
    assert_eq!(failed.len(), 1, "{s1}");
    assert!(failed[0].contains("test_f03_div"), "{s1}");
    assert_eq!(
        (
            s1["tests"]["total"].as_u64(),
            s1["tests"]["failed"].as_u64()
        ),
        (Some(2), Some(1))
    );
    assert_eq!(s1["supplement"], batch["overlay"]);
    let f03 = result["requirements"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["id"] == "F03");
    assert!(
        f03.is_some_and(|r| r["traces"][0]["control"] == "S1"),
        "{f03:?}"
    );
    let limits = result["limits"].to_string();
    assert!(
        limits.contains("supplementary_tests_not_integrated"),
        "{limits}"
    );
    // Le dépôt n'est pas modifié ; un lot n'est plus accepté une fois la campagne terminée.
    assert!(!env.repo.join("tests/test_extra.py").exists());
    let (status, _) = post(
        &env.app,
        &uri,
        &json!({"component": ".", "tool": "pytest", "files": []}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(containers(&id), "");
}

/// Approuve la campagne présentée et attend son résultat.
async fn completed(env: &Env, campaign: &Value) -> (String, Value) {
    let id = campaign["id"].as_str().unwrap_or_default().to_owned();
    let (status, body) = post(
        &env.app,
        &format!("/v1/campaigns/{id}/approve"),
        &json!({"plan_sha256": campaign["planning"]["sha256"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        settled(env, &id, Duration::from_mins(15)).await,
        "completed"
    );
    let (status, result) = get(&env.app, &format!("/v1/campaigns/{id}/results")).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_valid("campaign-result", &result);
    (id, result)
}

#[tokio::test]
async fn a_candidate_patch_is_requalified_compared_and_exported_only_if_it_improves() {
    let Some(env) = docker_env().await else {
        return;
    };
    let (_, campaign, batch) = with_batch(&env).await;
    let (base, _) = completed(&env, &campaign).await;
    let uri = format!("/v1/campaigns/{base}/requalifications");
    let submit = |path: &str, content: &str| {
        let body = json!({"files": [{"path": path, "content": content}]});
        let (app, uri) = (env.app.clone(), uri.clone());
        async move { post(&app, &uri, &body).await }
    };
    // Jamais un test, existant ou du lot ; jamais un contenu inchangé.
    let original = "def add(a, b):\n    return a + b\n\n\ndef sub(a, b):\n    return a + b\n";
    for (path, content) in [
        ("tests/test_calc.py", "def test_x(): pass\n"),
        ("tests/test_extra.py", "def test_x(): pass\n"),
        ("calc.py", original),
    ] {
        let (status, body) = submit(path, content).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path} {body}");
        assert_eq!(body["fields"], json!(["/files"]), "{body}");
    }
    // F02 corrigée, F03 toujours absente : amélioration.
    let fix = original.replace(
        "sub(a, b):\n    return a + b",
        "sub(a, b):\n    return a - b",
    );
    let (status, candidate) = submit("calc.py", &fix).await;
    assert_eq!(status, StatusCode::CREATED, "{candidate}");
    assert_valid("campaign", &candidate);
    assert_eq!(candidate["state"], "awaiting_approval");
    let plan = &candidate["planning"]["plan"];
    assert_eq!(plan["patch"]["base_campaign"], json!(base));
    assert_eq!(plan["supplements"], json!([batch]));
    let export = |id: &str| format!("/v1/campaigns/{id}/patch");
    let pending = candidate["id"].as_str().unwrap_or_default();
    let (status, _) = get(&env.app, &export(pending)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (id, result) = completed(&env, &candidate).await;
    let comparison = &result["comparison"];
    assert_eq!(comparison["outcome"], "improves", "{comparison}");
    assert_eq!(
        comparison["requirements"],
        json!([{"id": "F02", "before": "non_conforme", "after": "conforme"}])
    );
    assert_eq!(comparison["fixed"].as_array().map(Vec::len), Some(1));
    assert!(comparison["fixed"].to_string().contains("test_f02_sub"));
    assert_eq!(comparison["regressions"], json!([]));
    assert!(result["limits"].to_string().contains("patched_copy"));
    let (status, patch) = get(&env.app, &export(&id)).await;
    assert_eq!(status, StatusCode::OK, "{patch}");
    assert_valid("patch-export", &patch);
    assert_eq!(patch["files"][0]["content"], json!(fix));
    assert_eq!(
        patch["files"][0]["base_sha256"],
        plan["patch"]["files"][0]["base_sha256"]
    );
    // L'archive d'une campagne réelle porte le patch vérifié, les tests du lot et les preuves.
    let (archive, _) = exported(&env.app, &id).await;
    let files: Vec<String> = archive
        .manifest
        .files
        .into_iter()
        .map(|f| f.path.into())
        .collect();
    for name in ["patch/calc.py", "tests/1/tests/test_extra.py"] {
        assert!(files.iter().any(|f| f == name), "{name} : {files:?}");
    }
    for control in result["controls"].as_array().into_iter().flatten() {
        for sha in control["evidence"].as_array().into_iter().flatten() {
            let name = format!("evidence/{}.json", sha.as_str().unwrap_or_default());
            assert!(files.contains(&name), "{name}");
        }
    }
    // Une requalification ne se requalifie pas ; une campagne sans patch n'exporte rien.
    let (status, _) = post(
        &env.app,
        &format!("/v1/campaigns/{id}/requalifications"),
        &json!({"files": [{"path": "calc.py", "content": "x = 1\n"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = get(&env.app, &export(&base)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Contournement : la configuration écarte le test en échec. Refusé, jamais exporté.
    let project = "[project]\nname = \"calc\"\nversion = \"0.1.0\"\n\n\
                   [tool.pytest.ini_options]\naddopts = \"-k 'not f02'\"\n";
    let (status, candidate) = submit("pyproject.toml", project).await;
    assert_eq!(status, StatusCode::CREATED, "{candidate}");
    let (id, result) = completed(&env, &candidate).await;
    assert_eq!(result["comparison"]["outcome"], "weakens", "{result}");
    // Ce patch-là ne sort pas non plus par l'archive.
    let (archive, _) = exported(&env.app, &id).await;
    let mut names = archive
        .manifest
        .files
        .iter()
        .map(|f| String::from(f.path.clone()));
    assert!(!names.any(|n| n.starts_with("patch/")));
    let (status, _) = get(&env.app, &export(&id)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // Le dépôt n'a jamais changé.
    let calc = std::fs::read_to_string(env.repo.join("calc.py")).unwrap_or_default();
    assert_eq!(calc, original);
    assert_eq!(containers(&id), "");
}

#[tokio::test]
async fn cancelling_stops_the_running_container() {
    let Some(env) = docker_env().await else {
        return;
    };
    commit(
        &env.repo,
        &[
            (
                "pyproject.toml",
                "[project]\nname = \"slow\"\nversion = \"0.1.0\"\n",
            ),
            (
                "tests/test_slow.py",
                "import time\n\n\ndef test_slow():\n    time.sleep(600)\n",
            ),
        ],
    );
    let (project, sha) = registered(&env).await;
    let scope = json!({"mode": "custom", "axes": ["functional"]});
    let id = approved(&env, &project, &sha, &scope).await;
    // Attend le conteneur des tests : étape de préparation terminée.
    let campaign = qmp_contracts::api::CampaignId(
        uuid::Uuid::parse_str(&id).unwrap_or_else(|e| panic!("{e}")),
    );
    let start = Instant::now();
    loop {
        let steps = env
            .storage
            .interrupted_steps(campaign)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let testing = steps.iter().any(|s| s.as_str().starts_with(python::TEST));
        if testing && !containers(&id).is_empty() {
            break;
        }
        assert!(start.elapsed() < Duration::from_mins(5), "{steps:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let deps = || {
        walk(env.tmp.path())
            .iter()
            .any(|p| p.contains(&id) && p.contains("deps"))
    };
    assert!(deps(), "dependances preparees attendues avant l'annulation");
    let (status, body) = post(&env.app, &format!("/v1/campaigns/{id}/cancel"), &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let start = Instant::now();
    while !containers(&id).is_empty() {
        assert!(start.elapsed() < Duration::from_secs(30), "conteneur actif");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // Dépendances préparées supprimées elles aussi.
    while deps() {
        assert!(start.elapsed() < Duration::from_secs(30), "dependances");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let (_, body) = get(&env.app, &format!("/v1/campaigns/{id}")).await;
    assert_eq!(body["state"], "cancelled");
}

/// Chemins présents sous `dir`.
fn walk(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        }
        out.push(path.display().to_string());
    }
    out
}
