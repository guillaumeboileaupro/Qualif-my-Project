//! Recherche de secrets (F06) : gitleaks sur les fichiers de l'instantané, quel que soit le langage.
//!
//! - Image officielle gitleaks épinglée par digest, sans préparation ni réseau : l'outil ne fait que
//!   lire la copie jetable du composant.
//! - Le dépôt ne configure pas l'outil qui l'analyse : les règles par défaut de la version figée
//!   sont imposées (`--config`), le `.gitleaksignore` du dépôt est retiré de la copie avant
//!   l'analyse et les commentaires `gitleaks:allow` sont ignorés.
//! - Seuls la règle, le chemin et la ligne sortent du conteneur, par un gabarit de rapport : ni la
//!   valeur, ni la ligne qui la porte, ni l'empreinte gitleaks (dérivée du secret) ne sont écrites.
//!   Les journaux de l'outil sont expurgés (`--redact`) et réduits aux avertissements.
//! - Portée : les fichiers du commit qualifié. L'historique Git n'est pas dans l'instantané.
//!
//! L'étape écrit un en-tête JSON `{"tool":"gitleaks","total":N}` puis au plus [`MAX_FINDINGS`]
//! lignes `[chemin, ligne, règle]`, triées par le gabarit : au-delà de la limite, le sous-ensemble
//! retenu ne dépend pas de l'ordre de parcours de l'outil.

use qmp_contracts::{
    gateway::{RunReport, StepId},
    plan::Tool,
};
use qmp_runner::{Deps, Step};
use serde::Deserialize;

use crate::{
    observation::{Finding, MAX_FINDINGS, NotRunReason, Observation, ToolOutcome, clean},
    summary::{step, summary_with_body},
};

/// Image `zricethezav/gitleaks:v8.30.1`, épinglée par le digest de son index (identique sur
/// `ghcr.io/gitleaks/gitleaks`).
pub const IMAGE: &str =
    "zricethezav/gitleaks@sha256:c00b6bd0aeb3071cbcb79009cb16a60dd9e0a7c60e2be9ab65d25e6bc8abbb7f";
/// Référence de l'image, sans étiquette.
pub const REFERENCE: &str = "docker.io/zricethezav/gitleaks";
pub const VERSION: &str = "8.30.1";

pub const SCAN: &str = "secrets-gitleaks";

/// Configuration imposée : les règles par défaut de la version figée, sans exception.
const CONFIG: &str = "[extend]\nuseDefault = true\n";

/// Gabarit du rapport (Go `text/template` et fonctions Sprig de gitleaks).
const TEMPLATE: &str = concat!(
    r#"{{- $l := list }}{{ range . }}{{ $l = append $l (toJson (list .File .StartLine .RuleID)) }}{{ end -}}"#,
    "\n",
    r#"{"tool":"gitleaks","total":{{ len $l }}}"#,
    "\n",
    r#"{{ range $i, $x := sortAlpha $l }}{{ if lt $i 200 }}{{ $x }}"#,
    "\n",
    r#"{{ end }}{{ end -}}"#,
);

/// Analyse. `$1` : configuration, `$2` : gabarit. Code de sortie forcé à 0 avec constats : tout
/// autre code est une erreur de l'outil.
const SCAN_SCRIPT: &str = r#"set -u
rm -rf ./.gitleaksignore || exit 20
printf '%s' "$1" > /tmp/qmp-gitleaks.toml && printf '%s' "$2" > /tmp/qmp-gitleaks.tmpl || exit 20
gitleaks dir . --no-banner --log-level warn --redact --config /tmp/qmp-gitleaks.toml --gitleaks-ignore-path /dev/null --ignore-gitleaks-allow --report-format template --report-template /tmp/qmp-gitleaks.tmpl --report-path /tmp/qmp-gitleaks.out --exit-code 0 >&2 || { echo '{"tool":"gitleaks","error":"tool_error"}'; exit 0; }
cat /tmp/qmp-gitleaks.out
"#;

fn id(name: &str) -> StepId {
    // Identifiant constant, conforme au motif (vérifié par les tests).
    StepId::try_from(name.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

/// Étape de la recherche de secrets, pour le registre figé de la passerelle.
#[must_use]
pub fn steps() -> Vec<(StepId, Step)> {
    vec![(
        id(SCAN),
        step(SCAN_SCRIPT, &[CONFIG, TEMPLATE], false, Deps::None),
    )]
}

/// Version figée de gitleaks.
#[must_use]
pub const fn version(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::Gitleaks => Some(VERSION),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    tool: String,
    total: u32,
}

/// Normalise la sortie de l'étape. Toute ligne inattendue rend l'outil non exécuté : jamais un
/// constat inventé, ni un « aucun secret » sur une sortie douteuse.
#[must_use]
pub fn normalize(report: &RunReport) -> Observation {
    parse(report).unwrap_or_else(|reason| Observation::not_run(Tool::Gitleaks, reason))
}

fn parse(report: &RunReport) -> Result<Observation, NotRunReason> {
    let (line, body) = summary_with_body(report)?;
    let header: Header = serde_json::from_str(line).map_err(|_| NotRunReason::InvalidOutput)?;
    if header.tool != "gitleaks" {
        return Err(NotRunReason::InvalidOutput);
    }
    let mut findings = body
        .lines()
        .map(|l| {
            let (path, line, rule): (String, u32, String) =
                serde_json::from_str(l).map_err(|_| NotRunReason::InvalidOutput)?;
            Ok(Finding::Secret {
                rule: clean(&rule),
                path: clean(&path),
                line,
            })
        })
        .collect::<Result<Vec<_>, NotRunReason>>()?;
    // Le gabarit liste tous les constats, au plus MAX_FINDINGS.
    let expected = usize::try_from(header.total).map_or(MAX_FINDINGS, |t| t.min(MAX_FINDINGS));
    if findings.len() != expected {
        return Err(NotRunReason::InvalidOutput);
    }
    findings.sort_by(|a, b| key(a).cmp(&key(b)));
    Ok(Observation {
        tool: Tool::Gitleaks,
        outcome: ToolOutcome::Completed,
        tests: None,
        coverage: None,
        passed_tests: Vec::new(),
        usage: None,
        dependencies: None,
        findings_total: header.total,
        findings,
        skipped: 0,
    })
}

fn key(f: &Finding) -> (&str, u32, &str) {
    match f {
        Finding::Secret { rule, path, line } => (path, *line, rule),
        _ => ("", 0, ""),
    }
}

#[cfg(test)]
mod tests;
