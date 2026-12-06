//! Protocole de la passerelle hôte `qmp-gateway` (décision D2, docs/T01-faisabilite.md §4).
//!
//! Opérations fermées et typées : aucun champ ne transporte une commande, un argument shell,
//! une option Docker ou un chemin hôte arbitraire. L'argv est construit par la passerelle.

use qmp_domain::{CommitSha, GitRef, ImageDigest, InvalidValue, RepoSlug};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::CampaignId;

/// Version du protocole acceptée par la passerelle.
pub const GATEWAY_PROTOCOL_VERSION: u32 = 1;
/// Taille maximale d'un message (octets).
pub const MAX_GATEWAY_MESSAGE_BYTES: usize = 64 * 1024;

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
    GitResolve { repo: RepoSlug, git_ref: GitRef },
    /// Extrait l'instantané d'un SHA (`git archive`) dans l'espace de la campagne.
    GitSnapshot {
        campaign_id: CampaignId,
        repo: RepoSlug,
        commit_sha: CommitSha,
    },
    /// Lance une étape en conteneur durci, hors réseau ; durcissement non paramétrable.
    RunnerStart {
        campaign_id: CampaignId,
        image: ImageDigest,
        step: StepId,
        limits: ResourceLimits,
    },
    /// Arrête et supprime les conteneurs étiquetés pour la campagne.
    RunnerKill { campaign_id: CampaignId },
    /// Appelle une CLI IA par abonnement, environnement expurgé, sortie validée par schéma.
    AiInvoke {
        campaign_id: CampaignId,
        provider: AiProvider,
        prompt: ArtifactRef,
        output_schema: ArtifactRef,
    },
}
