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

const C1: &str = "1111111111111111111111111111111111111111";

fn header(total: usize, history: &str) -> String {
    format!("{{\"tool\":\"gitleaks\",\"total\":{total},\"history\":\"{history}\"}}\n")
}

fn located(o: &Observation) -> Vec<(String, u32, String, Option<String>)> {
    o.findings
        .iter()
        .map(|f| match f {
            Finding::Secret {
                rule,
                path,
                line,
                commit,
            } => (
                path.clone(),
                *line,
                rule.clone(),
                commit.as_ref().map(|c| c.as_str().to_owned()),
            ),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn the_scan_runs_offline_without_preparation_and_with_fixed_settings() {
    let steps = steps();
    let [(id, step)] = steps.as_slice() else {
        panic!("une seule étape attendue");
    };
    assert_eq!(id.as_str(), SCAN);
    assert!(!step.network && step.deps == Deps::None);
    // L'étape reçoit l'historique du commit qualifié.
    assert!(step.history);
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
        "gitleaks dir . \"$@\"",
        "gitleaks git . \"$@\"",
    ] {
        assert!(SCAN_SCRIPT.contains(flag), "{flag}");
    }
    assert!(ImageDigest::try_from(IMAGE.to_owned()).is_ok());
    assert!(IMAGE.starts_with("zricethezav/gitleaks@"));
    assert!(REFERENCE.ends_with("/zricethezav/gitleaks"));
}

#[test]
fn the_history_is_read_without_letting_the_repository_shape_it() {
    // Le composant ne passe jamais par `--log-opts` (découpé aux espaces par gitleaks) :
    // `diff.relative` limite l'historique au dossier courant.
    assert!(SCAN_SCRIPT.contains("--log-opts='--full-history --text --all'"));
    assert!(SCAN_SCRIPT.contains("GIT_CONFIG_KEY_1=diff.relative GIT_CONFIG_VALUE_1=true"));
    assert!(!SCAN_SCRIPT.contains("--log-opts=\"$"));
    // Arborescence de travail vide, hors de la copie du dépôt (son `.gitattributes` ne joue pas).
    assert!(SCAN_SCRIPT.contains("w=/tmp/qmp-worktree"));
    assert!(SCAN_SCRIPT.contains("GIT_WORK_TREE=\"$w\""));
    assert!(!SCAN_SCRIPT.contains("GIT_WORK_TREE=/work"));
    for isolation in [
        "GIT_DIR=/history",
        "GIT_CONFIG_NOSYSTEM=1",
        "GIT_CONFIG_GLOBAL=/dev/null",
        "GIT_ATTR_NOSYSTEM=1",
    ] {
        assert!(SCAN_SCRIPT.contains(isolation), "{isolation}");
    }
    // Historique absent : erreur, jamais « aucun secret ».
    assert!(SCAN_SCRIPT.contains("[ -f /history/HEAD ] || fail"));
    assert!(SCAN_SCRIPT.contains("scope=shallow"));
}

#[test]
fn the_template_writes_location_only_within_the_finding_limit() {
    assert!(TEMPLATE.contains("(list .File .StartLine .RuleID .Commit)"));
    assert!(SCAN_SCRIPT.contains(&format!("head -n {MAX_FINDINGS}")));
    // Champs qui portent le secret, ou en dérivent : jamais demandés au gabarit.
    for field in [".Secret", ".Match", ".Line ", ".Fingerprint", ".Entropy"] {
        assert!(!TEMPLATE.contains(field), "{field}");
    }
}

#[test]
fn findings_are_located_sorted_and_counted() {
    let out = header(4, "complete")
        + concat!(
            r#"["src/z.py",4,"github-pat",""]"#,
            "\n",
            r#"["a \"b\".env",1,"aws-access-token",""]"#,
            "\n",
            r#"["old/key.pem",3,"private-key","1111111111111111111111111111111111111111"]"#,
            "\n",
            r#"["src/z.py",2,"generic-api-key",""]"#,
            "\n",
        );
    let o = normalize(&report(&out));
    assert_eq!(o.outcome, ToolOutcome::Completed);
    assert_eq!(o.tool, Tool::Gitleaks);
    assert_eq!(o.findings_total, 4);
    assert_eq!(o.history, Some(HistoryScope::Complete));
    let s = |p: &str, l, r: &str, c: Option<&str>| {
        (p.to_owned(), l, r.to_owned(), c.map(str::to_owned))
    };
    // Fichiers du commit qualifié d'abord, puis l'historique.
    assert_eq!(
        located(&o),
        [
            s("a \"b\".env", 1, "aws-access-token", None),
            s("src/z.py", 2, "generic-api-key", None),
            s("src/z.py", 4, "github-pat", None),
            s("old/key.pem", 3, "private-key", Some(C1)),
        ]
    );
}

#[test]
fn a_shallow_history_is_declared() {
    let o = normalize(&report(&header(0, "shallow")));
    assert_eq!(o.outcome, ToolOutcome::Completed);
    assert_eq!(o.history, Some(HistoryScope::Shallow));
}

#[test]
fn no_finding_is_a_completed_scan() {
    let o = normalize(&report(&header(0, "complete")));
    assert_eq!(o.outcome, ToolOutcome::Completed);
    assert!(o.findings.is_empty() && o.findings_total == 0 && o.skipped == 0);
}

#[test]
fn beyond_the_limit_the_total_is_kept() {
    let mut out = header(MAX_FINDINGS + 7, "complete");
    out.extend((0..MAX_FINDINGS).map(|i| format!("[\"f{i:03}.txt\",1,\"github-pat\",\"\"]\n")));
    let o = normalize(&report(&out));
    assert_eq!(o.findings.len(), MAX_FINDINGS);
    assert_eq!(
        o.findings_total,
        u32::try_from(MAX_FINDINGS + 7).unwrap_or(0)
    );
}

#[test]
fn control_characters_in_paths_are_neutralised() {
    let out = header(1, "complete") + concat!(r#"["a\u001b[31m\nb.txt",1,"jwt",""]"#, "\n");
    let o = normalize(&report(&out));
    let [Finding::Secret { path, .. }] = o.findings.as_slice() else {
        panic!("{o:?}");
    };
    assert_eq!(path, "a [31m b.txt");
}

#[test]
fn unexpected_output_is_never_read_as_a_clean_scan() {
    let ok = header(1, "complete");
    let invalid = [
        // Nombre de lignes différent du total annoncé.
        header(2, "complete") + "[\"a\",1,\"r\",\"\"]\n",
        header(0, "complete") + "[\"a\",1,\"r\",\"\"]\n",
        // Ligne de constat portant autre chose que l'emplacement et le commit.
        ok.clone() + "[\"a\",1,\"r\",\"\",\"valeur\"]\n",
        ok.clone() + "[\"a\",1,\"r\"]\n",
        ok.clone() + "{\"Secret\":\"x\"}\n",
        // Commit qui n'est pas un SHA complet.
        ok.clone() + "[\"a\",1,\"r\",\"abc123\"]\n",
        ok + "[\"a\",1,\"r\",\"valeur-du-secret-0123456789abcdef01234567\"]\n",
        // En-tête d'un autre outil, enrichi, ou sans l'étendue de l'historique.
        "{\"tool\":\"bandit\",\"total\":0,\"history\":\"complete\"}\n".to_owned(),
        "{\"tool\":\"gitleaks\",\"total\":0,\"history\":\"complete\",\"extra\":1}\n".to_owned(),
        "{\"tool\":\"gitleaks\",\"total\":0}\n".to_owned(),
        "{\"tool\":\"gitleaks\",\"total\":0,\"history\":\"none\"}\n".to_owned(),
        String::new(),
        "{\"tool\":\"gitleaks\",\"total\":0,\"history\":\"complete\"}".to_owned(),
    ];
    for out in invalid {
        let o = normalize(&report(&out));
        assert_eq!(o.outcome, not_run(NotRunReason::InvalidOutput), "{out:?}");
        assert!(o.findings.is_empty());
    }
    let error = normalize(&report(
        "{\"tool\":\"gitleaks\",\"error\":\"tool_error\"}\n",
    ));
    assert_eq!(error.outcome, not_run(NotRunReason::ToolError));
    let mut truncated = report(&header(0, "complete"));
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
