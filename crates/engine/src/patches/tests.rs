//! Validation d'un patch et comparaison avant / après.

use qmp_contracts::{
    api::{AiRequest, CampaignScope},
    gateway::SnapshotFile,
    observation::{FailureKind, Finding, TestCounts},
    plan::{ComponentRoot, PlannedSupplement, Tool},
    result::{
        Anomaly, BudgetUse, Confirmation, RequirementResult, Risk, StatusCounts, VerdictReason,
    },
};
use qmp_domain::{CommitSha, Provenance, RelativeDocPath};
use uuid::Uuid;

use super::*;
use crate::build_plan;

const SHA: &str = "460bbbb847ee2fdaa06fdfce7432c12e6a270383";

fn ok<T, E: std::fmt::Display>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e}"))
}

fn path(p: &str) -> RelativeDocPath {
    ok(RelativeDocPath::try_from(p.to_owned()))
}

/// Instantané : `calc.py` contient « old ».
fn manifest() -> SnapshotManifest {
    let sha = ok(CommitSha::try_from(SHA.to_owned()));
    let files = [
        ("pyproject.toml", "x"),
        ("calc.py", "old"),
        ("tests/test_calc.py", "t"),
        ("pkg/mod.py", "m"),
    ];
    SnapshotManifest {
        commit_sha: sha.clone(),
        files: files
            .iter()
            .map(|(p, c)| SnapshotFile {
                path: path(p),
                executable: false,
                size: 1,
                sha256: ok(ArtifactRef::try_from(hex(c.as_bytes()))),
                git_oid: sha.clone(),
            })
            .collect(),
        rejected: Vec::new(),
    }
}

fn plan(m: &SnapshotManifest) -> CampaignPlan {
    let mut p = ok(build_plan(
        m,
        &CampaignScope::Automatic {},
        &AiRequest::default(),
        None,
    ));
    p.supplements.push(PlannedSupplement {
        component: ComponentRoot::repository(),
        tool: Tool::Pytest,
        overlay: ok(ArtifactRef::try_from("e".repeat(64))),
        files: vec![path("extra/test_new.py")],
    });
    p
}

fn files(list: &[(&str, &str)]) -> Vec<OverlayFile> {
    list.iter()
        .map(|(p, c)| OverlayFile {
            path: path(p),
            content: (*c).to_owned(),
        })
        .collect()
}

fn base() -> CampaignId {
    CampaignId(Uuid::nil())
}

#[test]
fn a_patch_replaces_or_adds_source_files_and_is_canonical() {
    let m = manifest();
    let p = plan(&m);
    let v = ok(validate(
        base(),
        &p,
        &m,
        &files(&[("calc.py", "new"), ("helpers.py", "h")]),
        0,
    ));
    let paths: Vec<&str> = v.planned.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["calc.py", "helpers.py"]);
    assert_eq!(
        v.planned.files[0]
            .base_sha256
            .as_ref()
            .map(ArtifactRef::as_str),
        Some(hex(b"old").as_str())
    );
    assert_eq!(v.planned.files[1].base_sha256, None);
    assert_eq!(v.planned.overlay, ok(digest(&v.bytes)));
    let again = ok(validate(
        base(),
        &p,
        &m,
        &files(&[("helpers.py", "h"), ("calc.py", "new")]),
        0,
    ));
    assert_eq!(again, v);
}

#[test]
fn a_patch_never_touches_tests_or_conflicts() {
    let m = manifest();
    let p = plan(&m);
    let refused = |list: &[(&str, &str)]| validate(base(), &p, &m, &files(list), 0).err();
    for test in [
        "tests/test_calc.py",
        "tests/helpers.py",
        "test_x.py",
        "pkg/mod_test.py",
        "conftest.py",
        "web/app.test.ts",
        "web/__tests__/a.js",
        "src/lib_test.rs",
    ] {
        assert_eq!(
            refused(&[(test, "x")]),
            Some(PatchError::TestFile(test.to_owned())),
            "{test}"
        );
    }
    assert_eq!(
        refused(&[("calc.py", "old")]),
        Some(PatchError::Unchanged("calc.py".to_owned()))
    );
    for conflict in ["calc.py/x.py", "pkg", "extra/test_new.py/x", "extra"] {
        assert!(
            matches!(
                refused(&[(conflict, "x")]),
                Some(PatchError::Conflict(_) | PatchError::TestFile(_))
            ),
            "{conflict}"
        );
    }
    assert_eq!(
        refused(&[("pkg", "x")]),
        Some(PatchError::Conflict("pkg".to_owned()))
    );
    assert_eq!(
        refused(&[("extra", "x")]),
        Some(PatchError::Conflict("extra".to_owned()))
    );
    assert_eq!(
        refused(&[("a.py", "1"), ("a.py", "2")]),
        Some(PatchError::Duplicate("a.py".to_owned()))
    );
    assert_eq!(refused(&[]), Some(PatchError::TooLarge));
    // Le patch et le plus grand lot doivent tenir ensemble dans une étape.
    assert_eq!(
        validate(
            base(),
            &p,
            &m,
            &files(&[("calc.py", "new")]),
            MAX_OVERLAY_BYTES
        )
        .err(),
        Some(PatchError::TooLarge)
    );
}

fn control(
    id: &str,
    status: ControlStatus,
    tests: Option<(u32, u32)>,
    failed: &[&str],
) -> ControlResult {
    ControlResult {
        id: id.to_owned(),
        component: ComponentRoot::repository(),
        axis: Axis::Functional,
        tool: Some(Tool::Pytest),
        tool_version: None,
        status,
        reason: VerdictReason::NoAnomaly,
        justification: "j".to_owned(),
        risk: None,
        tests: tests.map(|(total, skipped)| TestCounts {
            total,
            passed: total - skipped,
            failed: 0,
            errors: 0,
            skipped,
        }),
        coverage: None,
        dependencies: None,
        measures: Vec::new(),
        anomalies: failed
            .iter()
            .map(|t| Anomaly {
                finding: Finding::TestFailure {
                    test: (*t).to_owned(),
                    failure: FailureKind::Failure,
                    message: "m".to_owned(),
                },
                risk: Risk::High,
                confirmation: Confirmation::Reproduced,
            })
            .collect(),
        anomalies_total: u32::try_from(failed.len()).unwrap_or(0),
        not_analysed: None,
        evidence: Vec::new(),
        supplement: None,
    }
}

fn requirement(id: &str, status: ControlStatus) -> RequirementResult {
    RequirementResult {
        id: id.to_owned(),
        text: "t".to_owned(),
        document: path("SPEC.md"),
        document_sha256: ok(ArtifactRef::try_from("c".repeat(64))),
        line: 1,
        provenance: Provenance::Documented,
        status,
        reason: VerdictReason::NoLinkedTest,
        justification: "j".to_owned(),
        risk: None,
        traces: Vec::new(),
    }
}

fn result(controls: Vec<ControlResult>, requirements: Vec<RequirementResult>) -> CampaignResult {
    CampaignResult {
        campaign_id: CampaignId(Uuid::new_v4()),
        commit_sha: ok(CommitSha::try_from(SHA.to_owned())),
        plan_sha256: ok(ArtifactRef::try_from("d".repeat(64))),
        controls_summary: StatusCounts::of(controls.iter().map(|c| c.status)),
        requirements_summary: StatusCounts::of(requirements.iter().map(|r| r.status)),
        controls,
        requirements,
        unverified: Vec::new(),
        limits: Vec::new(),
        budget: BudgetUse {
            allowed_seconds: 1,
            used_seconds: 1,
            exhausted: false,
        },
        ai: None,
        comparison: None,
    }
}

use ControlStatus::{Conforme, NonConforme, NonVerifie};

#[test]
fn a_fix_is_an_improvement_and_a_new_failure_a_regression() {
    let before = result(
        vec![control("C1", NonConforme, Some((3, 0)), &["t::f02"])],
        vec![requirement("F02", NonConforme)],
    );
    let fixed = result(
        vec![control("C1", Conforme, Some((3, 0)), &[])],
        vec![requirement("F02", Conforme)],
    );
    let c = compare(base(), &before, &fixed);
    assert_eq!(c.outcome, PatchOutcome::Improves);
    assert_eq!(
        c.fixed,
        [TestChange {
            control: "C1".to_owned(),
            test: "t::f02".to_owned()
        }]
    );
    assert_eq!(c.controls[0].after, Conforme);
    assert_eq!(c.requirements[0].before, NonConforme);
    // Corrige F02 mais casse F01.
    let mixed = result(
        vec![control("C1", NonConforme, Some((3, 0)), &["t::f01"])],
        vec![requirement("F02", Conforme)],
    );
    let c = compare(base(), &before, &mixed);
    assert_eq!(c.outcome, PatchOutcome::Regresses);
    assert_eq!(c.regressions.len(), 1);
    // Rien ne change.
    assert_eq!(
        compare(base(), &before, &before).outcome,
        PatchOutcome::NoChange
    );
    // Statut qui se dégrade sans échec nommé.
    let worse = result(
        vec![control("C1", NonConforme, Some((3, 0)), &["t::f02"])],
        vec![
            requirement("F02", NonConforme),
            requirement("F09", NonVerifie),
        ],
    );
    let base_ok = result(
        vec![control("C1", NonConforme, Some((3, 0)), &["t::f02"])],
        vec![
            requirement("F02", NonConforme),
            requirement("F09", Conforme),
        ],
    );
    assert_eq!(
        compare(base(), &base_ok, &worse).outcome,
        PatchOutcome::Regresses
    );
}

#[test]
fn fewer_or_skipped_tests_weaken_whatever_the_statuses() {
    let before = result(
        vec![control("C1", NonConforme, Some((3, 0)), &["t::f02"])],
        Vec::new(),
    );
    // Le test en échec disparaît : moins de tests.
    let removed = result(vec![control("C1", Conforme, Some((2, 0)), &[])], Vec::new());
    let c = compare(base(), &before, &removed);
    assert_eq!(c.outcome, PatchOutcome::Weakens);
    assert_eq!(
        c.weakened,
        [Weakening::TestsRemoved {
            control: "C1".to_owned(),
            before: 3,
            after: 2
        }]
    );
    // Le test en échec est ignoré.
    let skipped = result(vec![control("C1", Conforme, Some((3, 1)), &[])], Vec::new());
    assert_eq!(
        compare(base(), &before, &skipped).outcome,
        PatchOutcome::Weakens
    );
    // Comptes devenus indisponibles : rien ne prouve qu'aucun test n'a disparu.
    let blind = result(vec![control("C1", Conforme, None, &[])], Vec::new());
    let c = compare(base(), &before, &blind);
    assert_eq!(c.outcome, PatchOutcome::Unverified);
    assert_eq!(
        c.weakened,
        [Weakening::NotCheckable {
            control: "C1".to_owned()
        }]
    );
    // Outil jamais exécuté, avant comme après : rien à comparer.
    let none = result(vec![control("C1", NonVerifie, None, &[])], Vec::new());
    assert_eq!(
        compare(base(), &none, &none).outcome,
        PatchOutcome::NoChange
    );
}

#[test]
fn a_reduced_scope_never_proves_a_patch() {
    let before = result(
        vec![
            control("C1", NonConforme, Some((3, 0)), &["t::f02"]),
            security(NonConforme, 1),
        ],
        vec![
            requirement("F02", NonConforme),
            requirement("F03", Conforme),
        ],
    );
    let after = result(
        vec![control("C1", Conforme, Some((3, 0)), &[])],
        vec![requirement("F02", Conforme)],
    );
    let c = compare(base(), &before, &after);
    assert_eq!(c.outcome, PatchOutcome::Unverified);
    let missing = |id: &str| Weakening::NotCheckable {
        control: id.to_owned(),
    };
    assert_eq!(c.weakened, [missing("C2"), missing("F03")]);
}

/// Contrôle de sécurité `C2` (Bandit) avec `total` anomalies.
fn security(status: ControlStatus, total: u32) -> ControlResult {
    let mut c = control("C2", status, None, &[]);
    c.axis = Axis::Security;
    c.tool = Some(Tool::Bandit);
    c.anomalies_total = total;
    c
}

#[test]
fn other_anomalies_count_and_an_unverified_failure_is_not_a_fix() {
    let run = |before: ControlResult, after: ControlResult| {
        compare(
            base(),
            &result(vec![before], Vec::new()),
            &result(vec![after], Vec::new()),
        )
    };
    let c = run(security(NonConforme, 1), security(NonConforme, 2));
    assert_eq!(c.outcome, PatchOutcome::Regresses);
    assert_eq!(
        c.anomalies,
        [AnomalyChange {
            control: "C2".to_owned(),
            before: 1,
            after: 2
        }]
    );
    let fewer = run(security(NonConforme, 2), security(NonConforme, 1));
    assert_eq!(fewer.outcome, PatchOutcome::Improves);
    // Analyse en panne : l'anomalie n'est pas corrigée.
    let lost = run(security(NonConforme, 1), security(NonVerifie, 0));
    assert_eq!(lost.outcome, PatchOutcome::Unverified);
    // De même pour des tests (analyse partielle) et pour une exigence.
    let partial = run(
        control("C1", NonConforme, Some((3, 0)), &["t::f02"]),
        control("C1", NonVerifie, Some((3, 0)), &[]),
    );
    assert_eq!(partial.outcome, PatchOutcome::Unverified);
    let untested = compare(
        base(),
        &result(Vec::new(), vec![requirement("F02", NonConforme)]),
        &result(Vec::new(), vec![requirement("F02", NonVerifie)]),
    );
    assert_eq!(untested.outcome, PatchOutcome::Unverified);
}

#[test]
fn a_lost_or_partial_analysis_is_never_an_improvement() {
    // Bandit seul : signalement non confirmé, donc `non_verifie` avant comme après.
    let bandit = |reason: VerdictReason, total: u32, not_analysed: Option<u32>| {
        let mut c = security(NonVerifie, total);
        c.reason = reason;
        c.not_analysed = not_analysed;
        result(vec![c], Vec::new())
    };
    let found = VerdictReason::UnconfirmedAnomaly;
    let outcome = |b: &CampaignResult, a: &CampaignResult| compare(base(), b, a).outcome;
    let before = bandit(found, 2, None);
    for lost in [
        bandit(VerdictReason::PartialAnalysis, 0, Some(1)),
        bandit(VerdictReason::BudgetExhausted, 0, None),
        // Anomalies restantes, mais un fichier n'est plus analysé.
        bandit(found, 2, Some(1)),
    ] {
        assert_eq!(outcome(&before, &lost), PatchOutcome::Unverified);
    }
    // Déjà partielle avant : la baisse peut venir d'un autre fichier non analysé.
    assert_eq!(
        outcome(&bandit(found, 2, Some(1)), &bandit(found, 1, Some(1))),
        PatchOutcome::Unverified
    );
    assert_eq!(
        outcome(&before, &bandit(found, 1, None)),
        PatchOutcome::Improves
    );
}

#[test]
fn failures_beyond_the_named_list_are_not_ignored() {
    let tests = |names: &[&str], failed: u32, total: u32| {
        let mut c = control("C1", NonConforme, Some((300, 0)), names);
        c.tests = c.tests.map(|t| TestCounts { failed, ..t });
        c.anomalies_total = total;
        result(vec![c], Vec::new())
    };
    let outcome = |b: &CampaignResult, a: &CampaignResult| compare(base(), b, a).outcome;
    // Listes tronquées identiques : un échec a pu en remplacer un autre.
    assert_eq!(
        outcome(&tests(&["a"], 201, 201), &tests(&["a"], 201, 201)),
        PatchOutcome::Unverified
    );
    // Tronquée avant : `b` n'est peut-être pas nouveau.
    assert_eq!(
        outcome(&tests(&["a"], 2, 2), &tests(&["b"], 1, 1)),
        PatchOutcome::Unverified
    );
    // Tronquée avant, complète après sans nom nouveau : correction prouvée.
    assert_eq!(
        outcome(&tests(&["a", "b"], 3, 3), &tests(&["a"], 1, 1)),
        PatchOutcome::Improves
    );
    // Même nom, un échec de plus.
    assert_eq!(
        outcome(&tests(&["a"], 1, 1), &tests(&["a"], 2, 1)),
        PatchOutcome::Unverified
    );
    // Union de deux exécutions tronquées : liste longue, mais peut-être incomplète.
    let names: Vec<String> = (0..=MAX_FINDINGS).map(|i| format!("t{i}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let count = u32::try_from(names.len()).unwrap_or(0);
    let long = tests(&names, count, count);
    assert_eq!(outcome(&long, &long), PatchOutcome::Unverified);
}
