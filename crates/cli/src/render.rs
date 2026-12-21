//! Affichage. Les textes viennent de dépôts non fiables : aucun caractère de contrôle ni de
//! direction n'atteint le terminal.

use std::fmt::Write as _;

use qmp_contracts::{
    api::{Campaign, CampaignList, ProjectList, ProjectSource},
    result::CampaignResult,
};
use serde::Serialize;
use serde_json::Value;

fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Texte sur une ligne, sans séquence interprétée par le terminal.
#[must_use]
pub fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if unsafe_char(c) { '\u{fffd}' } else { c })
        .collect()
}

/// JSON indenté, toujours valide : un caractère dangereux ne peut y figurer que dans une chaîne,
/// où il est échappé.
#[must_use]
pub fn json(value: &Value) -> String {
    let text = format!("{value:#}");
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c != '\n' && unsafe_char(c) {
            let _ = write!(out, "\\u{:04x}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// Nom publié d'une valeur (`non_conforme`, `pytest`...), ou son JSON compact.
fn word(value: &impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(s)) => plain(&s),
        Ok(other) => plain(&other.to_string()),
        Err(_) => "?".to_owned(),
    }
}

fn optional(value: Option<&impl Serialize>) -> String {
    value.map_or_else(|| "-".to_owned(), word)
}

fn source(value: &ProjectSource) -> String {
    match value {
        ProjectSource::Github { repo } => word(repo),
        ProjectSource::Local { path } => word(path),
    }
}

fn truncated(out: &mut String, yes: bool) {
    if yes {
        out.push_str("(liste tronquee : elements plus anciens non affiches)\n");
    }
}

#[must_use]
pub fn projects(list: &ProjectList) -> String {
    let mut out = String::new();
    for p in &list.projects {
        let git_ref = optional(p.git_ref.as_ref());
        let _ = writeln!(out, "{}  {}  {git_ref}", p.id.0, source(&p.source));
    }
    truncated(&mut out, list.truncated);
    out
}

#[must_use]
pub fn campaigns(list: &CampaignList) -> String {
    let mut out = String::new();
    for c in &list.campaigns {
        let sha = &c.commit_sha.as_str()[..12];
        let _ = writeln!(
            out,
            "{}  {:<17}  {sha}  {}",
            c.id.0,
            word(&c.state),
            source(&c.source)
        );
    }
    truncated(&mut out, list.truncated);
    out
}

/// État, plan complet et commande d'approbation.
#[must_use]
pub fn campaign(c: &Campaign) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "campagne {}", c.id.0);
    let _ = writeln!(out, "etat     {}", word(&c.state));
    let _ = writeln!(out, "commit   {}", c.commit_sha.as_str());
    if let Some(s) = &c.summary {
        let _ = writeln!(out, "resume   {}", word(s));
    }
    let Some(planning) = &c.planning else {
        return out;
    };
    let plan = &planning.plan;
    out.push_str("controles prevus\n");
    for p in &plan.controls {
        let _ = writeln!(
            out,
            "  {}  {}  {}  {}  {}",
            word(&p.component),
            word(&p.axis),
            optional(p.tool.as_ref()),
            word(&p.status),
            optional(p.reason.as_ref())
        );
    }
    for (title, value) in [
        ("non pris en charge", word(&plan.unverified)),
        ("outils", word(&plan.tools)),
        ("images", word(&plan.images)),
        ("telechargements", word(&plan.downloads)),
        ("reseau", word(&plan.network)),
        ("ressources", word(&plan.resources)),
        ("ia", word(&plan.ai)),
    ] {
        let _ = writeln!(out, "{title} : {value}");
    }
    if !plan.supplements.is_empty() {
        let _ = writeln!(out, "tests ajoutes : {}", word(&plan.supplements));
    }
    if let Some(patch) = &plan.patch {
        let _ = writeln!(out, "patch candidat : {}", word(patch));
    }
    if planning.approval.required {
        out.push_str("approbation requise\n");
        if !planning.approval.widened.is_empty() {
            let widened = word(&planning.approval.widened);
            let _ = writeln!(out, "permissions elargies : {widened}");
        }
        let sha = planning.sha256.as_str();
        let _ = writeln!(out, "apres lecture du plan : qmp approve {} {sha}", c.id.0);
    }
    out
}

/// Verdicts, anomalies et limites. Les preuves complètes sont dans la sortie `--json`.
#[must_use]
pub fn result(r: &CampaignResult) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "commit {}", r.commit_sha.as_str());
    let _ = writeln!(out, "controles : {}", word(&r.controls_summary));
    for c in &r.controls {
        let _ = writeln!(
            out,
            "  {}  {}  {}  {}  {}",
            c.id,
            word(&c.component),
            word(&c.axis),
            optional(c.tool.as_ref()),
            word(&c.status)
        );
        let _ = writeln!(out, "      {}", plain(&c.justification));
        for a in &c.anomalies {
            let _ = writeln!(
                out,
                "      [{}] {}  {}",
                word(&a.risk),
                word(&a.finding),
                word(&a.confirmation)
            );
        }
        let listed = u32::try_from(c.anomalies.len()).unwrap_or(u32::MAX);
        if c.anomalies_total > listed {
            let more = c.anomalies_total - listed;
            let _ = writeln!(out, "      {more} anomalie(s) de plus non listee(s)");
        }
    }
    let _ = writeln!(out, "exigences : {}", word(&r.requirements_summary));
    for q in &r.requirements {
        let _ = writeln!(
            out,
            "  {}  {}  {}",
            plain(&q.id),
            word(&q.status),
            plain(&q.justification)
        );
    }
    if let Some(c) = &r.comparison {
        let _ = writeln!(out, "patch candidat : {}", word(&c.outcome));
        let _ = writeln!(out, "  {}", word(c));
    }
    if let Some(ai) = &r.ai {
        let _ = writeln!(
            out,
            "avis IA consultatifs, jamais des verdicts : {}",
            word(ai)
        );
    }
    if !r.unverified.is_empty() {
        let _ = writeln!(out, "non pris en charge : {}", word(&r.unverified));
    }
    let _ = writeln!(out, "budget : {}", word(&r.budget));
    out.push_str("limites\n");
    for l in &r.limits {
        let _ = writeln!(out, "  {}", word(l));
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn untrusted_text_never_drives_the_terminal() {
        let hostile = "ok\u{1b}[2J\r\n\u{9b}31m\u{202e}x\u{7f}";
        // Attendu écrit en clair, sans passer par la fonction vérifiée.
        assert_eq!(
            plain(hostile),
            "ok\u{fffd}[2J\u{fffd}\u{fffd}\u{fffd}31m\u{fffd}x\u{fffd}"
        );
        for c in ['\u{200e}', '\u{200f}', '\u{202a}', '\u{2066}', '\u{2069}'] {
            assert_eq!(plain(&c.to_string()), "\u{fffd}", "{c:?}");
        }
        assert_eq!(plain("é → 漢"), "é → 漢");
        let value = json!({"a": hostile, "b": [1]});
        let text = super::json(&value);
        for c in ['\u{1b}', '\r', '\u{9b}', '\u{202e}', '\u{7f}'] {
            assert!(!text.contains(c), "{c:?}");
        }
        assert_eq!(serde_json::from_str::<Value>(&text).ok(), Some(value));
    }
}
