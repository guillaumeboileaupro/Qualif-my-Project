//! Verdict d'un lot de tests complémentaires (T12) : seuls les tests ajoutés sont jugés.
//!
//! L'outil exécute toute la suite, lot compris. Les tests ajoutés sont ceux de cette exécution
//! absents de l'exécution sans le lot (même composant, même outil) : un échec déjà connu de la
//! suite existante n'est jamais imputé au lot. Les comptes de tests sont des différences.

use std::{collections::BTreeSet, iter::once};

use qmp_contracts::{
    observation::{FailureKind, Finding, TestCounts},
    plan::PlannedSupplement,
    result::{Anomaly, Confirmation, ControlResult, Risk, TracedOutcome, VerdictReason},
};
use qmp_domain::{Axis, ControlStatus};

use super::{
    Assessment, Attempt, ToolRuns, Verdict, count, explain, failed_name, failures_are_known,
    same_results, test_anomalies,
};

/// Tests ajoutés par un lot.
struct Added {
    verdict: Verdict,
    tests: Option<TestCounts>,
    /// Tests ajoutés réussis (nommés par un identifiant, liste bornée de l'outil).
    passed: BTreeSet<String>,
}

fn failures_of(anomalies: &[Anomaly], kind: FailureKind) -> u32 {
    count(
        anomalies
            .iter()
            .filter(
                |x| matches!(&x.finding, Finding::TestFailure { failure, .. } if *failure == kind),
            )
            .count(),
    )
}

fn added(base: Option<&ToolRuns>, runs: &ToolRuns) -> Added {
    let missing = |reason| Added {
        verdict: Verdict::not_verified(reason),
        tests: None,
        passed: BTreeSet::new(),
    };
    let Some(a) = runs.first.completed() else {
        return missing(runs.first.missing());
    };
    // Sans exécution de référence, rien ne distingue les tests ajoutés.
    let Some((base, base_a)) = base.and_then(|r| r.first.completed().map(|a| (r, a))) else {
        return missing(VerdictReason::PartialAnalysis);
    };
    let base_b = base.second.as_ref().and_then(Attempt::completed);
    let b = runs.second.as_ref().and_then(Attempt::completed);
    let known_failed: BTreeSet<&str> = once(base_a)
        .chain(base_b)
        .flat_map(|o| o.findings.iter().filter_map(failed_name))
        .collect();
    let known_passed: BTreeSet<&str> = once(base_a)
        .chain(base_b)
        .flat_map(|o| o.passed_tests.iter().map(String::as_str))
        .collect();
    let anomalies: Vec<Anomaly> = test_anomalies(a, b)
        .into_iter()
        .filter(|x| failed_name(&x.finding).is_some_and(|n| !known_failed.contains(n)))
        .collect();
    let passed: BTreeSet<String> = once(a)
        .chain(b)
        .flat_map(|o| &o.passed_tests)
        .filter(|t| !known_passed.contains(t.as_str()) && !known_failed.contains(t.as_str()))
        .cloned()
        .collect();
    let tests = a.tests.zip(base_a.tests).map(|(with, without)| {
        let total = with.total.saturating_sub(without.total);
        let failed = failures_of(&anomalies, FailureKind::Failure);
        let errors = failures_of(&anomalies, FailureKind::Error);
        let skipped = with.skipped.saturating_sub(without.skipped);
        TestCounts {
            total,
            passed: total.saturating_sub(failed + errors + skipped),
            failed,
            errors,
            skipped,
        }
    });
    let known = failures_are_known(runs) && failures_are_known(base);
    let reproduced = anomalies
        .iter()
        .any(|x| x.confirmation == Confirmation::Reproduced);
    let (status, reason) = if reproduced {
        (ControlStatus::NonConforme, VerdictReason::ReproducedAnomaly)
    } else if b.is_some_and(|b| !same_results(a, b)) {
        (ControlStatus::NonVerifie, VerdictReason::UnstableResults)
    } else if !anomalies.is_empty() {
        (ControlStatus::NonVerifie, VerdictReason::UnconfirmedAnomaly)
    } else if !known {
        (ControlStatus::NonVerifie, VerdictReason::PartialAnalysis)
    } else {
        match tests {
            Some(t) if t.total == 0 => (
                ControlStatus::NonVerifie,
                VerdictReason::NoSupplementaryTest,
            ),
            Some(_) => (ControlStatus::Conforme, VerdictReason::NoAnomaly),
            None => (ControlStatus::NonVerifie, VerdictReason::PartialAnalysis),
        }
    };
    let total = count(anomalies.len());
    Added {
        verdict: Verdict {
            status,
            reason,
            anomalies,
            total,
        },
        tests,
        passed,
    }
}

/// Contrôle `S<n>` d'un lot, et les liens de ses tests ajoutés (nom, issue).
pub(super) fn assess(
    index: usize,
    s: &PlannedSupplement,
    input: &Assessment<'_>,
) -> (ControlResult, Vec<(String, TracedOutcome)>) {
    let key = (s.component.clone(), s.tool);
    let runs = input.supplements.get(&key);
    let base = input.runs.get(&key);
    let mut out = runs.map_or_else(
        // Lot prévu sans trace d'exécution : jamais atteint.
        || Added {
            verdict: Verdict::not_verified(VerdictReason::BudgetExhausted),
            tests: None,
            passed: BTreeSet::new(),
        },
        |r| added(base, r),
    );
    out.verdict
        .anomalies
        .sort_by_key(|a| std::cmp::Reverse(a.risk));
    let mut links: Vec<(String, TracedOutcome)> = out
        .passed
        .iter()
        .map(|t| (t.clone(), TracedOutcome::Passed))
        .collect();
    links.extend(out.verdict.anomalies.iter().filter_map(|x| {
        let outcome = if x.confirmation == Confirmation::Reproduced {
            TracedOutcome::Failed
        } else {
            TracedOutcome::Unconfirmed
        };
        failed_name(&x.finding).map(|n| (n.to_owned(), outcome))
    }));
    let risk = out
        .verdict
        .anomalies
        .iter()
        .map(|a| a.risk)
        .max()
        .or(match out.verdict.status {
            ControlStatus::NonConforme | ControlStatus::NonVerifie => Some(Risk::Medium),
            _ => None,
        });
    let mut evidence = Vec::new();
    for e in runs
        .into_iter()
        .flat_map(|r| once(&r.first).chain(&r.second))
        .flat_map(Attempt::evidence)
    {
        if !evidence.contains(e) {
            evidence.push(e.clone());
        }
    }
    let justification = match out.verdict.reason {
        VerdictReason::NoAnomaly => format!(
            "Les {} test(s) ajouté(s) par le lot réussissent. Ils ne sont pas intégrés au dépôt.",
            out.tests.map_or(0, |t| t.total)
        ),
        reason => explain(Axis::Functional, reason, out.verdict.total),
    };
    let control = ControlResult {
        id: format!("S{}", index + 1),
        component: s.component.clone(),
        axis: Axis::Functional,
        tool: Some(s.tool),
        tool_version: input
            .plan
            .tools
            .iter()
            .find(|t| t.tool == s.tool)
            .and_then(|t| t.version.clone()),
        status: out.verdict.status,
        reason: out.verdict.reason,
        justification,
        risk,
        tests: out.tests,
        coverage: None,
        dependencies: None,
        measures: Vec::new(),
        anomalies: out.verdict.anomalies,
        anomalies_total: out.verdict.total,
        evidence,
        supplement: Some(s.overlay.clone()),
    };
    (control, links)
}
