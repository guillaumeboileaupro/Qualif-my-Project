//! Règles de verdict, sans exécution.

use qmp_contracts::{
    gateway::{SnapshotFile, SnapshotManifest},
    observation::TestCounts,
};
use qmp_domain::{CommitSha, RelativeDocPath};
use uuid::Uuid;

use super::*;
use crate::{
    build_plan,
    requirements::{Specification, extract},
};

fn ok<T, E: std::fmt::Display>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e}"))
}

fn sha256(c: char) -> ArtifactRef {
    ok(ArtifactRef::try_from(c.to_string().repeat(64)))
}

fn plan() -> CampaignPlan {
    let sha = ok(CommitSha::try_from("4".repeat(40)));
    let files = ["pyproject.toml", "legacy/Main.java"]
        .iter()
        .map(|p| SnapshotFile {
            path: ok(RelativeDocPath::try_from((*p).to_owned())),
            executable: false,
            size: 1,
            sha256: sha256('0'),
            git_oid: sha.clone(),
        })
        .collect();
    let manifest = SnapshotManifest {
        commit_sha: sha,
        files,
        rejected: Vec::new(),
    };
    let scope = qmp_contracts::api::CampaignScope::Automatic {};
    ok(build_plan(
        &manifest,
        &scope,
        &qmp_contracts::api::AiRequest::default(),
        None,
    ))
}

fn observation(tool: Tool) -> Observation {
    Observation {
        outcome: ToolOutcome::Completed,
        ..Observation::not_run(tool, NotRunReason::ToolError)
    }
}

fn tests(passed: &[&str], failed: &[&str]) -> Observation {
    Observation {
        tests: Some(TestCounts {
            total: count(passed.len() + failed.len()),
            passed: count(passed.len()),
            failed: count(failed.len()),
            errors: 0,
            skipped: 0,
        }),
        passed_tests: passed.iter().map(|s| (*s).to_owned()).collect(),
        findings: failed
            .iter()
            .map(|t| Finding::TestFailure {
                test: (*t).to_owned(),
                failure: FailureKind::Failure,
                message: "m".to_owned(),
            })
            .collect(),
        findings_total: count(failed.len()),
        ..observation(Tool::Pytest)
    }
}

fn seen(observation: Observation) -> Attempt {
    Attempt::Observed {
        observation,
        duration_ms: 1500,
        evidence: vec![sha256('a'), sha256('b')],
    }
}

fn runs(first: Observation, second: Option<Observation>) -> ToolRuns {
    ToolRuns {
        first: seen(first),
        second: second.map(seen),
    }
}

fn judge(list: Vec<(Tool, ToolRuns)>, specs: &[(Provenance, &str)]) -> CampaignResult {
    judge_with(&plan(), list, None, specs)
}

/// Lot de tests complémentaires `pytest` à la racine.
fn with_batch() -> CampaignPlan {
    let mut p = plan();
    p.supplements.push(qmp_contracts::plan::PlannedSupplement {
        component: ComponentRoot::repository(),
        tool: Tool::Pytest,
        overlay: sha256('e'),
        files: vec![ok(RelativeDocPath::try_from(
            "tests/test_new.py".to_owned(),
        ))],
    });
    p
}

fn judge_with(
    plan: &CampaignPlan,
    list: Vec<(Tool, ToolRuns)>,
    batch: Option<ToolRuns>,
    specs: &[(Provenance, &str)],
) -> CampaignResult {
    let specs: Vec<Specification> = specs
        .iter()
        .enumerate()
        .map(|(i, (provenance, content))| Specification {
            path: ok(RelativeDocPath::try_from(format!("s{i}.md"))),
            sha256: sha256('c'),
            provenance: *provenance,
            content: (*content).to_owned(),
        })
        .collect();
    let runs: Runs = list
        .into_iter()
        .map(|(t, r)| ((ComponentRoot::repository(), t), r))
        .collect();
    let supplements: Runs = batch
        .into_iter()
        .map(|r| ((ComponentRoot::repository(), Tool::Pytest), r))
        .collect();
    assess(&Assessment {
        campaign: CampaignId(Uuid::nil()),
        plan,
        plan_sha256: &sha256('d'),
        runs: &runs,
        supplements: &supplements,
        requirements: &extract(&specs),
        budget: BudgetUse {
            allowed_seconds: 60,
            used_seconds: 1,
            exhausted: false,
        },
    })
}

fn of(r: &CampaignResult, axis: Axis, tool: Tool) -> &ControlResult {
    r.controls
        .iter()
        .find(|c| c.axis == axis && c.tool == Some(tool))
        .unwrap_or_else(|| panic!("{axis:?} {tool:?}"))
}

fn verdict(r: &CampaignResult, axis: Axis, tool: Tool) -> (ControlStatus, VerdictReason) {
    let c = of(r, axis, tool);
    assert!(!c.justification.is_empty());
    (c.status, c.reason)
}

#[test]
fn a_test_failure_is_non_conforming_only_once_reproduced() {
    use ControlStatus::{Conforme, NonConforme, NonVerifie};
    let (good, bad) = (tests(&["t1"], &[]), tests(&["t1"], &["t2"]));
    let other = tests(&["t1"], &["t3"]);
    for (first, second, functional, robustness) in [
        (
            good.clone(),
            Some(good.clone()),
            (Conforme, VerdictReason::NoAnomaly),
            (NonVerifie, VerdictReason::RepeatabilityOnly),
        ),
        (
            bad.clone(),
            Some(bad.clone()),
            (NonConforme, VerdictReason::ReproducedAnomaly),
            (NonVerifie, VerdictReason::RepeatabilityOnly),
        ),
        (
            bad.clone(),
            None,
            (NonVerifie, VerdictReason::UnconfirmedAnomaly),
            (NonVerifie, VerdictReason::BudgetExhausted),
        ),
        (
            bad.clone(),
            Some(good.clone()),
            (NonVerifie, VerdictReason::UnstableResults),
            (NonConforme, VerdictReason::UnstableResults),
        ),
        (
            good.clone(),
            Some(bad.clone()),
            (NonVerifie, VerdictReason::UnstableResults),
            (NonConforme, VerdictReason::UnstableResults),
        ),
        (
            bad.clone(),
            Some(other),
            (NonVerifie, VerdictReason::UnstableResults),
            (NonConforme, VerdictReason::UnstableResults),
        ),
    ] {
        let r = judge(vec![(Tool::Pytest, runs(first, second))], &[]);
        assert_eq!(verdict(&r, Axis::Functional, Tool::Pytest), functional);
        assert_eq!(verdict(&r, Axis::Robustness, Tool::Pytest), robustness);
    }
}

#[test]
fn a_missing_report_is_never_conforming() {
    let cause = NotRunReason::TimedOut;
    let missing = Observation::not_run(Tool::Pytest, cause);
    let r = judge(vec![(Tool::Pytest, runs(missing.clone(), None))], &[]);
    for axis in [Axis::Functional, Axis::Robustness, Axis::Performance] {
        assert_eq!(
            verdict(&r, axis, Tool::Pytest),
            (
                ControlStatus::NonVerifie,
                VerdictReason::ToolNotRun { cause }
            )
        );
    }
    // Outils jamais atteints.
    assert_eq!(
        verdict(&r, Axis::Security, Tool::Bandit),
        (ControlStatus::NonVerifie, VerdictReason::BudgetExhausted)
    );
    assert_eq!(r.controls_summary.conforme, 0);
    // Seconde exécution sans rapport : l'échec reste non confirmé, sans être dit instable.
    let r = judge(
        vec![(Tool::Pytest, runs(tests(&[], &["t"]), Some(missing)))],
        &[],
    );
    assert_eq!(
        verdict(&r, Axis::Functional, Tool::Pytest),
        (ControlStatus::NonVerifie, VerdictReason::UnconfirmedAnomaly)
    );
    // Tous les tests ignorés : rien n'a été vérifié.
    let r = judge(vec![(Tool::Pytest, runs(tests(&[], &[]), None))], &[]);
    assert_eq!(
        verdict(&r, Axis::Functional, Tool::Pytest).0,
        ControlStatus::NonVerifie
    );
}

#[test]
fn security_findings_are_judged_by_their_strength() {
    let vulnerable = Observation {
        dependencies: Some(4),
        findings: vec![Finding::Vulnerability {
            package: "p".to_owned(),
            version: "1".to_owned(),
            id: "X".to_owned(),
            aliases: Vec::new(),
            fix_versions: Vec::new(),
        }],
        findings_total: 1,
        ..observation(Tool::PipAudit)
    };
    let issue = |severity, confidence| Finding::CodeIssue {
        rule: "B1".to_owned(),
        severity,
        confidence,
        path: "a.py".to_owned(),
        line: 1,
        message: "m".to_owned(),
    };
    let flagged = Observation {
        findings: vec![
            issue(Level::Low, Level::High),
            issue(Level::High, Level::High),
        ],
        findings_total: 2,
        ..observation(Tool::Bandit)
    };
    let r = judge(
        vec![
            (Tool::PipAudit, runs(vulnerable, None)),
            (Tool::Bandit, runs(flagged, None)),
        ],
        &[],
    );
    assert_eq!(
        verdict(&r, Axis::Security, Tool::PipAudit),
        (
            ControlStatus::NonConforme,
            VerdictReason::KnownVulnerability
        )
    );
    assert_eq!(
        verdict(&r, Axis::Security, Tool::Bandit),
        (ControlStatus::NonVerifie, VerdictReason::UnconfirmedAnomaly)
    );
    let risks: Vec<Risk> = of(&r, Axis::Security, Tool::Bandit)
        .anomalies
        .iter()
        .map(|a| a.risk)
        .collect();
    assert_eq!(risks, [Risk::High, Risk::Low], "tri par risque");

    for (dependencies, skipped, expected) in [
        (Some(0), 0, ControlStatus::NonApplicable),
        (Some(3), 1, ControlStatus::NonVerifie),
        (Some(3), 0, ControlStatus::Conforme),
    ] {
        let o = Observation {
            dependencies,
            skipped,
            ..observation(Tool::PipAudit)
        };
        let r = judge(vec![(Tool::PipAudit, runs(o, None))], &[]);
        assert_eq!(verdict(&r, Axis::Security, Tool::PipAudit).0, expected);
        // Ce que l'outil n'a pas analysé reste visible (comparaison d'un patch).
        let shown = of(&r, Axis::Security, Tool::PipAudit).not_analysed;
        assert_eq!(shown, (skipped > 0).then_some(skipped));
    }
}

#[test]
fn a_potential_secret_is_a_high_risk_to_confirm_never_a_clean_result() {
    let secret = |path: &str, line, commit: Option<&str>| Finding::Secret {
        rule: "github-pat".to_owned(),
        path: path.to_owned(),
        line,
        commit: commit.map(|c| CommitSha::try_from(c.to_owned()).unwrap_or_else(|e| panic!("{e}"))),
    };
    let scanned = |history| Observation {
        history: Some(history),
        ..observation(Tool::Gitleaks)
    };
    // Un secret supprimé depuis, retrouvé dans l'historique, compte comme les autres.
    let found = Observation {
        findings: vec![
            secret("conf.py", 2, None),
            secret("a.env", 1, Some(&"b".repeat(40))),
        ],
        findings_total: 2,
        ..scanned(HistoryScope::Complete)
    };
    let r = judge(vec![(Tool::Gitleaks, runs(found, None))], &[]);
    assert_eq!(
        verdict(&r, Axis::Security, Tool::Gitleaks),
        (ControlStatus::NonVerifie, VerdictReason::UnconfirmedAnomaly)
    );
    let c = of(&r, Axis::Security, Tool::Gitleaks);
    assert_eq!(c.anomalies_total, 2);
    assert!(
        c.anomalies
            .iter()
            .all(|a| a.risk == Risk::High && a.confirmation == Confirmation::Unconfirmed)
    );
    for limit in [
        Limit::NoSecretScan,
        Limit::SecretHistoryNotScanned,
        Limit::SecretHistoryShallow,
    ] {
        assert!(!r.limits.contains(&limit), "{limit:?}");
    }

    let clean = judge(
        vec![(Tool::Gitleaks, runs(scanned(HistoryScope::Complete), None))],
        &[],
    );
    assert_eq!(
        verdict(&clean, Axis::Security, Tool::Gitleaks),
        (ControlStatus::Conforme, VerdictReason::NoAnomaly)
    );
    // Historique superficiel ou non lu : déclaré, jamais tu.
    let shallow = judge(
        vec![(Tool::Gitleaks, runs(scanned(HistoryScope::Shallow), None))],
        &[],
    );
    assert!(shallow.limits.contains(&Limit::SecretHistoryShallow));
    assert!(!shallow.limits.contains(&Limit::SecretHistoryNotScanned));
    let unread = judge(
        vec![(Tool::Gitleaks, runs(observation(Tool::Gitleaks), None))],
        &[],
    );
    assert!(unread.limits.contains(&Limit::SecretHistoryNotScanned));
    // Outil non exécuté : jamais « aucun secret ».
    let failed = Observation::not_run(Tool::Gitleaks, NotRunReason::InvalidOutput);
    let r = judge(vec![(Tool::Gitleaks, runs(failed, None))], &[]);
    assert_eq!(
        verdict(&r, Axis::Security, Tool::Gitleaks).0,
        ControlStatus::NonVerifie
    );
}

#[test]
fn performance_gives_measures_without_verdict() {
    let o = tests(&["t"], &[]);
    let r = judge(vec![(Tool::Pytest, runs(o.clone(), Some(o)))], &[]);
    let c = of(&r, Axis::Performance, Tool::Pytest);
    assert_eq!(
        (c.status, c.reason),
        (
            ControlStatus::NonVerifie,
            VerdictReason::NoValidatedThreshold
        )
    );
    assert_eq!(c.measures.len(), 2);
    assert_eq!(c.measures[0].duration_ms, 1500);
}

#[test]
fn requirements_need_their_own_passing_tests() {
    let spec = "F01 : a\nF02 : b\nF03 : c\nF04 : d\n";
    let status = |r: &CampaignResult, id: &str| {
        r.requirements
            .iter()
            .find(|x| x.id == id)
            .map(|x| (x.status, x.reason))
    };
    let a = tests(&["test_f01", "test_f02_a"], &["test_f02_b", "test_f04"]);
    let b = tests(&["test_f01", "test_f02_a", "test_f04"], &["test_f02_b"]);
    let list = || vec![(Tool::Pytest, runs(a.clone(), Some(b.clone())))];
    let r = judge(list(), &[(Provenance::Documented, spec)]);
    assert_eq!(
        status(&r, "F01"),
        Some((ControlStatus::Conforme, VerdictReason::LinkedTestsPassed))
    );
    assert_eq!(
        status(&r, "F02"),
        Some((ControlStatus::NonConforme, VerdictReason::LinkedTestFailed))
    );
    // Suite globalement exécutée, mais aucun test ne porte F03.
    assert_eq!(
        status(&r, "F03"),
        Some((ControlStatus::NonVerifie, VerdictReason::NoLinkedTest))
    );
    assert_eq!(
        status(&r, "F04"),
        Some((ControlStatus::NonVerifie, VerdictReason::UnconfirmedAnomaly))
    );
    // Inférée et non validée : jamais vérifiée, même avec un test qui réussit (F09).
    let r = judge(list(), &[(Provenance::Inferred, spec)]);
    assert!(r.requirements.iter().all(|x| {
        (x.status, x.reason)
            == (
                ControlStatus::NonVerifie,
                VerdictReason::RequirementNotValidated,
            )
    }));
}

#[test]
fn a_requirement_is_not_conforming_when_failures_may_be_hidden() {
    let spec = [(Provenance::Validated, "F01 : a\n")];
    let good = tests(&["test_f01"], &[]);
    // Plus d'échecs que de constats listés.
    let mut truncated = tests(&["test_f01"], &["x"]);
    truncated.findings_total = 300;
    // Binaire de test interrompu : échec sans nom.
    let mut crashed = tests(&["test_f01"], &["cargo test"]);
    crashed.tool = Tool::CargoTest;
    for list in [
        vec![(Tool::Pytest, runs(truncated, None))],
        vec![
            (Tool::Pytest, runs(good.clone(), None)),
            (Tool::CargoTest, runs(crashed, None)),
        ],
        vec![
            (Tool::Pytest, runs(good.clone(), None)),
            (
                Tool::CargoTest,
                runs(
                    Observation::not_run(Tool::CargoTest, NotRunReason::BuildFailed),
                    None,
                ),
            ),
        ],
    ] {
        let r = judge(list, &spec);
        assert_eq!(
            (r.requirements[0].status, r.requirements[0].reason),
            (ControlStatus::NonVerifie, VerdictReason::PartialAnalysis)
        );
    }
    let r = judge(vec![(Tool::Pytest, runs(good, None))], &spec);
    assert_eq!(r.requirements[0].status, ControlStatus::Conforme);
}

#[test]
fn limits_are_always_published() {
    let r = judge(Vec::new(), &[]);
    for limit in [
        Limit::NotACertification,
        Limit::ExistingTestsOnly,
        Limit::RobustnessRepeatOnly,
        Limit::NoRequirement,
        Limit::DependenciesNotLocked {
            component: ComponentRoot::repository(),
        },
    ] {
        assert!(r.limits.contains(&limit), "{limit:?}");
    }
    assert!(
        r.limits
            .iter()
            .any(|l| matches!(l, Limit::TechnologyNotVerified { files: 1, .. }))
    );
}

fn batch_control(r: &CampaignResult) -> &ControlResult {
    r.controls
        .iter()
        .find(|c| c.id == "S1")
        .unwrap_or_else(|| panic!("controle S1 absent"))
}

/// Nom pytest d'un test existant ou du lot (`tests/test_new.py`).
fn old(name: &str) -> String {
    format!("tests.test_old::{name}")
}

fn new(name: &str) -> String {
    format!("tests.test_new::{name}")
}

fn named(passed: &[String], failed: &[String]) -> Observation {
    let p: Vec<&str> = passed.iter().map(String::as_str).collect();
    let f: Vec<&str> = failed.iter().map(String::as_str).collect();
    tests(&p, &f)
}

#[test]
fn a_batch_is_judged_on_the_tests_of_its_files_only() {
    let spec = "F01 : a\nF02 : b\nF03 : c\nF04 : d\n";
    let status = |r: &CampaignResult, id: &str| {
        r.requirements
            .iter()
            .find(|x| x.id == id)
            .map(|x| (x.status, x.reason))
    };
    // Suite existante : F02 échoue de façon reproductible.
    let base = named(&[old("test_f01")], &[old("test_f02")]);
    let list = || vec![(Tool::Pytest, runs(base.clone(), Some(base.clone())))];
    // Avec le lot : F03 réussit, F04 échoue deux fois ; l'échec de F02 n'est pas imputé au lot.
    let with = named(
        &[old("test_f01"), new("test_f03")],
        &[old("test_f02"), new("test_f04")],
    );
    let r = judge_with(
        &with_batch(),
        list(),
        Some(runs(with.clone(), Some(with))),
        &[(Provenance::Documented, spec)],
    );
    let s = batch_control(&r);
    assert_eq!(
        (s.status, s.reason),
        (ControlStatus::NonConforme, VerdictReason::ReproducedAnomaly)
    );
    let failed: Vec<Option<&str>> = s
        .anomalies
        .iter()
        .map(|a| failed_name(&a.finding))
        .collect();
    assert_eq!(failed, [Some(new("test_f04").as_str())]);
    assert_eq!(s.supplement, Some(sha256('e')));
    let t = s.tests.unwrap_or_else(|| panic!("comptes absents"));
    assert_eq!((t.total, t.passed, t.failed), (2, 1, 1));
    // Le contrôle de la suite existante est inchangé.
    assert_eq!(
        verdict(&r, Axis::Functional, Tool::Pytest),
        (ControlStatus::NonConforme, VerdictReason::ReproducedAnomaly)
    );
    // Traçabilité : F03 et F04 sont reliés au lot.
    assert_eq!(
        status(&r, "F03"),
        Some((ControlStatus::Conforme, VerdictReason::LinkedTestsPassed))
    );
    assert_eq!(
        status(&r, "F04"),
        Some((ControlStatus::NonConforme, VerdictReason::LinkedTestFailed))
    );
    let f03 = r.requirements.iter().find(|x| x.id == "F03");
    assert!(f03.is_some_and(|x| x.traces.iter().all(|t| t.control == "S1")));
    // Un test existant n'est jamais attribué au lot.
    let f01 = r.requirements.iter().find(|x| x.id == "F01");
    assert!(
        f01.is_some_and(|x| !x.traces.is_empty() && x.traces.iter().all(|t| t.control != "S1"))
    );
    assert!(r.limits.contains(&Limit::SupplementaryTestsNotIntegrated));
    assert!(!r.limits.contains(&Limit::ExistingTestsOnly));
    assert_eq!(r.controls_summary.non_conforme, 2);
}

#[test]
fn a_batch_that_breaks_existing_tests_is_not_blamed_for_them() {
    // F01 réussit sans le lot, échoue deux fois avec : la suite est perturbée par le lot.
    let base = named(&[old("test_f01")], &[]);
    let with = named(&[new("test_f05")], &[old("test_f01")]);
    let r = judge_with(
        &with_batch(),
        vec![(Tool::Pytest, runs(base.clone(), Some(base)))],
        Some(runs(with.clone(), Some(with))),
        &[(Provenance::Documented, "F01 : a\n")],
    );
    let s = batch_control(&r);
    assert_eq!(
        (s.status, s.reason),
        (ControlStatus::NonVerifie, VerdictReason::PartialAnalysis)
    );
    assert!(s.anomalies.is_empty(), "{:?}", s.anomalies);
    let f01 = r.requirements.iter().find(|x| x.id == "F01");
    assert!(f01.is_some_and(|x| x.traces.iter().all(|t| t.control != "S1")));
    // Module existant dont le nom prolonge celui du lot : il n'en fait pas partie.
    let near = "tests.test_newer::test_f06".to_owned();
    let base = named(std::slice::from_ref(&near), &[]);
    let with = named(&[new("test_f05")], &[near]);
    let r = judge_with(
        &with_batch(),
        vec![(Tool::Pytest, runs(base.clone(), Some(base)))],
        Some(runs(with.clone(), Some(with))),
        &[],
    );
    assert!(batch_control(&r).anomalies.is_empty());
    assert_eq!(batch_control(&r).reason, VerdictReason::PartialAnalysis);
}

#[test]
fn a_batch_without_reference_run_or_executed_test_is_not_verified() {
    let base = named(&[old("test_f01")], &[]);
    let same = || runs(base.clone(), None);
    let p = with_batch();
    // Rien de collecté : même suite avec ou sans le lot.
    let r = judge_with(&p, vec![(Tool::Pytest, same())], Some(same()), &[]);
    assert_eq!(
        (batch_control(&r).status, batch_control(&r).reason),
        (
            ControlStatus::NonVerifie,
            VerdictReason::NoSupplementaryTest
        )
    );
    // Tests ajoutés tous ignorés : collectés, jamais exécutés.
    let mut skipped = base.clone();
    skipped.tests = skipped.tests.map(|t| TestCounts {
        total: t.total + 2,
        skipped: t.skipped + 2,
        ..t
    });
    let r = judge_with(
        &p,
        vec![(Tool::Pytest, same())],
        Some(runs(skipped, None)),
        &[],
    );
    assert_eq!(
        (batch_control(&r).status, batch_control(&r).reason),
        (
            ControlStatus::NonVerifie,
            VerdictReason::ToolNotRun {
                cause: NotRunReason::NoTests
            }
        )
    );
    // Sans exécution de référence.
    let r = judge_with(&p, Vec::new(), Some(same()), &[]);
    assert_eq!(batch_control(&r).reason, VerdictReason::PartialAnalysis);
    // Lot jamais exécuté.
    let r = judge_with(&p, vec![(Tool::Pytest, same())], None, &[]);
    assert_eq!(batch_control(&r).reason, VerdictReason::BudgetExhausted);
    // Tous les tests ajoutés réussissent.
    let ok_batch = named(&[old("test_f01"), new("test_f09")], &[]);
    let r = judge_with(
        &p,
        vec![(Tool::Pytest, same())],
        Some(runs(ok_batch, None)),
        &[],
    );
    let s = batch_control(&r);
    assert_eq!(
        (s.status, s.reason),
        (ControlStatus::Conforme, VerdictReason::NoAnomaly)
    );
    assert!(s.justification.contains("1 test"), "{}", s.justification);
    // Échec ajouté non reproduit : à examiner.
    let flaky = named(&[old("test_f01")], &[new("test_f09")]);
    let fixed = named(&[old("test_f01"), new("test_f09")], &[]);
    let r = judge_with(
        &p,
        vec![(Tool::Pytest, same())],
        Some(runs(flaky, Some(fixed))),
        &[],
    );
    assert_eq!(batch_control(&r).status, ControlStatus::NonVerifie);
}
