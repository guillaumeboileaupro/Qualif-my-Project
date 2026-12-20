//! Orchestration IA avec un faux fournisseur : repli, suspension, confrontation, cache, reprise,
//! budgets et annulation. Les statuts déterministes ne changent jamais.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
};

use qmp_ai::LocalAdvisors;
use qmp_contracts::{
    api::{CampaignScope, ProjectId, ProjectSource},
    observation::{FailureKind, Finding},
    plan::{ComponentRoot, Tool},
    result::{Anomaly, BudgetUse, Confirmation, StatusCounts, VerdictReason},
};
use qmp_domain::{Axis, CampaignState, CommitSha, ControlStatus, RepoSlug};
use tempfile::TempDir;
use uuid::Uuid;

use super::*;

const SHA: &str = "460bbbb847ee2fdaa06fdfce7432c12e6a270383";

fn ok<T, E: std::fmt::Display>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e}"))
}

type Reply = Result<String, AiFailure>;

/// Faux fournisseurs : modèle et réponses programmées par fournisseur ; à défaut, la réponse
/// par défaut du fournisseur.
#[derive(Default)]
struct Fake {
    models: BTreeMap<AiProvider, Result<String, AiFailure>>,
    defaults: BTreeMap<AiProvider, Reply>,
    scripted: Mutex<BTreeMap<AiProvider, VecDeque<Reply>>>,
    calls: Mutex<Vec<AiProvider>>,
    discoveries: Mutex<u32>,
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "réponse programmée, succès ou erreur"
)]
fn answer(opinion: &str) -> Reply {
    Ok(format!(
        r#"{{"opinion":"{opinion}","rationale":"r {opinion}","next_check":"n"}}"#
    ))
}

impl Fake {
    fn with(mut self, provider: AiProvider, default: Reply) -> Self {
        self.models
            .insert(provider, Ok(format!("{}@1", provider_name(provider))));
        self.defaults.insert(provider, default);
        self
    }

    fn script(self, provider: AiProvider, replies: Vec<Reply>) -> Self {
        if let Ok(mut s) = self.scripted.lock() {
            s.insert(provider, replies.into());
        }
        self
    }

    fn calls(&self) -> Vec<AiProvider> {
        self.calls.lock().map(|c| c.clone()).unwrap_or_default()
    }

    fn discoveries(&self) -> u32 {
        self.discoveries.lock().map(|d| *d).unwrap_or_default()
    }
}

impl Fake {
    fn reply(&self, provider: AiProvider, prompt: &str) -> Reply {
        assert!(prompt.contains("untrusted"));
        if let Ok(mut c) = self.calls.lock() {
            c.push(provider);
        }
        let scripted = self
            .scripted
            .lock()
            .ok()
            .and_then(|mut s| s.get_mut(&provider).and_then(VecDeque::pop_front));
        scripted.unwrap_or_else(|| {
            self.defaults
                .get(&provider)
                .cloned()
                .unwrap_or(Err(AiFailure::Unavailable))
        })
    }
}

impl Advisors for Fake {
    fn model(
        &self,
        provider: AiProvider,
        timeout: Duration,
    ) -> impl std::future::Future<Output = Result<String, AiFailure>> + Send {
        assert!(timeout <= Duration::from_secs(10), "{timeout:?}");
        if let Ok(mut d) = self.discoveries.lock() {
            *d += 1;
        }
        // Fournisseur sans modèle programmé : prévu au plan mais non configuré.
        std::future::ready(
            self.models
                .get(&provider)
                .cloned()
                .unwrap_or(Err(AiFailure::NotConfigured)),
        )
    }

    fn ask(
        &self,
        provider: AiProvider,
        prompt: &str,
        _timeout: Duration,
    ) -> impl std::future::Future<Output = Result<String, AiFailure>> + Send {
        std::future::ready(self.reply(provider, prompt))
    }
}

struct Env {
    _tmp: TempDir,
    storage: Storage,
}

async fn env() -> Env {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = ok(Storage::open(&tmp.path().join("data")).await);
    Env { _tmp: tmp, storage }
}

/// Campagne `running` sur un dépôt distinct.
async fn campaign(storage: &Storage) -> CampaignId {
    let project = ProjectId(Uuid::new_v4());
    let source = ProjectSource::Github {
        repo: ok(RepoSlug::try_from(format!("o/r-{}", project.0.simple()))),
    };
    ok(storage.insert_project(project, &source).await);
    let version = ok(storage
        .ensure_version(project, &ok(CommitSha::try_from(SHA.to_owned())))
        .await);
    let id = CampaignId(Uuid::new_v4());
    ok(storage
        .create_campaign(id, version, &CampaignScope::Automatic {})
        .await);
    for to in [CampaignState::AwaitingApproval, CampaignState::Running] {
        ok(storage.transition_campaign(id, to).await);
    }
    id
}

fn control(id: &str, risk: Risk, anomalies: usize) -> ControlResult {
    ControlResult {
        id: id.to_owned(),
        component: ComponentRoot::repository(),
        axis: Axis::Functional,
        tool: Some(Tool::Pytest),
        tool_version: None,
        status: ControlStatus::NonVerifie,
        reason: VerdictReason::UnconfirmedAnomaly,
        justification: "j".to_owned(),
        risk: Some(risk),
        tests: None,
        coverage: None,
        dependencies: None,
        measures: Vec::new(),
        anomalies: (0..anomalies)
            .map(|i| Anomaly {
                finding: Finding::TestFailure {
                    test: format!("{id}::t{i}"),
                    failure: FailureKind::Failure,
                    message: "m".to_owned(),
                },
                risk,
                confirmation: Confirmation::Unconfirmed,
            })
            .collect(),
        anomalies_total: u32::try_from(anomalies).unwrap_or(0),
        not_analysed: None,
        evidence: Vec::new(),
        supplement: None,
    }
}

/// Résultat déterministe : `C1` à risque élevé, `C2` et `C3` moyens, `C4` sans anomalie.
fn result(id: CampaignId, controls: Vec<ControlResult>) -> CampaignResult {
    CampaignResult {
        campaign_id: id,
        commit_sha: ok(CommitSha::try_from(SHA.to_owned())),
        plan_sha256: ok(ArtifactRef::try_from("0".repeat(64))),
        controls_summary: StatusCounts::default(),
        requirements_summary: StatusCounts::default(),
        controls,
        requirements: Vec::new(),
        unverified: Vec::new(),
        limits: vec![Limit::NotACertification],
        budget: BudgetUse {
            allowed_seconds: 3600,
            used_seconds: 100,
            exhausted: false,
        },
        ai: None,
        comparison: None,
    }
}

fn standard(id: CampaignId) -> CampaignResult {
    result(
        id,
        vec![
            control("C1", Risk::High, 2),
            control("C2", Risk::Medium, 1),
            control("C3", Risk::Medium, 1),
            control("C4", Risk::Low, 0),
        ],
    )
}

fn policy(providers: &[AiProvider]) -> AiPolicy {
    AiPolicy {
        providers: providers.iter().copied().collect(),
        cloud_data: providers.iter().any(|p| p.is_cloud()),
    }
}

const HOUR: Duration = Duration::from_hours(1);

/// Analyse qui doit aboutir.
async fn run<A: Advisors>(
    storage: &Storage,
    advisors: &A,
    providers: &[AiProvider],
    result: &mut CampaignResult,
) -> AiReview {
    let (review, outcome) = run_with(storage, advisors, providers, result).await;
    assert_eq!(outcome, AiOutcome::Done);
    review
}

async fn run_with<A: Advisors>(
    storage: &Storage,
    advisors: &A,
    providers: &[AiProvider],
    result: &mut CampaignResult,
) -> (AiReview, AiOutcome) {
    let before = result.controls.clone();
    let outcome = ok(review(storage, advisors, &policy(providers), result, HOUR).await);
    // Jamais un statut, une raison ou une anomalie modifiés.
    assert_eq!(result.controls, before);
    assert!(result.limits.contains(&Limit::AiAdvisoryOnly));
    let review = result
        .ai
        .clone()
        .unwrap_or_else(|| panic!("analyse absente"));
    (review, outcome)
}

fn primaries(review: &AiReview) -> Vec<(&str, AiProvider)> {
    review
        .assessments
        .iter()
        .map(|a| (a.control.as_str(), a.primary.provider))
        .collect()
}

#[tokio::test]
async fn without_anomalies_no_provider_is_even_discovered() {
    let e = env().await;
    let id = campaign(&e.storage).await;
    let mut r = result(id, vec![control("C4", Risk::Low, 0)]);
    let fake = Fake::default().with(AiProvider::Ollama, answer("likely_real"));
    let ai = run(&e.storage, &fake, &[AiProvider::Ollama], &mut r).await;
    assert_eq!(fake.discoveries(), 0);
    assert!(ai.assessments.is_empty() && ai.unreviewed.is_empty());
}

#[tokio::test]
async fn without_providers_nothing_is_asked() {
    let e = env().await;
    let id = campaign(&e.storage).await;
    let mut r = standard(id);
    let fake = Fake::default().with(AiProvider::Ollama, answer("likely_real"));
    ok(review(&e.storage, &fake, &policy(&[]), &mut r, HOUR).await);
    assert_eq!(r.ai, None);
    assert!(fake.calls().is_empty());
    assert!(!r.limits.contains(&Limit::AiAdvisoryOnly));
}

#[tokio::test]
async fn an_exhausted_quota_falls_back_to_the_next_provider() {
    let e = env().await;
    let id = campaign(&e.storage).await;
    let mut r = standard(id);
    let fake = Fake::default()
        .with(AiProvider::Codex, Err(AiFailure::QuotaExhausted))
        .with(AiProvider::Ollama, answer("likely_real"))
        .script(AiProvider::Codex, vec![answer("likely_real")]);
    let ai = run(
        &e.storage,
        &fake,
        &[AiProvider::Codex, AiProvider::Ollama],
        &mut r,
    )
    .await;
    // C1 : Codex répond, puis Ollama confronte (risque élevé) ; Codex épuisé ensuite.
    assert_eq!(
        primaries(&ai),
        [
            ("C1", AiProvider::Codex),
            ("C2", AiProvider::Ollama),
            ("C3", AiProvider::Ollama)
        ]
    );
    let c1 = &ai.assessments[0];
    assert_eq!(
        c1.confrontation.as_ref().map(|c| c.provider),
        Some(AiProvider::Ollama)
    );
    assert!(!c1.divergent);
    assert_eq!(
        fake.calls(),
        [
            AiProvider::Codex,
            AiProvider::Ollama,
            AiProvider::Codex,
            AiProvider::Ollama,
            AiProvider::Ollama
        ]
    );
    assert_eq!(
        ai.provider_issues,
        [AiProviderIssue {
            provider: AiProvider::Codex,
            failure: AiFailure::QuotaExhausted
        }]
    );
    assert!(ai.unreviewed.is_empty());
    assert_eq!((ai.calls, ai.cache_hits), (5, 0));
    // Chaque avis a sa preuve : le prompt envoyé et la réponse.
    for verdict in ai.assessments.iter().map(|a| &a.primary) {
        let record: AiRecord = ok(serde_json::from_slice(&ok(e
            .storage
            .artifacts()
            .read(&verdict.evidence))));
        assert_eq!(record.answer.as_ref(), Some(&verdict.answer));
        assert!(record.prompt.contains(SHA));
    }
}

#[tokio::test]
async fn without_any_provider_left_ai_steps_are_suspended() {
    let e = env().await;
    // Fournisseur qui peut revenir : étapes suspendues, la campagne sera mise en pause.
    for failure in [AiFailure::Unavailable, AiFailure::QuotaExhausted] {
        let fake = Fake::default().with(AiProvider::Ollama, Err(failure));
        let id = campaign(&e.storage).await;
        let mut r = standard(id);
        let (ai, outcome) = run_with(&e.storage, &fake, &[AiProvider::Ollama], &mut r).await;
        assert_eq!(outcome, AiOutcome::Suspended, "{failure:?}");
        assert!(ai.assessments.is_empty());
        assert_eq!(ai.unreviewed, ["C1", "C2", "C3"]);
        assert!(r.limits.contains(&Limit::AiSuspended { unreviewed: 3 }));
        assert_eq!(ai.provider_issues[0].failure, failure);
        assert_eq!(fake.calls().len(), 1, "un fournisseur en echec est ecarte");
    }
    // Fournisseur absent pour de bon (non configuré) : résultat publié sans avis.
    let id = campaign(&e.storage).await;
    let mut r = standard(id);
    let ai = run(&e.storage, &Fake::default(), &[AiProvider::Ollama], &mut r).await;
    assert_eq!(ai.unreviewed, ["C1", "C2", "C3"]);
    assert_eq!(ai.provider_issues[0].failure, AiFailure::NotConfigured);
    // CLI cloud : jamais appelées par cette version (D1), résultat publié sans avis.
    let id = campaign(&e.storage).await;
    let mut r = standard(id);
    let ai = run(
        &e.storage,
        &LocalAdvisors::default(),
        &[AiProvider::ClaudeCode, AiProvider::Codex],
        &mut r,
    )
    .await;
    assert_eq!(
        ai.provider_issues,
        [
            AiProviderIssue {
                provider: AiProvider::ClaudeCode,
                failure: AiFailure::NotSupported
            },
            AiProviderIssue {
                provider: AiProvider::Codex,
                failure: AiFailure::NotSupported
            }
        ]
    );
    assert_eq!(ai.calls, 0);
}

#[tokio::test]
async fn risky_or_dismissed_anomalies_are_confronted_and_divergences_flagged() {
    let e = env().await;
    let id = campaign(&e.storage).await;
    let mut r = standard(id);
    // Codex : C1 réel, C2 faux positif, C3 réel. Ollama : toujours indéterminé.
    let fake = Fake::default()
        .with(AiProvider::Codex, answer("likely_real"))
        .with(AiProvider::Ollama, answer("undetermined"))
        .script(
            AiProvider::Codex,
            vec![
                answer("likely_real"),
                answer("likely_false_positive"),
                answer("likely_real"),
            ],
        );
    let ai = run(
        &e.storage,
        &fake,
        &[AiProvider::Codex, AiProvider::Ollama],
        &mut r,
    )
    .await;
    let confronted: Vec<(&str, bool, bool)> = ai
        .assessments
        .iter()
        .map(|a| (a.control.as_str(), a.confrontation.is_some(), a.divergent))
        .collect();
    assert_eq!(
        confronted,
        [("C1", true, true), ("C2", true, true), ("C3", false, false)]
    );
}

#[tokio::test]
async fn invalid_answers_are_recorded_and_another_provider_is_tried() {
    let e = env().await;
    let id = campaign(&e.storage).await;
    let mut r = result(id, vec![control("C2", Risk::Medium, 1)]);
    let fake = Fake::default()
        .with(AiProvider::Codex, Ok("{\"opinion\":\"sure\"}".to_owned()))
        .with(AiProvider::Ollama, answer("likely_real"));
    let providers = [AiProvider::Codex, AiProvider::Ollama];
    let ai = run(&e.storage, &fake, &providers, &mut r).await;
    assert_eq!(primaries(&ai), [("C2", AiProvider::Ollama)]);
    assert_eq!(
        ai.provider_issues,
        [AiProviderIssue {
            provider: AiProvider::Codex,
            failure: AiFailure::InvalidOutput
        }]
    );
    // Reprise : la réponse invalide est enregistrée, elle n'est pas redemandée.
    let mut again = result(id, vec![control("C2", Risk::Medium, 1)]);
    let second = run(&e.storage, &fake, &providers, &mut again).await;
    assert_eq!(fake.calls(), [AiProvider::Codex, AiProvider::Ollama]);
    assert_eq!(second.assessments, ai.assessments);
    assert_eq!(second.calls, 0);
}

#[tokio::test]
async fn answers_are_cached_by_sha_context_and_model_across_campaigns() {
    let e = env().await;
    let fake = Fake::default().with(AiProvider::Ollama, answer("likely_real"));
    let (first_id, second_id) = (campaign(&e.storage).await, campaign(&e.storage).await);
    let first = run(
        &e.storage,
        &fake,
        &[AiProvider::Ollama],
        &mut standard(first_id),
    )
    .await;
    assert_eq!((first.calls, first.cache_hits), (3, 0));
    let second = run(
        &e.storage,
        &fake,
        &[AiProvider::Ollama],
        &mut standard(second_id),
    )
    .await;
    assert_eq!((second.calls, second.cache_hits), (0, 3));
    assert!(second.assessments.iter().all(|x| x.primary.cached));
    assert_eq!(fake.calls().len(), 3);
    // Autre contexte (anomalies différentes) : nouvel appel.
    let third_id = campaign(&e.storage).await;
    let mut other = result(third_id, vec![control("C1", Risk::Medium, 3)]);
    let third = run(&e.storage, &fake, &[AiProvider::Ollama], &mut other).await;
    assert_eq!((third.calls, third.cache_hits), (1, 0));
    // Autre modèle : nouvel appel.
    let mut newer = Fake::default().with(AiProvider::Ollama, answer("likely_real"));
    newer
        .models
        .insert(AiProvider::Ollama, Ok("ollama@2".to_owned()));
    let fourth_id = campaign(&e.storage).await;
    let fourth = run(
        &e.storage,
        &newer,
        &[AiProvider::Ollama],
        &mut standard(fourth_id),
    )
    .await;
    assert_eq!((fourth.calls, fourth.cache_hits), (3, 0));
}

#[tokio::test]
async fn a_resumed_review_does_not_repeat_finished_calls() {
    let e = env().await;
    let id = campaign(&e.storage).await;
    // Première passe suspendue : Ollama injoignable après le premier avis.
    let fake = Fake::default()
        .with(AiProvider::Ollama, Err(AiFailure::Unavailable))
        .script(AiProvider::Ollama, vec![answer("likely_real")]);
    let (first, outcome) =
        run_with(&e.storage, &fake, &[AiProvider::Ollama], &mut standard(id)).await;
    assert_eq!(outcome, AiOutcome::Suspended);
    assert_eq!(primaries(&first), [("C1", AiProvider::Ollama)]);
    assert_eq!(first.unreviewed, ["C2", "C3"]);
    // Reprise : C1 relu depuis sa preuve, seuls C2 et C3 sont demandés.
    let back = Fake::default().with(AiProvider::Ollama, answer("likely_real"));
    let second = run(&e.storage, &back, &[AiProvider::Ollama], &mut standard(id)).await;
    assert_eq!(back.calls().len(), 2);
    assert_eq!(second.assessments[0], first.assessments[0]);
    assert!(second.unreviewed.is_empty());
}

#[tokio::test]
async fn calls_subjects_and_time_are_bounded() {
    let e = env().await;
    // Plus de contrôles que la limite : les derniers ne sont pas examinés.
    let id = campaign(&e.storage).await;
    let many = (0..MAX_SUBJECTS + 3)
        .map(|i| control(&format!("C{i}"), Risk::Medium, 1))
        .collect();
    // Claude Code injoignable, Ollama répond : les contrôles hors limite ne suspendent pas la
    // campagne, une reprise n'y changerait rien.
    let fallback = Fake::default()
        .with(AiProvider::ClaudeCode, Err(AiFailure::Unavailable))
        .with(AiProvider::Ollama, answer("likely_real"));
    let ai = run(
        &e.storage,
        &fallback,
        &[AiProvider::ClaudeCode, AiProvider::Ollama],
        &mut result(id, many),
    )
    .await;
    assert_eq!(ai.assessments.len(), MAX_SUBJECTS);
    assert_eq!(ai.unreviewed.len(), 3);
    assert_eq!(ai.provider_issues[0].failure, AiFailure::Unavailable);
    // Claude Code et Codex répondent toujours hors schéma, Ollama correctement : trois appels
    // par contrôle, plafonnés ; les derniers contrôles ne sont pas examinés.
    let id = campaign(&e.storage).await;
    let three = Fake::default()
        .with(AiProvider::ClaudeCode, Ok("{}".to_owned()))
        .with(AiProvider::Codex, Ok("{}".to_owned()))
        .with(AiProvider::Ollama, answer("likely_real"));
    let medium = (0..MAX_SUBJECTS)
        .map(|i| control(&format!("M{i}"), Risk::Medium, 1))
        .collect();
    let ai = run(
        &e.storage,
        &three,
        &[
            AiProvider::ClaudeCode,
            AiProvider::Codex,
            AiProvider::Ollama,
        ],
        &mut result(id, medium),
    )
    .await;
    assert_eq!(ai.calls, MAX_AI_CALLS);
    assert_eq!(three.calls().len(), MAX_AI_CALLS as usize);
    assert_eq!((ai.assessments.len(), ai.unreviewed.len()), (8, 4));
    // Même plafond atteint avec un quota épuisé : pas de pause, une reprise ne rendrait pas
    // d'appel.
    let id = campaign(&e.storage).await;
    let quota = Fake::default()
        .with(AiProvider::ClaudeCode, Err(AiFailure::QuotaExhausted))
        .with(AiProvider::Codex, Ok("{}".to_owned()))
        .with(AiProvider::Ollama, answer("likely_real"));
    let medium = (0..MAX_SUBJECTS)
        .map(|i| control(&format!("Q{i}"), Risk::Medium, 1))
        .collect();
    let ai = run(
        &e.storage,
        &quota,
        &[
            AiProvider::ClaudeCode,
            AiProvider::Codex,
            AiProvider::Ollama,
        ],
        &mut result(id, medium),
    )
    .await;
    assert_eq!(ai.calls, MAX_AI_CALLS);
    assert_eq!((ai.assessments.len(), ai.unreviewed.len()), (11, 1));
    // Temps du plan épuisé : aucun appel, budget signalé.
    let id = campaign(&e.storage).await;
    let mut late = standard(id);
    let quiet = Fake::default().with(AiProvider::Ollama, answer("likely_real"));
    ok(review(
        &e.storage,
        &quiet,
        &policy(&[AiProvider::Ollama]),
        &mut late,
        Duration::from_secs(5),
    )
    .await);
    assert!(quiet.calls().is_empty());
    assert_eq!(quiet.discoveries(), 0, "aucune decouverte hors budget");
    assert!(late.budget.exhausted && late.limits.contains(&Limit::BudgetExhausted));
    assert_eq!(late.ai.map(|a| a.unreviewed.len()), Some(3));
}

#[tokio::test]
async fn a_cancelled_campaign_stops_the_review() {
    let e = env().await;
    let id = campaign(&e.storage).await;
    ok(e.storage
        .transition_campaign(id, CampaignState::Cancelled)
        .await);
    let fake = Fake::default().with(AiProvider::Ollama, answer("likely_real"));
    let outcome = review(
        &e.storage,
        &fake,
        &policy(&[AiProvider::Ollama]),
        &mut standard(id),
        HOUR,
    )
    .await;
    assert!(
        matches!(outcome, Err(StorageError::WrongState { .. })),
        "{outcome:?}"
    );
    assert!(fake.calls().is_empty());
}
