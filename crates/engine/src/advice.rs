//! Analyse IA consultative d'une campagne (F08 ; T11), après les verdicts déterministes.
//!
//! - Seuls les fournisseurs du plan approuvé sont interrogés, dans l'ordre Claude Code, Codex,
//!   Ollama : les fournisseurs cloud d'abord, le local en repli.
//! - Un fournisseur épuisé (quota), injoignable ou non pris en charge est écarté pour le reste de
//!   la campagne ; le suivant prend le relais. Sans fournisseur, les étapes IA sont suspendues et
//!   les contrôles restants listés comme non examinés. Si un fournisseur peut revenir (quota,
//!   indisponibilité), la campagne est mise en pause pour reprendre ces seules étapes ; sinon
//!   (non pris en charge, non configuré, budget) le résultat déterministe est publié.
//! - Confrontation ciblée : un risque élevé, ou une anomalie jugée fausse, est soumis à un second
//!   fournisseur ; une divergence est signalée.
//! - Chaque appel est un checkpoint dont la preuve est l'enregistrement (prompt et réponse) : une
//!   reprise ne le refait pas. Une réponse valide est mise en cache par SHA, contexte et modèle.
//! - Budgets : 24 appels par campagne, 3 minutes par appel, et le temps restant du plan.

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use qmp_ai::{Advisors, cache_key, parse_answer, prompt, provider_name, subjects};
use qmp_contracts::{
    api::CampaignId,
    gateway::{ArtifactRef, StepId},
    plan::{AiPolicy, AiProvider},
    result::{
        AiAnswer, AiAssessment, AiFailure, AiOpinion, AiProviderIssue, AiReview, AiVerdict,
        CampaignResult, ControlResult, Limit, Risk,
    },
};
use qmp_storage::{StepDecision, Storage, StorageError};
use serde::{Deserialize, Serialize};

/// Appels adressés aux fournisseurs, par campagne.
pub const MAX_AI_CALLS: u32 = 24;
/// Contrôles examinés au plus, par risque décroissant.
pub const MAX_SUBJECTS: usize = 12;
/// Délai d'un appel.
const CALL_TIMEOUT: Duration = Duration::from_mins(3);
/// Temps restant en dessous duquel aucun appel n'est lancé.
const MIN_CALL: Duration = Duration::from_secs(10);
/// Délai de la découverte du modèle d'un fournisseur.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// Issue de l'analyse IA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiOutcome {
    /// Analyse terminée, ou arrêtée pour une raison définitive (budget, plafond, fournisseurs non
    /// pris en charge ou non configurés) : le résultat peut être publié.
    Done,
    /// Des contrôles n'ont pu être examinés faute de fournisseur disponible (quota épuisé,
    /// injoignable) : la campagne est mise en pause, et la reprise ne refait que les étapes IA
    /// ouvertes. Retirer le fournisseur du plan permet de terminer sans lui.
    Suspended,
}

/// Échec passager : une reprise ultérieure peut aboutir.
const fn transient(failure: AiFailure) -> bool {
    matches!(failure, AiFailure::QuotaExhausted | AiFailure::Unavailable)
}

/// Enregistrement d'un appel : preuve conservée en artefact, et valeur du cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiRecord {
    pub provider: AiProvider,
    pub model: String,
    pub control: String,
    /// Prompt envoyé, tel quel (F15 : ce qui a quitté l'application).
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<AiAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<AiFailure>,
    pub duration_ms: u64,
}

/// Issue d'une demande à un fournisseur.
enum Asked {
    Answer(AiVerdict),
    /// Le fournisseur a échoué ; `retire` l'écarte pour la suite de la campagne.
    Failed {
        failure: AiFailure,
        retire: bool,
    },
    /// Budget d'appels ou de temps épuisé : plus aucun appel.
    OutOfBudget,
}

struct Review<'a, A> {
    storage: &'a Storage,
    advisors: &'a A,
    campaign: CampaignId,
    /// Fournisseurs utilisables et modèle exact, dans l'ordre de préférence.
    usable: Vec<(AiProvider, String)>,
    retired: BTreeSet<AiProvider>,
    issues: BTreeSet<AiProviderIssue>,
    calls: u32,
    cache_hits: u32,
    started: Instant,
    /// Temps restant du plan au début de l'analyse.
    remaining: Duration,
    /// Durée des appels déjà enregistrés, relus à la reprise.
    replayed: Duration,
    out_of_budget: bool,
}

impl<A: Advisors> Review<'_, A> {
    fn time_left(&self) -> Duration {
        self.remaining
            .saturating_sub(self.replayed)
            .saturating_sub(self.started.elapsed())
    }

    fn issue(&mut self, provider: AiProvider, failure: AiFailure) {
        self.issues.insert(AiProviderIssue { provider, failure });
    }

    fn verdict(record: &AiRecord, evidence: ArtifactRef, cached: bool) -> Option<AiVerdict> {
        record.answer.clone().map(|answer| AiVerdict {
            provider: record.provider,
            model: record.model.clone(),
            answer,
            cached,
            evidence,
        })
    }

    /// Demande l'avis d'un fournisseur sur un contrôle : checkpoint, cache, puis appel.
    async fn ask(
        &mut self,
        provider: AiProvider,
        model: &str,
        control: &str,
        prompt: &str,
    ) -> Result<Asked, StorageError> {
        let key = cache_key(provider, model, prompt);
        let step = StepId::try_from(format!("ai-{}-{}", provider_name(provider), &key[..16]))
            .map_err(|e| StorageError::Corrupted(e.to_string()))?;
        if let StepDecision::AlreadyDone { evidence } =
            self.storage.begin_step(self.campaign, &step).await?
        {
            let [evidence] = evidence.as_slice() else {
                return Err(StorageError::Corrupted("preuve IA attendue".to_owned()));
            };
            let record: AiRecord =
                serde_json::from_slice(&self.storage.artifacts().read(evidence)?)
                    .map_err(|e| StorageError::Corrupted(e.to_string()))?;
            self.replayed += Duration::from_millis(record.duration_ms);
            return Ok(match Self::verdict(&record, evidence.clone(), false) {
                Some(v) => Asked::Answer(v),
                None => Asked::Failed {
                    failure: record.failure.unwrap_or(AiFailure::InvalidOutput),
                    retire: false,
                },
            });
        }
        if let Some(bytes) = self.storage.ai_cached(&key).await? {
            let cached = serde_json::from_slice::<AiRecord>(&bytes)
                .ok()
                .filter(|r| r.provider == provider && r.model == model && r.prompt == prompt);
            if let Some(record) = cached.filter(|r| r.answer.is_some()) {
                let record = AiRecord {
                    control: control.to_owned(),
                    duration_ms: 0,
                    ..record
                };
                let evidence = self.save(&step, &record).await?;
                self.cache_hits += 1;
                return Ok(Self::verdict(&record, evidence, true).map_or(
                    Asked::Failed {
                        failure: AiFailure::InvalidOutput,
                        retire: false,
                    },
                    Asked::Answer,
                ));
            }
        }
        let time_left = self.time_left();
        if self.calls >= MAX_AI_CALLS || time_left < MIN_CALL {
            self.out_of_budget = true;
            return Ok(Asked::OutOfBudget);
        }
        self.calls += 1;
        let start = Instant::now();
        let raw = self
            .advisors
            .ask(provider, prompt, CALL_TIMEOUT.min(time_left))
            .await;
        let duration_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let answer = raw.and_then(|r| parse_answer(&r));
        let failure = match answer {
            Ok(_) | Err(AiFailure::InvalidOutput) => None,
            // Passager ou définitif : l'étape reste ouverte, une reprise la retentera.
            Err(failure) => Some(failure),
        };
        if let Some(failure) = failure {
            return Ok(Asked::Failed {
                failure,
                retire: true,
            });
        }
        let record = AiRecord {
            provider,
            model: model.to_owned(),
            control: control.to_owned(),
            prompt: prompt.to_owned(),
            failure: answer.as_ref().err().copied(),
            answer: answer.ok(),
            duration_ms,
        };
        let evidence = self.save(&step, &record).await?;
        Ok(match Self::verdict(&record, evidence.clone(), false) {
            Some(verdict) => {
                self.storage
                    .remember_ai(self.campaign, &key, &evidence)
                    .await?;
                Asked::Answer(verdict)
            }
            None => Asked::Failed {
                failure: AiFailure::InvalidOutput,
                retire: false,
            },
        })
    }

    async fn save(&self, step: &StepId, record: &AiRecord) -> Result<ArtifactRef, StorageError> {
        let bytes =
            serde_json::to_vec(record).map_err(|e| StorageError::Corrupted(e.to_string()))?;
        let evidence = self
            .storage
            .put_artifact(self.campaign, bytes.as_slice())
            .await?;
        self.storage
            .complete_step(self.campaign, step, std::slice::from_ref(&evidence))
            .await?;
        Ok(evidence)
    }

    /// Premier avis obtenu parmi les fournisseurs restants, `except` exclu.
    async fn first_answer(
        &mut self,
        control: &str,
        prompt: &str,
        except: Option<AiProvider>,
    ) -> Result<Option<AiVerdict>, StorageError> {
        for (provider, model) in self.usable.clone() {
            if Some(provider) == except || self.retired.contains(&provider) {
                continue;
            }
            match self.ask(provider, &model, control, prompt).await? {
                Asked::Answer(v) => return Ok(Some(v)),
                Asked::Failed { failure, retire } => {
                    self.issue(provider, failure);
                    if retire {
                        self.retired.insert(provider);
                    }
                }
                Asked::OutOfBudget => return Ok(None),
            }
        }
        Ok(None)
    }
}

/// Le second avis est demandé pour un risque élevé, ou quand l'anomalie est jugée fausse : se
/// tromper y coûte le plus.
fn needs_confrontation(control: &ControlResult, primary: &AiVerdict) -> bool {
    control.risk == Some(Risk::High) || primary.answer.opinion == AiOpinion::LikelyFalsePositive
}

/// Analyse IA du résultat déterministe, ajoutée à part (`result.ai`) sans toucher aux statuts.
/// `remaining` : temps du plan non consommé par les contrôles.
///
/// # Errors
/// Erreur de stockage ; [`StorageError::WrongState`] si la campagne a été annulée entre-temps.
pub async fn review<A: Advisors>(
    storage: &Storage,
    advisors: &A,
    policy: &AiPolicy,
    result: &mut CampaignResult,
    remaining: Duration,
) -> Result<AiOutcome, StorageError> {
    if policy.providers.is_empty() {
        return Ok(AiOutcome::Done);
    }
    let mut r = Review {
        storage,
        advisors,
        campaign: result.campaign_id,
        usable: Vec::new(),
        retired: BTreeSet::new(),
        issues: BTreeSet::new(),
        calls: 0,
        cache_hits: 0,
        started: Instant::now(),
        remaining,
        replayed: Duration::ZERO,
        out_of_budget: false,
    };
    let subjects = subjects(&result.controls);
    // Découverte seulement s'il y a à examiner, et bornée par le temps restant.
    for &provider in &policy.providers {
        if subjects.is_empty() {
            break;
        }
        let time_left = r.time_left();
        if time_left < MIN_CALL {
            r.out_of_budget = true;
            break;
        }
        match advisors
            .model(provider, DISCOVERY_TIMEOUT.min(time_left))
            .await
        {
            Ok(model) => r.usable.push((provider, model)),
            Err(failure) => r.issue(provider, failure),
        }
    }
    let mut assessments = Vec::new();
    let mut unreviewed = Vec::new();
    // Contrôles laissés sans avis faute de fournisseur (ni budget, ni plafond en cause).
    let mut stranded = false;
    for (index, control) in subjects.into_iter().enumerate() {
        let text = prompt(result.commit_sha.as_str(), control);
        let primary = if index < MAX_SUBJECTS && !r.out_of_budget {
            r.first_answer(&control.id, &text, None).await?
        } else {
            None
        };
        let Some(primary) = primary else {
            stranded |= index < MAX_SUBJECTS && !r.out_of_budget;
            unreviewed.push(control.id.clone());
            continue;
        };
        let confrontation = if needs_confrontation(control, &primary) && !r.out_of_budget {
            r.first_answer(&control.id, &text, Some(primary.provider))
                .await?
        } else {
            None
        };
        let divergent = confrontation
            .as_ref()
            .is_some_and(|c| c.answer.opinion != primary.answer.opinion);
        assessments.push(AiAssessment {
            control: control.id.clone(),
            primary,
            confrontation,
            divergent,
        });
    }
    let spent = r.replayed + r.started.elapsed();
    result.budget.used_seconds = result.budget.used_seconds.saturating_add(spent.as_secs());
    if r.out_of_budget && r.time_left() < MIN_CALL {
        result.budget.exhausted = true;
        if !result.limits.contains(&Limit::BudgetExhausted) {
            result.limits.push(Limit::BudgetExhausted);
        }
    }
    result.limits.push(Limit::AiAdvisoryOnly);
    if !unreviewed.is_empty() {
        result.limits.push(Limit::AiSuspended {
            unreviewed: u32::try_from(unreviewed.len()).unwrap_or(u32::MAX),
        });
    }
    let outcome = if stranded && r.issues.iter().any(|i| transient(i.failure)) {
        AiOutcome::Suspended
    } else {
        AiOutcome::Done
    };
    result.ai = Some(AiReview {
        assessments,
        unreviewed,
        provider_issues: r.issues.into_iter().collect(),
        calls: r.calls,
        cache_hits: r.cache_hits,
    });
    Ok(outcome)
}

#[cfg(test)]
mod tests;
