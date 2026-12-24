//! Verdicts (F05, F06, F09) : fonction pure des observations, sans accès au système.
//!
//! Principes :
//! - l'absence de rapport exploitable donne toujours « non vérifié », jamais « conforme » ;
//! - un échec de test n'est « non conforme » que s'il est reproduit par une seconde exécution ;
//! - une analyse statique seule ne confirme rien : ses constats restent à examiner ;
//! - une mesure sans seuil validé ne donne pas de verdict ;
//! - une exigence n'est conforme que par des tests qui portent son identifiant, jamais par la
//!   réussite globale des tests ;
//! - un lot de tests complémentaires n'est jugé que sur les tests qu'il ajoute ([`supplement`]).

mod supplement;

use std::collections::{BTreeMap, BTreeSet};

use qmp_contracts::{
    api::CampaignId,
    gateway::{ArtifactRef, GatewayErrorCode},
    observation::{
        FailureKind, Finding, HistoryScope, Level, NotRunReason, Observation, ToolOutcome,
    },
    plan::{CampaignPlan, ComponentRoot, PlannedControl, Tool},
    result::{
        Anomaly, BudgetUse, CampaignResult, Confirmation, ControlResult, Limit, RequirementResult,
        Risk, RunMeasure, StatusCounts, Trace, TracedOutcome, VerdictReason,
    },
};
use qmp_domain::{Axis, ControlStatus, Provenance};

use crate::requirements::{Extraction, Linker, Requirement};

/// Liens conservés par exigence.
const MAX_TRACES: usize = 100;

/// Une exécution d'un outil, ou la raison de son absence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    Observed {
        observation: Observation,
        duration_ms: u64,
        /// Préparation et étape de l'outil.
        evidence: Vec<ArtifactRef>,
    },
    /// Étape (ou préparation) refusée par la passerelle.
    Refused {
        code: GatewayErrorCode,
        evidence: Vec<ArtifactRef>,
    },
    BudgetExhausted,
}

impl Attempt {
    /// Observation exploitable.
    #[must_use]
    pub fn completed(&self) -> Option<&Observation> {
        match self {
            Self::Observed { observation, .. } if observation.outcome == ToolOutcome::Completed => {
                Some(observation)
            }
            _ => None,
        }
    }

    fn evidence(&self) -> &[ArtifactRef] {
        match self {
            Self::Observed { evidence, .. } | Self::Refused { evidence, .. } => evidence,
            Self::BudgetExhausted => &[],
        }
    }

    /// Pourquoi il n'y a pas d'observation exploitable.
    const fn missing(&self) -> VerdictReason {
        match self {
            Self::Observed { observation, .. } => VerdictReason::ToolNotRun {
                cause: match observation.outcome {
                    ToolOutcome::NotRun { reason } => reason,
                    ToolOutcome::Completed => NotRunReason::ToolError,
                },
            },
            Self::Refused { code, .. } => VerdictReason::StepRefused { cause: *code },
            Self::BudgetExhausted => VerdictReason::BudgetExhausted,
        }
    }
}

/// Exécutions d'un outil sur un composant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRuns {
    pub first: Attempt,
    /// Seconde exécution à l'identique (confirmation d'un échec, répétabilité).
    pub second: Option<Attempt>,
}

/// Exécutions de la campagne, par composant et outil.
pub type Runs = BTreeMap<(ComponentRoot, Tool), ToolRuns>;

/// Éléments d'une campagne à juger.
#[derive(Debug)]
pub struct Assessment<'a> {
    pub campaign: CampaignId,
    pub plan: &'a CampaignPlan,
    pub plan_sha256: &'a ArtifactRef,
    pub runs: &'a Runs,
    /// Exécutions avec les lots de tests complémentaires du plan.
    pub supplements: &'a Runs,
    pub requirements: &'a Extraction,
    pub budget: BudgetUse,
}

struct Verdict {
    status: ControlStatus,
    reason: VerdictReason,
    anomalies: Vec<Anomaly>,
    total: u32,
}

impl Verdict {
    const fn plain(status: ControlStatus, reason: VerdictReason) -> Self {
        Self {
            status,
            reason,
            anomalies: Vec::new(),
            total: 0,
        }
    }

    const fn not_verified(reason: VerdictReason) -> Self {
        Self::plain(ControlStatus::NonVerifie, reason)
    }
}

/// Échecs de test : nom et nature, sans le message, qui peut varier d'une exécution à l'autre.
fn failures(o: &Observation) -> BTreeSet<(&str, bool)> {
    o.findings
        .iter()
        .filter_map(|f| match f {
            Finding::TestFailure { test, failure, .. } => {
                Some((test.as_str(), *failure == FailureKind::Error))
            }
            _ => None,
        })
        .collect()
}

/// Deux exécutions donnent-elles le même résultat ?
fn same_results(a: &Observation, b: &Observation) -> bool {
    a.tests == b.tests && a.findings_total == b.findings_total && failures(a) == failures(b)
}

fn failed_name(f: &Finding) -> Option<&str> {
    match f {
        Finding::TestFailure { test, .. } => Some(test),
        _ => None,
    }
}

/// Échecs de test des deux exécutions ; reproduits s'ils apparaissent dans les deux.
fn test_anomalies(a: &Observation, b: Option<&Observation>) -> Vec<Anomaly> {
    let names = |o: &Observation| -> BTreeSet<String> {
        o.findings
            .iter()
            .filter_map(failed_name)
            .map(str::to_owned)
            .collect()
    };
    let (in_a, in_b) = (names(a), b.map(names).unwrap_or_default());
    let only_b = b
        .into_iter()
        .flat_map(|o| &o.findings)
        .filter(|f| failed_name(f).is_some_and(|n| !in_a.contains(n)));
    a.findings
        .iter()
        .chain(only_b)
        .map(|f| {
            let reproduced = failed_name(f).is_some_and(|n| in_a.contains(n) && in_b.contains(n));
            Anomaly {
                finding: f.clone(),
                risk: if reproduced { Risk::High } else { Risk::Medium },
                confirmation: if reproduced {
                    Confirmation::Reproduced
                } else {
                    Confirmation::Unconfirmed
                },
            }
        })
        .collect()
}

fn functional(runs: &ToolRuns) -> Verdict {
    let Some(a) = runs.first.completed() else {
        return Verdict::not_verified(runs.first.missing());
    };
    let b = runs.second.as_ref().and_then(Attempt::completed);
    let anomalies = test_anomalies(a, b);
    let total = a
        .findings_total
        .max(b.map_or(0, |o| o.findings_total))
        .max(count(anomalies.len()));
    let reproduced = anomalies
        .iter()
        .any(|x| x.confirmation == Confirmation::Reproduced);
    let (status, reason) = if reproduced {
        (ControlStatus::NonConforme, VerdictReason::ReproducedAnomaly)
    } else if b.is_some_and(|b| !same_results(a, b)) {
        (ControlStatus::NonVerifie, VerdictReason::UnstableResults)
    } else if !anomalies.is_empty() {
        (ControlStatus::NonVerifie, VerdictReason::UnconfirmedAnomaly)
    } else if a.tests.is_some_and(|t| t.passed == 0) {
        let cause = NotRunReason::NoTests;
        (
            ControlStatus::NonVerifie,
            VerdictReason::ToolNotRun { cause },
        )
    } else {
        (ControlStatus::Conforme, VerdictReason::NoAnomaly)
    };
    Verdict {
        status,
        reason,
        anomalies,
        total,
    }
}

fn security(runs: &ToolRuns) -> Verdict {
    let Some(o) = runs.first.completed() else {
        return Verdict::not_verified(runs.first.missing());
    };
    let anomalies: Vec<Anomaly> = o
        .findings
        .iter()
        .map(|f| {
            let (risk, confirmation) = match f {
                Finding::Vulnerability { .. } => (Risk::High, Confirmation::PublishedAdvisory),
                Finding::CodeIssue {
                    severity,
                    confidence,
                    ..
                } => (
                    match (*severity).min(*confidence) {
                        Level::High => Risk::High,
                        Level::Medium => Risk::Medium,
                        Level::Low | Level::Undefined => Risk::Low,
                    },
                    Confirmation::Unconfirmed,
                ),
                Finding::TestFailure { .. } => (Risk::Medium, Confirmation::Unconfirmed),
                // Motif reconnu, valeur non vue : à confirmer par une personne, au risque
                // le plus haut tant qu'elle ne l'a pas écarté.
                Finding::Secret { .. } => (Risk::High, Confirmation::Unconfirmed),
            };
            Anomaly {
                finding: f.clone(),
                risk,
                confirmation,
            }
        })
        .collect();
    let advisory = anomalies
        .iter()
        .any(|a| a.confirmation == Confirmation::PublishedAdvisory);
    let (status, reason) = if advisory {
        (
            ControlStatus::NonConforme,
            VerdictReason::KnownVulnerability,
        )
    } else if !anomalies.is_empty() || o.findings_total > 0 {
        (ControlStatus::NonVerifie, VerdictReason::UnconfirmedAnomaly)
    } else if o.skipped > 0 {
        (ControlStatus::NonVerifie, VerdictReason::PartialAnalysis)
    } else if o.dependencies == Some(0) {
        (ControlStatus::NonApplicable, VerdictReason::NothingToCheck)
    } else {
        (ControlStatus::Conforme, VerdictReason::NoAnomaly)
    };
    Verdict {
        status,
        reason,
        total: o.findings_total.max(count(anomalies.len())),
        anomalies,
    }
}

fn robustness(runs: &ToolRuns) -> Verdict {
    let Some(a) = runs.first.completed() else {
        return Verdict::not_verified(runs.first.missing());
    };
    let Some(second) = &runs.second else {
        return Verdict::not_verified(VerdictReason::BudgetExhausted);
    };
    match second.completed() {
        None => Verdict::not_verified(second.missing()),
        Some(b) if same_results(a, b) => Verdict::not_verified(VerdictReason::RepeatabilityOnly),
        Some(b) => {
            let anomalies: Vec<Anomaly> = test_anomalies(a, Some(b))
                .into_iter()
                .filter(|x| x.confirmation == Confirmation::Unconfirmed)
                .collect();
            Verdict {
                status: ControlStatus::NonConforme,
                reason: VerdictReason::UnstableResults,
                total: count(anomalies.len()),
                anomalies,
            }
        }
    }
}

fn performance(runs: &ToolRuns) -> Verdict {
    Verdict::not_verified(if runs.first.completed().is_some() {
        VerdictReason::NoValidatedThreshold
    } else {
        runs.first.missing()
    })
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

const fn not_run_text(cause: NotRunReason) -> &'static str {
    match cause {
        NotRunReason::NotPrepared => "la préparation a échoué",
        NotRunReason::DependenciesNotInstalled => {
            "les dépendances du projet n'ont pas pu être installées"
        }
        NotRunReason::NoTests => "aucun test n'a été exécuté",
        NotRunReason::BuildFailed => "le code ou ses tests ne compilent pas",
        NotRunReason::TimedOut => "le délai de l'étape est dépassé",
        NotRunReason::OutOfMemory => "la mémoire accordée est dépassée",
        NotRunReason::Killed => "l'étape a été arrêtée",
        NotRunReason::ToolError => "l'outil a échoué ou son rapport est incohérent",
        NotRunReason::InvalidOutput => "le rapport de l'outil est absent ou invalide",
    }
}

/// Phrase qui justifie un statut.
fn explain(axis: Axis, reason: VerdictReason, total: u32) -> String {
    match reason {
        VerdictReason::NoAnomaly if axis == Axis::Functional => {
            "Les tests existants réussissent. Cela ne prouve pas la conformité aux exigences, \
             évaluée séparément."
                .to_owned()
        }
        VerdictReason::NoAnomaly => {
            "Analyse complète, aucune anomalie connue de l'outil à la date d'exécution.".to_owned()
        }
        VerdictReason::ReproducedAnomaly => {
            format!("{total} échec(s) de test ; au moins un est reproduit par deux exécutions.")
        }
        VerdictReason::KnownVulnerability => format!(
            "{total} avis publié(s) sur les versions installées. Leur exploitabilité dans le \
             projet n'est pas évaluée."
        ),
        VerdictReason::UnconfirmedAnomaly => {
            format!("{total} anomalie(s) signalée(s), non confirmée(s) : à examiner.")
        }
        VerdictReason::UnstableResults => {
            "Deux exécutions identiques donnent des résultats différents.".to_owned()
        }
        VerdictReason::PartialAnalysis => {
            "L'outil n'a pas tout analysé : l'absence d'anomalie ne prouve rien.".to_owned()
        }
        VerdictReason::NothingToCheck => "Aucune dépendance à contrôler.".to_owned(),
        VerdictReason::RepeatabilityOnly => {
            "Deux exécutions identiques donnent les mêmes résultats. Entrées invalides, limites et \
             récupération ne sont pas testées."
                .to_owned()
        }
        VerdictReason::NoValidatedThreshold => {
            "Mesures fournies à titre indicatif : aucun seuil validé.".to_owned()
        }
        VerdictReason::ToolNotRun { cause } => {
            format!("Pas de rapport exploitable : {}.", not_run_text(cause))
        }
        VerdictReason::StepRefused { .. } => {
            "La passerelle a refusé l'étape : rien n'a été exécuté.".to_owned()
        }
        VerdictReason::BudgetExhausted => {
            "Budget de temps épuisé avant l'exécution de l'étape.".to_owned()
        }
        VerdictReason::NoRegisteredTool => {
            "Aucun outil enregistré pour cet axe et ce langage.".to_owned()
        }
        VerdictReason::LinkedTestsPassed => {
            "Tous les tests qui portent l'identifiant de l'exigence réussissent. L'étendue de ces \
             tests n'est pas évaluée."
                .to_owned()
        }
        VerdictReason::LinkedTestFailed => {
            "Au moins un test qui porte l'identifiant de l'exigence échoue de façon reproductible."
                .to_owned()
        }
        VerdictReason::NoLinkedTest => {
            "Aucun test exécuté ne porte l'identifiant de l'exigence.".to_owned()
        }
        VerdictReason::RequirementNotValidated => {
            "Exigence inférée, non validée par l'utilisateur.".to_owned()
        }
        VerdictReason::NoSupplementaryTest => {
            "L'outil n'a collecté aucun test ajouté par le lot : nom ou emplacement non reconnu."
                .to_owned()
        }
    }
}

fn control(index: usize, planned: &PlannedControl, input: &Assessment<'_>) -> ControlResult {
    let runs = planned
        .tool
        .and_then(|t| input.runs.get(&(planned.component.clone(), t)));
    let mut verdict = match (planned.tool, runs) {
        (None, _) => Verdict::not_verified(VerdictReason::NoRegisteredTool),
        // Étape prévue sans trace d'exécution : jamais atteinte.
        (Some(_), None) => Verdict::not_verified(VerdictReason::BudgetExhausted),
        (Some(_), Some(runs)) => match planned.axis {
            Axis::Functional => functional(runs),
            Axis::Security => security(runs),
            Axis::Robustness => robustness(runs),
            Axis::Performance => performance(runs),
        },
    };
    // Tri stable : à risque égal, l'ordre de l'outil est conservé.
    verdict.anomalies.sort_by_key(|a| std::cmp::Reverse(a.risk));
    let risk =
        verdict
            .anomalies
            .iter()
            .map(|a| a.risk)
            .max()
            .or(match (verdict.status, planned.axis) {
                (ControlStatus::NonConforme, _) => Some(Risk::Medium),
                (ControlStatus::NonVerifie, Axis::Functional | Axis::Security) => {
                    Some(Risk::Medium)
                }
                (ControlStatus::NonVerifie, _) => Some(Risk::Low),
                _ => None,
            });
    let attempts: Vec<&Attempt> = runs
        .into_iter()
        .flat_map(|r| std::iter::once(&r.first).chain(&r.second))
        .collect();
    let first = runs.and_then(|r| r.first.completed());
    let measures = if matches!(planned.axis, Axis::Robustness | Axis::Performance) {
        attempts
            .iter()
            .filter_map(|a| match a {
                Attempt::Observed {
                    observation,
                    duration_ms,
                    ..
                } if observation.outcome == ToolOutcome::Completed => Some(RunMeasure {
                    duration_ms: *duration_ms,
                    usage: observation.usage,
                }),
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut evidence: Vec<ArtifactRef> = Vec::new();
    for e in attempts.iter().flat_map(|a| a.evidence()) {
        if !evidence.contains(e) {
            evidence.push(e.clone());
        }
    }
    ControlResult {
        id: format!("C{}", index + 1),
        component: planned.component.clone(),
        axis: planned.axis,
        tool: planned.tool,
        tool_version: planned.tool.and_then(|tool| {
            let planned = input.plan.tools.iter().find(|t| t.tool == tool);
            planned.and_then(|t| t.version.clone())
        }),
        status: verdict.status,
        reason: verdict.reason,
        justification: explain(planned.axis, verdict.reason, verdict.total),
        risk,
        tests: first.and_then(|o| o.tests),
        coverage: first.and_then(|o| o.coverage),
        dependencies: first.and_then(|o| o.dependencies),
        measures,
        anomalies: verdict.anomalies,
        anomalies_total: verdict.total,
        not_analysed: first.map(|o| o.skipped).filter(|n| *n > 0),
        evidence,
        supplement: None,
    }
}

/// Outil qui exécute les tests du dépôt.
#[must_use]
pub const fn is_test_tool(tool: Tool) -> bool {
    matches!(tool, Tool::Pytest | Tool::NpmTest | Tool::CargoTest)
}

/// Tous les échecs de l'outil de test sont-ils connus par leur nom ? Sinon (tests non exécutés,
/// liste tronquée, binaire de test interrompu), un échec pourrait porter l'identifiant d'une
/// exigence sans être vu.
fn failures_are_known(runs: &ToolRuns) -> bool {
    runs.first.completed().is_some()
        && std::iter::once(&runs.first)
            .chain(&runs.second)
            .filter_map(Attempt::completed)
            .all(|o| {
                count(o.findings.len()) >= o.findings_total
                    && !o
                        .findings
                        .iter()
                        .filter_map(failed_name)
                        .any(|n| matches!(n, "cargo test" | "npm test"))
            })
}

/// Le plus défavorable de deux résultats d'un même test.
const fn worst(a: TracedOutcome, b: TracedOutcome) -> TracedOutcome {
    match (a, b) {
        (TracedOutcome::Failed, _) | (_, TracedOutcome::Failed) => TracedOutcome::Failed,
        (TracedOutcome::Unconfirmed, _) | (_, TracedOutcome::Unconfirmed) => {
            TracedOutcome::Unconfirmed
        }
        _ => TracedOutcome::Passed,
    }
}

/// Liens de chaque exigence : (contrôle, test) et résultat le plus défavorable. `added` : tests
/// ajoutés par les lots complémentaires, par contrôle.
fn traces(
    input: &Assessment<'_>,
    added: &[(String, Vec<(String, TracedOutcome)>)],
) -> Vec<BTreeMap<(String, String), TracedOutcome>> {
    let requirements = &input.requirements.requirements;
    let linker = Linker::new(requirements);
    let mut out = vec![BTreeMap::new(); requirements.len()];
    for (control, tests) in added {
        for (test, outcome) in tests {
            for index in linker.links(test) {
                out[index]
                    .entry((control.clone(), test.clone()))
                    .and_modify(|o| *o = worst(*o, *outcome))
                    .or_insert(*outcome);
            }
        }
    }
    for ((component, tool), runs) in input.runs {
        let Some(a) = runs.first.completed() else {
            continue;
        };
        let Some(index) = input
            .plan
            .controls
            .iter()
            .position(|c| c.component == *component && c.tool == Some(*tool))
        else {
            continue;
        };
        let control = format!("C{}", index + 1);
        let b = runs.second.as_ref().and_then(Attempt::completed);
        let passed = std::iter::once(a)
            .chain(b)
            .flat_map(|o| &o.passed_tests)
            .map(|t| (t.clone(), TracedOutcome::Passed));
        let failed = test_anomalies(a, b).into_iter().filter_map(|x| {
            let outcome = if x.confirmation == Confirmation::Reproduced {
                TracedOutcome::Failed
            } else {
                TracedOutcome::Unconfirmed
            };
            failed_name(&x.finding).map(|n| (n.to_owned(), outcome))
        });
        for (test, outcome) in passed.chain(failed) {
            for index in linker.links(&test) {
                out[index]
                    .entry((control.clone(), test.clone()))
                    .and_modify(|o| *o = worst(*o, outcome))
                    .or_insert(outcome);
            }
        }
    }
    out
}

fn requirement(
    r: &Requirement,
    links: BTreeMap<(String, String), TracedOutcome>,
    failures_complete: bool,
) -> RequirementResult {
    let any = |o: TracedOutcome| links.values().any(|x| *x == o);
    let (status, reason) = if r.provenance == Provenance::Inferred {
        (
            ControlStatus::NonVerifie,
            VerdictReason::RequirementNotValidated,
        )
    } else if any(TracedOutcome::Failed) {
        (ControlStatus::NonConforme, VerdictReason::LinkedTestFailed)
    } else if any(TracedOutcome::Unconfirmed) {
        (ControlStatus::NonVerifie, VerdictReason::UnconfirmedAnomaly)
    } else if links.is_empty() {
        (ControlStatus::NonVerifie, VerdictReason::NoLinkedTest)
    } else if !failures_complete {
        // Des échecs peuvent manquer : l'un d'eux pourrait porter cet identifiant.
        (ControlStatus::NonVerifie, VerdictReason::PartialAnalysis)
    } else {
        (ControlStatus::Conforme, VerdictReason::LinkedTestsPassed)
    };
    let unconfirmed = links
        .values()
        .filter(|o| **o == TracedOutcome::Unconfirmed)
        .count();
    // Les échecs d'abord : la liste est bornée.
    let mut traces: Vec<Trace> = links
        .into_iter()
        .map(|((control, test), outcome)| Trace {
            control,
            test,
            outcome,
        })
        .collect();
    traces.sort_by_key(|t| t.outcome == TracedOutcome::Passed);
    traces.truncate(MAX_TRACES);
    RequirementResult {
        id: r.id.clone(),
        text: r.text.clone(),
        document: r.document.clone(),
        document_sha256: r.document_sha256.clone(),
        line: r.line,
        provenance: r.provenance,
        status,
        reason,
        justification: explain(Axis::Functional, reason, count(unconfirmed)),
        risk: match status {
            ControlStatus::NonConforme => Some(Risk::High),
            ControlStatus::NonVerifie => Some(Risk::Medium),
            _ => None,
        },
        traces,
    }
}

fn limits(input: &Assessment<'_>) -> Vec<Limit> {
    let plan = input.plan;
    let mut out = vec![Limit::NotACertification];
    let axes: Vec<Axis> = [
        Axis::Functional,
        Axis::Security,
        Axis::Robustness,
        Axis::Performance,
    ]
    .into_iter()
    .filter(|a| !plan.axes.contains(a))
    .collect();
    if !axes.is_empty() {
        out.push(Limit::AxesNotSelected { axes });
    }
    let components: Vec<ComponentRoot> = plan
        .components
        .iter()
        .filter(|c| !c.selected)
        .map(|c| c.root.clone())
        .collect();
    if !components.is_empty() {
        out.push(Limit::ComponentsNotSelected { components });
    }
    if !plan.supplements.is_empty() {
        out.push(Limit::SupplementaryTestsNotIntegrated);
    } else if plan.axes.contains(&Axis::Functional) {
        out.push(Limit::ExistingTestsOnly);
    }
    // Historique effectivement lu par chaque recherche de secrets aboutie.
    let histories: Vec<Option<HistoryScope>> = input
        .runs
        .iter()
        .filter(|((_, tool), _)| *tool == Tool::Gitleaks)
        .filter_map(|(_, r)| match &r.first {
            Attempt::Observed { observation, .. }
                if observation.outcome == ToolOutcome::Completed =>
            {
                Some(observation.history)
            }
            _ => None,
        })
        .collect();
    if histories.contains(&None) {
        out.push(Limit::SecretHistoryNotScanned);
    }
    if histories.contains(&Some(HistoryScope::Shallow)) {
        out.push(Limit::SecretHistoryShallow);
    }
    if plan.axes.contains(&Axis::Robustness) {
        out.push(Limit::RobustnessRepeatOnly);
    }
    if input.budget.exhausted {
        out.push(Limit::BudgetExhausted);
    }
    for c in &plan.components {
        if c.selected && c.lockfiles.is_empty() {
            out.push(Limit::DependenciesNotLocked {
                component: c.root.clone(),
            });
        }
    }
    for u in &plan.unverified {
        out.push(Limit::TechnologyNotVerified {
            language: u.language,
            files: u.file_count,
        });
    }
    if input.requirements.requirements.is_empty() {
        out.push(Limit::NoRequirement);
    } else if input.runs.keys().any(|(_, t)| *t == Tool::NpmTest) {
        out.push(Limit::TestsNotNamed {
            tool: Tool::NpmTest,
        });
    }
    if input.requirements.ignored > 0 {
        out.push(Limit::RequirementsTruncated {
            ignored: input.requirements.ignored,
        });
    }
    for id in &input.requirements.duplicates {
        out.push(Limit::DuplicateRequirement { id: id.clone() });
    }
    out
}

/// Juge une campagne. Même entrée, même résultat.
#[must_use]
pub fn assess(input: &Assessment<'_>) -> CampaignResult {
    let mut controls: Vec<ControlResult> = input
        .plan
        .controls
        .iter()
        .enumerate()
        .map(|(i, c)| control(i, c, input))
        .collect();
    let mut added = Vec::new();
    for (i, s) in input.plan.supplements.iter().enumerate() {
        let (control, links) = supplement::assess(i, s, input);
        added.push((control.id.clone(), links));
        controls.push(control);
    }
    let failures_complete = input
        .runs
        .iter()
        .chain(input.supplements)
        .filter(|((_, tool), _)| is_test_tool(*tool))
        .all(|(_, runs)| failures_are_known(runs));
    let mut requirements: Vec<RequirementResult> = input
        .requirements
        .requirements
        .iter()
        .zip(traces(input, &added))
        .map(|(r, links)| requirement(r, links, failures_complete))
        .collect();
    let controls_summary = StatusCounts::of(controls.iter().map(|c| c.status));
    let requirements_summary = StatusCounts::of(requirements.iter().map(|r| r.status));
    // Tris stables : à risque égal, l'ordre du plan ou des documents est conservé.
    controls.sort_by_key(|c| std::cmp::Reverse(c.risk));
    requirements.sort_by_key(|r| std::cmp::Reverse(r.risk));
    CampaignResult {
        campaign_id: input.campaign,
        commit_sha: input.plan.commit_sha.clone(),
        plan_sha256: input.plan_sha256.clone(),
        controls_summary,
        requirements_summary,
        controls,
        requirements,
        unverified: input.plan.unverified.clone(),
        limits: limits(input),
        budget: input.budget,
        ai: None,
        comparison: None,
    }
}

#[cfg(test)]
mod tests;
