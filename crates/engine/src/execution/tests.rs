//! Exécution avec une passerelle simulée : ordre, reprise, budget, pause, annulation.

use std::{collections::VecDeque, sync::Mutex};

use qmp_contracts::{
    api::{AiRequest, AxisSet, CampaignScope, LocalRepoPath, ProjectId},
    gateway::{RunOutcome, SnapshotFile, SnapshotManifest},
    plan::AiProvider,
    result::{AiFailure, CampaignResult, Limit, VerdictReason},
};
use qmp_domain::{ControlStatus, GitRef, Provenance, RelativeDocPath};
use tempfile::TempDir;
use uuid::Uuid;

use super::*;
use crate::{build_plan, canonical};

/// Aucun fournisseur IA : les plans de ces tests n'en autorisent pas.
const NO_AI: qmp_ai::LocalAdvisors = qmp_ai::LocalAdvisors { ollama: None };

/// Ollama simulé : même réponse à chaque appel, appels comptés.
struct Ai {
    reply: Result<String, AiFailure>,
    asked: Mutex<u32>,
}

impl Ai {
    fn new(reply: Result<String, AiFailure>) -> Self {
        Self {
            reply,
            asked: Mutex::new(0),
        }
    }

    fn asked(&self) -> u32 {
        self.asked.lock().map(|a| *a).unwrap_or_default()
    }
}

impl qmp_ai::Advisors for Ai {
    fn model(
        &self,
        _provider: AiProvider,
        _timeout: Duration,
    ) -> impl Future<Output = Result<String, AiFailure>> + Send {
        std::future::ready(Ok("fake@1".to_owned()))
    }

    fn ask(
        &self,
        _provider: AiProvider,
        _prompt: &str,
        _timeout: Duration,
    ) -> impl Future<Output = Result<String, AiFailure>> + Send {
        if let Ok(mut a) = self.asked.lock() {
            *a += 1;
        }
        std::future::ready(self.reply.clone())
    }
}

const SHA: &str = "460bbbb847ee2fdaa06fdfce7432c12e6a270383";

const PASS: &str = r#"{"tool":"pytest","exit_code":0,"project_deps":"ok","tests":{"total":2,"failed":0,"errors":0,"skipped":0},"failures":[],"passed":["tests.t::test_f01_ok"],"usage":{"cpu_ms":120,"memory_peak_bytes":5000},"coverage":null}"#;
const FAIL: &str = r#"{"tool":"pytest","exit_code":1,"project_deps":"ok","tests":{"total":2,"failed":1,"errors":0,"skipped":0},"failures":[{"test":"tests.t::test_f02_ko","kind":"failure","message":"m"}],"passed":["tests.t::test_f01_ok"],"coverage":null}"#;
const AUDIT: &str = r#"{"tool":"pip_audit","exit_code":0,"project_deps":"ok","dependencies":3,"skipped":0,"vulnerabilities":[],"vulnerabilities_total":0}"#;
const BANDIT: &str = r#"{"tool":"bandit","exit_code":0,"issues":[],"issues_total":0,"errors":0}"#;
const SECRETS: &str = r#"{"tool":"gitleaks","total":0,"history":"complete"}"#;

type Reply = Result<(String, u64), HostError>;

/// Passerelle simulée : réponses programmées par étape, sinon la réponse normale.
#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    scripted: Mutex<BTreeMap<String, VecDeque<Reply>>>,
    timeouts: Mutex<Vec<u32>>,
    /// Annule la campagne pendant cette étape.
    cancel_on: Option<(&'static str, std::sync::Arc<Storage>)>,
}

impl Fake {
    fn script(self, step: &str, replies: Vec<Reply>) -> Self {
        if let Ok(mut s) = self.scripted.lock() {
            s.insert(step.to_owned(), replies.into());
        }
        self
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().map(|c| c.clone()).unwrap_or_default()
    }

    fn log(&self, name: &str) {
        if let Ok(mut c) = self.calls.lock() {
            c.push(name.to_owned());
        }
    }
}

impl Host for Fake {
    async fn call(
        &self,
        operation: GatewayOperation,
        _timeout: Duration,
    ) -> Result<GatewayResult, HostError> {
        let GatewayOperation::RunnerRun {
            campaign_id,
            step,
            limits,
            ..
        } = operation
        else {
            return Ok(
                if matches!(operation, GatewayOperation::RunnerPull { .. }) {
                    self.log("pull");
                    GatewayResult::RunnerPulled {
                        env_names: Vec::new(),
                    }
                } else {
                    self.log("release");
                    GatewayResult::RunnerReleased { removed: true }
                },
            );
        };
        let step = step.as_str().to_owned();
        self.log(&step);
        if let Ok(mut t) = self.timeouts.lock() {
            t.push(limits.timeout_seconds);
        }
        if let Some((on, storage)) = &self.cancel_on
            && *on == step
        {
            storage
                .transition_campaign(campaign_id, CampaignState::Cancelled)
                .await
                .unwrap_or_else(|e| panic!("{e}"));
        }
        let scripted = self
            .scripted
            .lock()
            .ok()
            .and_then(|mut s| s.get_mut(&step).and_then(VecDeque::pop_front));
        let (line, duration_ms) = match scripted {
            Some(reply) => reply?,
            None => (
                match step.as_str() {
                    "python-test" => PASS,
                    "python-audit" => AUDIT,
                    "python-bandit" => BANDIT,
                    "secrets-gitleaks" => SECRETS,
                    _ => "",
                }
                .to_owned(),
                1000,
            ),
        };
        Ok(GatewayResult::RunnerFinished {
            report: RunReport {
                outcome: RunOutcome::Exited,
                exit_code: Some(0),
                stdout: format!("{line}\n"),
                stderr: String::new(),
                stdout_truncated: false,
                stderr_truncated: false,
                duration_ms,
                limits,
                network: false,
                prepared_bytes: (step == "python-prepare" && line.is_empty()).then_some(1),
            },
        })
    }
}

struct Env {
    _tmp: TempDir,
    storage: std::sync::Arc<Storage>,
    id: CampaignId,
}

fn ok<T, E: std::fmt::Display>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e}"))
}

async fn env(axes: &[Axis], minutes: u32) -> Env {
    env_ai(axes, minutes, &AiRequest::default()).await
}

async fn env_ai(axes: &[Axis], minutes: u32, ai: &AiRequest) -> Env {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = ok(Storage::open(&tmp.path().join("data")).await);
    let source = ProjectSource::Local {
        path: ok(LocalRepoPath::try_from("/srv/app".to_owned())),
    };
    let (project, _): (ProjectId, bool) = ok(storage
        .register_project(&source, &ok(GitRef::try_from("main".to_owned())), None)
        .await);
    let sha = ok(CommitSha::try_from(SHA.to_owned()));
    let version = ok(storage.ensure_version(project, &sha).await);
    ok(storage
        .put_document(
            version,
            &ok(RelativeDocPath::try_from("SPEC.md".to_owned())),
            DocumentKind::Specification,
            Provenance::Documented,
            b"- F01 : ok\n- F02 : ko\n- F03 : rien\n",
        )
        .await);
    let manifest = SnapshotManifest {
        commit_sha: sha.clone(),
        files: ["pyproject.toml", "app.py"]
            .iter()
            .map(|p| SnapshotFile {
                path: ok(RelativeDocPath::try_from((*p).to_owned())),
                executable: false,
                size: 1,
                sha256: ok(ArtifactRef::try_from("0".repeat(64))),
                git_oid: sha.clone(),
            })
            .collect(),
        rejected: Vec::new(),
    };
    let scope = CampaignScope::Custom {
        axes: ok(AxisSet::try_from(axes.to_vec())),
        components: None,
    };
    let budget = ResourceBudget {
        wall_clock_minutes: minutes,
        ..ResourceBudget::DEFAULT
    };
    let plan = ok(build_plan(&manifest, &scope, ai, Some(budget)));
    let id = CampaignId(Uuid::new_v4());
    ok(storage
        .create_planned_campaign(id, version, &scope, &plan)
        .await);
    ok(storage.approve_plan(id, &ok(canonical(&plan)).1).await);
    Env {
        _tmp: tmp,
        storage: std::sync::Arc::new(storage),
        id,
    }
}

async fn result(e: &Env) -> CampaignResult {
    ok(e.storage.campaign_result(e.id).await).unwrap_or_else(|| panic!("resultat absent"))
}

async fn state(e: &Env) -> CampaignState {
    ok(e.storage.campaign(e.id).await).state
}

const ALL: [Axis; 4] = [
    Axis::Functional,
    Axis::Security,
    Axis::Robustness,
    Axis::Performance,
];

#[expect(
    clippy::unnecessary_wraps,
    reason = "réponse programmée, succès ou erreur"
)]
fn reply(line: &str, ms: u64) -> Reply {
    Ok((line.to_owned(), ms))
}

#[tokio::test]
async fn a_full_campaign_runs_by_priority_and_traces_requirements() {
    let e = env(&ALL, 60).await;
    let host = Fake::default().script("python-test", vec![reply(FAIL, 2000), reply(FAIL, 3000)]);
    assert_eq!(
        ok(execute(&e.storage, &host, &NO_AI, e.id).await),
        RunEnd::Completed
    );
    assert_eq!(
        host.calls(),
        [
            "pull",
            "python-prepare",
            "python-test",
            "python-audit",
            // Recherche de secrets : sa propre image, sans préparation.
            "pull",
            "secrets-gitleaks",
            "python-bandit",
            "python-test",
            "release"
        ]
    );
    assert_eq!(state(&e).await, CampaignState::Completed);
    let r = result(&e).await;
    assert_eq!(r.controls_summary.non_conforme, 1, "{r:?}");
    assert_eq!(r.controls_summary.conforme, 3, "{r:?}");
    assert_eq!(r.budget.used_seconds, 9);
    // Une seule preuve pour la recherche de secrets : son étape, sans préparation.
    let secrets = r
        .controls
        .iter()
        .find(|c| c.tool == Some(Tool::Gitleaks))
        .unwrap_or_else(|| panic!("{r:?}"));
    assert_eq!(
        (secrets.status, secrets.evidence.len()),
        (ControlStatus::Conforme, 1)
    );
    // L'historique complet est lu : aucune limite sur l'historique.
    assert!(!r.limits.contains(&Limit::SecretHistoryNotScanned));
    assert!(!r.limits.contains(&Limit::SecretHistoryShallow));
    assert!(!r.budget.exhausted);
    // Priorité au risque : le contrôle en échec vient en tête.
    assert_eq!(r.controls[0].axis, Axis::Functional);
    assert_eq!(r.controls[0].reason, VerdictReason::ReproducedAnomaly);
    assert_eq!(r.controls[0].evidence.len(), 3);
    for sha in r.controls.iter().flat_map(|c| &c.evidence) {
        ok(e.storage.artifacts().verify(sha));
    }
    let requirements: Vec<(&str, ControlStatus, usize)> = r
        .requirements
        .iter()
        .map(|x| (x.id.as_str(), x.status, x.traces.len()))
        .collect();
    assert_eq!(
        requirements,
        [
            ("F02", ControlStatus::NonConforme, 1),
            ("F03", ControlStatus::NonVerifie, 0),
            ("F01", ControlStatus::Conforme, 1),
        ]
    );
    // Le résultat persisté respecte le schéma publié.
    let schema = ok(qmp_contracts::validator("campaign-result"));
    assert!(schema.is_valid(&ok(serde_json::to_value(&r))));
}

#[tokio::test]
async fn an_unreachable_gateway_pauses_and_the_resume_keeps_finished_steps() {
    let e = env(&[Axis::Functional, Axis::Security], 60).await;
    for error in [
        HostError::Unreachable,
        HostError::Refused(GatewayErrorCode::RunnerUnavailable),
    ] {
        let host = Fake::default().script("python-audit", vec![Err(error)]);
        assert_eq!(
            ok(execute(&e.storage, &host, &NO_AI, e.id).await),
            RunEnd::Paused
        );
        assert_eq!(state(&e).await, CampaignState::Paused);
        // Les dépendances préparées servent à la reprise.
        assert!(!host.calls().contains(&"release".to_owned()));
        ok(e.storage.resume_campaign(e.id).await);
    }
    let host = Fake::default();
    assert_eq!(
        ok(execute(&e.storage, &host, &NO_AI, e.id).await),
        RunEnd::Completed
    );
    assert_eq!(
        host.calls(),
        [
            "pull",
            "python-audit",
            "pull",
            "secrets-gitleaks",
            "python-bandit",
            "release"
        ]
    );
    // Le temps des étapes déjà faites reste compté.
    assert_eq!(result(&e).await.budget.used_seconds, 5);
}

#[tokio::test]
async fn an_unavailable_ai_pauses_and_the_resume_only_asks_again() {
    let ollama = AiRequest {
        providers: [AiProvider::Ollama].into(),
        cloud_data_consent: false,
    };
    let e = env_ai(&[Axis::Functional], 60, &ollama).await;
    let failing = || Fake::default().script("python-test", vec![reply(FAIL, 1000)]);
    // Ollama injoignable : pas de résultat publié, campagne en pause.
    for failure in [AiFailure::Unavailable, AiFailure::QuotaExhausted] {
        let down = Ai::new(Err(failure));
        assert_eq!(
            ok(execute(&e.storage, &failing(), &down, e.id).await),
            RunEnd::Paused,
            "{failure:?}"
        );
        assert_eq!(down.asked(), 1);
        assert_eq!(state(&e).await, CampaignState::Paused);
        assert!(ok(e.storage.campaign_result(e.id).await).is_none());
        ok(e.storage.resume_campaign(e.id).await);
    }
    // Reprise : les étapes déterministes sont relues, seul l'avis est redemandé.
    let host = Fake::default();
    let up = Ai::new(Ok(
        r#"{"opinion":"likely_real","rationale":"r","next_check":"n"}"#.to_owned(),
    ));
    assert_eq!(
        ok(execute(&e.storage, &host, &up, e.id).await),
        RunEnd::Completed
    );
    assert_eq!(host.calls(), ["release"]);
    assert_eq!(up.asked(), 1);
    let r = result(&e).await;
    let ai = r.ai.unwrap_or_else(|| panic!("avis absent"));
    assert_eq!(ai.assessments.len(), 1);
    assert!(ai.unreviewed.is_empty());
    assert!(
        !r.limits
            .iter()
            .any(|l| matches!(l, Limit::AiSuspended { .. }))
    );
}

#[tokio::test]
async fn an_unconfigured_ai_does_not_hold_the_result() {
    let ollama = AiRequest {
        providers: [AiProvider::Ollama].into(),
        cloud_data_consent: false,
    };
    let e = env_ai(&[Axis::Functional], 60, &ollama).await;
    let host = Fake::default().script("python-test", vec![reply(FAIL, 1000)]);
    assert_eq!(
        ok(execute(&e.storage, &host, &NO_AI, e.id).await),
        RunEnd::Completed
    );
    let ai = result(&e).await.ai.unwrap_or_else(|| panic!("avis absent"));
    assert_eq!(ai.unreviewed.len(), 1);
    assert_eq!(ai.provider_issues[0].failure, AiFailure::NotConfigured);
}

#[tokio::test]
async fn the_time_budget_is_finite_across_resumes() {
    let e = env(&ALL, 1).await;
    // Préparation de 20 s, tests de 35 s : moins de 10 s restantes.
    let host = Fake::default()
        .script("python-prepare", vec![reply("", 20_000)])
        .script("python-test", vec![reply(PASS, 35_000)])
        .script("python-audit", vec![Err(HostError::Unreachable)]);
    assert_eq!(
        ok(execute(&e.storage, &host, &NO_AI, e.id).await),
        RunEnd::Paused
    );
    assert!(
        host.timeouts
            .lock()
            .is_ok_and(|t| t.iter().all(|s| *s <= 60))
    );
    ok(e.storage.resume_campaign(e.id).await);
    let host = Fake::default();
    assert_eq!(
        ok(execute(&e.storage, &host, &NO_AI, e.id).await),
        RunEnd::Completed
    );
    assert_eq!(host.calls(), ["release"], "aucune étape hors budget");
    let r = result(&e).await;
    assert!(r.budget.exhausted && r.limits.contains(&Limit::BudgetExhausted));
    for c in r.controls.iter().filter(|c| c.axis == Axis::Security) {
        assert_eq!(c.status, ControlStatus::NonVerifie);
        assert_eq!(c.reason, VerdictReason::BudgetExhausted);
    }
    let functional = r.controls.iter().find(|c| c.axis == Axis::Functional);
    assert!(functional.is_some_and(|c| c.status == ControlStatus::Conforme));
}

#[tokio::test]
async fn a_cancelled_campaign_stops_without_result() {
    let mut e = env(&ALL, 60).await;
    let host = Fake {
        cancel_on: Some(("python-test", e.storage.clone())),
        ..Fake::default()
    };
    assert_eq!(
        ok(execute(&e.storage, &host, &NO_AI, e.id).await),
        RunEnd::Stopped
    );
    assert_eq!(
        host.calls(),
        ["pull", "python-prepare", "python-test", "release"]
    );
    assert_eq!(state(&e).await, CampaignState::Cancelled);
    assert_eq!(ok(e.storage.campaign_result(e.id).await), None);
    // Relancer une campagne qui n'est plus en cours n'exécute rien.
    e.storage = host.cancel_on.map_or(e.storage, |(_, s)| s);
    let again = Fake::default();
    assert_eq!(
        ok(execute(&e.storage, &again, &NO_AI, e.id).await),
        RunEnd::Stopped
    );
    assert_eq!(again.calls(), ["release"]);
}

#[tokio::test]
async fn a_refused_or_failed_preparation_leaves_every_control_of_the_component_unverified() {
    for (prepare, expected) in [
        (
            Err(HostError::Refused(GatewayErrorCode::ImageUnavailable)),
            VerdictReason::StepRefused {
                cause: GatewayErrorCode::ImageUnavailable,
            },
        ),
        (
            reply("echec", 1000),
            VerdictReason::ToolNotRun {
                cause: NotRunReason::NotPrepared,
            },
        ),
    ] {
        let e = env(&ALL, 60).await;
        let host = Fake::default().script("python-prepare", vec![prepare]);
        assert_eq!(
            ok(execute(&e.storage, &host, &NO_AI, e.id).await),
            RunEnd::Completed
        );
        assert_eq!(
            host.calls(),
            [
                "pull",
                "python-prepare",
                "pull",
                "secrets-gitleaks",
                "release"
            ]
        );
        let r = result(&e).await;
        for c in &r.controls {
            // La recherche de secrets ne dépend pas de la préparation du composant.
            if c.tool == Some(Tool::Gitleaks) {
                assert_eq!(c.status, ControlStatus::Conforme);
                continue;
            }
            assert_eq!((c.status, c.reason), (ControlStatus::NonVerifie, expected));
            assert_eq!(c.evidence.len(), 1);
        }
    }
}

#[tokio::test]
async fn a_passing_suite_is_run_twice_only_for_robustness() {
    for (axes, runs) in [
        (vec![Axis::Functional], 1),
        (vec![Axis::Performance], 1),
        (vec![Axis::Robustness], 2),
    ] {
        let e = env(&axes, 60).await;
        let host = Fake::default();
        assert_eq!(
            ok(execute(&e.storage, &host, &NO_AI, e.id).await),
            RunEnd::Completed
        );
        let tests = host.calls().iter().filter(|c| *c == "python-test").count();
        assert_eq!(tests, runs, "{axes:?}");
    }
}

#[test]
fn checkpoints_depend_on_component_image_and_run() {
    let component = |c: &str| ok(ComponentRoot::try_from(c.to_owned()));
    let image = |d: char| {
        ok(ImageDigest::try_from(format!(
            "python@sha256:{}",
            d.to_string().repeat(64)
        )))
    };
    let overlay = |c: char| ok(ArtifactRef::try_from(c.to_string().repeat(64)));
    let (e, f) = (overlay('e'), overlay('f'));
    let keys: BTreeSet<String> = [
        checkpoint(&component("a"), &image('0'), None, "python-test", 1),
        checkpoint(&component("a"), &image('0'), None, "python-test", 2),
        checkpoint(&component("b"), &image('0'), None, "python-test", 1),
        checkpoint(&component("a"), &image('1'), None, "python-test", 1),
        checkpoint(&component("a"), &image('0'), Some(&e), "python-test", 1),
        checkpoint(&component("a"), &image('0'), Some(&f), "python-test", 1),
    ]
    .into_iter()
    .map(|k| ok(k).as_str().to_owned())
    .collect();
    assert_eq!(keys.len(), 6);
    // Sans lot, la clé des campagnes déjà enregistrées ne change pas.
    assert_eq!(
        ok(checkpoint(
            &component("a"),
            &image('0'),
            None,
            "python-test",
            1
        ))
        .as_str(),
        "python-test-1-09e7af490b6b216c"
    );
}

#[tokio::test]
async fn an_unapproved_plan_is_never_executed() {
    let e = env(&ALL, 60).await;
    let campaign = ok(e.storage.campaign(e.id).await);
    let plan = ok(e.storage.campaign_plan(e.id).await).plan;
    let id = CampaignId(Uuid::new_v4());
    ok(e.storage
        .create_planned_campaign(id, campaign.version, &campaign.scope, &plan)
        .await);
    // État incohérent, hors du parcours normal : en cours sans approbation.
    ok(e.storage
        .transition_campaign(id, CampaignState::Running)
        .await);
    let host = Fake::default();
    assert!(matches!(
        execute(&e.storage, &host, &NO_AI, id).await,
        Err(ExecutionError::NotApproved)
    ));
    assert_eq!(host.calls(), ["release"]);
    assert_eq!(
        ok(e.storage.campaign(id).await).state,
        CampaignState::Failed
    );
}
