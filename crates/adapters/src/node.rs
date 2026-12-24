//! Adaptateur JS/TS (T08) : étapes conteneurisées et normalisation de leurs sorties.
//!
//! - Image `node:24-slim` épinglée par digest (Node 24.23.0, npm 11.21.3). TypeScript : le script
//!   de test du projet s'en charge (compilateur du projet, ou retrait des types de Node 24).
//! - Couverture par c8, figé par son verrou (`crates/adapters/node`, empreintes d'intégrité),
//!   installé sans script d'installation (`--ignore-scripts`), hors de l'arbre du projet.
//! - `node-prepare` (réseau) : `npm ci` si le composant a un `package-lock.json` ou un
//!   `npm-shrinkwrap.json`, sinon `npm install` (versions alors non figées). Les scripts
//!   d'installation des dépendances s'exécutent ; tous les processus sont ensuite tués et c8 est
//!   réinstallé dans un dossier neuf, avec une configuration npm neutre et un cache neuf. Les
//!   `node_modules` sont déplacés dans `/work/deps` pour l'archive, avec les fichiers que
//!   l'installation a créés ou modifiés dans le composant (scripts `prepare`, sorties de build),
//!   remis en place avant les tests.
//! - `node-test` (hors réseau) : `c8 npm test`, puis arrêt de tous les processus restants avant le
//!   résumé (un processus détaché par les tests ne peut ni le remplacer ni l'interrompre). Sans rapport de test commun aux frameworks, seul
//!   le code de sortie est interprété : un échec donne un constat unique, non localisé.
//! - `node-audit` (réseau vers le registre npm) : `npm audit --package-lock-only` dans un dossier
//!   neutre, sur le verrou d'origine lu dans la source en lecture seule (`/src`) ; à défaut, sur
//!   celui que `npm install` a produit.
//!
//! Comme pour Python, chaque étape d'outil écrit une ligne JSON de résumé sur un descripteur
//! réservé, validée strictement par [`normalize`].

use qmp_contracts::{
    gateway::{RunReport, StepId},
    plan::Tool,
};
use qmp_runner::{Deps, Step};
use serde::Deserialize;

use crate::{
    observation::{
        Coverage, FailureKind, Finding, MAX_FINDINGS, NotRunReason, Observation, ToolOutcome,
        Usage, clean,
    },
    summary::{step, summary_line},
};

/// Image d'exécution, épinglée par digest (`node:24-slim`).
pub const IMAGE: &str =
    "node@sha256:f3690d9da7fcdea20facb2f14f08cbd0f6e442164d8b4bae44f11e850597b48f";
pub const NODE_VERSION: &str = "24.23.0";
pub const NPM_VERSION: &str = "11.21.3";
pub const C8_VERSION: &str = "12.0.0";

/// Manifeste et verrou de c8.
pub const TOOLS_MANIFEST: &str = include_str!("../node/package.json");
pub const TOOLS_LOCK: &str = include_str!("../node/package-lock.json");
/// Résumé des sorties d'outils, exécuté par le Node de l'image.
pub const SUMMARIZE: &str = include_str!("../node/summarize.js");

pub const PREPARE: &str = "node-prepare";
pub const TEST: &str = "node-test";
pub const AUDIT: &str = "node-audit";

/// Préparation. `$1` : résumé, `$2` : manifeste des outils, `$3` : verrou des outils. La
/// sortie standard (descripteur 3) ne reçoit que l'archive de `/work/deps`.
const PREPARE_SCRIPT: &str = r#"set -u
exec 3>&1 1>&2
D=/work/deps
export npm_config_update_notifier=false npm_config_fund=false npm_config_audit=false
if [ -f package-lock.json ] || [ -f npm-shrinkwrap.json ]; then
  st=ok
  npm ci 3>&- || st=failed
else
  st=unlocked
  npm install 3>&- || st=failed
fi
kill -9 -1 2>/dev/null
rm -rf "$D/tools" "$D/qmp" "$D/nm" || exit 21
mkdir -p "$D/tools" "$D/qmp/audit" "$D/nm" && echo "$st" > "$D/qmp/project-status" || exit 21
printf '%s\n' "$2" > "$D/tools/package.json" && printf '%s\n' "$3" > "$D/tools/package-lock.json" || exit 22
(cd "$D/tools" && npm ci --ignore-scripts --userconfig=/dev/null --registry=https://registry.npmjs.org/ --cache=/tmp/qmp-npm-tools) 3>&- || exit 22
src="/src/$QMP_COMPONENT"
cp "$src/package.json" "$D/qmp/audit/package.json" || exit 23
if [ -f "$src/npm-shrinkwrap.json" ]; then
  cp "$src/npm-shrinkwrap.json" "$D/qmp/audit/package-lock.json" || exit 23
elif [ -f "$src/package-lock.json" ]; then
  cp "$src/package-lock.json" "$D/qmp/audit/package-lock.json" || exit 23
elif [ -f package-lock.json ]; then
  cp package-lock.json "$D/qmp/audit/package-lock.json" || exit 23
fi
# Fichiers créés ou modifiés par l'installation dans la copie de travail (sorties de build) :
# conservés pour les tests, qui repartent d'une copie neuve de la source.
rm -rf "$D/overlay" && mkdir "$D/overlay" || exit 26
find . -name node_modules -prune -o -type f -print > /tmp/qmp-files.txt || exit 26
while IFS= read -r f; do
  if [ ! -f "/src/$QMP_COMPONENT/$f" ] || ! cmp -s "$f" "/src/$QMP_COMPONENT/$f"; then
    mkdir -p "$D/overlay/$(dirname "$f")" && cp -p "$f" "$D/overlay/$f" || exit 26
  fi
done < /tmp/qmp-files.txt
find . -name node_modules -type d -prune > /tmp/qmp-nm.txt || exit 24
while IFS= read -r m; do
  mkdir -p "$D/nm/$(dirname "$m")" && mv "$m" "$D/nm/$m" || exit 24
done < /tmp/qmp-nm.txt
tar -C "$D" -cf - . >&3
"#;

/// Tests et couverture. `$1` : résumé.
const TEST_SCRIPT: &str = r#"set -u
D=/work/deps
[ -f "$D/qmp/project-status" ] || { echo '{"tool":"npm_test","error":"not_prepared"}'; exit 0; }
exec 3>&1 1>&2
export npm_config_update_notifier=false npm_config_fund=false
(cd "$D/nm" && find . -name node_modules -type d -prune) > /tmp/qmp-nm.txt
while IFS= read -r m; do
  mkdir -p "$(dirname "$m")" && mv "$D/nm/$m" "$m"
done < /tmp/qmp-nm.txt
[ ! -d "$D/overlay" ] || cp -pR "$D/overlay/." . || exit 27
"$D/tools/node_modules/.bin/c8" --reporter=json-summary --report-dir=/work/qmp-cov --temp-directory=/work/qmp-c8 npm test 3>&-
rc=$?
kill -9 -1 2>/dev/null
node -e "$1" test "$rc" package.json /work/qmp-cov/coverage-summary.json "$D/qmp/project-status" >&3
"#;

/// Audit des dépendances. `$1` : résumé.
const AUDIT_SCRIPT: &str = r#"set -u
D=/work/deps
[ -f "$D/qmp/project-status" ] || { echo '{"tool":"npm_audit","error":"not_prepared"}'; exit 0; }
exec 3>&1 1>&2
rc=0
if [ -f "$D/qmp/audit/package-lock.json" ]; then
  (cd "$D/qmp/audit" && npm audit --json --package-lock-only --userconfig=/dev/null --registry=https://registry.npmjs.org/ --cache=/work/qmp-npm-audit) > /work/qmp-audit.json 3>&-
  rc=$?
fi
node -e "$1" audit "$rc" /work/qmp-audit.json "$D/qmp/audit/package-lock.json" "$D/qmp/project-status" >&3
"#;

fn id(name: &str) -> StepId {
    // Identifiants constants, conformes au motif (vérifié par les tests).
    StepId::try_from(name.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

/// Étapes de l'adaptateur, pour le registre figé de la passerelle.
#[must_use]
pub fn steps() -> Vec<(StepId, Step)> {
    vec![
        (
            id(PREPARE),
            step(
                PREPARE_SCRIPT,
                &[SUMMARIZE, TOOLS_MANIFEST, TOOLS_LOCK],
                true,
                Deps::Produce,
            ),
        ),
        (
            id(TEST),
            step(TEST_SCRIPT, &[SUMMARIZE], false, Deps::Consume),
        ),
        (
            id(AUDIT),
            step(AUDIT_SCRIPT, &[SUMMARIZE], true, Deps::Consume),
        ),
    ]
}

pub use crate::summary::prepared;

/// Étape qui produit les observations d'un outil.
#[must_use]
pub const fn step_for(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::NpmTest => Some(TEST),
        Tool::NpmAudit => Some(AUDIT),
        _ => None,
    }
}

/// Version figée d'un outil JS/TS.
#[must_use]
pub const fn version(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::NpmTest => Some("npm 11.21.3, c8 12.0.0"),
        Tool::NpmAudit => Some("npm 11.21.3"),
        _ => None,
    }
}

/// Dépendances installées (`ok`), sans verrou (`unlocked`, versions non figées) ou aucune.
fn installed(status: &str) -> bool {
    matches!(status, "ok" | "unlocked" | "none")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestSummary {
    tool: String,
    exit_code: i32,
    has_test_script: bool,
    project_deps: String,
    #[serde(default)]
    usage: Option<Usage>,
    coverage: Option<Coverage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditSummary {
    tool: String,
    exit_code: i32,
    project_deps: String,
    dependencies: u32,
    vulnerabilities: Vec<RawVulnerability>,
    vulnerabilities_total: u32,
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

/// Normalise la sortie de l'étape d'un outil JS/TS.
#[must_use]
pub fn normalize(tool: Tool, report: &RunReport) -> Observation {
    let parsed = summary_line(report).and_then(|line| match tool {
        Tool::NpmTest => npm_test(line),
        Tool::NpmAudit => audit(line),
        _ => Err(NotRunReason::ToolError),
    });
    parsed.unwrap_or_else(|reason| Observation::not_run(tool, reason))
}

fn npm_test(line: &str) -> Result<Observation, NotRunReason> {
    let s: TestSummary = serde_json::from_str(line).map_err(|_| NotRunReason::InvalidOutput)?;
    if s.tool != "npm_test" {
        return Err(NotRunReason::InvalidOutput);
    }
    if !installed(&s.project_deps) {
        return Err(NotRunReason::DependenciesNotInstalled);
    }
    if !s.has_test_script {
        return Err(NotRunReason::NoTests);
    }
    // Aucun format de rapport commun : seul le code de sortie du script de test compte.
    let findings = if s.exit_code == 0 {
        Vec::new()
    } else {
        vec![Finding::TestFailure {
            test: "npm test".to_owned(),
            failure: FailureKind::Failure,
            message: clean(&format!("code de sortie {}", s.exit_code)),
        }]
    };
    Ok(Observation {
        tool: Tool::NpmTest,
        outcome: ToolOutcome::Completed,
        tests: None,
        coverage: s.coverage.filter(|c| c.covered_lines <= c.statements),
        passed_tests: Vec::new(),
        usage: s.usage,
        dependencies: None,
        findings_total: u32::from(!findings.is_empty()),
        findings,
        skipped: 0,
        history: None,
    })
}

fn audit(line: &str) -> Result<Observation, NotRunReason> {
    let s: AuditSummary = serde_json::from_str(line).map_err(|_| NotRunReason::InvalidOutput)?;
    if s.tool != "npm_audit" {
        return Err(NotRunReason::InvalidOutput);
    }
    // Installation incomplète : verrou absent ou incohérent, un audit vide ne prouverait rien.
    if !installed(&s.project_deps) {
        return Err(NotRunReason::DependenciesNotInstalled);
    }
    // 0 : aucune vulnérabilité ; 1 : vulnérabilités. Un échec du registre donne `no_report`.
    let consistent = match s.exit_code {
        0 => s.vulnerabilities_total == 0,
        1 => s.vulnerabilities_total > 0,
        _ => false,
    };
    if !consistent {
        return Err(NotRunReason::ToolError);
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
        tool: Tool::NpmAudit,
        outcome: ToolOutcome::Completed,
        tests: None,
        coverage: None,
        passed_tests: Vec::new(),
        usage: None,
        dependencies: Some(s.dependencies),
        findings_total: s
            .vulnerabilities_total
            .max(u32::try_from(findings.len()).unwrap_or(u32::MAX)),
        findings,
        skipped: 0,
        history: None,
    })
}

#[cfg(test)]
mod tests;
