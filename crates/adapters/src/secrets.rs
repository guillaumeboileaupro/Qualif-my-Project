//! Recherche de secrets (F06) : gitleaks sur les fichiers de l'instantané et sur l'historique Git du
//! commit qualifié, quel que soit le langage.
//!
//! - Image officielle gitleaks épinglée par digest, sans préparation ni réseau : l'outil ne fait que
//!   lire la copie jetable du composant.
//! - Le dépôt ne configure pas l'outil qui l'analyse : les règles par défaut de la version figée
//!   sont imposées (`--config`), le `.gitleaksignore` du dépôt est retiré de la copie avant
//!   l'analyse et les commentaires `gitleaks:allow` sont ignorés.
//! - Seuls la règle, le chemin et la ligne sortent du conteneur, par un gabarit de rapport : ni la
//!   valeur, ni la ligne qui la porte, ni l'empreinte gitleaks (dérivée du secret) ne sont écrites.
//!   Les journaux de l'outil sont expurgés (`--redact`) et réduits aux avertissements.
//! - Portée : les fichiers du commit qualifié (`gitleaks dir`), puis l'historique (`gitleaks git
//!   --all`) : les commits accessibles depuis le commit qualifié et depuis toutes les branches,
//!   branches distantes et étiquettes du dépôt, qui retrouvent les secrets supprimés depuis ou
//!   restés sur une autre branche. L'historique est un dépôt nu préparé par la passerelle et
//!   monté en lecture seule. Un dépôt source superficiel donne un historique superficiel, déclaré.
//!   Un objet qu'aucun commit n'atteint (étiquette posée sur un fichier) n'est pas analysé.
//! - Historique d'un composant : `diff.relative` limite `git log` au dossier courant, et donne des
//!   chemins relatifs au composant, sans que son chemin passe par `--log-opts` (que gitleaks
//!   découpe aux espaces). L'arborescence de travail est un dossier vide, jamais la copie du
//!   dépôt : son `.gitattributes` (`-diff`) masquerait des différences ; `--text` en plus.
//!
//! L'étape écrit un en-tête JSON `{"tool":"gitleaks","total":N,"history":"complete"|"shallow"}`
//! puis au plus [`MAX_FINDINGS`] lignes `[chemin, ligne, règle, commit]` (commit vide pour un
//! fichier du commit qualifié) : ceux du commit qualifié d'abord, puis ceux de l'historique,
//! chacun trié par octets. Au-delà de la limite, le sous-ensemble retenu ne dépend pas de l'ordre
//! de parcours de l'outil.

use qmp_contracts::{
    gateway::{RunReport, StepId},
    plan::Tool,
};
use qmp_domain::CommitSha;
use qmp_runner::{Deps, Step};
use serde::Deserialize;

use crate::{
    observation::{
        Finding, HistoryScope, MAX_FINDINGS, NotRunReason, Observation, ToolOutcome, clean,
    },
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

/// Gabarit du rapport (Go `text/template` de gitleaks) : une ligne JSON par constat, sans
/// valeur ; `.Commit` est vide pour un fichier analysé hors historique.
const TEMPLATE: &str = concat!(
    r#"{{ range . }}{{ toJson (list .File .StartLine .RuleID .Commit) }}"#,
    "\n",
    r#"{{ end }}"#,
);

/// Analyse. `$1` : configuration, `$2` : gabarit. Code de sortie forcé à 0 avec constats : tout
/// autre code est une erreur de l'outil. L'historique absent est une erreur : jamais un « aucun
/// secret dans l'historique » sans l'avoir lu.
const SCAN_SCRIPT: &str = r#"set -u
fail() { echo '{"tool":"gitleaks","error":"tool_error"}'; exit 0; }
rm -rf ./.gitleaksignore || exit 20
printf '%s' "$1" > /tmp/qmp-gitleaks.toml && printf '%s' "$2" > /tmp/qmp-gitleaks.tmpl || exit 20
set -- --no-banner --log-level warn --redact --config /tmp/qmp-gitleaks.toml --gitleaks-ignore-path /dev/null --ignore-gitleaks-allow --report-format template --report-template /tmp/qmp-gitleaks.tmpl --exit-code 0
gitleaks dir . "$@" --report-path /tmp/qmp-tree.out >&2 || fail
[ -f /history/HEAD ] || fail
scope=complete
[ ! -e /history/shallow ] || scope=shallow
w=/tmp/qmp-worktree
mkdir -p "$w/$QMP_COMPONENT" && cd "$w/$QMP_COMPONENT" || exit 20
GIT_DIR=/history GIT_WORK_TREE="$w" GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ATTR_NOSYSTEM=1 GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=safe.directory GIT_CONFIG_VALUE_0=/history GIT_CONFIG_KEY_1=diff.relative GIT_CONFIG_VALUE_1=true gitleaks git . "$@" --log-opts='--full-history --text --all' --report-path /tmp/qmp-history.out >&2 || fail
total=$(cat /tmp/qmp-tree.out /tmp/qmp-history.out | wc -l | tr -d " ") || fail
printf '{"tool":"gitleaks","total":%d,"history":"%s"}\n' "$total" "$scope"
{ LC_ALL=C sort /tmp/qmp-tree.out && LC_ALL=C sort /tmp/qmp-history.out; } | head -n 200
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
        Step {
            history: true,
            ..step(SCAN_SCRIPT, &[CONFIG, TEMPLATE], false, Deps::None)
        },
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
    history: HistoryScope,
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
            let (path, line, rule, commit): (String, u32, String, String) =
                serde_json::from_str(l).map_err(|_| NotRunReason::InvalidOutput)?;
            let commit = if commit.is_empty() {
                None
            } else {
                Some(CommitSha::try_from(commit).map_err(|_| NotRunReason::InvalidOutput)?)
            };
            Ok(Finding::Secret {
                rule: clean(&rule),
                path: clean(&path),
                line,
                commit,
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
        history: Some(header.history),
    })
}

/// Fichiers du commit qualifié d'abord, puis l'historique.
fn key(f: &Finding) -> (bool, &str, u32, &str, &str) {
    match f {
        Finding::Secret {
            rule,
            path,
            line,
            commit,
        } => (
            commit.is_some(),
            path,
            *line,
            rule,
            commit.as_ref().map_or("", CommitSha::as_str),
        ),
        _ => (false, "", 0, "", ""),
    }
}

#[cfg(test)]
mod tests;
