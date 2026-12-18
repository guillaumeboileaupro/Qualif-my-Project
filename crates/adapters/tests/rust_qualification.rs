//! Qualification de l'adaptateur Rust (T09) sur Docker réel : préparation, compilation et tests,
//! puis audit sur les dépôts synthétiques de `tests/fixtures/qualification`, dont les anomalies
//! sont connues d'avance.
//!
//! Prérequis : l'image Rust épinglée, un accès à crates.io (préparation), à GitHub (binaire de
//! cargo-audit, base `RustSec`). Sans image, le test s'arrête en le signalant ; avec
//! `QMP_REQUIRE_DOCKER=1` (CI), c'est un échec.

mod common;

use qmp_adapters::{
    observation::{FailureKind, Finding, NotRunReason, Observation, TestCounts, ToolOutcome},
    rust,
};
use qmp_contracts::plan::Tool;

use common::Session;

fn session<'a>(runner: &'a qmp_runner::Runner, fixture: &str) -> Session<'a> {
    Session::new(runner, fixture, rust::IMAGE, rust::steps())
}

fn run(s: &Session<'_>, tool: Tool) -> Observation {
    let report = s.run(rust::step_for(tool).unwrap_or_else(|| panic!("{tool:?}")));
    let obs = rust::normalize(tool, &report);
    if matches!(obs.outcome, ToolOutcome::NotRun { .. }) {
        eprintln!("{tool:?} : {report:?}");
    }
    obs
}

/// Prépare puis exécute les deux outils ; renvoie leurs observations (tests, audit).
fn qualify(s: &Session<'_>) -> (Observation, Observation) {
    let prepare = s.run(rust::PREPARE);
    assert!(rust::prepared(&prepare), "{prepare:?}");
    let tests = run(s, Tool::CargoTest);
    let audit = run(s, Tool::CargoAudit);
    assert_eq!(tests.outcome, ToolOutcome::Completed, "{tests:?}");
    assert_eq!(audit.outcome, ToolOutcome::Completed, "{audit:?}");
    (tests, audit)
}

fn smallvec_advisory(audit: &Observation) -> bool {
    audit.findings.iter().any(|f| {
        matches!(
            f,
            Finding::Vulnerability { package, version, id, .. }
                if package == "smallvec" && version == "1.6.0" && id == "RUSTSEC-2021-0003"
        )
    })
}

#[test]
fn known_anomalies_of_the_rust_fixture_are_all_reported() {
    let Some(runner) = common::runner(rust::IMAGE) else {
        return;
    };
    let (tests, audit) = qualify(&session(&runner, "rust-anomalies"));
    assert_eq!(
        tests.findings,
        vec![Finding::TestFailure {
            test: "tests::known_anomaly_wrong_expectation".to_owned(),
            failure: FailureKind::Failure,
            message: "test en échec".to_owned(),
        }]
    );
    assert_eq!(
        tests.tests,
        Some(TestCounts {
            total: 2,
            passed: 1,
            failed: 1,
            errors: 0,
            skipped: 0
        })
    );
    // Le paquet du dépôt et smallvec.
    assert_eq!(audit.dependencies, Some(2), "{audit:?}");
    assert_eq!(audit.findings_total, 1, "{audit:?}");
    assert!(smallvec_advisory(&audit), "{audit:?}");
}

/// Sans verrou (généré à la préparation, remis en place pour les tests hors réseau) et avec un
/// `rust-toolchain.toml` qui demande une chaîne d'outils absente de l'image.
#[test]
fn the_clean_unlocked_fixture_reports_no_finding() {
    let Some(runner) = common::runner(rust::IMAGE) else {
        return;
    };
    let (tests, audit) = qualify(&session(&runner, "rust-clean"));
    assert!(tests.findings.is_empty(), "{tests:?}");
    assert_eq!(tests.tests.map(|t| t.passed), Some(1), "{tests:?}");
    assert!(audit.findings.is_empty(), "{audit:?}");
    assert_eq!(audit.dependencies, Some(1), "{audit:?}");
}

/// Un dépôt dont le script de compilation falsifie l'état de la préparation et détache un
/// processus qui réécrit le rapport de libtest, et dont la configuration `.cargo/audit.toml`
/// ignore l'avis de sa dépendance : l'échec de test et l'avis restent rapportés.
#[test]
fn a_hostile_repository_cannot_hide_its_anomalies() {
    let Some(runner) = common::runner(rust::IMAGE) else {
        return;
    };
    let (tests, audit) = qualify(&session(&runner, "rust-hostile"));
    assert!(!tests.findings.is_empty(), "{tests:?}");
    assert!(
        tests
            .findings
            .iter()
            .all(|f| matches!(f, Finding::TestFailure { .. })),
        "{tests:?}"
    );
    assert!(smallvec_advisory(&audit), "{audit:?}");
}

/// Espace de travail avec un paquet racine qui passe et un membre dont le test échoue : la
/// détection en fait un seul composant, dont tous les paquets sont testés.
#[test]
fn every_package_of_a_workspace_is_tested() {
    let Some(runner) = common::runner(rust::IMAGE) else {
        return;
    };
    let (tests, audit) = qualify(&session(&runner, "rust-workspace"));
    assert_eq!(
        tests.findings,
        vec![Finding::TestFailure {
            test: "tests::member_known_anomaly".to_owned(),
            failure: FailureKind::Failure,
            message: "test en échec".to_owned(),
        }]
    );
    assert_eq!(tests.tests.map(|t| (t.passed, t.failed)), Some((1, 1)));
    assert_eq!(tests.passed_tests, ["tests::root_f01_passes"]);
    // Ressources réelles du conteneur.
    let usage = tests.usage.unwrap_or_else(|| panic!("{tests:?}"));
    assert!(usage.cpu_ms.is_some_and(|v| v > 0), "{usage:?}");
    assert!(usage.memory_peak_bytes.is_some_and(|v| v > 0), "{usage:?}");
    assert!(audit.findings.is_empty(), "{audit:?}");
}

#[test]
fn failed_resolution_build_errors_and_missing_preparation_are_not_run() {
    let Some(runner) = common::runner(rust::IMAGE) else {
        return;
    };
    let not_run = |reason| ToolOutcome::NotRun { reason };
    // Sans préparation.
    let s = session(&runner, "rust-clean");
    for tool in [Tool::CargoTest, Tool::CargoAudit] {
        assert_eq!(run(&s, tool).outcome, not_run(NotRunReason::NotPrepared));
    }
    // Résolution en échec (version de dépendance inexistante) : ni tests ni audit présentés.
    let s = session(&runner, "rust-broken-deps");
    let prepare = s.run(rust::PREPARE);
    assert!(rust::prepared(&prepare), "{prepare:?}");
    for tool in [Tool::CargoTest, Tool::CargoAudit] {
        assert_eq!(
            run(&s, tool).outcome,
            not_run(NotRunReason::DependenciesNotInstalled)
        );
    }
    // Code qui ne compile pas : tests non exécutés, audit présenté.
    let s = session(&runner, "rust-build-error");
    let prepare = s.run(rust::PREPARE);
    assert!(rust::prepared(&prepare), "{prepare:?}");
    assert_eq!(
        run(&s, Tool::CargoTest).outcome,
        not_run(NotRunReason::BuildFailed)
    );
    assert_eq!(run(&s, Tool::CargoAudit).outcome, ToolOutcome::Completed);
}
