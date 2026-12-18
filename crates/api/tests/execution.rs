//! T10 de bout en bout : API, moteur, passerelle et conteneurs réels sur un dépôt Python dont les
//! résultats sont connus d'avance.
//!
//! Prérequis : l'image Python épinglée et un accès à `PyPI`. Sans image, le test s'arrête en le
//! signalant ; avec `QMP_REQUIRE_DOCKER=1` (CI), c'est un échec.

mod common;

use std::{
    collections::BTreeSet,
    process::Command,
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use common::{Env, assert_valid, commit, doc, env_with, get, post, registered, settled};
use qmp_adapters::python;
use qmp_contracts::gateway::ArtifactRef;
use qmp_domain::ImageDigest;
use qmp_runner::{Runner, RunnerConfig};
use serde_json::{Value, json};

async fn docker_env() -> Option<Env> {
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
    Some(env_with(true, Some(runner)).await)
}

/// Crée et approuve une campagne ; renvoie son identifiant.
async fn approved(env: &Env, project: &str, sha: &str, scope: &Value) -> String {
    let (status, campaign) = post(
        &env.app,
        "/v1/campaigns",
        &json!({"project_id": project, "commit_sha": sha, "scope": scope}),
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
    let Some(env) = docker_env().await else {
        return;
    };
    let (project, sha) = calculator(&env).await;
    let id = approved(&env, &project, &sha, &json!({"mode": "automatic"})).await;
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
