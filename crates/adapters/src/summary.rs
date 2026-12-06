//! Éléments communs aux adaptateurs : construction des étapes et lecture de la ligne de résumé
//! qu'écrit chaque étape d'outil.

use qmp_contracts::gateway::{RunOutcome, RunReport};
use qmp_runner::{Deps, Step};
use serde::Deserialize;

use crate::observation::NotRunReason;

/// Étape `sh -c <script> qmp-step <paramètres...>` : les données sont des paramètres
/// positionnels, jamais interpolées dans le script.
pub(crate) fn step(script: &str, params: &[&str], network: bool, deps: Deps) -> Step {
    let mut argv = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        script.to_owned(),
        "qmp-step".to_owned(),
    ];
    argv.extend(params.iter().map(|a| (*a).to_owned()));
    Step {
        argv,
        network,
        deps,
    }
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

/// Ligne de résumé unique, ou raison de l'absence de rapport exploitable.
pub(crate) fn summary_line(report: &RunReport) -> Result<&str, NotRunReason> {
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

/// La préparation a-t-elle produit les dépendances ?
#[must_use]
pub const fn prepared(report: &RunReport) -> bool {
    matches!(report.outcome, RunOutcome::Exited)
        && matches!(report.exit_code, Some(0))
        && report.prepared_bytes.is_some()
}
