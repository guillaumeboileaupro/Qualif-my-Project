//! Résultat d'une campagne (F05, F06, F09 ; T10) : statut de chaque contrôle et de chaque exigence,
//! avec sa justification et ses preuves.
//!
//! Un statut « conforme » ne vaut que pour le contrôle ou l'exigence qui le porte, dans les
//! limites listées. Il ne vaut jamais certification (F09).

use qmp_domain::{Axis, CommitSha, ControlStatus, Provenance, RelativeDocPath};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    api::CampaignId,
    gateway::{ArtifactRef, GatewayErrorCode},
    observation::{Coverage, Finding, NotRunReason, TestCounts, Usage},
    plan::{AiProvider, ComponentRoot, Language, Tool, UnverifiedTechnology},
};

/// Priorité par risque, du plus faible au plus fort.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
}

/// Solidité d'une anomalie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Confirmation {
    /// Reproduite à l'identique par deux exécutions indépendantes.
    Reproduced,
    /// Avis publié pour la version exacte de la dépendance. L'exploitabilité dans le projet n'est
    /// pas évaluée.
    PublishedAdvisory,
    /// Non confirmée : signalée une seule fois, ou par analyse statique seulement.
    Unconfirmed,
}

/// Anomalie rapportée par un outil.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Anomaly {
    pub finding: Finding,
    pub risk: Risk,
    pub confirmation: Confirmation,
}

/// Raison d'un statut, stable et exploitable par programme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum VerdictReason {
    /// Le contrôle s'est exécuté en entier sans anomalie.
    NoAnomaly,
    /// Anomalie reproduite par une seconde exécution.
    ReproducedAnomaly,
    /// Dépendance visée par un avis de sécurité publié.
    KnownVulnerability,
    /// Anomalies signalées mais non confirmées.
    UnconfirmedAnomaly,
    /// Deux exécutions identiques donnent des résultats différents.
    UnstableResults,
    /// L'outil n'a pas tout analysé : l'absence d'anomalie ne prouve rien.
    PartialAnalysis,
    /// Rien à contrôler (aucune dépendance).
    NothingToCheck,
    /// Résultats identiques sur deux exécutions ; entrées invalides, limites et récupération ne
    /// sont pas testées.
    RepeatabilityOnly,
    /// Mesures fournies, sans seuil validé pour en juger.
    NoValidatedThreshold,
    /// L'outil n'a pas produit de rapport exploitable.
    ToolNotRun { cause: NotRunReason },
    /// La passerelle a refusé l'étape.
    StepRefused { cause: GatewayErrorCode },
    /// Budget de temps épuisé avant l'étape.
    BudgetExhausted,
    /// Aucun outil enregistré pour cet axe.
    NoRegisteredTool,
    /// Exigence : tous les tests liés ont réussi.
    LinkedTestsPassed,
    /// Exigence : un test lié échoue de façon reproductible.
    LinkedTestFailed,
    /// Exigence : aucun test exécuté ne porte son identifiant.
    NoLinkedTest,
    /// Exigence inférée, non validée par l'utilisateur.
    RequirementNotValidated,
    /// Aucun test complémentaire n'a été collecté par l'outil (nom ou emplacement non reconnu).
    NoSupplementaryTest,
}

/// Mesures d'une exécution de l'outil de test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunMeasure {
    /// Durée totale de l'étape conteneurisée, en millisecondes.
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

/// Résultat d'un contrôle du plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ControlResult {
    /// Identifiant dans cette campagne : rang du contrôle dans le plan (`C1`, `C2`...).
    pub id: String,
    pub component: ComponentRoot,
    pub axis: Axis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<Tool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_version: Option<String>,
    pub status: ControlStatus,
    pub reason: VerdictReason,
    /// Explication lisible du statut.
    pub justification: String,
    /// Risque des anomalies, ou risque laissé sans réponse par un contrôle non vérifié.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<Risk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<TestCounts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<u32>,
    /// Une mesure par exécution (axes robustesse et performances).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub measures: Vec<RunMeasure>,
    /// Triées par risque décroissant.
    pub anomalies: Vec<Anomaly>,
    /// Anomalies rapportées par l'outil, y compris celles au-delà de la liste.
    pub anomalies_total: u32,
    /// Fichiers non analysés ou dépendances ignorées par l'outil ; absent si aucun.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_analysed: Option<u32>,
    /// Enregistrements d'étapes (artefacts) sur lesquels repose le statut.
    pub evidence: Vec<ArtifactRef>,
    /// Contrôle de tests complémentaires (`S1`, `S2`...) : empreinte du lot exécuté. Seuls les
    /// tests ajoutés par le lot sont jugés, par différence avec la suite existante.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplement: Option<ArtifactRef>,
}

/// Issue d'un test lié à une exigence.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum TracedOutcome {
    Passed,
    /// Échec reproduit.
    Failed,
    /// Échec non reproduit, ou non rejoué.
    Unconfirmed,
}

/// Lien exigence / test / preuve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    /// Contrôle qui a exécuté le test ([`ControlResult::id`]).
    pub control: String,
    pub test: String,
    pub outcome: TracedOutcome,
}

/// Résultat d'une exigence lue dans les spécifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequirementResult {
    pub id: String,
    pub text: String,
    pub document: RelativeDocPath,
    pub document_sha256: ArtifactRef,
    /// Ligne de l'exigence dans le document (à partir de 1).
    pub line: u32,
    pub provenance: Provenance,
    pub status: ControlStatus,
    pub reason: VerdictReason,
    pub justification: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<Risk>,
    pub traces: Vec<Trace>,
}

/// Limite de la campagne, à publier avec le résultat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum Limit {
    /// Le résultat ne vaut pas certification et ne se déduit pas de la seule réussite des tests.
    NotACertification,
    /// Axes exclus par le périmètre choisi.
    AxesNotSelected { axes: Vec<Axis> },
    /// Composants détectés mais exclus par le périmètre choisi.
    ComponentsNotSelected { components: Vec<ComponentRoot> },
    /// Seuls les tests existants du dépôt sont exécutés.
    ExistingTestsOnly,
    /// Aucune recherche de secrets dans le code. Résultats antérieurs à la recherche de secrets
    /// seulement : n'est plus produite.
    NoSecretScan,
    /// Secrets recherchés dans les fichiers du commit qualifié seulement : l'historique Git
    /// (secrets supprimés depuis) n'est pas analysé. Résultats antérieurs à l'analyse de
    /// l'historique seulement : n'est plus produite.
    SecretHistoryNotScanned,
    /// Historique Git superficiel (clone `--depth`) : les commits antérieurs à sa limite ne sont
    /// pas analysés par la recherche de secrets.
    SecretHistoryShallow,
    /// Robustesse limitée à la répétition des tests existants.
    RobustnessRepeatOnly,
    /// Budget de temps épuisé : des étapes n'ont pas été exécutées.
    BudgetExhausted,
    /// Dépendances sans verrou : versions non reproductibles.
    DependenciesNotLocked { component: ComponentRoot },
    /// Technologie sans adaptateur ou sans manifeste.
    TechnologyNotVerified { language: Language, files: u64 },
    /// Aucune exigence identifiée dans les documents reçus.
    NoRequirement,
    /// Exigences au-delà de la limite, non évaluées.
    RequirementsTruncated { ignored: u32 },
    /// Même identifiant défini plusieurs fois avec des textes différents : la première définition
    /// est retenue.
    DuplicateRequirement { id: String },
    /// Les tests de cet outil ne sont pas nommés dans son rapport : aucun lien avec les exigences.
    TestsNotNamed { tool: Tool },
    /// Avis IA consultatifs : ils ne modifient aucun statut et peuvent se tromper.
    AiAdvisoryOnly,
    /// Analyse IA suspendue avant la fin : contrôles à anomalies non examinés.
    AiSuspended { unreviewed: u32 },
    /// Tests complémentaires soumis par l'API : exécutés sur une copie jetable, jamais intégrés
    /// au dépôt ; leur pertinence n'est pas validée par l'outil.
    SupplementaryTestsNotIntegrated,
    /// Requalification d'un patch : le résultat porte sur la copie patchée, pas sur le dépôt.
    PatchedCopy,
    /// Résultat de la campagne d'origine indisponible (purgé) : pas de comparaison.
    BaseResultUnavailable,
}

/// Nombre d'éléments par statut.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusCounts {
    pub conforme: u32,
    pub non_conforme: u32,
    pub non_verifie: u32,
    pub non_applicable: u32,
}

impl StatusCounts {
    /// Compte les statuts d'une liste.
    #[must_use]
    pub fn of(statuses: impl IntoIterator<Item = ControlStatus>) -> Self {
        let mut out = Self::default();
        for status in statuses {
            let slot = match status {
                ControlStatus::Conforme => &mut out.conforme,
                ControlStatus::NonConforme => &mut out.non_conforme,
                ControlStatus::NonVerifie => &mut out.non_verifie,
                ControlStatus::NonApplicable => &mut out.non_applicable,
            };
            *slot = slot.saturating_add(1);
        }
        out
    }
}

/// Budget de temps : accordé par le plan, consommé par les étapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetUse {
    pub allowed_seconds: u64,
    /// Durée cumulée des étapes enregistrées.
    pub used_seconds: u64,
    pub exhausted: bool,
}

/// Avis d'un fournisseur IA sur les anomalies d'un contrôle (F08). Données non fiables : jamais
/// exécutées, jamais utilisées pour changer un statut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiOpinion {
    /// Les anomalies semblent réelles.
    LikelyReal,
    /// Les anomalies semblent des faux positifs ; à confirmer par une preuve objective.
    LikelyFalsePositive,
    Undetermined,
}

/// Réponse d'un fournisseur, validée par le schéma de sortie demandé.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AiAnswer {
    pub opinion: AiOpinion,
    /// Raisonnement résumé.
    pub rationale: String,
    /// Vérification objective proposée pour trancher.
    pub next_check: String,
}

/// Avis rendu par un fournisseur, avec sa preuve (prompt envoyé et réponse).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AiVerdict {
    pub provider: AiProvider,
    /// Modèle exact (nom et empreinte pour Ollama).
    pub model: String,
    pub answer: AiAnswer,
    /// Réponse reprise du cache (même SHA, même contexte, même modèle).
    pub cached: bool,
    pub evidence: ArtifactRef,
}

/// Avis IA sur un contrôle, et confrontation éventuelle par un second fournisseur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AiAssessment {
    /// Contrôle examiné ([`ControlResult::id`]).
    pub control: String,
    pub primary: AiVerdict,
    /// Second avis, demandé pour un risque élevé ou une anomalie jugée fausse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confrontation: Option<AiVerdict>,
    /// Les deux avis divergent : examen humain nécessaire.
    pub divergent: bool,
}

/// Échec d'un fournisseur IA pendant la campagne.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AiFailure {
    /// Fournisseur non pris en charge par cette version (CLI cloud : décision D1 non confirmée).
    NotSupported,
    /// Fournisseur prévu au plan mais non configuré (Ollama sans adresse ni modèle).
    NotConfigured,
    /// Fournisseur injoignable, modèle absent ou délai dépassé.
    Unavailable,
    /// Quota de l'abonnement épuisé.
    QuotaExhausted,
    /// Réponse non conforme au schéma demandé.
    InvalidOutput,
}

/// Fournisseur écarté ou en échec, et pourquoi.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct AiProviderIssue {
    pub provider: AiProvider,
    pub failure: AiFailure,
}

/// Analyse IA consultative de la campagne.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AiReview {
    /// Par risque décroissant des contrôles.
    pub assessments: Vec<AiAssessment>,
    /// Contrôles à anomalies non examinés (fournisseurs épuisés, budget ou limite d'appels).
    pub unreviewed: Vec<String>,
    pub provider_issues: Vec<AiProviderIssue>,
    /// Appels réellement adressés aux fournisseurs, reprises comprises.
    pub calls: u32,
    pub cache_hits: u32,
}

/// Résultat complet d'une campagne.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignResult {
    pub campaign_id: CampaignId,
    pub commit_sha: CommitSha,
    /// Empreinte du plan exécuté.
    pub plan_sha256: ArtifactRef,
    pub controls_summary: StatusCounts,
    pub requirements_summary: StatusCounts,
    /// Triés par risque décroissant, puis dans l'ordre du plan.
    pub controls: Vec<ControlResult>,
    /// Triées par risque décroissant, puis dans l'ordre des documents.
    pub requirements: Vec<RequirementResult>,
    pub unverified: Vec<UnverifiedTechnology>,
    pub limits: Vec<Limit>,
    pub budget: BudgetUse,
    /// Présente si le plan approuvé autorise au moins un fournisseur IA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiReview>,
    /// Requalification d'un patch : comparaison avec la campagne d'origine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<Comparison>,
}

/// Issue d'un patch candidat, de la plus défavorable à la plus favorable.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PatchOutcome {
    /// Des tests ont disparu ou sont ignorés : le patch affaiblit les tests (refusé, F10).
    Weakens,
    /// Affaiblissement impossible à exclure : voir [`Weakening::NotCheckable`].
    Unverified,
    /// Au moins un statut se dégrade ou un échec apparaît.
    Regresses,
    /// Aucun changement observé.
    NoChange,
    /// Au moins un échec disparaît ou un statut s'améliore, sans dégradation.
    Improves,
}

/// Changement de statut d'un contrôle (`C1`, `S1`...) ou d'une exigence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusChange {
    pub id: String,
    pub before: ControlStatus,
    pub after: ControlStatus,
}

/// Échec de test apparu ou disparu, dans un contrôle.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TestChange {
    pub control: String,
    pub test: String,
}

/// Affaiblissement des tests d'un contrôle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Weakening {
    /// Moins de tests exécutés qu'avant.
    TestsRemoved {
        control: String,
        before: u32,
        after: u32,
    },
    /// Plus de tests ignorés qu'avant.
    TestsSkipped {
        control: String,
        before: u32,
        after: u32,
    },
    /// Contrôle ou exigence (`control`) dont l'avant ou l'après ne peut pas être comparé : comptes
    /// de tests absents, échecs au-delà de la liste nommée, plus contrôlé, analyse devenue absente
    /// ou partielle, ou non conforme devenu non vérifié.
    NotCheckable { control: String },
}

/// Nombre d'anomalies d'un contrôle hors tests (sécurité, dépendances...), avant et après.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnomalyChange {
    pub control: String,
    pub before: u32,
    pub after: u32,
}

/// Comparaison avant / après d'une requalification (F10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Comparison {
    pub base_campaign: CampaignId,
    pub outcome: PatchOutcome,
    /// Contrôles dont le statut change.
    pub controls: Vec<StatusChange>,
    /// Exigences dont le statut change.
    pub requirements: Vec<StatusChange>,
    /// Échecs de test disparus.
    pub fixed: Vec<TestChange>,
    /// Échecs de test apparus.
    pub regressions: Vec<TestChange>,
    /// Contrôles hors tests dont le nombre d'anomalies change.
    pub anomalies: Vec<AnomalyChange>,
    pub weakened: Vec<Weakening>,
}
