//! Qualification de l'adaptateur JS/TS (T08) sur Docker réel : préparation, tests avec couverture
//! et audit sur les dépôts synthétiques de `tests/fixtures/qualification`, dont les anomalies sont
//! connues d'avance.
//!
//! Prérequis : l'image Node épinglée et un accès au registre npm (préparation, audit). Sans image,
//! le test s'arrête en le signalant ; avec `QMP_REQUIRE_DOCKER=1` (CI), c'est un échec.

mod common;

use qmp_adapters::{
    node,
    observation::{FailureKind, Finding, NotRunReason, Observation, ToolOutcome},
};
use qmp_contracts::plan::Tool;

use common::Session;

fn session<'a>(runner: &'a qmp_runner::Runner, fixture: &str) -> Session<'a> {
    Session::new(runner, fixture, node::IMAGE, node::steps())
}

/// Prépare puis exécute les deux outils ; renvoie leurs observations (tests, audit).
fn qualify(s: &Session<'_>) -> (Observation, Observation) {
    let prepare = s.run(node::PREPARE);
    assert!(node::prepared(&prepare), "{prepare:?}");
    let obs = |tool: Tool| {
        let report = s.run(node::step_for(tool).unwrap_or_else(|| panic!("{tool:?}")));
        let o = node::normalize(tool, &report);
        (o, report)
    };
    let (tests, tests_report) = obs(Tool::NpmTest);
    let (audit, audit_report) = obs(Tool::NpmAudit);
    assert_eq!(tests.outcome, ToolOutcome::Completed, "{tests_report:?}");
    assert_eq!(audit.outcome, ToolOutcome::Completed, "{audit_report:?}");
    (tests, audit)
}

fn test_failure() -> Finding {
    Finding::TestFailure {
        test: "npm test".to_owned(),
        failure: FailureKind::Failure,
        message: "code de sortie 1".to_owned(),
    }
}

fn lodash_advisory(audit: &Observation) -> bool {
    audit.findings.iter().any(|f| {
        matches!(
            f,
            Finding::Vulnerability { package, version, id, .. }
                if package == "lodash" && version == "4.17.15" && id.starts_with("GHSA-")
        )
    })
}

#[test]
fn known_anomalies_of_the_node_fixture_are_all_reported() {
    let Some(runner) = common::runner(node::IMAGE) else {
        return;
    };
    let (tests, audit) = qualify(&session(&runner, "node-anomalies"));
    assert_eq!(tests.findings, vec![test_failure()]);
    let coverage = tests.coverage.unwrap_or_else(|| panic!("{tests:?}"));
    assert!(
        coverage.statements > 0 && coverage.covered_lines <= coverage.statements,
        "{coverage:?}"
    );
    assert_eq!(audit.dependencies, Some(1), "{audit:?}");
    assert!(lodash_advisory(&audit), "{audit:?}");
}

#[test]
fn the_clean_typescript_fixture_reports_no_finding() {
    let Some(runner) = common::runner(node::IMAGE) else {
        return;
    };
    let (tests, audit) = qualify(&session(&runner, "node-clean-ts"));
    assert!(tests.findings.is_empty(), "{tests:?}");
    assert!(tests.coverage.is_some(), "{tests:?}");
    // Ressources réelles du conteneur.
    let usage = tests.usage.unwrap_or_else(|| panic!("{tests:?}"));
    assert!(usage.cpu_ms.is_some_and(|v| v > 0), "{usage:?}");
    assert!(usage.memory_peak_bytes.is_some_and(|v| v > 0), "{usage:?}");
    assert!(audit.findings.is_empty(), "{audit:?}");
    assert_eq!(audit.dependencies, Some(0), "{audit:?}");
}

/// Un dépôt dont l'installation tente d'altérer les outils (processus détaché qui remplace c8
/// par un faux qui réussit, et vide le verrou à auditer) et dont un test tente de falsifier le
/// résumé : l'échec de test et l'avis restent rapportés.
#[test]
fn a_hostile_repository_cannot_tamper_with_the_tools() {
    let Some(runner) = common::runner(node::IMAGE) else {
        return;
    };
    let (tests, audit) = qualify(&session(&runner, "node-hostile"));
    assert_eq!(tests.findings, vec![test_failure()], "{tests:?}");
    assert!(lodash_advisory(&audit), "{audit:?}");
}

#[test]
fn failed_installation_and_missing_preparation_are_not_run() {
    let Some(runner) = common::runner(node::IMAGE) else {
        return;
    };
    let not_run = |reason| ToolOutcome::NotRun { reason };
    // Sans préparation.
    let s = session(&runner, "node-clean-ts");
    for tool in [Tool::NpmTest, Tool::NpmAudit] {
        let report = s.run(node::step_for(tool).unwrap_or_else(|| panic!("{tool:?}")));
        assert_eq!(
            node::normalize(tool, &report).outcome,
            not_run(NotRunReason::NotPrepared),
            "{report:?}"
        );
    }
    // Installation en échec (version de dépendance inexistante) : ni tests ni audit présentés.
    let s = session(&runner, "node-broken-deps");
    let prepare = s.run(node::PREPARE);
    assert!(node::prepared(&prepare), "{prepare:?}");
    for tool in [Tool::NpmTest, Tool::NpmAudit] {
        let report = s.run(node::step_for(tool).unwrap_or_else(|| panic!("{tool:?}")));
        assert_eq!(
            node::normalize(tool, &report).outcome,
            not_run(NotRunReason::DependenciesNotInstalled),
            "{report:?}"
        );
    }
}

/// Les fichiers que l'installation génère dans le projet (script `prepare`) sont disponibles
/// pour les tests, qui repartent d'une copie neuve de la source.
#[test]
fn build_outputs_of_the_installation_are_available_to_tests() {
    let Some(runner) = common::runner(node::IMAGE) else {
        return;
    };
    let (tests, _) = qualify(&session(&runner, "node-build-output"));
    assert!(tests.findings.is_empty(), "{tests:?}");
}
