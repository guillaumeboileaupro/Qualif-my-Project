//! Textes français communs aux rapports HTML, PDF, `JUnit` et SARIF. Rien n'est échappé ici : chaque
//! format protège ce qu'il écrit.

use qmp_contracts::{
    observation::Finding,
    plan::CampaignPlan,
    result::{
        AiOpinion, AiVerdict, CampaignResult, Comparison, Confirmation, ControlResult, Limit,
        PatchOutcome, RequirementResult, Risk, StatusCounts, Trace, TracedOutcome, Weakening,
    },
};
use qmp_domain::{Axis, ControlStatus, Provenance};
use serde::Serialize;
use serde_json::Value;

pub type Facts = Vec<(&'static str, String)>;

pub const ABOUT: &str = "Vérification : qmp verify archive.zip, ou sha256sum -c SHA256SUMS après \
    extraction. Les empreintes prouvent l'intégrité, pas l'auteur. La signature manifest.sig ne \
    prouve l'auteur que vérifiée avec sa clé publique, reçue séparément.";
pub const ADVICE: &str = "Ils ne changent aucun verdict et peuvent se tromper.";
pub const NO_REQUIREMENT: &str = "Aucune exigence identifiée dans les documents reçus.";

/// Contrôles, marques de direction et non-caractères rendus visibles : un dépôt ne peut ni masquer
/// ni réordonner un texte, ni produire un XML invalide.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            '\u{61c}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
            | '\u{fffe}'
            | '\u{ffff}' => '\u{fffd}',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

/// Nom publié d'une valeur ; une liste est jointe par des virgules.
pub fn word(value: &impl Serialize) -> String {
    fn text(value: &Value) -> String {
        match value {
            Value::String(s) => s.clone(),
            Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join(", "),
            Value::Null => "-".to_owned(),
            other => other.to_string(),
        }
    }
    serde_json::to_value(value).map_or_else(|_| "?".to_owned(), |v| text(&v))
}

pub const fn axis(value: Axis) -> &'static str {
    match value {
        Axis::Functional => "fonctionnel",
        Axis::Security => "sécurité",
        Axis::Robustness => "robustesse",
        Axis::Performance => "performances",
    }
}

pub const fn status(value: ControlStatus) -> &'static str {
    match value {
        ControlStatus::Conforme => "conforme",
        ControlStatus::NonConforme => "non conforme",
        ControlStatus::NonVerifie => "non vérifié",
        ControlStatus::NonApplicable => "non applicable",
    }
}

pub const fn risk(value: Risk) -> &'static str {
    match value {
        Risk::Low => "risque faible",
        Risk::Medium => "risque moyen",
        Risk::High => "risque élevé",
    }
}

pub const fn confirmation(value: Confirmation) -> &'static str {
    match value {
        Confirmation::Reproduced => "reproduite par deux exécutions",
        Confirmation::PublishedAdvisory => "avis de sécurité publié",
        Confirmation::Unconfirmed => "non confirmée",
    }
}

fn counts(c: &StatusCounts) -> String {
    format!(
        "{} conforme(s), {} non conforme(s), {} non vérifié(s), {} non applicable(s)",
        c.conforme, c.non_conforme, c.non_verifie, c.non_applicable
    )
}

pub fn summary(r: &CampaignResult) -> Facts {
    let spent = if r.budget.exhausted { ", épuisé" } else { "" };
    vec![
        ("Campagne", r.campaign_id.0.to_string()),
        ("Commit", r.commit_sha.as_str().to_owned()),
        ("Plan", r.plan_sha256.as_str().to_owned()),
        ("Contrôles", counts(&r.controls_summary)),
        ("Exigences", counts(&r.requirements_summary)),
        (
            "Temps",
            format!(
                "{} s sur {} s{spent}",
                r.budget.used_seconds, r.budget.allowed_seconds
            ),
        ),
    ]
}

pub fn finding(f: &Finding) -> String {
    match f {
        Finding::TestFailure { test, message, .. } => format!("{test} : {message}"),
        Finding::CodeIssue {
            rule,
            path,
            line,
            message,
            ..
        } => format!("{path}:{line} : {rule}, {message}"),
        Finding::Secret {
            rule,
            path,
            line,
            commit: None,
        } => format!("{path}:{line} : secret potentiel ({rule}), valeur non reproduite"),
        Finding::Secret {
            rule,
            path,
            line,
            commit: Some(commit),
        } => format!(
            "{path}:{line} : secret potentiel ({rule}) ajouté par le commit {}, valeur non reproduite",
            commit.as_str()
        ),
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
                format!("corrigé en {}", fix_versions.join(", "))
            };
            format!("{package} {version} : {id}, {fix}")
        }
    }
}

/// Faits d'un contrôle, sans ses preuves.
pub fn control(c: &ControlResult) -> Facts {
    let version = c.tool_version.as_deref().unwrap_or_default();
    let tool = format!("{} {version}", word(&c.tool));
    let mut out = vec![
        ("Composant", word(&c.component)),
        ("Outil", tool.trim_end().to_owned()),
    ];
    if let Some(t) = &c.tests {
        let text = format!(
            "{} au total : {} réussis, {} en échec, {} en erreur, {} ignorés",
            t.total, t.passed, t.failed, t.errors, t.skipped
        );
        out.push(("Tests", text));
    }
    if let Some(v) = &c.coverage {
        let text = format!("{} ligne(s) sur {}", v.covered_lines, v.statements);
        out.push(("Couverture", text));
    }
    if let Some(n) = c.dependencies {
        out.push(("Dépendances", n.to_string()));
    }
    if let Some(n) = c.not_analysed {
        out.push(("Non analysé", format!("{n} fichier(s) ou dépendance(s)")));
    }
    for m in &c.measures {
        out.push(("Durée", format!("{} ms", m.duration_ms)));
    }
    if c.supplement.is_some() {
        out.push(("Origine", "test ajouté, non intégré au dépôt".to_owned()));
    }
    out
}

/// Phrase sur les anomalies comptées mais non listées.
pub fn unlisted(c: &ControlResult) -> Option<String> {
    let listed = u32::try_from(c.anomalies.len()).unwrap_or(u32::MAX);
    let more = c.anomalies_total.saturating_sub(listed);
    (more > 0).then(|| format!("{more} anomalie(s) de plus, non listée(s)."))
}

pub fn origin(r: &RequirementResult) -> String {
    let provenance = match r.provenance {
        Provenance::Documented => "document du dépôt",
        Provenance::Inferred => "document reconstruit, non validé",
        Provenance::Validated => "document validé",
    };
    format!("{}, ligne {}, {provenance}", word(&r.document), r.line)
}

pub fn trace(t: &Trace) -> String {
    let outcome = match t.outcome {
        TracedOutcome::Passed => "réussi",
        TracedOutcome::Failed => "en échec",
        TracedOutcome::Unconfirmed => "non confirmé",
    };
    format!("{} : {} ({outcome})", t.control, t.test)
}

pub const fn outcome(value: PatchOutcome) -> &'static str {
    match value {
        PatchOutcome::Weakens => "affaiblit les tests : refusé",
        PatchOutcome::Unverified => "non vérifié : affaiblissement impossible à exclure",
        PatchOutcome::Regresses => "régression",
        PatchOutcome::NoChange => "aucun changement",
        PatchOutcome::Improves => {
            "améliore, sans affaiblir les tests ni régresser ; relecture humaine nécessaire"
        }
    }
}

pub fn comparison(c: &Comparison) -> Vec<String> {
    let weakened = c.weakened.iter().map(|w| match w {
        Weakening::TestsRemoved {
            control,
            before,
            after,
        } => format!("{control} : tests supprimés, {before} → {after}"),
        Weakening::TestsSkipped {
            control,
            before,
            after,
        } => format!("{control} : tests ignorés, {before} → {after}"),
        Weakening::NotCheckable { control } => format!("{control} : comparaison impossible"),
    });
    let broken = c
        .regressions
        .iter()
        .map(|t| format!("nouvel échec, {} : {}", t.control, t.test));
    let fixed = c
        .fixed
        .iter()
        .map(|t| format!("échec disparu, {} : {}", t.control, t.test));
    let changes = c.controls.iter().chain(&c.requirements).map(|s| {
        let (before, after) = (status(s.before), status(s.after));
        format!("{} : {before} → {after}", s.id)
    });
    let anomalies = c
        .anomalies
        .iter()
        .map(|a| format!("{} : anomalies, {} → {}", a.control, a.before, a.after));
    let all = weakened.chain(broken).chain(fixed).chain(changes);
    all.chain(anomalies).collect()
}

pub fn opinion(v: &AiVerdict) -> String {
    let opinion = match v.answer.opinion {
        AiOpinion::LikelyReal => "anomalie probable",
        AiOpinion::LikelyFalsePositive => "faux positif probable",
        AiOpinion::Undetermined => "indéterminé",
    };
    format!(
        "{}, {} : {opinion}. {} Vérification proposée : {}",
        word(&v.provider),
        v.model,
        v.answer.rationale,
        v.answer.next_check
    )
}

pub fn limit(l: &Limit) -> String {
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
        Limit::SecretHistoryNotScanned => fixed(
            "Secrets recherchés dans les fichiers du commit seulement : l'historique Git n'est pas analysé.",
        ),
        Limit::SecretHistoryShallow => fixed(
            "Historique Git superficiel : les commits antérieurs à sa limite ne sont pas analysés par la recherche de secrets.",
        ),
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
            let language = word(language);
            format!("Technologie non vérifiée : {language}, {files} fichier(s)")
        }
        Limit::NoRequirement => fixed(NO_REQUIREMENT),
        Limit::RequirementsTruncated { ignored } => {
            format!("Exigences non évaluées au-delà de la limite : {ignored}")
        }
        Limit::DuplicateRequirement { id } => format!("Exigence définie plusieurs fois : {id}"),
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

pub fn configuration(plan: &CampaignPlan) -> Facts {
    let axes: Vec<&str> = plan.axes.iter().map(|a| axis(*a)).collect();
    let tools: Vec<String> = plan
        .tools
        .iter()
        .map(|t| {
            let version = t.version.as_deref().unwrap_or("(version non figée)");
            format!("{} {version}", word(&t.tool))
        })
        .collect();
    let mut out = vec![("Axes", axes.join(", ")), ("Outils", tools.join(", "))];
    for image in &plan.images {
        let digest = image.digest.as_ref();
        out.push((
            "Image",
            digest.map_or_else(|| image.reference.clone(), word),
        ));
    }
    let r = plan.resources;
    let yes = |b: bool| if b { "oui" } else { "non" };
    out.push((
        "Budget",
        format!(
            "{} min, {} processeur(s), {} Mio de mémoire, {} Mio de disque",
            r.wall_clock_minutes, r.cpus, r.memory_mib, r.disk_mib
        ),
    ));
    out.push((
        "Réseau",
        format!(
            "préparation : {} ; tests : {}",
            yes(plan.network.preparation),
            yes(plan.network.tests)
        ),
    ));
    let ai = if plan.ai.providers.is_empty() {
        "aucune".to_owned()
    } else {
        word(&plan.ai.providers)
    };
    out.push(("IA", ai));
    out
}
