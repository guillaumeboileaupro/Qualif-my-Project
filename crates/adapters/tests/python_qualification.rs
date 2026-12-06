//! Qualification de l'adaptateur Python (T07) sur Docker réel : préparation, tests, analyse
//! statique et audit sur les dépôts synthétiques de `tests/fixtures/qualification`, dont les
//! anomalies sont connues d'avance.
//!
//! Prérequis : l'image Python épinglée et un accès à `PyPI` (préparation, base d'avis). Sans image,
//! le test s'arrête en le signalant ; avec `QMP_REQUIRE_DOCKER=1` (CI), c'est un échec.

use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use qmp_adapters::{
    observation::{FailureKind, Finding, Level, NotRunReason, Observation, ToolOutcome},
    python,
};
use qmp_contracts::{
    api::CampaignId,
    gateway::{ResourceLimits, RunReport},
    plan::{ComponentRoot, Tool},
};
use qmp_domain::ImageDigest;
use qmp_runner::{Job, Runner, RunnerConfig, Step};
use tempfile::TempDir;
use uuid::Uuid;

fn image() -> ImageDigest {
    ImageDigest::try_from(python::IMAGE.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

fn runner() -> Option<Runner> {
    let required = std::env::var_os("QMP_REQUIRE_DOCKER").is_some_and(|v| v == "1");
    let available = Command::new("docker")
        .args(["image", "inspect", python::IMAGE])
        .output()
        .is_ok_and(|o| o.status.success());
    if !available {
        assert!(
            !required,
            "Docker ou l'image {} indisponible",
            python::IMAGE
        );
        eprintln!("IGNORE : Docker ou l'image Python indisponible");
        return None;
    }
    Some(
        Runner::new(RunnerConfig::new(BTreeSet::from([image()]))).unwrap_or_else(|e| panic!("{e}")),
    )
}

/// Copie un dépôt synthétique comme un instantané scellé (dossiers 0555, fichiers 0444) ; un
/// fichier `.fixture` reprend son nom réel.
fn seal(fixture: &str, tmp: &Path) -> PathBuf {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap_or_else(|e| panic!("{e}"));
        for entry in fs::read_dir(from).unwrap_or_else(|e| panic!("{e}")) {
            let entry = entry.unwrap_or_else(|e| panic!("{e}"));
            let name = entry.file_name().to_string_lossy().into_owned();
            let target = to.join(name.strip_suffix(".fixture").unwrap_or(&name));
            if entry.path().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), &target).unwrap_or_else(|e| panic!("{e}"));
                fs::set_permissions(&target, fs::Permissions::from_mode(0o444))
                    .unwrap_or_else(|e| panic!("{e}"));
            }
        }
        fs::set_permissions(to, fs::Permissions::from_mode(0o555))
            .unwrap_or_else(|e| panic!("{e}"));
    }
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/qualification")
        .join(fixture);
    let tree = tmp.join("tree");
    copy(&from, &tree);
    tree
}

const LIMITS: ResourceLimits = ResourceLimits {
    cpu_millis: 2000,
    memory_mib: 1024,
    pids: 256,
    timeout_seconds: 900,
    scratch_mib: 1024,
};

struct Qualified {
    prepare: RunReport,
    observations: Vec<Observation>,
}

/// Exécute les quatre étapes sur un dépôt synthétique.
fn qualify(runner: &Runner, fixture: &str) -> Qualified {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let tree = seal(fixture, tmp.path());
    let archive = tmp.path().join("deps.tar");
    let steps: Vec<(String, Step)> = python::steps()
        .into_iter()
        .map(|(id, step)| (id.as_str().to_owned(), step))
        .collect();
    let step = |id: &str| {
        steps
            .iter()
            .find(|(i, _)| i == id)
            .map_or_else(|| panic!("{id}"), |(_, s)| s)
    };
    let (image, root, campaign) = (
        image(),
        ComponentRoot::repository(),
        CampaignId(Uuid::new_v4()),
    );
    let run = |id: &str| {
        runner
            .run(&Job {
                campaign,
                image: &image,
                source: &tree,
                component: &root,
                step: step(id),
                limits: LIMITS,
                deps_archive: Some(&archive),
            })
            .unwrap_or_else(|e| panic!("{id}: {e}"))
    };
    let prepare = run(python::PREPARE);
    assert!(python::prepared(&prepare), "{fixture} : {prepare:?}");
    let observations = [Tool::Pytest, Tool::Bandit, Tool::PipAudit]
        .into_iter()
        .map(|tool| {
            let id = python::step_for(tool).unwrap_or_else(|| panic!("{tool:?}"));
            let report = run(id);
            let obs = python::normalize(tool, &report);
            assert_eq!(
                obs.outcome,
                ToolOutcome::Completed,
                "{fixture} {tool:?} : {report:?}"
            );
            obs
        })
        .collect();
    Qualified {
        prepare,
        observations,
    }
}

fn by_tool(q: &Qualified, tool: Tool) -> &Observation {
    q.observations
        .iter()
        .find(|o| o.tool == tool)
        .unwrap_or_else(|| panic!("{tool:?}"))
}

#[test]
fn known_anomalies_of_the_python_fixture_are_all_reported() {
    let Some(runner) = runner() else { return };
    let q = qualify(&runner, "python-anomalies");
    assert!(q.prepare.network && q.prepare.prepared_bytes.is_some());

    let tests = by_tool(&q, Tool::Pytest);
    let counts = tests.tests.unwrap_or_else(|| panic!("{tests:?}"));
    assert_eq!((counts.total, counts.passed, counts.failed), (3, 2, 1));
    assert_eq!(
        tests.findings,
        vec![Finding::TestFailure {
            test: "tests.test_ops::test_is_even".to_owned(),
            failure: FailureKind::Failure,
            message: tests
                .findings
                .first()
                .and_then(|f| match f {
                    Finding::TestFailure { message, .. } => Some(message.clone()),
                    _ => None,
                })
                .unwrap_or_default(),
        }]
    );
    let coverage = tests.coverage.unwrap_or_else(|| panic!("{tests:?}"));
    assert!(coverage.statements > 0 && coverage.covered_lines < coverage.statements);

    let bandit = by_tool(&q, Tool::Bandit);
    assert!(
        bandit.findings.iter().any(|f| matches!(
            f,
            Finding::CodeIssue { rule, severity: Level::High, path, .. }
                if rule == "B602" && path == "calc/ops.py"
        )),
        "{bandit:?}"
    );

    let audit = by_tool(&q, Tool::PipAudit);
    assert_eq!(audit.dependencies, Some(1), "{audit:?}");
    assert!(
        audit.findings.iter().any(|f| matches!(
            f,
            Finding::Vulnerability { package, version, .. }
                if package == "urllib3" && version == "1.26.4"
        )),
        "{audit:?}"
    );
}

#[test]
fn the_clean_python_fixture_reports_no_finding() {
    let Some(runner) = runner() else { return };
    let q = qualify(&runner, "python-clean");
    let tests = by_tool(&q, Tool::Pytest);
    assert_eq!(
        tests.tests.map(|c| (c.total, c.passed, c.failed, c.errors)),
        Some((1, 1, 0, 0)),
        "{tests:?}"
    );
    for obs in &q.observations {
        assert!(obs.findings.is_empty(), "{obs:?}");
        assert_eq!(obs.findings_total, 0, "{obs:?}");
    }
    // Le projet installé depuis son dossier n'est pas audité comme un paquet PyPI.
    assert_eq!(by_tool(&q, Tool::PipAudit).dependencies, Some(0));
}

#[test]
fn checks_without_preparation_are_not_run() {
    let Some(runner) = runner() else { return };
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let tree = seal("python-clean", tmp.path());
    let (image, root) = (image(), ComponentRoot::repository());
    for (id, step) in python::steps() {
        let Some(tool) = [Tool::Pytest, Tool::Bandit, Tool::PipAudit]
            .into_iter()
            .find(|t| python::step_for(*t) == Some(id.as_str()))
        else {
            continue;
        };
        let report = runner
            .run(&Job {
                campaign: CampaignId(Uuid::new_v4()),
                image: &image,
                source: &tree,
                component: &root,
                step: &step,
                limits: LIMITS,
                deps_archive: Some(&tmp.path().join("absent.tar")),
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            python::normalize(tool, &report).outcome,
            ToolOutcome::NotRun {
                reason: NotRunReason::NotPrepared
            },
            "{report:?}"
        );
    }
}

/// Un dépôt dont l'installation tente d'altérer les outils (processus détaché qui remplace
/// Bandit et vide la liste des dépendances) et dont un test tente de falsifier le résumé.
#[test]
fn a_hostile_repository_cannot_tamper_with_the_tools() {
    let Some(runner) = runner() else { return };
    let q = qualify(&runner, "python-hostile");
    let tests = by_tool(&q, Tool::Pytest);
    assert_eq!(
        tests.tests.map(|c| (c.total, c.passed)),
        Some((2, 2)),
        "{tests:?}"
    );
    let bandit = by_tool(&q, Tool::Bandit);
    assert!(
        bandit.findings.iter().any(|f| matches!(
            f,
            Finding::CodeIssue { rule, path, .. }
                if rule == "B602" && path == "hostile/__init__.py"
        )),
        "{bandit:?}"
    );
    let audit = by_tool(&q, Tool::PipAudit);
    assert_eq!(audit.dependencies, Some(1), "{audit:?}");
    assert!(!audit.findings.is_empty(), "{audit:?}");
}

/// Installation des dépendances du projet en échec : ni les tests ni l'audit (inventaire
/// incomplet) ne sont présentés comme exécutés ; l'analyse statique, qui n'en dépend pas, l'est.
#[test]
fn failed_project_installation_makes_tests_and_audit_not_run() {
    let Some(runner) = runner() else { return };
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let tree = seal("python-broken-deps", tmp.path());
    let archive = tmp.path().join("deps.tar");
    let (image, root, campaign) = (
        image(),
        ComponentRoot::repository(),
        CampaignId(Uuid::new_v4()),
    );
    let steps = python::steps();
    let run = |id: &str| {
        let step = steps
            .iter()
            .find(|(i, _)| i.as_str() == id)
            .map_or_else(|| panic!("{id}"), |(_, s)| s);
        runner
            .run(&Job {
                campaign,
                image: &image,
                source: &tree,
                component: &root,
                step,
                limits: LIMITS,
                deps_archive: Some(&archive),
            })
            .unwrap_or_else(|e| panic!("{id}: {e}"))
    };
    let prepare = run(python::PREPARE);
    assert!(python::prepared(&prepare), "{prepare:?}");
    for (tool, expected) in [
        (
            Tool::Pytest,
            ToolOutcome::NotRun {
                reason: NotRunReason::DependenciesNotInstalled,
            },
        ),
        (
            Tool::PipAudit,
            ToolOutcome::NotRun {
                reason: NotRunReason::DependenciesNotInstalled,
            },
        ),
        (Tool::Bandit, ToolOutcome::Completed),
    ] {
        let id = python::step_for(tool).unwrap_or_else(|| panic!("{tool:?}"));
        let report = run(id);
        assert_eq!(
            python::normalize(tool, &report).outcome,
            expected,
            "{tool:?} : {report:?}"
        );
    }
}
