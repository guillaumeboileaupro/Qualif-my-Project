//! Exécution d'une campagne approuvée (T10).
//!
//! - Chaque étape est un checkpoint : son enregistrement ([`StepRecord`], artefact JSON) est sa
//!   preuve. Une étape terminée n'est pas rejouée à la reprise ; l'observation est recalculée
//!   depuis l'enregistrement.
//! - Ordre par risque : tests fonctionnels, audits de dépendances, analyse statique, puis
//!   confirmation des échecs, puis répétitions pour la robustesse. Un budget épuisé sacrifie donc
//!   d'abord les contrôles les moins prioritaires.
//! - Budget de temps fini : le temps déjà consommé par les étapes enregistrées compte à la
//!   reprise ; le délai de chaque étape est borné par le temps restant.
//! - Passerelle ou Docker injoignable : campagne en pause, à reprendre. Une étape refusée pour une
//!   autre raison est enregistrée, et ses contrôles sont « non vérifiés ».
//! - Une campagne annulée pendant une étape s'arrête sans rien écrire de plus.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    time::{Duration, Instant},
};

use qmp_adapters::{adapter_for, normalize, prepare_step_for, prepared, step_for};
use qmp_contracts::{
    api::{CampaignId, ProjectSource},
    gateway::{
        ArtifactRef, GatewayErrorCode, GatewayOperation, GatewayResult, OverlayFile,
        ResourceLimits, RunReport, StepId,
    },
    observation::{NotRunReason, Observation},
    plan::{CampaignPlan, ComponentRoot, PlannedStatus, ResourceBudget, Tool},
    result::{BudgetUse, Limit},
};
use qmp_domain::{Axis, CampaignState, CommitSha, DocumentKind, ImageDigest};
use qmp_storage::{StepDecision, StepStatus, Storage, StorageError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use qmp_ai::Advisors;

use crate::{
    advice, patches,
    requirements::{Specification, extract},
    verdict::{Assessment, Attempt, Runs, ToolRuns, assess, is_test_tool},
};

/// Temps restant en dessous duquel aucune étape n'est lancée.
const MIN_STEP: Duration = Duration::from_secs(10);
/// Marge du client au-delà du délai de l'étape : copie, inspection et nettoyage du conteneur.
const CALL_MARGIN: Duration = Duration::from_mins(3);
/// Délai maximal d'un téléchargement d'image.
const PULL_TIMEOUT: Duration = Duration::from_mins(31);
/// Processus par conteneur.
const PIDS: u32 = 512;

/// Passerelle hôte, vue du moteur.
pub trait Host: Sync {
    /// Envoie une opération et attend son résultat, `timeout` au plus.
    fn call(
        &self,
        operation: GatewayOperation,
        timeout: Duration,
    ) -> impl Future<Output = Result<GatewayResult, HostError>> + Send;
}

/// Échec d'un appel à la passerelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    /// Passerelle injoignable ou réponse inexploitable.
    #[error("passerelle injoignable")]
    Unreachable,
    #[error("operation refusee par la passerelle : {0:?}")]
    Refused(GatewayErrorCode),
}

impl HostError {
    /// Échec passager : la campagne est mise en pause au lieu de conclure.
    const fn refusal(self) -> Option<GatewayErrorCode> {
        match self {
            Self::Unreachable
            | Self::Refused(GatewayErrorCode::RunnerUnavailable | GatewayErrorCode::Busy) => None,
            Self::Refused(code) => Some(code),
        }
    }
}

/// Fin d'une exécution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    /// Résultat enregistré.
    Completed,
    /// Passerelle ou Docker injoignable : à reprendre.
    Paused,
    /// La campagne n'est plus en cours (annulée).
    Stopped,
}

/// Erreur interne : la campagne ne peut pas aboutir.
#[derive(Debug, thiserror::Error)]
pub enum ExecutionError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// Plan courant non couvert par une approbation : rien n'est exécuté.
    #[error("plan non approuve")]
    NotApproved,
    #[error("donnee interne invalide : {0}")]
    Invalid(String),
}

/// Enregistrement d'une étape : preuve conservée en artefact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepRecord {
    pub component: ComponentRoot,
    pub step: StepId,
    pub image: ImageDigest,
    /// 1, ou 2 pour la répétition à l'identique.
    pub run: u32,
    pub issue: StepIssue,
    /// Lot de tests complémentaires posé sur la copie (T12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<ArtifactRef>,
}

/// Issue d'une étape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StepIssue {
    Ran { report: RunReport },
    Refused { code: GatewayErrorCode },
}

/// Interruption du déroulé.
enum Halt {
    Pause,
    Stopped,
    Error(ExecutionError),
}

impl From<StorageError> for Halt {
    fn from(e: StorageError) -> Self {
        match e {
            // La campagne a changé d'état (annulation) : ce n'est pas une erreur.
            StorageError::WrongState { .. } | StorageError::CampaignClosed(_) => Self::Stopped,
            e => Self::Error(e.into()),
        }
    }
}

/// Outil à exécuter sur un composant.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unit {
    component: ComponentRoot,
    tool: Tool,
    axes: BTreeSet<Axis>,
    /// Image épinglée du plan approuvé ; absente, l'étape est refusée.
    image: Option<ImageDigest>,
    /// Lot de tests complémentaires (T12).
    overlay: Option<ArtifactRef>,
}

impl Unit {
    /// Rang d'exécution : plus petit, plus prioritaire.
    fn priority(&self) -> u8 {
        match self.tool {
            t if is_test_tool(t) && self.axes.contains(&Axis::Functional) => 0,
            Tool::PipAudit | Tool::NpmAudit | Tool::CargoAudit | Tool::Gitleaks => 1,
            Tool::Bandit => 2,
            _ => 3,
        }
    }
}

/// Outils du plan, par priorité puis dans l'ordre du plan.
fn units(plan: &CampaignPlan) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::new();
    for c in &plan.controls {
        let (PlannedStatus::Planned, Some(tool)) = (c.status, c.tool) else {
            continue;
        };
        if let Some(unit) = out
            .iter_mut()
            .find(|u| u.component == c.component && u.tool == tool)
        {
            unit.axes.insert(c.axis);
            continue;
        }
        // Deux écosystèmes peuvent partager un dossier : l'outil désigne le bon langage. La
        // recherche de secrets n'a pas de langage : son image est celle du plan sans langage.
        let language = plan
            .components
            .iter()
            .filter(|d| d.root == c.component)
            .map(|d| d.language)
            .find(|l| adapter_for(*l).is_some_and(|a| a.tools.iter().any(|(_, t)| *t == tool)));
        let image = plan
            .images
            .iter()
            .find(|i| {
                if tool == Tool::Gitleaks {
                    i.language.is_none()
                } else {
                    language.is_some() && i.language == language
                }
            })
            .and_then(|i| i.digest.clone());
        out.push(Unit {
            component: c.component.clone(),
            tool,
            axes: BTreeSet::from([c.axis]),
            image,
            overlay: None,
        });
    }
    out.sort_by_key(Unit::priority);
    out
}

/// Lots de tests complémentaires : l'outil de test de leur composant, avec le lot posé.
fn supplement_units(plan: &CampaignPlan, base: &[Unit]) -> Vec<Unit> {
    plan.supplements
        .iter()
        .filter_map(|s| {
            let unit = base
                .iter()
                .find(|u| u.component == s.component && u.tool == s.tool)?;
            Some(Unit {
                axes: BTreeSet::from([Axis::Functional]),
                overlay: Some(s.overlay.clone()),
                ..unit.clone()
            })
        })
        .collect()
}

/// Limites d'une étape : budget du plan, ramené aux bornes du protocole et au temps restant.
fn step_limits(budget: ResourceBudget, remaining: Duration) -> ResourceLimits {
    ResourceLimits {
        cpu_millis: budget.cpus.saturating_mul(1000).clamp(100, 8000),
        memory_mib: budget.memory_mib.clamp(64, 16_384),
        pids: PIDS,
        timeout_seconds: u32::try_from(remaining.as_secs())
            .unwrap_or(u32::MAX)
            .clamp(1, 3600),
        scratch_mib: budget.disk_mib.clamp(16, 16_384),
    }
}

/// Identifiant de checkpoint : dépend du composant, de l'image et du lot complémentaire, jamais
/// du rang dans le plan, qu'une révision peut changer.
fn checkpoint(
    component: &ComponentRoot,
    image: &ImageDigest,
    overlay: Option<&ArtifactRef>,
    step: &str,
    run: u32,
) -> Result<StepId, ExecutionError> {
    use std::fmt::Write as _;
    let mut hasher = Sha256::new();
    hasher.update(component.as_str().as_bytes());
    hasher.update([0]);
    hasher.update(image.as_str().as_bytes());
    // Sans lot, la clé reste celle des versions précédentes.
    if let Some(overlay) = overlay {
        hasher.update([0]);
        hasher.update(overlay.as_str().as_bytes());
    }
    let mut key = String::new();
    for b in &hasher.finalize()[..8] {
        let _ = write!(key, "{b:02x}");
    }
    StepId::try_from(format!("{step}-{run}-{key}"))
        .map_err(|e| ExecutionError::Invalid(e.to_string()))
}

struct Session<'a, H> {
    storage: &'a Storage,
    host: &'a H,
    campaign: CampaignId,
    source: ProjectSource,
    sha: CommitSha,
    plan: CampaignPlan,
    started: Instant,
    /// Temps des étapes enregistrées par une exécution précédente.
    replayed: Duration,
    /// Temps des étapes enregistrées, toutes exécutions confondues.
    used: Duration,
    exhausted: bool,
    pulled: BTreeSet<String>,
    /// Préparations faites, par composant et étape.
    prepared: BTreeMap<(ComponentRoot, &'static str), Option<(StepRecord, ArtifactRef)>>,
    /// Patch candidat d'une requalification, posé avant chaque étape.
    patch: Vec<OverlayFile>,
}

impl<H: Host> Session<'_, H> {
    fn allowed(&self) -> Duration {
        Duration::from_secs(u64::from(self.plan.resources.wall_clock_minutes) * 60)
    }

    fn remaining(&self) -> Duration {
        self.allowed()
            .saturating_sub(self.replayed)
            .saturating_sub(self.started.elapsed())
    }

    /// Appelle la passerelle : `Ok(Err(code))` pour un refus définitif.
    async fn call(
        &self,
        operation: GatewayOperation,
        timeout: Duration,
    ) -> Result<Result<GatewayResult, GatewayErrorCode>, Halt> {
        match self.host.call(operation, timeout).await {
            Ok(result) => Ok(Ok(result)),
            Err(e) => e.refusal().map_or(Err(Halt::Pause), |code| Ok(Err(code))),
        }
    }

    async fn run_step(
        &mut self,
        unit: &Unit,
        image: &ImageDigest,
        step: &StepId,
        overlay: Option<&ArtifactRef>,
    ) -> Result<Option<StepIssue>, Halt> {
        if self.pulled.insert(image.as_str().to_owned()) {
            let pull = GatewayOperation::RunnerPull {
                image: image.clone(),
            };
            let timeout = self.remaining().min(PULL_TIMEOUT);
            if let Err(code) = self.call(pull, timeout).await? {
                self.pulled.remove(image.as_str());
                return Ok(Some(StepIssue::Refused { code }));
            }
        }
        // Le téléchargement a pu consommer le reste du budget.
        let remaining = self.remaining();
        if remaining < MIN_STEP {
            return Ok(None);
        }
        // Lot relu depuis son artefact, dont l'empreinte est vérifiée à la lecture.
        let overlay: Vec<OverlayFile> = match overlay {
            None => Vec::new(),
            Some(r) => serde_json::from_slice(&self.storage.artifacts().read(r)?)
                .map_err(|e| Halt::Error(ExecutionError::Invalid(e.to_string())))?,
        };
        let limits = step_limits(self.plan.resources, remaining);
        let run = GatewayOperation::RunnerRun {
            campaign_id: self.campaign,
            source: self.source.clone(),
            commit_sha: self.sha.clone(),
            component: unit.component.clone(),
            image: image.clone(),
            step: step.clone(),
            limits,
            overlay,
            patch: self.patch.clone(),
        };
        let timeout = Duration::from_secs(u64::from(limits.timeout_seconds)) + CALL_MARGIN;
        Ok(Some(match self.call(run, timeout).await? {
            Ok(GatewayResult::RunnerFinished { report }) => StepIssue::Ran { report },
            Ok(_) => StepIssue::Refused {
                code: GatewayErrorCode::Internal,
            },
            Err(code) => StepIssue::Refused { code },
        }))
    }

    /// Exécute une étape, ou relit son enregistrement. `None` : budget épuisé.
    async fn record(
        &mut self,
        unit: &Unit,
        image: &ImageDigest,
        step: &'static str,
        run: u32,
        overlay: Option<&ArtifactRef>,
    ) -> Result<Option<(StepRecord, ArtifactRef)>, Halt> {
        let key = checkpoint(&unit.component, image, overlay, step, run).map_err(Halt::Error)?;
        let step = StepId::try_from(step.to_owned())
            .map_err(|e| Halt::Error(ExecutionError::Invalid(e.to_string())))?;
        let status = self.storage.step_status(self.campaign, &key).await?;
        let done = matches!(status, Some((StepStatus::Completed, _)));
        if !done && self.remaining() < MIN_STEP {
            self.exhausted = true;
            return Ok(None);
        }
        match self.storage.begin_step(self.campaign, &key).await? {
            StepDecision::AlreadyDone { evidence } => return self.reread(&evidence).map(Some),
            // Étape nouvelle, interrompue, ou dont la preuve est altérée.
            StepDecision::Run { .. } => {}
        }
        let Some(issue) = self.run_step(unit, image, &step, overlay).await? else {
            self.exhausted = true;
            return Ok(None);
        };
        if let StepIssue::Ran { report } = &issue {
            self.used += Duration::from_millis(report.duration_ms);
        }
        let record = StepRecord {
            component: unit.component.clone(),
            step,
            image: image.clone(),
            run,
            issue,
            overlay: overlay.cloned(),
        };
        let bytes = serde_json::to_vec(&record)
            .map_err(|e| Halt::Error(ExecutionError::Invalid(e.to_string())))?;
        let evidence = self
            .storage
            .put_artifact(self.campaign, bytes.as_slice())
            .await?;
        self.storage
            .complete_step(self.campaign, &key, std::slice::from_ref(&evidence))
            .await?;
        Ok(Some((record, evidence)))
    }

    /// Enregistrement d'une étape déjà terminée, preuve intacte.
    fn reread(&mut self, evidence: &[ArtifactRef]) -> Result<(StepRecord, ArtifactRef), Halt> {
        let [evidence] = evidence else {
            return Err(Halt::Error(ExecutionError::Invalid(
                "une preuve attendue par etape".to_owned(),
            )));
        };
        let bytes = self.storage.artifacts().read(evidence)?;
        let record: StepRecord = serde_json::from_slice(&bytes)
            .map_err(|e| Halt::Error(ExecutionError::Invalid(e.to_string())))?;
        if let StepIssue::Ran { report } = &record.issue {
            let duration = Duration::from_millis(report.duration_ms);
            self.replayed += duration;
            self.used += duration;
        }
        Ok((record, evidence.clone()))
    }

    /// Exécute un outil, après la préparation de son composant.
    async fn attempt(&mut self, unit: &Unit, run: u32) -> Result<Attempt, Halt> {
        let Some(image) = &unit.image else {
            return Ok(Attempt::Refused {
                code: GatewayErrorCode::ImageNotAllowed,
                evidence: Vec::new(),
            });
        };
        let mut evidence = Vec::new();
        // La recherche de secrets n'a pas de préparation.
        if let Some(step) = prepare_step_for(unit.tool) {
            let key = (unit.component.clone(), step);
            if !self.prepared.contains_key(&key) {
                let done = self.record(unit, image, step, 1, None).await?;
                self.prepared.insert(key.clone(), done);
            }
            let Some(Some((preparation, proof))) = self.prepared.get(&key).cloned() else {
                return Ok(Attempt::BudgetExhausted);
            };
            match preparation.issue {
                StepIssue::Refused { code } => {
                    return Ok(Attempt::Refused {
                        code,
                        evidence: vec![proof],
                    });
                }
                // Préparation en échec : l'outil ne pourrait rien analyser.
                StepIssue::Ran { report } if !prepared(&report) => {
                    return Ok(Attempt::Observed {
                        observation: Observation::not_run(unit.tool, NotRunReason::NotPrepared),
                        duration_ms: 0,
                        evidence: vec![proof],
                    });
                }
                StepIssue::Ran { .. } => evidence.push(proof),
            }
        }
        let Some((record, proof)) = self
            .record(unit, image, step_for(unit.tool), run, unit.overlay.as_ref())
            .await?
        else {
            return Ok(Attempt::BudgetExhausted);
        };
        evidence.push(proof);
        Ok(match record.issue {
            StepIssue::Refused { code } => Attempt::Refused { code, evidence },
            StepIssue::Ran { report } => Attempt::Observed {
                observation: normalize(unit.tool, &report),
                duration_ms: report.duration_ms,
                evidence,
            },
        })
    }

    /// Exécutions des outils du plan, puis des lots complémentaires.
    async fn run_all(&mut self) -> Result<(Runs, Runs), Halt> {
        let units = units(&self.plan);
        let extra = supplement_units(&self.plan, &units);
        let mut runs = Runs::new();
        for unit in &units {
            let first = self.attempt(unit, 1).await?;
            runs.insert(
                (unit.component.clone(), unit.tool),
                ToolRuns {
                    first,
                    second: None,
                },
            );
        }
        let mut supplements = Runs::new();
        for unit in &extra {
            let first = self.attempt(unit, 1).await?;
            supplements.insert(
                (unit.component.clone(), unit.tool),
                ToolRuns {
                    first,
                    second: None,
                },
            );
        }
        // Secondes exécutions : confirmer les échecs d'abord, répéter le reste ensuite.
        let repeat = |unit: &Unit, confirm: bool, runs: &Runs| {
            is_test_tool(unit.tool)
                && runs
                    .get(&(unit.component.clone(), unit.tool))
                    .and_then(|r| r.first.completed())
                    .is_some_and(|o| {
                        let failed = o.findings_total > 0;
                        if confirm {
                            failed && unit.axes.contains(&Axis::Functional)
                        } else {
                            unit.axes.contains(&Axis::Robustness)
                        }
                    })
        };
        for confirm in [true, false] {
            for unit in &units {
                let key = (unit.component.clone(), unit.tool);
                let missing = runs.get(&key).is_some_and(|r| r.second.is_none());
                if missing && repeat(unit, confirm, &runs) {
                    let second = self.attempt(unit, 2).await?;
                    if let Some(r) = runs.get_mut(&key) {
                        r.second = Some(second);
                    }
                }
            }
        }
        // Lots : confirmation de leurs échecs seulement.
        for unit in &extra {
            let key = (unit.component.clone(), unit.tool);
            let missing = supplements.get(&key).is_some_and(|r| r.second.is_none());
            if missing && repeat(unit, true, &supplements) {
                let second = self.attempt(unit, 2).await?;
                if let Some(r) = supplements.get_mut(&key) {
                    r.second = Some(second);
                }
            }
        }
        Ok((runs, supplements))
    }
}

async fn specifications(
    storage: &Storage,
    version: qmp_storage::VersionId,
) -> Result<Vec<Specification>, StorageError> {
    let mut out = Vec::new();
    for d in storage.documents(version).await? {
        if d.kind != DocumentKind::Specification {
            continue;
        }
        let bytes = storage.artifacts().read(&d.sha256)?;
        out.push(Specification {
            path: d.path,
            sha256: d.sha256,
            provenance: d.provenance,
            content: String::from_utf8_lossy(&bytes).into_owned(),
        });
    }
    Ok(out)
}

async fn drive<H: Host, A: Advisors>(
    storage: &Storage,
    host: &H,
    advisors: &A,
    id: CampaignId,
) -> Result<(), Halt> {
    let record = storage.campaign(id).await?;
    if record.state != CampaignState::Running {
        return Err(Halt::Stopped);
    }
    let stored = storage.campaign_plan(id).await?;
    let covered = stored
        .approved
        .as_ref()
        .is_some_and(|(approved, _)| stored.plan.widenings(approved).is_empty());
    if !covered {
        return Err(Halt::Error(ExecutionError::NotApproved));
    }
    let project = storage
        .project(record.project_id)
        .await?
        .ok_or_else(|| StorageError::NotFound("projet".to_owned()))?;
    // Patch relu depuis son artefact, dont l'empreinte est vérifiée à la lecture.
    let patch: Vec<OverlayFile> = match &stored.plan.patch {
        None => Vec::new(),
        Some(p) => serde_json::from_slice(&storage.artifacts().read(&p.overlay)?)
            .map_err(|e| Halt::Error(ExecutionError::Invalid(e.to_string())))?,
    };
    let mut session = Session {
        storage,
        host,
        campaign: id,
        source: project.source,
        sha: record.commit_sha,
        plan: stored.plan,
        started: Instant::now(),
        replayed: Duration::ZERO,
        used: Duration::ZERO,
        exhausted: false,
        pulled: BTreeSet::new(),
        prepared: BTreeMap::new(),
        patch,
    };
    let (runs, supplements) = session.run_all().await?;
    let requirements = extract(&specifications(storage, record.version).await?);
    let mut result = assess(&Assessment {
        campaign: id,
        plan: &session.plan,
        plan_sha256: &stored.sha256,
        runs: &runs,
        supplements: &supplements,
        requirements: &requirements,
        budget: BudgetUse {
            allowed_seconds: session.allowed().as_secs(),
            used_seconds: session.used.as_secs(),
            exhausted: session.exhausted,
        },
    });
    // Requalification : comparaison avec le résultat de la campagne d'origine.
    if let Some(patch) = &session.plan.patch {
        result.limits.push(Limit::PatchedCopy);
        match storage.campaign_result(patch.base_campaign).await? {
            Some(before) => {
                result.comparison = Some(patches::compare(patch.base_campaign, &before, &result));
            }
            None => result.limits.push(Limit::BaseResultUnavailable),
        }
    }
    // Avis IA consultatifs, à part : les statuts déterministes sont déjà fixés.
    let outcome = advice::review(
        storage,
        advisors,
        &session.plan.ai,
        &mut result,
        session.remaining(),
    )
    .await?;
    if outcome == advice::AiOutcome::Suspended {
        // Fournisseur IA à reprendre : rien n'est publié, les étapes faites sont gardées.
        return Err(Halt::Pause);
    }
    storage.complete_campaign(id, &result).await?;
    Ok(())
}

/// Exécute ou reprend une campagne à l'état `running`, jusqu'à son résultat, sa mise en pause ou
/// son annulation. Une seule exécution à la fois par campagne : à la charge de l'appelant.
///
/// # Errors
/// [`ExecutionError`] : la campagne est passée à `failed` si elle était encore en cours.
pub async fn execute<H: Host, A: Advisors>(
    storage: &Storage,
    host: &H,
    advisors: &A,
    id: CampaignId,
) -> Result<RunEnd, ExecutionError> {
    let end = match drive(storage, host, advisors, id).await {
        Ok(()) => RunEnd::Completed,
        Err(Halt::Stopped) => RunEnd::Stopped,
        Err(Halt::Pause) => match storage.transition_campaign(id, CampaignState::Paused).await {
            // Dépendances préparées conservées : la reprise en a besoin.
            Ok(_) => return Ok(RunEnd::Paused),
            // Annulée entre-temps.
            Err(StorageError::Transition(_) | StorageError::Conflict(_)) => RunEnd::Stopped,
            Err(e) => return Err(e.into()),
        },
        Err(Halt::Error(e)) => {
            // Au mieux : l'erreur d'origine est celle à rapporter.
            let _ = storage.transition_campaign(id, CampaignState::Failed).await;
            release(host, id).await;
            return Err(e);
        }
    };
    release(host, id).await;
    Ok(end)
}

/// Supprime les dépendances préparées. Au mieux : elles ne contiennent aucune preuve.
async fn release<H: Host>(host: &H, id: CampaignId) {
    let _ = host
        .call(
            GatewayOperation::RunnerRelease { campaign_id: id },
            Duration::from_mins(2),
        )
        .await;
}

#[cfg(test)]
mod tests;
