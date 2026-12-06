//! Tests unitaires de l'adaptateur JS/TS : registre d'étapes, verrou de c8 et normalisation.

use qmp_contracts::gateway::{ResourceLimits, RunOutcome};
use qmp_domain::ImageDigest;
use serde_json::Value;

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

const TEST_FAILED: &str = r#"{"tool":"npm_test","exit_code":1,"has_test_script":true,"project_deps":"ok","coverage":{"covered_lines":7,"statements":10}}
"#;

const AUDIT_VULN: &str = r#"{"tool":"npm_audit","exit_code":1,"project_deps":"ok","dependencies":1,"vulnerabilities":[{"package":"lodash","version":"4.17.15","id":"GHSA-p6mc-m468-83gw","aliases":["https://github.com/advisories/GHSA-p6mc-m468-83gw"],"fix_versions":[]}],"vulnerabilities_total":1}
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
    assert_eq!(steps.len(), 3);
    let prepare = get(PREPARE);
    assert!(prepare.network && prepare.deps == Deps::Produce);
    assert_eq!(
        &prepare.argv[4..],
        &[SUMMARIZE, TOOLS_MANIFEST, TOOLS_LOCK].map(str::to_owned)
    );
    let test = get(TEST);
    assert!(!test.network && test.deps == Deps::Consume);
    let audit = get(AUDIT);
    assert!(audit.network && audit.deps == Deps::Consume);
    for tool in [Tool::NpmTest, Tool::NpmAudit] {
        assert!(step_for(tool).is_some());
        assert!(version(tool).is_some_and(|v| v.contains(NPM_VERSION)));
    }
    assert!(version(Tool::NpmTest).is_some_and(|v| v.contains(C8_VERSION)));
    assert_eq!(step_for(Tool::Pytest), None);
    assert!(ImageDigest::try_from(IMAGE.to_owned()).is_ok());
}

#[test]
fn tool_lock_pins_every_package_with_an_integrity_hash_from_the_registry() {
    let manifest: Value = serde_json::from_str(TOOLS_MANIFEST).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(manifest["dependencies"]["c8"], C8_VERSION);
    let lock: Value = serde_json::from_str(TOOLS_LOCK).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        lock["packages"][""]["dependencies"],
        manifest["dependencies"]
    );
    assert_eq!(lock["packages"]["node_modules/c8"]["version"], C8_VERSION);
    let packages = lock["packages"]
        .as_object()
        .unwrap_or_else(|| panic!("packages"));
    let mut count = 0;
    for (path, p) in packages.iter().filter(|(path, _)| !path.is_empty()) {
        count += 1;
        assert!(
            p["integrity"]
                .as_str()
                .is_some_and(|i| i.starts_with("sha512-")),
            "empreinte absente : {path}"
        );
        assert!(
            p["resolved"]
                .as_str()
                .is_some_and(|r| r.starts_with("https://registry.npmjs.org/")),
            "source inattendue : {path}"
        );
    }
    assert!(count > 1);
}

#[test]
fn test_and_audit_summaries_are_normalized() {
    let obs = normalize(Tool::NpmTest, &report(TEST_FAILED));
    assert_eq!(obs.outcome, ToolOutcome::Completed);
    assert_eq!(obs.tests, None, "aucun compte sans rapport commun");
    assert_eq!(
        obs.coverage,
        Some(Coverage {
            covered_lines: 7,
            statements: 10
        })
    );
    assert_eq!(
        obs.findings,
        vec![Finding::TestFailure {
            test: "npm test".to_owned(),
            failure: FailureKind::Failure,
            message: "code de sortie 1".to_owned(),
        }]
    );
    let passed = TEST_FAILED.replace("\"exit_code\":1", "\"exit_code\":0");
    let obs = normalize(Tool::NpmTest, &report(&passed));
    assert!(obs.findings.is_empty() && obs.findings_total == 0);
    let unlocked = passed.replace("\"project_deps\":\"ok\"", "\"project_deps\":\"unlocked\"");
    assert_eq!(
        normalize(Tool::NpmTest, &report(&unlocked)).outcome,
        ToolOutcome::Completed
    );

    let obs = normalize(Tool::NpmAudit, &report(AUDIT_VULN));
    assert_eq!(obs.outcome, ToolOutcome::Completed);
    assert_eq!((obs.dependencies, obs.findings_total), (Some(1), 1));
    assert!(matches!(
        &obs.findings[..],
        [Finding::Vulnerability { package, id, .. }]
            if package == "lodash" && id == "GHSA-p6mc-m468-83gw"
    ));
}

#[test]
fn abnormal_or_inconsistent_outputs_are_not_run() {
    let cases = [
        (
            Tool::NpmTest,
            TEST_FAILED.replace("\"has_test_script\":true", "\"has_test_script\":false"),
            NotRunReason::NoTests,
        ),
        (
            Tool::NpmTest,
            TEST_FAILED.replace("\"project_deps\":\"ok\"", "\"project_deps\":\"failed\""),
            NotRunReason::DependenciesNotInstalled,
        ),
        (
            Tool::NpmAudit,
            AUDIT_VULN.replace("\"project_deps\":\"ok\"", "\"project_deps\":\"failed\""),
            NotRunReason::DependenciesNotInstalled,
        ),
        (
            Tool::NpmAudit,
            r#"{"tool":"npm_audit","exit_code":1,"error":"no_report"}"#.to_owned(),
            NotRunReason::ToolError,
        ),
        // Code 1 sans vulnérabilité, code 0 avec vulnérabilités : incohérent.
        (
            Tool::NpmAudit,
            AUDIT_VULN.replace("\"vulnerabilities_total\":1", "\"vulnerabilities_total\":0"),
            NotRunReason::ToolError,
        ),
        (
            Tool::NpmAudit,
            AUDIT_VULN.replace("\"exit_code\":1", "\"exit_code\":0"),
            NotRunReason::ToolError,
        ),
        (
            Tool::NpmTest,
            r#"{"tool":"npm_test","error":"not_prepared"}"#.to_owned(),
            NotRunReason::NotPrepared,
        ),
        // Champ inconnu, mauvais outil, deux lignes.
        (
            Tool::NpmTest,
            TEST_FAILED.replace("\"tool\"", "\"verdict\":\"conforme\",\"tool\""),
            NotRunReason::InvalidOutput,
        ),
        (
            Tool::NpmTest,
            AUDIT_VULN.to_owned(),
            NotRunReason::InvalidOutput,
        ),
        (
            Tool::NpmTest,
            format!("{TEST_FAILED}{TEST_FAILED}"),
            NotRunReason::InvalidOutput,
        ),
    ];
    for (tool, stdout, reason) in cases {
        let stdout = if stdout.ends_with('\n') {
            stdout
        } else {
            format!("{stdout}\n")
        };
        let obs = normalize(tool, &report(&stdout));
        assert_eq!(obs.outcome, not_run(reason), "{stdout}");
        assert!(obs.findings.is_empty());
    }
    let mut r = report(TEST_FAILED);
    r.outcome = RunOutcome::TimedOut;
    assert_eq!(
        normalize(Tool::NpmTest, &r).outcome,
        not_run(NotRunReason::TimedOut)
    );
}
