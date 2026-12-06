//! Adaptateur Python (T07) : étapes conteneurisées et normalisation de leurs sorties.
//!
//! - Image `python:3.13-slim` épinglée par digest. Outils figés par version et empreinte
//!   (`--require-hashes`, roues seulement) : pytest et coverage d'une part, Bandit et pip-audit
//!   d'autre part, dans des environnements séparés de celui du projet.
//! - `python-prepare` (réseau) : installe les dépendances du projet (`requirements.txt`, puis le
//!   projet lui-même s'il a un `pyproject.toml` ou un `setup.py`). Le code du dépôt peut s'exécuter
//!   à ce moment ; tous ses processus sont ensuite tués et les outils sont réinstallés dans des
//!   dossiers neufs, pour qu'il ne puisse pas les altérer. La liste des dépendances à auditer est
//!   lue dans les métadonnées installées par l'interpréteur de l'image (`python -I`).
//! - `python-test` (hors réseau) : `coverage run -m pytest` sur le composant.
//! - `python-bandit` (hors réseau) : analyse statique (B101, `assert`, ignoré : bruit des tests).
//! - `python-audit` (réseau vers la base d'avis `PyPI`) : pip-audit des dépendances installées ;
//!   non exécuté si l'installation du projet a échoué (inventaire incomplet).
//!
//! Chaque étape écrit une seule ligne JSON de résumé sur sa sortie standard (descripteur réservé,
//! fermé pour les outils et le code du dépôt) ; tout le reste part sur la sortie d'erreur.
//! [`normalize`] valide strictement ce résumé : toute sortie inattendue donne un outil non
//! exécuté, jamais un constat inventé.

use qmp_contracts::{
    gateway::{RunOutcome, RunReport, StepId},
    plan::Tool,
};
use qmp_runner::{Deps, Step};
use serde::Deserialize;

use crate::{
    EXCLUDED_DIRS,
    observation::{
        Coverage, FailureKind, Finding, Level, MAX_FINDINGS, NotRunReason, Observation, TestCounts,
        ToolOutcome, clean,
    },
};

/// Image d'exécution, épinglée par digest (`python:3.13-slim`, Python 3.13.18).
pub const IMAGE: &str =
    "python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7";
/// Versions figées, identiques aux fichiers de verrouillage (vérifié par les tests).
pub const PYTEST_VERSION: &str = "9.2.0";
pub const COVERAGE_VERSION: &str = "7.18.0";
pub const BANDIT_VERSION: &str = "1.9.4";
pub const PIP_AUDIT_VERSION: &str = "2.10.1";

/// Verrous des outils (versions et empreintes).
pub const TEST_LOCK: &str = include_str!("../python/requirements-test.txt");
pub const TOOLS_LOCK: &str = include_str!("../python/requirements-tools.txt");
/// Résumé des sorties d'outils, exécuté par l'interpréteur de l'image.
pub const SUMMARIZE: &str = include_str!("../python/summarize.py");

pub const PREPARE: &str = "python-prepare";
pub const TEST: &str = "python-test";
pub const BANDIT: &str = "python-bandit";
pub const AUDIT: &str = "python-audit";

/// Préparation. `$1` : résumé, `$2` : verrou des tests, `$3` : verrou des outils. La sortie
/// standard (descripteur 3) ne reçoit que l'archive de `/work/deps`.
const PREPARE_SCRIPT: &str = r#"set -u
exec 3>&1 1>&2
D=/work/deps
export PIP_CONFIG_FILE=/dev/null PIP_DISABLE_PIP_VERSION_CHECK=1 PIP_NO_CACHE_DIR=1 PIP_NO_INPUT=1
python -I -m venv "$D/venv" || exit 20
P="$D/venv/bin/python"
st=none
if [ -f requirements.txt ]; then
  st=ok
  "$P" -m pip install -r requirements.txt 3>&- || st=failed
fi
if [ "$st" != failed ] && { [ -f pyproject.toml ] || [ -f setup.py ]; }; then
  st=ok
  "$P" -m pip install -e . 3>&- || "$P" -m pip install . 3>&- || st=failed
fi
kill -9 -1 2>/dev/null
rm -rf "$D/tools" "$D/testtools" "$D/qmp" || exit 21
mkdir "$D/qmp" && echo "$st" > "$D/qmp/project-status" || exit 21
python -I -m venv "$D/tools" || exit 22
printf '%s\n' "$3" > /tmp/qmp-tools.txt
"$D/tools/bin/python" -I -m pip install --require-hashes --only-binary :all: --no-deps -r /tmp/qmp-tools.txt || exit 23
printf '%s\n' "$2" > /tmp/qmp-test.txt
python -I -m pip install --target "$D/testtools" --require-hashes --only-binary :all: --no-deps -r /tmp/qmp-test.txt || exit 24
site=$(python -I -c 'import sysconfig; print(sysconfig.get_path("purelib", vars={"base": "/work/deps/venv", "platbase": "/work/deps/venv"}))') || exit 25
rm -f "$site/zz-qmp-testtools.pth"
python -I -c "$1" freeze "$site" > "$D/qmp/frozen.txt" || exit 25
echo /work/deps/testtools > "$site/zz-qmp-testtools.pth" || exit 25
tar -C "$D" -cf - . >&3
"#;

/// Tests et couverture. `$1` : résumé.
const TEST_SCRIPT: &str = r#"set -u
D=/work/deps
[ -f "$D/qmp/project-status" ] || { echo '{"tool":"pytest","error":"not_prepared"}'; exit 0; }
exec 3>&1 1>&2
"$D/venv/bin/python" -m coverage run --data-file=/tmp/qmp-cov --source=. -m pytest -p no:cacheprovider -q --junitxml=/tmp/qmp-junit.xml 3>&-
rc=$?
"$D/venv/bin/python" -m coverage json --data-file=/tmp/qmp-cov -o /tmp/qmp-cov.json -q 3>&-
python -I -c "$1" test "$rc" /tmp/qmp-junit.xml /tmp/qmp-cov.json "$D/qmp/project-status" >&3
"#;

/// Analyse statique. `$1` : résumé, `$2` : motifs exclus.
const BANDIT_SCRIPT: &str = r#"set -u
D=/work/deps
[ -x "$D/tools/bin/bandit" ] || { echo '{"tool":"bandit","error":"not_prepared"}'; exit 0; }
exec 3>&1 1>&2
"$D/tools/bin/bandit" -r . -q -f json -o /tmp/qmp-bandit.json --skip B101 -x "$2" 3>&-
python -I -c "$1" bandit "$?" /tmp/qmp-bandit.json >&3
"#;

/// Audit des dépendances. `$1` : résumé.
const AUDIT_SCRIPT: &str = r#"set -u
D=/work/deps
{ [ -x "$D/tools/bin/pip-audit" ] && [ -f "$D/qmp/frozen.txt" ]; } || { echo '{"tool":"pip_audit","error":"not_prepared"}'; exit 0; }
exec 3>&1 1>&2
if [ -s "$D/qmp/frozen.txt" ]; then
  "$D/tools/bin/pip-audit" -r "$D/qmp/frozen.txt" --no-deps --disable-pip --progress-spinner off -f json -o /tmp/qmp-audit.json --cache-dir /tmp/qmp-audit-cache 3>&-
  rc=$?
else
  echo '{"dependencies":[]}' > /tmp/qmp-audit.json
  rc=0
fi
python -I -c "$1" audit "$rc" /tmp/qmp-audit.json "$D/qmp/project-status" >&3
"#;

fn step(script: &str, params: &[&str], network: bool, deps: Deps) -> Step {
    let mut argv = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        script.to_owned(),
        "qmp-python".to_owned(),
    ];
    argv.extend(params.iter().map(|a| (*a).to_owned()));
    Step {
        argv,
        network,
        deps,
    }
}

fn id(name: &str) -> StepId {
    // Identifiants constants, conformes au motif (vérifié par les tests).
    StepId::try_from(name.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

/// Étapes de l'adaptateur, pour le registre figé de la passerelle.
#[must_use]
pub fn steps() -> Vec<(StepId, Step)> {
    let excluded = EXCLUDED_DIRS
        .iter()
        .map(|d| format!("*/{d}/*"))
        .collect::<Vec<_>>()
        .join(",");
    vec![
        (
            id(PREPARE),
            step(
                PREPARE_SCRIPT,
                &[SUMMARIZE, TEST_LOCK, TOOLS_LOCK],
                true,
                Deps::Produce,
            ),
        ),
        (
            id(TEST),
            step(TEST_SCRIPT, &[SUMMARIZE], false, Deps::Consume),
        ),
        (
            id(BANDIT),
            step(BANDIT_SCRIPT, &[SUMMARIZE, &excluded], false, Deps::Consume),
        ),
        (
            id(AUDIT),
            step(AUDIT_SCRIPT, &[SUMMARIZE], true, Deps::Consume),
        ),
    ]
}

/// Étape qui produit les observations d'un outil.
#[must_use]
pub const fn step_for(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::Pytest => Some(TEST),
        Tool::Bandit => Some(BANDIT),
        Tool::PipAudit => Some(AUDIT),
        _ => None,
    }
}

/// Version figée d'un outil Python.
#[must_use]
pub const fn version(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::Pytest => Some(PYTEST_VERSION),
        Tool::Bandit => Some(BANDIT_VERSION),
        Tool::PipAudit => Some(PIP_AUDIT_VERSION),
        _ => None,
    }
}

/// La préparation a-t-elle produit les dépendances ?
#[must_use]
pub const fn prepared(report: &RunReport) -> bool {
    matches!(report.outcome, RunOutcome::Exited)
        && matches!(report.exit_code, Some(0))
        && report.prepared_bytes.is_some()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NotPrepared {
    #[allow(dead_code)]
    tool: String,
    error: String,
    #[allow(dead_code)]
    #[serde(default)]
    exit_code: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PytestSummary {
    exit_code: i32,
    project_deps: String,
    tests: Option<RawCounts>,
    failures: Vec<RawFailure>,
    coverage: Option<Coverage>,
    tool: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCounts {
    total: u32,
    failed: u32,
    errors: u32,
    skipped: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFailure {
    test: String,
    kind: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BanditSummary {
    exit_code: i32,
    issues: Vec<RawIssue>,
    issues_total: u32,
    errors: u32,
    tool: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIssue {
    rule: String,
    severity: String,
    confidence: String,
    path: String,
    line: u32,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditSummary {
    exit_code: i32,
    project_deps: String,
    dependencies: u32,
    skipped: u32,
    vulnerabilities: Vec<RawVulnerability>,
    vulnerabilities_total: u32,
    tool: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVulnerability {
    package: String,
    version: String,
    id: String,
    aliases: Vec<String>,
    fix_versions: Vec<String>,
}

fn level(text: &str) -> Level {
    match text {
        "low" => Level::Low,
        "medium" => Level::Medium,
        "high" => Level::High,
        _ => Level::Undefined,
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Ligne de résumé unique, ou raison de l'absence de rapport exploitable.
fn summary_line(report: &RunReport) -> Result<&str, NotRunReason> {
    match report.outcome {
        RunOutcome::Exited => {}
        RunOutcome::TimedOut => return Err(NotRunReason::TimedOut),
        RunOutcome::OutOfMemory => return Err(NotRunReason::OutOfMemory),
        RunOutcome::Killed => return Err(NotRunReason::Killed),
    }
    if report.exit_code != Some(0) || report.stdout_truncated {
        return Err(NotRunReason::InvalidOutput);
    }
    let line = report
        .stdout
        .strip_suffix('\n')
        .ok_or(NotRunReason::InvalidOutput)?;
    if line.contains('\n') {
        return Err(NotRunReason::InvalidOutput);
    }
    if let Ok(np) = serde_json::from_str::<NotPrepared>(line) {
        return Err(if np.error == "not_prepared" {
            NotRunReason::NotPrepared
        } else {
            NotRunReason::ToolError
        });
    }
    Ok(line)
}

/// Normalise la sortie de l'étape d'un outil Python.
#[must_use]
pub fn normalize(tool: Tool, report: &RunReport) -> Observation {
    let parsed = summary_line(report).and_then(|line| match tool {
        Tool::Pytest => pytest(line),
        Tool::Bandit => bandit(line),
        Tool::PipAudit => audit(line),
        _ => Err(NotRunReason::ToolError),
    });
    parsed.unwrap_or_else(|reason| Observation::not_run(tool, reason))
}

fn pytest(line: &str) -> Result<Observation, NotRunReason> {
    let s: PytestSummary = serde_json::from_str(line).map_err(|_| NotRunReason::InvalidOutput)?;
    if s.tool != "pytest" {
        return Err(NotRunReason::InvalidOutput);
    }
    if s.project_deps == "failed" {
        return Err(NotRunReason::DependenciesNotInstalled);
    }
    // 0 : tout passe ; 1 : échecs. 5 : aucun test collecté. Autres : pytest a échoué.
    match s.exit_code {
        0 | 1 => {}
        5 => return Err(NotRunReason::NoTests),
        _ => return Err(NotRunReason::ToolError),
    }
    let raw = s.tests.ok_or(NotRunReason::InvalidOutput)?;
    let not_passed = raw
        .failed
        .saturating_add(raw.errors)
        .saturating_add(raw.skipped);
    if not_passed > raw.total || (s.exit_code == 1) != (raw.failed + raw.errors > 0) {
        return Err(NotRunReason::InvalidOutput);
    }
    let findings: Vec<Finding> = s
        .failures
        .iter()
        .take(MAX_FINDINGS)
        .map(|f| Finding::TestFailure {
            test: clean(&f.test),
            failure: if f.kind == "error" {
                FailureKind::Error
            } else {
                FailureKind::Failure
            },
            message: clean(&f.message),
        })
        .collect();
    Ok(Observation {
        tool: Tool::Pytest,
        outcome: ToolOutcome::Completed,
        tests: Some(TestCounts {
            total: raw.total,
            passed: raw.total - not_passed,
            failed: raw.failed,
            errors: raw.errors,
            skipped: raw.skipped,
        }),
        coverage: s.coverage.filter(|c| c.covered_lines <= c.statements),
        dependencies: None,
        findings_total: raw.failed.saturating_add(raw.errors),
        findings,
        skipped: 0,
    })
}

fn bandit(line: &str) -> Result<Observation, NotRunReason> {
    let s: BanditSummary = serde_json::from_str(line).map_err(|_| NotRunReason::InvalidOutput)?;
    // 0 : aucun constat ; 1 : constats.
    if s.tool != "bandit" || !matches!(s.exit_code, 0 | 1) {
        return Err(NotRunReason::ToolError);
    }
    let findings: Vec<Finding> = s
        .issues
        .iter()
        .take(MAX_FINDINGS)
        .map(|i| Finding::CodeIssue {
            rule: clean(&i.rule),
            severity: level(&i.severity),
            confidence: level(&i.confidence),
            path: clean(&i.path),
            line: i.line,
            message: clean(&i.message),
        })
        .collect();
    Ok(Observation {
        tool: Tool::Bandit,
        outcome: ToolOutcome::Completed,
        tests: None,
        coverage: None,
        dependencies: None,
        findings_total: s.issues_total.max(count(findings.len())),
        findings,
        skipped: s.errors,
    })
}

fn audit(line: &str) -> Result<Observation, NotRunReason> {
    let s: AuditSummary = serde_json::from_str(line).map_err(|_| NotRunReason::InvalidOutput)?;
    // 0 : aucune vulnérabilité ; 1 : vulnérabilités. Autres : base d'avis injoignable, etc.
    if s.tool != "pip_audit" || !matches!(s.exit_code, 0 | 1) {
        return Err(NotRunReason::ToolError);
    }
    // Installation incomplète : l'inventaire l'est aussi, un audit vide ne prouverait rien.
    if s.project_deps != "ok" && s.project_deps != "none" {
        return Err(NotRunReason::DependenciesNotInstalled);
    }
    let findings: Vec<Finding> = s
        .vulnerabilities
        .iter()
        .take(MAX_FINDINGS)
        .map(|v| Finding::Vulnerability {
            package: clean(&v.package),
            version: clean(&v.version),
            id: clean(&v.id),
            aliases: v.aliases.iter().take(20).map(|a| clean(a)).collect(),
            fix_versions: v.fix_versions.iter().take(20).map(|f| clean(f)).collect(),
        })
        .collect();
    Ok(Observation {
        tool: Tool::PipAudit,
        outcome: ToolOutcome::Completed,
        tests: None,
        coverage: None,
        dependencies: Some(s.dependencies),
        findings_total: s.vulnerabilities_total.max(count(findings.len())),
        findings,
        skipped: s.skipped,
    })
}

#[cfg(test)]
mod tests;
