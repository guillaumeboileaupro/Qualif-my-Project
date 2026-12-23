//! Tests unitaires de la recherche de secrets : étape, gabarit et normalisation stricte.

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

fn not_run(reason: NotRunReason) -> ToolOutcome {
    ToolOutcome::NotRun { reason }
}

#[test]
fn the_scan_runs_offline_without_preparation_and_with_fixed_settings() {
    let steps = steps();
    let [(id, step)] = steps.as_slice() else {
        panic!("une seule étape attendue");
    };
    assert_eq!(id.as_str(), SCAN);
    assert!(!step.network && step.deps == Deps::None);
    // Configuration et gabarit en paramètres positionnels, après le nom du script.
    assert_eq!(step.argv[..4], ["sh", "-c", SCAN_SCRIPT, "qmp-step"]);
    assert_eq!(step.argv[4..], [CONFIG, TEMPLATE]);
    for flag in [
        "--config /tmp/qmp-gitleaks.toml",
        "--gitleaks-ignore-path /dev/null",
        "--ignore-gitleaks-allow",
        "--redact",
        "--exit-code 0",
        "rm -rf ./.gitleaksignore",
    ] {
        assert!(SCAN_SCRIPT.contains(flag), "{flag}");
    }
    assert!(ImageDigest::try_from(IMAGE.to_owned()).is_ok());
    assert!(IMAGE.starts_with("zricethezav/gitleaks@"));
    assert!(REFERENCE.ends_with("/zricethezav/gitleaks"));
}

#[test]
fn the_template_writes_location_only_within_the_finding_limit() {
    assert!(TEMPLATE.contains(&format!("lt $i {MAX_FINDINGS}")));
    assert!(TEMPLATE.contains("(list .File .StartLine .RuleID)"));
    // Champs qui portent le secret, ou en dérivent : jamais demandés au gabarit.
    for field in [".Secret", ".Match", ".Line ", ".Fingerprint", ".Entropy"] {
        assert!(!TEMPLATE.contains(field), "{field}");
    }
}

#[test]
fn findings_are_located_sorted_and_counted() {
    let o = normalize(&report(concat!(
        r#"{"tool":"gitleaks","total":3}"#,
        "\n",
        r#"["src/z.py",4,"github-pat"]"#,
        "\n",
        r#"["a \"b\".env",1,"aws-access-token"]"#,
        "\n",
        r#"["src/z.py",2,"generic-api-key"]"#,
        "\n",
    )));
    assert_eq!(o.outcome, ToolOutcome::Completed);
    assert_eq!(o.tool, Tool::Gitleaks);
    assert_eq!(o.findings_total, 3);
    let located: Vec<(String, u32, String)> = o
        .findings
        .iter()
        .map(|f| match f {
            Finding::Secret { rule, path, line } => (path.clone(), *line, rule.clone()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        located,
        [
            ("a \"b\".env".to_owned(), 1, "aws-access-token".to_owned()),
            ("src/z.py".to_owned(), 2, "generic-api-key".to_owned()),
            ("src/z.py".to_owned(), 4, "github-pat".to_owned()),
        ]
    );
}

#[test]
fn no_finding_is_a_completed_scan() {
    let o = normalize(&report("{\"tool\":\"gitleaks\",\"total\":0}\n"));
    assert_eq!(o.outcome, ToolOutcome::Completed);
    assert!(o.findings.is_empty() && o.findings_total == 0 && o.skipped == 0);
}

#[test]
fn beyond_the_limit_the_total_is_kept() {
    let mut out = format!("{{\"tool\":\"gitleaks\",\"total\":{}}}\n", MAX_FINDINGS + 7);
    out.extend((0..MAX_FINDINGS).map(|i| format!("[\"f{i:03}.txt\",1,\"github-pat\"]\n")));
    let o = normalize(&report(&out));
    assert_eq!(o.findings.len(), MAX_FINDINGS);
    assert_eq!(
        o.findings_total,
        u32::try_from(MAX_FINDINGS + 7).unwrap_or(0)
    );
}

#[test]
fn control_characters_in_paths_are_neutralised() {
    let o = normalize(&report(concat!(
        r#"{"tool":"gitleaks","total":1}"#,
        "\n",
        r#"["a\u001b[31m\nb.txt",1,"jwt"]"#,
        "\n",
    )));
    let [Finding::Secret { path, .. }] = o.findings.as_slice() else {
        panic!("{o:?}");
    };
    assert_eq!(path, "a [31m b.txt");
}

#[test]
fn unexpected_output_is_never_read_as_a_clean_scan() {
    let invalid = [
        // Nombre de lignes différent du total annoncé.
        "{\"tool\":\"gitleaks\",\"total\":2}\n[\"a\",1,\"r\"]\n",
        "{\"tool\":\"gitleaks\",\"total\":0}\n[\"a\",1,\"r\"]\n",
        // Ligne de constat portant autre chose que l'emplacement.
        "{\"tool\":\"gitleaks\",\"total\":1}\n[\"a\",1,\"r\",\"valeur\"]\n",
        "{\"tool\":\"gitleaks\",\"total\":1}\n{\"Secret\":\"x\"}\n",
        // En-tête d'un autre outil, ou enrichi.
        "{\"tool\":\"bandit\",\"total\":0}\n",
        "{\"tool\":\"gitleaks\",\"total\":0,\"extra\":1}\n",
        "",
        "{\"tool\":\"gitleaks\",\"total\":0}",
    ];
    for out in invalid {
        let o = normalize(&report(out));
        assert_eq!(o.outcome, not_run(NotRunReason::InvalidOutput), "{out:?}");
        assert!(o.findings.is_empty());
    }
    let error = normalize(&report(
        "{\"tool\":\"gitleaks\",\"error\":\"tool_error\"}\n",
    ));
    assert_eq!(error.outcome, not_run(NotRunReason::ToolError));
    let mut truncated = report("{\"tool\":\"gitleaks\",\"total\":0}\n");
    truncated.stdout_truncated = true;
    assert_eq!(
        normalize(&truncated).outcome,
        not_run(NotRunReason::InvalidOutput)
    );
    let mut killed = report("");
    killed.outcome = RunOutcome::TimedOut;
    killed.exit_code = None;
    assert_eq!(normalize(&killed).outcome, not_run(NotRunReason::TimedOut));
}
