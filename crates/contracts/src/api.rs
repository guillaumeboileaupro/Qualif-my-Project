//! DTO de l'API REST locale v1 (ARCHITECTURE.md, « Contrats REST proposés »).

use std::collections::BTreeSet;

use qmp_domain::{
    Axis, CampaignState, CommitSha, DocumentKind, GitRef, InvalidValue, Provenance,
    RelativeDocPath, RepoSlug, SubmittedProvenance,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    gateway::{ArtifactRef, OverlayFile, StepId},
    plan::{AiProvider, CampaignPlan, ComponentRoot, Permission, ResourceBudget, Tool},
    result::PatchOutcome,
};

/// Nombre maximal de documents par requête d'ingestion.
pub const MAX_DOCUMENTS: usize = 200;
/// Taille maximale du contenu d'un document (caractères).
pub const MAX_DOCUMENT_CHARS: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ProjectId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct CampaignId(pub Uuid);

/// Origine du dépôt à qualifier (F01).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectSource {
    /// Dépôt GitHub `owner/repo`, résolu par la passerelle hôte avec les identifiants de l'hôte.
    Github { repo: RepoSlug },
    /// Dépôt local. Le chemin est vérifié par la passerelle contre les racines autorisées de l'hôte.
    Local { path: LocalRepoPath },
}

/// Chemin absolu et normalisé d'un dépôt local. La passerelle vérifie en plus qu'il se trouve
/// sous une racine autorisée et résout les liens symboliques avant tout accès.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LocalRepoPath(String);

qmp_domain::string_schema!(
    LocalRepoPath,
    r"^(/(?!\.{1,2}(/|$))[^/\x00-\x1f\x7f-\x9f]+)+$",
    2,
    4096
);

impl TryFrom<String> for LocalRepoPath {
    type Error = InvalidValue;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let ok = (2..=4096).contains(&value.len())
            && value.starts_with('/')
            && !value.chars().any(char::is_control)
            && value[1..]
                .split('/')
                .all(|seg| !seg.is_empty() && seg != "." && seg != "..");
        if ok {
            Ok(Self(value))
        } else {
            Err(InvalidValue::new("path", "chemin absolu normalise attendu"))
        }
    }
}

impl LocalRepoPath {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<LocalRepoPath> for String {
    fn from(value: LocalRepoPath) -> Self {
        value.0
    }
}

/// `POST /v1/projects`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterProjectRequest {
    pub source: ProjectSource,
    /// Référence résolue en SHA exact à l'enregistrement (F01).
    pub git_ref: GitRef,
}

/// Projet enregistré.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: ProjectId,
    pub source: ProjectSource,
    pub git_ref: GitRef,
    /// SHA figé pour `git_ref` lors de ce dernier enregistrement ; l'instantané correspondant
    /// existe. Un déplacement ultérieur de la ref ne le modifie pas.
    pub commit_sha: CommitSha,
    /// Identifiant numérique GitHub, si résolu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_id: Option<u64>,
}

/// Document transmis par un skill (F02).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmittedDocument {
    pub path: RelativeDocPath,
    pub kind: DocumentKind,
    /// `validated` est refusé : seule l'application valide un document.
    pub provenance: SubmittedProvenance,
    #[schemars(length(max = 1_048_576))]
    pub content: String,
}

/// `POST /v1/projects/{id}/documents`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitDocumentsRequest {
    pub commit_sha: CommitSha,
    #[schemars(length(min = 1, max = 200))]
    pub documents: Vec<SubmittedDocument>,
}

/// Périmètre d'une campagne (F04) : automatique (tous les contrôles applicables), ou axes choisis
/// (au moins un), éventuellement restreints à certains composants détectés.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum CampaignScope {
    /// Variante struct (et non unitaire) pour que `deny_unknown_fields` refuse un `axes` parasite.
    Automatic {},
    Custom {
        axes: AxisSet,
        /// Racines des composants retenus ; absent : tous les composants détectés.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(length(min = 1, max = 100))]
        components: Option<BTreeSet<ComponentRoot>>,
    },
}

/// Ensemble d'axes non vide et sans doublon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Axis>", into = "Vec<Axis>")]
pub struct AxisSet(BTreeSet<Axis>);

impl AxisSet {
    #[must_use]
    pub const fn axes(&self) -> &BTreeSet<Axis> {
        &self.0
    }
}

impl TryFrom<Vec<Axis>> for AxisSet {
    type Error = InvalidValue;
    fn try_from(value: Vec<Axis>) -> Result<Self, Self::Error> {
        let len = value.len();
        let set: BTreeSet<Axis> = value.into_iter().collect();
        if set.is_empty() || set.len() != len {
            Err(InvalidValue::new("axes", "au moins un axe, sans doublon"))
        } else {
            Ok(Self(set))
        }
    }
}

impl From<AxisSet> for Vec<Axis> {
    fn from(value: AxisSet) -> Self {
        value.0.into_iter().collect()
    }
}

impl JsonSchema for AxisSet {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "AxisSet".into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let item = generator.subschema_for::<Axis>();
        schemars::json_schema!({ "type": "array", "items": item, "minItems": 1, "uniqueItems": true })
    }
}

/// Usage de l'IA demandé pour une campagne (F08, F15). Désactivée par défaut.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AiRequest {
    #[schemars(length(max = 3))]
    pub providers: BTreeSet<AiProvider>,
    /// Consentement explicite à l'envoi de données du dépôt à un fournisseur cloud ; obligatoire
    /// pour Claude Code ou Codex.
    #[serde(default)]
    pub cloud_data_consent: bool,
}

/// `POST /v1/campaigns` : prépare un plan ; rien ne s'exécute avant approbation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateCampaignRequest {
    pub project_id: ProjectId,
    pub commit_sha: CommitSha,
    pub scope: CampaignScope,
    #[serde(default)]
    pub ai: AiRequest,
    /// Budget ; absent : budget par défaut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ResourceBudget>,
}

/// `POST /v1/campaigns/{id}/plan` : révise le périmètre, l'IA ou le budget d'une campagne en
/// attente d'approbation ou en pause. Une révision qui élargit les permissions exige une nouvelle
/// approbation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RevisePlanRequest {
    pub scope: CampaignScope,
    #[serde(default)]
    pub ai: AiRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ResourceBudget>,
}

/// `POST /v1/campaigns/{id}/supplements` : dépose, remplace ou retire (liste vide) le lot de tests
/// complémentaires d'un composant et d'un outil de test. Campagne en attente d'approbation ou en
/// pause ; le plan change et doit être approuvé à nouveau.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SupplementRequest {
    pub component: ComponentRoot,
    pub tool: Tool,
    #[schemars(length(max = 20))]
    pub files: Vec<OverlayFile>,
}

/// `POST /v1/campaigns/{id}/requalifications` : patch candidat sur une campagne terminée. Crée une
/// campagne de requalification au même SHA, avec le plan approuvé de la campagne d'origine et le
/// patch ; elle attend l'approbation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequalifyRequest {
    /// Fichiers remplacés ou ajoutés, contenu complet. Jamais un fichier de test.
    #[schemars(length(min = 1, max = 20))]
    pub files: Vec<OverlayFile>,
}

/// Fichier d'un patch exporté.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportedFile {
    pub path: RelativeDocPath,
    /// Empreinte attendue du fichier avant application ; absente pour un fichier ajouté.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<ArtifactRef>,
    pub content: String,
}

/// `GET /v1/campaigns/{id}/patch` : patch vérifié, à appliquer par l'utilisateur. Disponible
/// seulement si la requalification l'a jugé `improves`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchExport {
    pub campaign_id: CampaignId,
    pub base_campaign: CampaignId,
    pub commit_sha: CommitSha,
    pub outcome: PatchOutcome,
    pub files: Vec<ExportedFile>,
}

/// `POST /v1/campaigns/{id}/approve` : approuve exactement le plan présenté.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApproveCampaignRequest {
    /// Empreinte `plan_sha256` du plan lu par l'utilisateur.
    pub plan_sha256: ArtifactRef,
}

/// État d'approbation du plan courant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    /// Empreinte du dernier plan approuvé.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_plan_sha256: Option<ArtifactRef>,
    /// Le plan courant doit être approuvé avant toute exécution.
    pub required: bool,
    /// Permissions élargies par rapport au plan approuvé.
    pub widened: Vec<Permission>,
}

/// Plan courant d'une campagne et état de son approbation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanView {
    pub plan: CampaignPlan,
    /// SHA-256 du plan sérialisé : à renvoyer pour l'approuver.
    pub sha256: ArtifactRef,
    pub approval: Approval,
}

/// État public d'une campagne, avec son plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Campaign {
    pub id: CampaignId,
    pub project_id: ProjectId,
    pub commit_sha: CommitSha,
    pub scope: CampaignScope,
    pub state: CampaignState,
    /// Absent après une purge : le plan et son approbation sont supprimés avec la campagne.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planning: Option<PlanView>,
    /// Résumé gardé après la purge, sur choix de l'utilisateur.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<PurgeSummary>,
}

/// Ce qui reste d'une campagne purgée si l'utilisateur a demandé un résumé.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PurgeSummary {
    pub campaign_id: CampaignId,
    pub project_id: ProjectId,
    pub commit_sha: CommitSha,
    pub scope: CampaignScope,
    /// Secondes Unix (UTC).
    pub created_at: i64,
    /// Empreinte du manifeste de l'archive exportée.
    pub export_manifest_sha256: ArtifactRef,
    pub exported_at: i64,
    pub purged_at: i64,
}

/// Taille maximale d'une archive d'export (octets).
pub const MAX_EXPORT_BYTES: usize = 256 * 1024 * 1024;

/// `POST /v1/campaigns/{id}/export` : le client a reçu et vérifié l'archive de cette empreinte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordExportRequest {
    pub archive_sha256: ArtifactRef,
}

/// `DELETE /v1/campaigns/{id}` : suppression définitive, confirmée par l'empreinte de l'archive
/// que l'utilisateur détient.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PurgeRequest {
    pub archive_sha256: ArtifactRef,
    #[serde(default)]
    pub keep_summary: bool,
}

/// `manifest.json` d'une archive : tous ses autres fichiers, dans l'ordre. Une empreinte prouve
/// l'intégrité, pas l'auteur ; `manifest.sig` signe les octets de ce fichier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportManifest {
    pub format_version: u32,
    /// Version de Qualif-my-Project qui a produit l'archive.
    pub generator_version: String,
    pub campaign_id: CampaignId,
    pub commit_sha: CommitSha,
    pub plan_sha256: ArtifactRef,
    pub files: Vec<ManifestFile>,
}

/// `GET /v1/signing-key` : clé publique des archives exportées, à transmettre à leurs
/// destinataires par un autre canal que l'archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublicSigningKey {
    /// Clé Ed25519, PEM.
    pub public_key_pem: String,
    /// Empreinte SHA-256 de la clé brute.
    pub sha256: ArtifactRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ManifestFile {
    pub path: RelativeDocPath,
    pub sha256: ArtifactRef,
    pub size: u64,
    /// Un secret reconnu a été retiré : le contenu diffère de l'original.
    pub redacted: bool,
}

/// Éléments renvoyés au plus par une liste.
pub const MAX_LISTED: usize = 200;

/// Projet d'une liste.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectSummary {
    pub id: ProjectId,
    pub source: ProjectSource,
    /// Dernière référence enregistrée.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<GitRef>,
    /// Secondes depuis l'époque Unix.
    pub created_at: i64,
}

/// `GET /v1/projects` : du plus récent au plus ancien.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectList {
    #[schemars(length(max = 200))]
    pub projects: Vec<ProjectSummary>,
    /// Des éléments plus anciens ne sont pas listés.
    pub truncated: bool,
}

/// Campagne d'une liste, sans son plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignSummary {
    pub id: CampaignId,
    pub project_id: ProjectId,
    pub source: ProjectSource,
    pub commit_sha: CommitSha,
    pub state: CampaignState,
    /// Secondes depuis l'époque Unix.
    pub created_at: i64,
    pub updated_at: i64,
}

/// `GET /v1/campaigns` : de la plus récente à la plus ancienne.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignList {
    #[schemars(length(max = 200))]
    pub campaigns: Vec<CampaignSummary>,
    /// Des éléments plus anciens ne sont pas listés.
    pub truncated: bool,
}

/// Avancement d'une étape enregistrée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    /// Commencée : en cours, ou interrompue et à rejouer à la reprise.
    Started,
    Completed,
}

/// Étape d'une campagne.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignStep {
    pub step: StepId,
    pub state: StepState,
    pub attempt: u32,
    /// Secondes depuis l'époque Unix.
    pub updated_at: i64,
    /// Preuves enregistrées, lisibles par `GET /v1/campaigns/{id}/artifacts/{sha256}`.
    pub evidence: Vec<ArtifactRef>,
}

/// `GET /v1/campaigns/{id}/steps` : étapes déjà vues, de la plus ancienne à la plus récente. Le
/// nombre total n'est pas connu d'avance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignSteps {
    pub steps: Vec<CampaignStep>,
}

/// Sort d'un document reçu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptStatus {
    Created,
    /// Même contenu et même provenance déjà reçus : requête rejouée sans effet.
    Unchanged,
    Replaced,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentReceipt {
    pub path: RelativeDocPath,
    pub status: ReceiptStatus,
    pub provenance: Provenance,
}

/// Réponse de `POST /v1/projects/{id}/documents`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitDocumentsResponse {
    pub commit_sha: CommitSha,
    pub documents: Vec<DocumentReceipt>,
    /// Natures attendues (spécification, architecture, AGENTS, README) encore absentes pour ce
    /// SHA : le référentiel est partiel (F02).
    pub missing_kinds: Vec<DocumentKind>,
    /// Au moins un document reçu pour ce SHA est `inferred` : le référentiel proposé doit être
    /// validé par l'utilisateur avant de servir d'exigence.
    pub requires_validation: bool,
}

/// Codes d'erreur stables de l'API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unauthorized,
    ForbiddenOrigin,
    PayloadTooLarge,
    UnsupportedMediaType,
    MalformedJson,
    SchemaViolation,
    InvalidValue,
    NotFound,
    NotImplemented,
    /// Passerelle hôte injoignable : erreur temporaire, la requête peut être rejouée.
    GatewayUnavailable,
    /// Dossier local hors des racines autorisées.
    PathNotAllowed,
    /// Dépôt introuvable ou inaccessible avec les identifiants de l'hôte.
    RepoUnavailable,
    RefNotFound,
    SnapshotTooLarge,
    /// Document déclaré `documented` absent de l'instantané ou différent de celui-ci.
    DocumentMismatch,
    /// Modification refusée d'une ressource figée (document validé par l'utilisateur).
    Conflict,
    /// Opération impossible dans l'état actuel de la campagne.
    InvalidState,
    /// Le plan a changé depuis sa lecture : le relire avant de l'approuver.
    PlanMismatch,
    /// Le plan courant n'est pas couvert par l'approbation : nouvelle approbation requise.
    ApprovalRequired,
    Internal,
}

/// Corps d'erreur. `message` ne reprend jamais le contenu soumis (pas d'écho de secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    /// Pointeurs JSON (RFC 6901) des champs fautifs, sans leurs valeurs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
}

/// `GET /v1/health`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Health {
    pub status: String,
    pub api_version: String,
}
