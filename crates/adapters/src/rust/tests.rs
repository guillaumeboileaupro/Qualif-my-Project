//! Tests unitaires de l'adaptateur Rust : registre d'étapes et normalisation.

use qmp_contracts::{
    gateway::{ResourceLimits, RunOutcome},
    plan::DownloadSource,
};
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

const TEST_HEADER: &str =
    r#"{"tool":"cargo_test","project_deps":"ok","build_exit_code":0,"exit_code":101}"#;
const TEST_BODY: &str = "test tests::fails ... FAILED
test result: FAILED. 2 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
";

const AUDIT_HEADER: &str = r#"{"tool":"cargo_audit","project_deps":"ok","exit_code":1}"#;
const AUDIT_BODY: &str = r#"{"database":{"advisory-count":1},"lockfile":{"dependency-count":2},"vulnerabilities":{"found":true,"count":1,"list":[{"advisory":{"id":"RUSTSEC-2021-0003","package":"smallvec","aliases":["CVE-2021-25900"]},"versions":{"patched":[">=1.6.1"]},"package":{"name":"smallvec","version":"1.6.0"}}]},"warnings":{}}"#;

fn out(header: &str, body: &str) -> String {
    format!("{header}\n{body}")
}

fn audit_out(header: &str, body: &str) -> String {
    format!("{header}\n{body}\n")
}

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
        &[
            TOOLCHAIN,
            CARGO_AUDIT_URL,
            CARGO_AUDIT_SHA256,
            CARGO_AUDIT_MEMBER
        ]
        .map(str::to_owned)
    );
    let test = get(TEST);
    assert!(!test.network && test.deps == Deps::Consume);
    assert_eq!(&test.argv[4..], &[TOOLCHAIN.to_owned()]);
    let audit = get(AUDIT);
    assert!(audit.network && audit.deps == Deps::Consume);
    assert!(version(Tool::CargoTest).is_some_and(|v| v.contains(RUST_VERSION)));
    assert!(version(Tool::CargoAudit).is_some_and(|v| v.contains(CARGO_AUDIT_VERSION)));
    for tool in [Tool::CargoTest, Tool::CargoAudit] {
        assert!(step_for(tool).is_some());
    }
    assert_eq!(step_for(Tool::NpmTest), None);
    assert!(TOOLCHAIN.starts_with(RUST_VERSION));
    assert!(CARGO_AUDIT_URL.starts_with("https://github.com/rustsec/rustsec/releases/"));
    assert!(CARGO_AUDIT_URL.contains(CARGO_AUDIT_VERSION));
    assert!(CARGO_AUDIT_MEMBER.contains(CARGO_AUDIT_VERSION));
    assert_eq!(CARGO_AUDIT_SHA256.len(), 64);
    assert!(CARGO_AUDIT_SHA256.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(ImageDigest::try_from(IMAGE.to_owned()).is_ok());
    // Les deux appels de cargo couvrent tout l'espace de travail.
    assert_eq!(
        test.argv[2]
            .matches("cargo test --workspace --frozen")
            .count(),
        2
    );
}

/// La préparation télécharge cargo-audit quel que soit l'outil retenu : chaque outil Rust
/// déclare donc sa source, pour qu'un plan limité aux tests l'approuve aussi.
#[test]
fn every_rust_tool_declares_the_sources_of_the_shared_preparation() {
    for tool in [Tool::CargoTest, Tool::CargoAudit] {
        let sources = crate::downloads_for(tool);
        for source in [DownloadSource::CratesIo, DownloadSource::RustsecReleases] {
            assert!(sources.contains(&source), "{tool:?} : {source:?}");
        }
    }
}

#[test]
fn test_results_are_summed_and_failures_named() {
    let obs = normalize(Tool::CargoTest, &report(&out(TEST_HEADER, TEST_BODY)));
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
    assert_eq!(obs.coverage, None);
    assert_eq!(
        obs.findings,
        vec![Finding::TestFailure {
            test: "tests::fails".to_owned(),
            failure: FailureKind::Failure,
            message: "test en échec".to_owned(),
        }]
    );
    assert_eq!(obs.findings_total, 1);

    let passed = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
    let ok_header = TEST_HEADER.replace("\"exit_code\":101", "\"exit_code\":0");
    let obs = normalize(Tool::CargoTest, &report(&out(&ok_header, passed)));
    assert_eq!(obs.outcome, ToolOutcome::Completed);
    assert!(obs.findings.is_empty() && obs.findings_total == 0);
    let unlocked = ok_header.replace("\"ok\"", "\"unlocked\"");
    assert_eq!(
        normalize(Tool::CargoTest, &report(&out(&unlocked, passed))).outcome,
        ToolOutcome::Completed
    );
}

/// Échec annoncé par cargo sans test nommé (binaire interrompu, sortie réécrite) : l'anomalie
/// reste rapportée.
#[test]
fn a_failing_exit_code_without_named_failure_is_still_reported() {
    let forged = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
    for body in [forged, ""] {
        let obs = normalize(Tool::CargoTest, &report(&out(TEST_HEADER, body)));
        assert_eq!(obs.outcome, ToolOutcome::Completed, "{body}");
        assert!(
            matches!(
                &obs.findings[..],
                [Finding::TestFailure { test, failure: FailureKind::Error, .. }] if test == "cargo test"
            ),
            "{obs:?}"
        );
        assert_eq!(obs.findings_total, 1);
    }
}

#[test]
fn audit_reports_are_normalized() {
    let obs = normalize(
        Tool::CargoAudit,
        &report(&audit_out(AUDIT_HEADER, AUDIT_BODY)),
    );
    assert_eq!(obs.outcome, ToolOutcome::Completed);
    assert_eq!((obs.dependencies, obs.findings_total), (Some(2), 1));
    assert_eq!(
        obs.findings,
        vec![Finding::Vulnerability {
            package: "smallvec".to_owned(),
            version: "1.6.0".to_owned(),
            id: "RUSTSEC-2021-0003".to_owned(),
            aliases: vec!["CVE-2021-25900".to_owned()],
            fix_versions: vec![">=1.6.1".to_owned()],
        }]
    );
    let clean_body = r#"{"lockfile":{"dependency-count":1},"vulnerabilities":{"found":false,"count":0,"list":[]}}"#;
    let clean_header = AUDIT_HEADER.replace("\"exit_code\":1", "\"exit_code\":0");
    let obs = normalize(
        Tool::CargoAudit,
        &report(&audit_out(&clean_header, clean_body)),
    );
    assert_eq!(obs.outcome, ToolOutcome::Completed);
    assert!(obs.findings.is_empty() && obs.dependencies == Some(1));
}

fn assert_not_run(cases: Vec<(Tool, String, NotRunReason)>) {
    for (tool, stdout, reason) in cases {
        let obs = normalize(tool, &report(&stdout));
        assert_eq!(obs.outcome, not_run(reason), "{stdout}");
        assert!(obs.findings.is_empty());
    }
}

#[test]
fn abnormal_or_inconsistent_test_outputs_are_not_run() {
    let ok_header = TEST_HEADER.replace("\"exit_code\":101", "\"exit_code\":0");
    assert_not_run(vec![
        (
            Tool::CargoTest,
            out(
                &TEST_HEADER.replace("\"build_exit_code\":0", "\"build_exit_code\":101"),
                "",
            ),
            NotRunReason::BuildFailed,
        ),
        (
            Tool::CargoTest,
            out(&TEST_HEADER.replace("\"ok\"", "\"failed\""), TEST_BODY),
            NotRunReason::DependenciesNotInstalled,
        ),
        (
            Tool::CargoTest,
            out(&TEST_HEADER.replace("\"ok\"", "\"unknown\""), TEST_BODY),
            NotRunReason::DependenciesNotInstalled,
        ),
        // Succès annoncé avec des échecs : incohérent.
        (
            Tool::CargoTest,
            out(&ok_header, TEST_BODY),
            NotRunReason::ToolError,
        ),
        (Tool::CargoTest, out(&ok_header, ""), NotRunReason::NoTests),
        // Statut de ligne et nombre d'échecs discordants, ligne inattendue.
        (
            Tool::CargoTest,
            out(
                TEST_HEADER,
                "test result: ok. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
            ),
            NotRunReason::InvalidOutput,
        ),
        (
            Tool::CargoTest,
            out(TEST_HEADER, "verdict: conforme\n"),
            NotRunReason::InvalidOutput,
        ),
        (
            Tool::CargoTest,
            out(
                &TEST_HEADER.replace("\"tool\"", "\"verdict\":\"conforme\",\"tool\""),
                TEST_BODY,
            ),
            NotRunReason::InvalidOutput,
        ),
        (
            Tool::CargoTest,
            audit_out(AUDIT_HEADER, AUDIT_BODY),
            NotRunReason::InvalidOutput,
        ),
        (
            Tool::CargoTest,
            r#"{"tool":"cargo_test","error":"not_prepared"}"#.to_owned() + "\n",
            NotRunReason::NotPrepared,
        ),
    ]);
}

#[test]
fn abnormal_or_inconsistent_audit_outputs_are_not_run() {
    let audit_clean = AUDIT_HEADER.replace("\"exit_code\":1", "\"exit_code\":0");
    assert_not_run(vec![
        (
            Tool::CargoAudit,
            audit_out(&AUDIT_HEADER.replace("\"ok\"", "\"failed\""), ""),
            NotRunReason::DependenciesNotInstalled,
        ),
        // Erreur de l'outil (base inaccessible) : code 1 sans rapport.
        (
            Tool::CargoAudit,
            audit_out(AUDIT_HEADER, ""),
            NotRunReason::ToolError,
        ),
        (
            Tool::CargoAudit,
            audit_out(
                &AUDIT_HEADER.replace("\"exit_code\":1", "\"exit_code\":2"),
                AUDIT_BODY,
            ),
            NotRunReason::ToolError,
        ),
        // Code 0 avec vulnérabilités, total discordant : incohérent.
        (
            Tool::CargoAudit,
            audit_out(&audit_clean, AUDIT_BODY),
            NotRunReason::ToolError,
        ),
        (
            Tool::CargoAudit,
            audit_out(
                AUDIT_HEADER,
                &AUDIT_BODY.replace("\"count\":1", "\"count\":2"),
            ),
            NotRunReason::ToolError,
        ),
        (
            Tool::CargoAudit,
            audit_out(AUDIT_HEADER, "{\"lockfile\":"),
            NotRunReason::InvalidOutput,
        ),
        (
            Tool::CargoAudit,
            format!("{}{AUDIT_BODY}\n", audit_out(AUDIT_HEADER, AUDIT_BODY)),
            NotRunReason::InvalidOutput,
        ),
        (
            Tool::CargoAudit,
            r#"{"tool":"cargo_audit","error":"not_prepared"}"#.to_owned() + "\n",
            NotRunReason::NotPrepared,
        ),
    ]);
}

#[test]
fn oversized_truncated_or_abnormal_runs_are_not_run() {
    let too_many = "test x ... FAILED\n".repeat(MAX_TEST_LINES + 1);
    assert_eq!(
        normalize(Tool::CargoTest, &report(&out(TEST_HEADER, &too_many))).outcome,
        not_run(NotRunReason::InvalidOutput)
    );
    let mut r = report(&out(TEST_HEADER, TEST_BODY));
    r.stdout_truncated = true;
    assert_eq!(
        normalize(Tool::CargoTest, &r).outcome,
        not_run(NotRunReason::InvalidOutput)
    );
    r.stdout_truncated = false;
    r.outcome = RunOutcome::TimedOut;
    assert_eq!(
        normalize(Tool::CargoTest, &r).outcome,
        not_run(NotRunReason::TimedOut)
    );
}

#[test]
fn passed_names_are_read_without_changing_the_counts() {
    let header = TEST_HEADER.replace("101}", r#"101,"usage":{"cpu_ms":7,"memory_peak_bytes":9}}"#);
    let body = format!("{TEST_BODY}test tests::f01_sums ... ok\n");
    let o = normalize(Tool::CargoTest, &report(&out(&header, &body)));
    let without = normalize(Tool::CargoTest, &report(&out(TEST_HEADER, TEST_BODY)));
    assert_eq!(o.passed_tests, ["tests::f01_sums"]);
    assert_eq!((o.tests, &o.findings), (without.tests, &without.findings));
    assert_eq!(o.usage.and_then(|u| u.cpu_ms), Some(7));
    assert_eq!(without.usage, None);
}
