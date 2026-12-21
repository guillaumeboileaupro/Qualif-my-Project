//! Rapport HTML autonome : lisible hors ligne, sans script ni ressource externe. Les textes
//! viennent de dépôts non fiables : tout passe par [`esc`], et la politique de contenu de la page
//! interdit de toute façon script et chargement.

use std::fmt::Write as _;

use qmp_contracts::{
    plan::CampaignPlan,
    result::{Anomaly, CampaignResult, ControlResult, RequirementResult},
};
use qmp_domain::ControlStatus;

use crate::text::{self, clean};

const CSS: &str = include_str!("report.css");

/// Texte sans balise possible, en HTML comme en XML.
pub fn esc(text: &str) -> String {
    clean(text)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn status(value: ControlStatus) -> String {
    let (class, symbol) = match value {
        ControlStatus::Conforme => ("conforme", "✓"),
        ControlStatus::NonConforme => ("non_conforme", "×"),
        ControlStatus::NonVerifie => ("non_verifie", "?"),
        ControlStatus::NonApplicable => ("non_applicable", "-"),
    };
    let label = text::status(value);
    format!(r#"<span class="tag {class}">{symbol} {label}</span>"#)
}

fn facts(out: &mut String, facts: &text::Facts) {
    out.push_str("<dl>");
    for (name, value) in facts {
        let _ = write!(out, "<dt>{name}</dt><dd>{}</dd>", esc(value));
    }
    out.push_str("</dl>");
}

/// Liste d'éléments déjà échappés.
fn list(out: &mut String, items: impl IntoIterator<Item = String>) {
    out.push_str("<ul>");
    for item in items {
        let _ = write!(out, "<li>{item}</li>");
    }
    out.push_str("</ul>");
}

fn anomaly(a: &Anomaly) -> String {
    format!(
        "<b>{}</b>, {} : {}",
        text::risk(a.risk),
        text::confirmation(a.confirmation),
        esc(&text::finding(&a.finding))
    )
}

fn control(out: &mut String, c: &ControlResult) {
    let _ = write!(
        out,
        "<section><h3>{} {} {}</h3><p>{}</p>",
        status(c.status),
        esc(&c.id),
        text::axis(c.axis),
        esc(&c.justification)
    );
    facts(out, &text::control(c));
    if !c.evidence.is_empty() {
        let links: Vec<String> = c.evidence.iter().map(|e| evidence(e.as_str())).collect();
        let _ = write!(out, "<p>Preuves : {}</p>", links.join(", "));
    }
    if !c.anomalies.is_empty() {
        list(out, c.anomalies.iter().map(anomaly));
    }
    if let Some(more) = text::unlisted(c) {
        let _ = write!(out, "<p>{more}</p>");
    }
    out.push_str("</section>");
}

/// Lien vers une preuve de l'archive. `sha` est une empreinte validée.
fn evidence(sha: &str) -> String {
    let short = sha.get(..12).unwrap_or(sha);
    format!(r#"<a href="evidence/{sha}.json">{short}</a>"#)
}

fn requirement(out: &mut String, r: &RequirementResult) {
    let _ = write!(
        out,
        "<section><h3>{} {}</h3><p>{}</p><p>{}</p><p class=\"muted\">{}</p>",
        status(r.status),
        esc(&r.id),
        esc(&r.text),
        esc(&r.justification),
        esc(&text::origin(r))
    );
    if !r.traces.is_empty() {
        list(out, r.traces.iter().map(|t| esc(&text::trace(t))));
    }
    out.push_str("</section>");
}

/// Page complète.
pub fn report(r: &CampaignResult, plan: &CampaignPlan) -> String {
    let mut out = String::with_capacity(16 * 1024);
    let _ = write!(
        out,
        "<!doctype html>\n<html lang=\"fr\"><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" \
         content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>Rapport de qualification</title><style>{CSS}</style></head><body>\
         <h1>Rapport de qualification</h1>"
    );
    facts(&mut out, &text::summary(r));
    out.push_str("<h2>Limites</h2>");
    list(&mut out, r.limits.iter().map(|l| esc(&text::limit(l))));
    out.push_str("<h2>Contrôles</h2>");
    for c in &r.controls {
        control(&mut out, c);
    }
    out.push_str("<h2>Exigences</h2>");
    if r.requirements.is_empty() {
        let _ = write!(out, "<p>{}</p>", text::NO_REQUIREMENT);
    }
    for q in &r.requirements {
        requirement(&mut out, q);
    }
    if let Some(c) = &r.comparison {
        let _ = write!(
            out,
            "<h2>Patch candidat</h2><p><b>{}</b></p><p>Campagne d'origine : {}</p>",
            text::outcome(c.outcome),
            c.base_campaign.0
        );
        list(&mut out, text::comparison(c).iter().map(|l| esc(l)));
    }
    if let Some(ai) = &r.ai {
        let _ = write!(out, "<h2>Avis IA consultatifs</h2><p>{}</p>", text::ADVICE);
        for a in &ai.assessments {
            let split = if a.divergent { ", avis divergents" } else { "" };
            let _ = write!(out, "<section><h3>{}{split}</h3>", esc(&a.control));
            for v in std::iter::once(&a.primary).chain(&a.confrontation) {
                let _ = write!(out, "<p>{}</p>", esc(&text::opinion(v)));
            }
            out.push_str("</section>");
        }
        if !ai.unreviewed.is_empty() {
            let names = esc(&ai.unreviewed.join(", "));
            let _ = write!(out, "<p>Contrôles non examinés : {names}</p>");
        }
    }
    out.push_str("<h2>Configuration et versions</h2>");
    facts(&mut out, &text::configuration(plan));
    let _ = writeln!(
        out,
        "<h2>Cette archive</h2><p>Autres formats : <a href=\"report.pdf\">report.pdf</a>, \
         <a href=\"report.json\">report.json</a>, <a href=\"junit.xml\">junit.xml</a>, \
         <a href=\"report.sarif\">report.sarif</a> ; configuration : \
         <a href=\"plan.json\">plan.json</a>.</p><p>{}</p></body></html>",
        esc(text::ABOUT)
    );
    out
}
