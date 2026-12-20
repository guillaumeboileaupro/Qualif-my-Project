//! Protocole de la passerelle hôte `qmp-gateway` (décision D2, docs/T01-faisabilite.md §4).
//!
//! Opérations fermées et typées : aucun champ ne transporte une commande, un argument shell,
//! une option Docker ou un chemin hôte arbitraire. L'argv est construit par la passerelle.

use qmp_domain::{CommitSha, GitRef, ImageDigest, InvalidValue, RelativeDocPath};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    api::{CampaignId, ProjectSource},
    plan::ComponentRoot,
};

/// Version du protocole acceptée par la passerelle.
pub const GATEWAY_PROTOCOL_VERSION: u32 = 1;
/// Taille maximale d'un message (octets).
pub const MAX_GATEWAY_MESSAGE_BYTES: usize = 64 * 1024;
/// Taille maximale d'une réponse (octets) : un manifeste d'instantané peut être volumineux.
pub const MAX_GATEWAY_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Enveloppe d'une requête.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GatewayRequest {
    #[schemars(range(min = 1, max = 1))]
    pub protocol_version: u32,
    pub operation: GatewayOperation,
}

/// Identifiant d'étape d'adaptateur ; la passerelle le traduit en argv via un registre figé (T06).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct StepId(String);

qmp_domain::string_schema!(StepId, r"^[a-z0-9][a-z0-9_-]{0,63}$", 1, 64);

impl TryFrom<String> for StepId {
    type Error = InvalidValue;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let ok = (1..=64).contains(&value.len())
            && value
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && value
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if ok {
            Ok(Self(value))
        } else {
            Err(InvalidValue::new(
                "step",
                "identifiant [a-z0-9_-]{1,64} attendu",
            ))
        }
    }
}

impl StepId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<StepId> for String {
    fn from(value: StepId) -> Self {
        value.0
    }
}

/// Référence d'artefact local par empreinte SHA-256 (prompt, schéma de sortie).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ArtifactRef(String);

qmp_domain::string_schema!(ArtifactRef, r"^[0-9a-f]{64}$", 64, 64);

impl TryFrom<String> for ArtifactRef {
    type Error = InvalidValue;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(value))
        } else {
            Err(InvalidValue::new(
                "artifact",
                "empreinte SHA-256 hexadecimale attendue",
            ))
        }
    }
}

impl ArtifactRef {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<ArtifactRef> for String {
    fn from(value: ArtifactRef) -> Self {
        value.0
    }
}

/// Limites demandées ; la passerelle applique en plus ses propres plafonds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceLimits {
    /// Millièmes de CPU.
    #[schemars(range(min = 100, max = 8000))]
    pub cpu_millis: u32,
    #[schemars(range(min = 64, max = 16384))]
    pub memory_mib: u32,
    #[schemars(range(min = 16, max = 4096))]
    pub pids: u32,
    #[schemars(range(min = 1, max = 21600))]
    pub timeout_seconds: u32,
    #[schemars(range(min = 16, max = 16384))]
    pub scratch_mib: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiProvider {
    ClaudeCode,
    Codex,
    Ollama,
}

/// Opérations autorisées.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum GatewayOperation {
    /// Résout une référence en SHA exact (et l'identifiant numérique GitHub si disponible).
    /// Dépôt GitHub : miroir nu local mis à jour avec les identifiants de l'hôte. Dépôt local :
    /// chemin canonique obligatoirement sous une racine autorisée par la passerelle.
    GitResolve {
        source: ProjectSource,
        git_ref: GitRef,
    },
    /// Instantané en lecture seule d'un SHA, rangé par la passerelle sous sa racine
    /// d'instantanés ; renvoie le manifeste (empreinte de chaque fichier).
    GitSnapshot {
        source: ProjectSource,
        commit_sha: CommitSha,
    },
    /// Exécute une étape du registre figé de la passerelle dans un conteneur durci, jusqu'à sa
    /// fin. L'instantané du SHA est monté en lecture seule et copié dans un espace jetable. Le
    /// durcissement et le réseau (coupé, sauf étape de préparation du registre) ne sont pas
    /// paramétrables ; les limites sont plafonnées par la passerelle. L'étape s'exécute dans le
    /// dossier du composant. Une étape de préparation archive les dépendances qu'elle a
    /// installées ; les étapes suivantes du même composant et du même SHA les retrouvent.
    RunnerRun {
        campaign_id: CampaignId,
        source: ProjectSource,
        commit_sha: CommitSha,
        component: ComponentRoot,
        image: ImageDigest,
        step: StepId,
        limits: ResourceLimits,
        /// Fichiers nouveaux posés sur la copie jetable avant l'étape (tests complémentaires) ;
        /// jamais un fichier de l'instantané. Au plus [`MAX_SUPPLEMENT_FILES`](crate::plan::MAX_SUPPLEMENT_FILES),
        /// [`MAX_OVERLAY_BYTES`](crate::plan::MAX_OVERLAY_BYTES) en JSON.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[schemars(length(max = 20))]
        overlay: Vec<OverlayFile>,
        /// Patch candidat posé avant `overlay` : un fichier peut remplacer un fichier de
        /// l'instantané, jamais un dossier. `patch` et `overlay` tiennent ensemble dans
        /// [`MAX_OVERLAY_BYTES`](crate::plan::MAX_OVERLAY_BYTES).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[schemars(length(max = 20))]
        patch: Vec<OverlayFile>,
    },
    /// Arrête et supprime les conteneurs étiquetés pour la campagne.
    RunnerKill { campaign_id: CampaignId },
    /// Supprime les dépendances préparées de la campagne (fin, annulation ou purge).
    RunnerRelease { campaign_id: CampaignId },
    /// Télécharge une image autorisée, par digest, et inventorie ses variables d'environnement.
    RunnerPull { image: ImageDigest },
    /// Appelle une CLI IA par abonnement, environnement expurgé, sortie validée par schéma.
    AiInvoke {
        campaign_id: CampaignId,
        provider: AiProvider,
        prompt: ArtifactRef,
        output_schema: ArtifactRef,
    },
}

/// Fichier texte posé sur la copie jetable du dépôt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OverlayFile {
    /// Relatif à la racine du dépôt.
    pub path: RelativeDocPath,
    #[schemars(length(max = 40960))]
    pub content: String,
}

/// Fichier d'un instantané.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotFile {
    pub path: RelativeDocPath,
    pub executable: bool,
    pub size: u64,
    /// SHA-256 du contenu exact.
    pub sha256: ArtifactRef,
    /// Identifiant de l'objet Git (blob), pour la traçabilité vers le dépôt.
    pub git_oid: GitObjectId,
}

/// Identifiant d'objet Git : 40 (SHA-1) ou 64 (SHA-256) hexadécimaux minuscules.
pub type GitObjectId = CommitSha;

/// Raison de l'exclusion d'une entrée de l'arbre Git.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    /// Lien symbolique : jamais matérialisé (SECURITY.md).
    Symlink,
    /// Sous-module : hors de l'instantané.
    Submodule,
    /// Chemin dangereux ou non représentable (`..`, `.git`, antislash, contrôle).
    UnsafePath,
    UnsupportedMode,
}

/// Entrée exclue. Le chemin est rapporté tel quel (tronqué), à titre informatif seulement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RejectedEntry {
    #[schemars(length(max = 1024))]
    pub path: String,
    pub reason: RejectReason,
}

/// Manifeste d'un instantané : la preuve de provenance (F01, T04.03).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotManifest {
    pub commit_sha: CommitSha,
    pub files: Vec<SnapshotFile>,
    pub rejected: Vec<RejectedEntry>,
}

impl SnapshotManifest {
    /// Fichier d'un chemin donné.
    #[must_use]
    pub fn file(&self, path: &RelativeDocPath) -> Option<&SnapshotFile> {
        self.files.iter().find(|f| f.path == *path)
    }
}

/// Résultat d'une opération réussie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GatewayResult {
    GitResolved {
        commit_sha: CommitSha,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        github_id: Option<u64>,
    },
    GitSnapshot {
        manifest: SnapshotManifest,
    },
    RunnerFinished {
        report: RunReport,
    },
    RunnerKilled {
        /// Conteneurs de la campagne arrêtés et supprimés.
        removed: u32,
    },
    RunnerReleased {
        /// Des dépendances préparées existaient et ont été supprimées.
        removed: bool,
    },
    RunnerPulled {
        /// Noms des variables d'environnement définies par l'image (valeurs jamais transmises).
        env_names: Vec<String>,
    },
}

/// Issue d'une étape conteneurisée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    /// Le processus de l'étape s'est terminé ; voir `exit_code`.
    Exited,
    /// Délai dépassé : conteneur tué par le moteur.
    TimedOut,
    /// Mémoire dépassée : conteneur tué par le noyau.
    OutOfMemory,
    /// Arrêté par une demande `runner_kill`.
    Killed,
}

/// Rapport d'exécution. Les sorties sont tronquées et expurgées des secrets reconnus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunReport {
    pub outcome: RunOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub duration_ms: u64,
    /// Limites réellement appliquées, après plafonnement par la passerelle.
    pub limits: ResourceLimits,
    /// Réseau ouvert : étape de préparation du registre.
    pub network: bool,
    /// Étape de préparation : taille de l'archive des dépendances conservée (absente si
    /// l'étape a échoué ou dépassé la taille permise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_bytes: Option<u64>,
}

/// Codes d'erreur stables de la passerelle. Les messages ne reprennent ni chemin hôte complet ni
/// sortie brute de Git.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GatewayErrorCode {
    InvalidRequest,
    PathNotAllowed,
    RepoUnavailable,
    RefNotFound,
    SnapshotTooLarge,
    Timeout,
    Unsupported,
    /// Image absente de la liste autorisée de la passerelle.
    ImageNotAllowed,
    /// Image autorisée mais absente localement : `runner_pull` d'abord.
    ImageUnavailable,
    /// Étape absente du registre figé.
    UnknownStep,
    /// Moteur Docker injoignable.
    RunnerUnavailable,
    /// Passerelle saturée : réessayer (les demandes d'arrêt restent servies).
    Busy,
    Internal,
}

/// Issue d'une requête.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum GatewayOutcome {
    Ok {
        result: GatewayResult,
    },
    Error {
        code: GatewayErrorCode,
        #[schemars(length(max = 512))]
        message: String,
    },
}

/// Enveloppe d'une réponse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GatewayResponse {
    #[schemars(range(min = 1, max = 1))]
    pub protocol_version: u32,
    pub outcome: GatewayOutcome,
}

impl GatewayResponse {
    #[must_use]
    pub const fn ok(result: GatewayResult) -> Self {
        Self {
            protocol_version: GATEWAY_PROTOCOL_VERSION,
            outcome: GatewayOutcome::Ok { result },
        }
    }

    #[must_use]
    pub fn error(code: GatewayErrorCode, message: &str) -> Self {
        Self {
            protocol_version: GATEWAY_PROTOCOL_VERSION,
            outcome: GatewayOutcome::Error {
                code,
                message: message.chars().take(512).collect(),
            },
        }
    }
}
