//! Tests unitaires de l'adaptateur Python : registre d'étapes, verrous et normalisation.

use qmp_contracts::gateway::{ResourceLimits, RunOutcome};
use qmp_domain::ImageDigest;

use super::*;

fn report(stdout: &str) -> RunReport {
    RunReport {
        outcome: RunOutcome::Exited,
        exit_code: Some(0),
        stdout: stdout.to_owned(),
        stderr: String::new(),
        stdout_truncated: false,
        stderr_truncated: false,
        duration_ms: 1,
        limits: ResourceLimits {
            cpu_millis: 1000,
            memory_mib: 256,
            pids: 64,
            timeout_seconds: 60,
            scratch_mib: 64,
        },
        network: false,
        prepared_bytes: None,
    }
}

const PYTEST_FAILED: &str = r#"{"coverage": {"covered_lines": 9, "statements": 12}, "exit_code": 1, "failures": [{"kind": "failure", "message": "assert False\n+ where", "test": "tests.test_ops::test_is_even"}], "project_deps": "ok", "tests": {"errors": 0, "failed": 1, "skipped": 1, "total": 4}, "tool": "pytest"}
"#;

const BANDIT_SUMMARY: &str = r#"{"errors": 1, "exit_code": 1, "issues": [{"confidence": "high", "line": 15, "message": "shell=True", "path": "calc/ops.py", "rule": "B602", "severity": "high"}], "issues_total": 250, "tool": "bandit"}
"#;

const AUDIT_SUMMARY: &str = r#"{"dependencies": 3, "exit_code": 1, "project_deps": "ok", "skipped": 0, "tool": "pip_audit", "vulnerabilities": [{"aliases": ["CVE-2021-33503"], "fix_versions": ["1.26.5"], "id": "PYSEC-2021-108", "package": "urllib3", "version": "1.26.4"}], "vulnerabilities_total": 1}
"#;

fn not_run(reason: NotRunReason) -> ToolOutcome {
    ToolOutcome::NotRun { reason }
}

#[test]
fn steps_are_registered_with_the_expected_network_and_dependencies() {
    let steps = steps();
    let get = |name: &str| {
        steps
            .iter()
            .find(|(id, _)| id.as_str() == name)
            .map_or_else(|| panic!("{name}"), |(_, s)| s)
    };
    assert_eq!(steps.len(), 4);
    let prepare = get(PREPARE);
    assert!(prepare.network && prepare.deps == Deps::Produce);
    for name in [TEST, BANDIT] {
        let s = get(name);
        assert!(!s.network && s.deps == Deps::Consume, "{name}");
    }
    let audit = get(AUDIT);
    assert!(audit.network && audit.deps == Deps::Consume);
    // Données passées en paramètres positionnels, après le nom du script : jamais interpolées.
    assert_eq!(&prepare.argv[..2], &["sh", "-c"]);
    assert_eq!(prepare.argv[3], "qmp-step");
    assert_eq!(
        &prepare.argv[4..],
        &[SUMMARIZE, TEST_LOCK, TOOLS_LOCK].map(str::to_owned)
    );
    for tool in [Tool::Pytest, Tool::Bandit, Tool::PipAudit] {
        assert!(step_for(tool).is_some_and(|id| get(id).deps == Deps::Consume));
        assert!(version(tool).is_some());
    }
    assert_eq!(step_for(Tool::CargoTest), None);
}

/// Paquets `nom==version` d'un verrou, chacun suivi d'au moins une empreinte.
fn pins(lock: &str) -> Vec<String> {
    let mut pins = Vec::new();
    let lines: Vec<&str> = lock.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("--hash=") {
            continue;
        }
        assert!(
            !t.starts_with('-') && !t.contains("://") && !t.contains(" @ "),
            "option ou source interdite : {t}"
        );
        let pin = t.trim_end_matches('\\').trim();
        assert!(pin.contains("=="), "version non figée : {pin}");
        assert!(
            lines
                .get(i + 1)
                .is_some_and(|n| n.trim().starts_with("--hash=sha256:")),
            "empreinte absente : {pin}"
        );
        pins.push(pin.to_owned());
    }
    pins
}

#[test]
fn tool_locks_pin_every_package_with_a_hash_and_match_declared_versions() {
    let test = pins(TEST_LOCK);
    let tools = pins(TOOLS_LOCK);
    assert!(test.contains(&format!("pytest=={PYTEST_VERSION}")));
    assert!(test.contains(&format!("coverage=={COVERAGE_VERSION}")));
    assert!(tools.contains(&format!("bandit=={BANDIT_VERSION}")));
    assert!(tools.contains(&format!("pip-audit=={PIP_AUDIT_VERSION}")));
    assert!(ImageDigest::try_from(IMAGE.to_owned()).is_ok());
}

#[test]
fn pytest_summary_is_normalized() {
    let obs = normalize(Tool::Pytest, &report(PYTEST_FAILED));
    assert_eq!(obs.outcome, ToolOutcome::Completed);
    assert_eq!(
        obs.tests,
        Some(TestCounts {
            total: 4,
            passed: 2,
            failed: 1,
            errors: 0,
            skipped: 1
        })
    );
    assert_eq!(
        obs.coverage,
        Some(Coverage {
            covered_lines: 9,
            statements: 12
        })
    );
    assert_eq!(obs.findings_total, 1);
    assert_eq!(
        obs.findings,
        vec![Finding::TestFailure {
            test: "tests.test_ops::test_is_even".to_owned(),
            failure: FailureKind::Failure,
            // Caractères de contrôle neutralisés.
            message: "assert False + where".to_owned(),
        }]
    );
}

#[test]
fn bandit_and_audit_summaries_are_normalized() {
    let obs = normalize(Tool::Bandit, &report(BANDIT_SUMMARY));
    assert_eq!(obs.outcome, ToolOutcome::Completed);
    assert_eq!((obs.findings_total, obs.skipped), (250, 1));
    assert_eq!(
        obs.findings,
        vec![Finding::CodeIssue {
            rule: "B602".to_owned(),
            severity: Level::High,
            confidence: Level::High,
            path: "calc/ops.py".to_owned(),
            line: 15,
            message: "shell=True".to_owned(),
        }]
    );
    let obs = normalize(Tool::PipAudit, &report(AUDIT_SUMMARY));
    assert_eq!(obs.outcome, ToolOutcome::Completed);
    assert_eq!(obs.dependencies, Some(3));
    assert_eq!(
        obs.findings,
        vec![Finding::Vulnerability {
            package: "urllib3".to_owned(),
            version: "1.26.4".to_owned(),
            id: "PYSEC-2021-108".to_owned(),
            aliases: vec!["CVE-2021-33503".to_owned()],
            fix_versions: vec!["1.26.5".to_owned()],
        }]
    );
}

#[test]
fn abnormal_runs_never_produce_findings() {
    let mut r = report(PYTEST_FAILED);
    for (outcome, reason) in [
        (RunOutcome::TimedOut, NotRunReason::TimedOut),
        (RunOutcome::OutOfMemory, NotRunReason::OutOfMemory),
        (RunOutcome::Killed, NotRunReason::Killed),
    ] {
        r.outcome = outcome;
        assert_eq!(normalize(Tool::Pytest, &r).outcome, not_run(reason));
    }
    let mut r = report(PYTEST_FAILED);
    r.exit_code = Some(1);
    assert_eq!(
        normalize(Tool::Pytest, &r).outcome,
        not_run(NotRunReason::InvalidOutput)
    );
    let mut r = report(PYTEST_FAILED);
    r.stdout_truncated = true;
    assert_eq!(
        normalize(Tool::Pytest, &r).outcome,
        not_run(NotRunReason::InvalidOutput)
    );
}

#[test]
fn unexpected_outputs_are_rejected() {
    let cases = [
        // Rien, deux lignes, ligne non terminée, champ inconnu, mauvais outil.
        (Tool::Pytest, String::new()),
        (Tool::Pytest, format!("bruit\n{PYTEST_FAILED}")),
        (Tool::Pytest, PYTEST_FAILED.trim_end().to_owned()),
        (
            Tool::Pytest,
            PYTEST_FAILED.replace("\"tool\"", "\"verdict\": \"conforme\", \"tool\""),
        ),
        (Tool::Bandit, PYTEST_FAILED.to_owned()),
        // Comptes incohérents : plus d'échecs que de tests, code 1 sans échec.
        (
            Tool::Pytest,
            PYTEST_FAILED.replace("\"total\": 4", "\"total\": 1"),
        ),
        (
            Tool::Pytest,
            PYTEST_FAILED.replace("\"failed\": 1", "\"failed\": 0"),
        ),
    ];
    for (tool, stdout) in cases {
        let obs = normalize(tool, &report(&stdout));
        assert!(
            matches!(obs.outcome, ToolOutcome::NotRun { .. }) && obs.findings.is_empty(),
            "{stdout}"
        );
    }
}

#[test]
fn tool_failures_and_missing_preparation_are_not_run() {
    let cases = [
        (
            Tool::Pytest,
            r#"{"tool":"pytest","error":"not_prepared"}"#.to_owned(),
            NotRunReason::NotPrepared,
        ),
        (
            Tool::Bandit,
            r#"{"tool":"bandit","exit_code":2,"error":"no_report"}"#.to_owned(),
            NotRunReason::ToolError,
        ),
        (
            Tool::Pytest,
            PYTEST_FAILED.replace("\"project_deps\": \"ok\"", "\"project_deps\": \"failed\""),
            NotRunReason::DependenciesNotInstalled,
        ),
        (
            Tool::Pytest,
            PYTEST_FAILED.replace("\"exit_code\": 1", "\"exit_code\": 5"),
            NotRunReason::NoTests,
        ),
        (
            Tool::Pytest,
            PYTEST_FAILED.replace("\"exit_code\": 1", "\"exit_code\": 2"),
            NotRunReason::ToolError,
        ),
        (
            Tool::PipAudit,
            AUDIT_SUMMARY.replace("\"exit_code\": 1", "\"exit_code\": 2"),
            NotRunReason::ToolError,
        ),
        // Installation du projet échouée : inventaire incomplet, même vide et sans erreur.
        (
            Tool::PipAudit,
            AUDIT_SUMMARY
                .replace("\"project_deps\": \"ok\"", "\"project_deps\": \"failed\"")
                .replace("\"dependencies\": 3", "\"dependencies\": 0"),
            NotRunReason::DependenciesNotInstalled,
        ),
        (
            Tool::PipAudit,
            AUDIT_SUMMARY.replace("\"project_deps\": \"ok\"", "\"project_deps\": \"unknown\""),
            NotRunReason::DependenciesNotInstalled,
        ),
    ];
    for (tool, stdout, reason) in cases {
        let stdout = if stdout.ends_with('\n') {
            stdout
        } else {
            format!("{stdout}\n")
        };
        assert_eq!(
            normalize(tool, &report(&stdout)).outcome,
            not_run(reason),
            "{stdout}"
        );
    }
}

#[test]
fn preparation_succeeds_only_with_an_archive() {
    let mut r = report("");
    assert!(!prepared(&r));
    r.prepared_bytes = Some(10);
    assert!(prepared(&r));
    r.exit_code = Some(23);
    assert!(!prepared(&r));
}

#[test]
fn passed_names_and_resource_usage_are_optional_and_bounded() {
    let old = normalize(Tool::Pytest, &report(PYTEST_FAILED));
    assert!(old.passed_tests.is_empty() && old.usage.is_none());
    let names: Vec<String> = (0..MAX_PASSED_TESTS + 5)
        .map(|i| format!("t::test_f{i}"))
        .collect();
    let line = PYTEST_FAILED.trim_end().replacen(
        '{',
        &format!(
            r#"{{"passed": {}, "usage": {{"cpu_ms": 12, "memory_peak_bytes": null}}, "#,
            serde_json::to_string(&names).unwrap_or_else(|e| panic!("{e}"))
        ),
        1,
    );
    let new = normalize(Tool::Pytest, &report(&format!("{line}\n")));
    assert_eq!(new.passed_tests, names[..MAX_PASSED_TESTS]);
    assert_eq!(
        new.usage,
        Some(Usage {
            cpu_ms: Some(12),
            memory_peak_bytes: None
        })
    );
}
