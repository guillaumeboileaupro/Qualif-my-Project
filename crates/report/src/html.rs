//! Rapport HTML autonome : lisible hors ligne, sans script ni ressource externe. Les textes
//! viennent de dépôts non fiables : tout passe par [`esc`], et la politique de contenu de la page
//! interdit de toute façon script et chargement.

use std::fmt::Write as _;

use qmp_contracts::{
    observation::Finding,
    plan::CampaignPlan,
    result::{
        AiOpinion, AiReview, AiVerdict, Anomaly, CampaignResult, Comparison, Confirmation,
        ControlResult, Limit, PatchOutcome, RequirementResult, Risk, StatusCounts, TracedOutcome,
        Weakening,
    },
};
use qmp_domain::{Axis, ControlStatus, Provenance};
use serde::Serialize;
use serde_json::Value;

const CSS: &str = include_str!("report.css");

/// Texte sans balise possible ; contrôles et marques de direction rendus visibles.
fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' | '\t' => out.push(c),
            '\u{61c}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}' => out.push('\u{fffd}'),
            c if c.is_control() => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// Nom publié d'une valeur, échappé ; une liste est jointe par des virgules.
fn word(value: &impl Serialize) -> String {
    fn text(value: &Value) -> String {
        match value {
            Value::String(s) => s.clone(),
            Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join(", "),
            Value::Null => "-".to_owned(),
            other => other.to_string(),
        }
    }
    esc(&serde_json::to_value(value).map_or_else(|_| "?".to_owned(), |v| text(&v)))
}

const fn axis(value: Axis) -> &'static str {
    match value {
        Axis::Functional => "fonctionnel",
        Axis::Security => "sécurité",
        Axis::Robustness => "robustesse",
        Axis::Performance => "performances",
    }
}

const fn status(value: ControlStatus) -> &'static str {
    match value {
        ControlStatus::Conforme => r#"<span class="tag conforme">✓ conforme</span>"#,
        ControlStatus::NonConforme => r#"<span class="tag non_conforme">× non conforme</span>"#,
        ControlStatus::NonVerifie => r#"<span class="tag non_verifie">? non vérifié</span>"#,
        ControlStatus::NonApplicable => r#"<span class="tag">- non applicable</span>"#,
    }
}

const fn risk(value: Risk) -> &'static str {
    match value {
        Risk::Low => "risque faible",
        Risk::Medium => "risque moyen",
        Risk::High => "risque élevé",
    }
}

fn counts(c: &StatusCounts) -> String {
    format!(
        "{} conforme(s), {} non conforme(s), {} non vérifié(s), {} non applicable(s)",
        c.conforme, c.non_conforme, c.non_verifie, c.non_applicable
    )
}

fn fact(out: &mut String, name: &str, value: &str) {
    let _ = write!(out, "<dt>{name}</dt><dd>{value}</dd>");
}

fn list(out: &mut String, items: impl IntoIterator<Item = String>) {
    out.push_str("<ul>");
    for item in items {
        let _ = write!(out, "<li>{item}</li>");
    }
    out.push_str("</ul>");
}

fn anomaly(a: &Anomaly) -> String {
    let what = match &a.finding {
        Finding::TestFailure { test, message, .. } => format!("{} : {}", esc(test), esc(message)),
        Finding::CodeIssue {
            rule,
            path,
            line,
            message,
            ..
        } => format!("{}:{line} : {}, {}", esc(path), esc(rule), esc(message)),
        Finding::Vulnerability {
            package,
            version,
            id,
            fix_versions,
            ..
        } => {
            let fix = if fix_versions.is_empty() {
                "aucun correctif publié".to_owned()
            } else {
                format!("corrigé en {}", word(fix_versions))
            };
            format!("{} {} : {}, {fix}", esc(package), esc(version), esc(id))
        }
    };
    let confirmed = match a.confirmation {
        Confirmation::Reproduced => "reproduite par deux exécutions",
        Confirmation::PublishedAdvisory => "avis de sécurité publié",
        Confirmation::Unconfirmed => "non confirmée",
    };
    format!("<b>{}</b>, {confirmed} : {what}", risk(a.risk))
}

fn control(out: &mut String, c: &ControlResult) {
    let _ = write!(
        out,
        "<section><h3>{} {} {}</h3><p>{}</p><dl>",
        status(c.status),
        esc(&c.id),
        axis(c.axis),
        esc(&c.justification)
    );
    fact(out, "Composant", &word(&c.component));
    let version = c.tool_version.as_deref().unwrap_or_default();
    fact(out, "Outil", &format!("{} {}", word(&c.tool), esc(version)));
    if let Some(t) = &c.tests {
        let text = format!(
            "{} au total : {} réussis, {} en échec, {} en erreur, {} ignorés",
            t.total, t.passed, t.failed, t.errors, t.skipped
        );
        fact(out, "Tests", &text);
    }
    if let Some(v) = &c.coverage {
        let text = format!("{} ligne(s) sur {}", v.covered_lines, v.statements);
        fact(out, "Couverture", &text);
    }
    if let Some(n) = c.dependencies {
        fact(out, "Dépendances", &n.to_string());
    }
    if let Some(n) = c.not_analysed {
        fact(
            out,
            "Non analysé",
            &format!("{n} fichier(s) ou dépendance(s)"),
        );
    }
    for m in &c.measures {
        fact(out, "Durée", &format!("{} ms", m.duration_ms));
    }
    if c.supplement.is_some() {
        fact(out, "Origine", "test ajouté, non intégré au dépôt");
    }
    if !c.evidence.is_empty() {
        let links: Vec<String> = c.evidence.iter().map(|e| evidence(e.as_str())).collect();
        fact(out, "Preuves", &links.join(", "));
    }
    out.push_str("</dl>");
    if !c.anomalies.is_empty() {
        list(out, c.anomalies.iter().map(anomaly));
    }
    let listed = u32::try_from(c.anomalies.len()).unwrap_or(u32::MAX);
    if c.anomalies_total > listed {
        let more = c.anomalies_total - listed;
        let _ = write!(out, "<p>{more} anomalie(s) de plus, non listée(s).</p>");
    }
    out.push_str("</section>");
}

/// Lien vers une preuve de l'archive. `sha` est une empreinte validée.
fn evidence(sha: &str) -> String {
    let short = sha.get(..12).unwrap_or(sha);
    format!(r#"<a href="evidence/{sha}.json">{short}</a>"#)
}

fn requirement(out: &mut String, r: &RequirementResult) {
    let origin = match r.provenance {
        Provenance::Documented => "document du dépôt",
        Provenance::Inferred => "document reconstruit, non validé",
        Provenance::Validated => "document validé",
    };
    let _ = write!(
        out,
        "<section><h3>{} {}</h3><p>{}</p><p>{}</p><p class=\"muted\">{}, ligne {}, {origin}</p>",
        status(r.status),
        esc(&r.id),
        esc(&r.text),
        esc(&r.justification),
        word(&r.document),
        r.line
    );
    if !r.traces.is_empty() {
        list(
            out,
            r.traces.iter().map(|t| {
                let outcome = match t.outcome {
                    TracedOutcome::Passed => "réussi",
                    TracedOutcome::Failed => "en échec",
                    TracedOutcome::Unconfirmed => "non confirmé",
                };
                format!("{} : {} ({outcome})", esc(&t.control), esc(&t.test))
            }),
        );
    }
    out.push_str("</section>");
}

fn comparison(out: &mut String, c: &Comparison) {
    let outcome = match c.outcome {
        PatchOutcome::Weakens => "affaiblit les tests : refusé",
        PatchOutcome::Unverified => "non vérifié : affaiblissement impossible à exclure",
        PatchOutcome::Regresses => "régression",
        PatchOutcome::NoChange => "aucun changement",
        PatchOutcome::Improves => {
            "améliore, sans affaiblir les tests ni régresser ; relecture humaine nécessaire"
        }
    };
    let _ = write!(
        out,
        "<h2>Patch candidat</h2><p><b>{outcome}</b></p><p>Campagne d'origine : {}</p>",
        c.base_campaign.0
    );
    let weakened = c.weakened.iter().map(|w| match w {
        Weakening::TestsRemoved {
            control,
            before,
            after,
        } => format!("{} : tests supprimés, {before} → {after}", esc(control)),
        Weakening::TestsSkipped {
            control,
            before,
            after,
        } => format!("{} : tests ignorés, {before} → {after}", esc(control)),
        Weakening::NotCheckable { control } => {
            format!("{} : comparaison impossible", esc(control))
        }
    });
    let changes = c
        .controls
        .iter()
        .chain(&c.requirements)
        .map(|s| format!("{} {} → {}", esc(&s.id), status(s.before), status(s.after)));
    let broken = c
        .regressions
        .iter()
        .map(|t| format!("nouvel échec, {} : {}", esc(&t.control), esc(&t.test)));
    let fixed = c
        .fixed
        .iter()
        .map(|t| format!("échec disparu, {} : {}", esc(&t.control), esc(&t.test)));
    let anomalies = c.anomalies.iter().map(|a| {
        let (before, after) = (a.before, a.after);
        format!("{} : anomalies, {before} → {after}", esc(&a.control))
    });
    let all = weakened.chain(broken).chain(fixed).chain(changes);
    list(out, all.chain(anomalies));
}

fn verdict(v: &AiVerdict) -> String {
    let opinion = match v.answer.opinion {
        AiOpinion::LikelyReal => "anomalie probable",
        AiOpinion::LikelyFalsePositive => "faux positif probable",
        AiOpinion::Undetermined => "indéterminé",
    };
    format!(
        "<p>{}, {} : <b>{opinion}</b>. {} Vérification proposée : {}</p>",
        word(&v.provider),
        esc(&v.model),
        esc(&v.answer.rationale),
        esc(&v.answer.next_check)
    )
}

fn advice(out: &mut String, ai: &AiReview) {
    out.push_str(
        "<h2>Avis IA consultatifs</h2><p>Ils ne changent aucun verdict et peuvent se tromper.</p>",
    );
    for a in &ai.assessments {
        let _ = write!(
            out,
            "<section><h3>{}{}</h3>{}{}</section>",
            esc(&a.control),
            if a.divergent { ", avis divergents" } else { "" },
            verdict(&a.primary),
            a.confrontation.as_ref().map(verdict).unwrap_or_default()
        );
    }
    if !ai.unreviewed.is_empty() {
        let _ = write!(
            out,
            "<p>Contrôles non examinés : {}</p>",
            word(&ai.unreviewed)
        );
    }
}

fn limit(l: &Limit) -> String {
    let fixed = |text: &str| text.to_owned();
    match l {
        Limit::NotACertification => fixed("Ce résultat ne vaut pas certification."),
        Limit::AxesNotSelected { axes } => {
            let names: Vec<&str> = axes.iter().map(|a| axis(*a)).collect();
            format!("Axes exclus du périmètre : {}", names.join(", "))
        }
        Limit::ComponentsNotSelected { components } => {
            format!("Composants exclus du périmètre : {}", word(components))
        }
        Limit::ExistingTestsOnly => fixed("Seuls les tests existants du dépôt sont exécutés."),
        Limit::NoSecretScan => fixed("Aucune recherche de secrets dans le code."),
        Limit::RobustnessRepeatOnly => {
            fixed("Robustesse limitée à la répétition des tests existants.")
        }
        Limit::BudgetExhausted => {
            fixed("Budget de temps épuisé : des étapes n'ont pas été exécutées.")
        }
        Limit::DependenciesNotLocked { component } => format!(
            "Dépendances sans verrou, versions non reproductibles : {}",
            word(component)
        ),
        Limit::TechnologyNotVerified { language, files } => {
            format!(
                "Technologie non vérifiée : {}, {files} fichier(s)",
                word(language)
            )
        }
        Limit::NoRequirement => fixed("Aucune exigence identifiée dans les documents reçus."),
        Limit::RequirementsTruncated { ignored } => {
            format!("Exigences non évaluées au-delà de la limite : {ignored}")
        }
        Limit::DuplicateRequirement { id } => {
            format!("Exigence définie plusieurs fois : {}", esc(id))
        }
        Limit::TestsNotNamed { tool } => format!(
            "Tests non nommés par {} : aucun lien avec les exigences",
            word(tool)
        ),
        Limit::AiAdvisoryOnly => {
            fixed("Les avis IA ne modifient aucun statut et peuvent se tromper.")
        }
        Limit::AiSuspended { unreviewed } => {
            format!("Analyse IA suspendue : {unreviewed} contrôle(s) non examiné(s)")
        }
        Limit::SupplementaryTestsNotIntegrated => fixed(
            "Les tests ajoutés ne sont pas intégrés au dépôt ; leur pertinence n'est pas validée.",
        ),
        Limit::PatchedCopy => fixed("Résultat obtenu sur la copie patchée, pas sur le dépôt."),
        Limit::BaseResultUnavailable => {
            fixed("Résultat d'origine indisponible : aucune comparaison.")
        }
    }
}

fn configuration(out: &mut String, plan: &CampaignPlan) {
    out.push_str("<h2>Configuration et versions</h2><dl>");
    let axes: Vec<&str> = plan.axes.iter().map(|a| axis(*a)).collect();
    fact(out, "Axes", &axes.join(", "));
    let tools: Vec<String> = plan
        .tools
        .iter()
        .map(|t| {
            let version = t.version.as_deref().unwrap_or("(version non figée)");
            format!("{} {}", word(&t.tool), esc(version))
        })
        .collect();
    fact(out, "Outils", &tools.join(", "));
    for image in &plan.images {
        let digest = image.digest.as_ref();
        let text = digest.map_or_else(|| esc(&image.reference), word);
        fact(out, "Image", &text);
    }
    let r = plan.resources;
    let budget = format!(
        "{} min, {} processeur(s), {} Mio de mémoire, {} Mio de disque",
        r.wall_clock_minutes, r.cpus, r.memory_mib, r.disk_mib
    );
    fact(out, "Budget", &budget);
    let yes = |b: bool| if b { "oui" } else { "non" };
    let network = format!(
        "préparation : {} ; tests : {}",
        yes(plan.network.preparation),
        yes(plan.network.tests)
    );
    fact(out, "Réseau", &network);
    let ai = if plan.ai.providers.is_empty() {
        "aucune".to_owned()
    } else {
        word(&plan.ai.providers)
    };
    fact(out, "IA", &ai);
    out.push_str("</dl>");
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
         <h1>Rapport de qualification</h1><dl>"
    );
    fact(&mut out, "Campagne", &r.campaign_id.0.to_string());
    fact(&mut out, "Commit", r.commit_sha.as_str());
    fact(&mut out, "Plan", r.plan_sha256.as_str());
    fact(&mut out, "Contrôles", &counts(&r.controls_summary));
    fact(&mut out, "Exigences", &counts(&r.requirements_summary));
    let budget = format!(
        "{} s sur {} s{}",
        r.budget.used_seconds,
        r.budget.allowed_seconds,
        if r.budget.exhausted { ", épuisé" } else { "" }
    );
    fact(&mut out, "Temps", &budget);
    out.push_str("</dl><h2>Limites</h2>");
    list(&mut out, r.limits.iter().map(limit));
    out.push_str("<h2>Contrôles</h2>");
    for c in &r.controls {
        control(&mut out, c);
    }
    out.push_str("<h2>Exigences</h2>");
    if r.requirements.is_empty() {
        out.push_str("<p>Aucune exigence identifiée dans les documents reçus.</p>");
    }
    for q in &r.requirements {
        requirement(&mut out, q);
    }
    if let Some(c) = &r.comparison {
        comparison(&mut out, c);
    }
    if let Some(ai) = &r.ai {
        advice(&mut out, ai);
    }
    configuration(&mut out, plan);
    out.push_str(
        "<h2>Cette archive</h2><p>Le rapport complet est dans <a href=\"report.json\">report.json</a>, \
         la configuration dans <a href=\"plan.json\">plan.json</a>. Vérification : \
         <code>qmp verify archive.zip</code>, ou <code>sha256sum -c SHA256SUMS</code> après \
         extraction. Les empreintes prouvent l'intégrité, pas l'auteur : l'archive n'est pas \
         signée.</p></body></html>\n",
    );
    out
}
