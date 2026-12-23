//! Plan de campagne (F03, F04 ; T05) : détection, contrôles prévus et permissions à approuver.
//!
//! Le plan est déterministe : listes triées, sans horodatage ni identifiant aléatoire. Son
//! empreinte SHA-256 (JSON sérialisé) identifie exactement ce que l'utilisateur approuve.
//! [`CampaignPlan::widenings`] compare deux plans : toute permission nouvelle ou plus large
//! exige une nouvelle approbation.

use std::collections::BTreeSet;

use qmp_domain::{Axis, CommitSha, ImageDigest, InvalidValue, RelativeDocPath};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{api::CampaignId, gateway::ArtifactRef};

/// Nombre maximal de chemins cités comme preuve par élément détecté.
pub const MAX_EVIDENCE: usize = 10;
/// Fichiers au plus par lot de tests complémentaires.
pub const MAX_SUPPLEMENT_FILES: usize = 20;
/// Taille maximale d'un lot de tests complémentaires, en JSON (liste de [`OverlayFile`](crate::gateway::OverlayFile)) :
/// il doit tenir dans une requête de la passerelle.
pub const MAX_OVERLAY_BYTES: usize = 40 * 1024;

/// Langage ou écosystème reconnu par la détection. Le registre d'adaptateurs décide lesquels
/// sont pris en charge en V1 (Python, JavaScript, TypeScript, Rust) ; les autres sont signalés
/// non vérifiés.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    Python,
    Javascript,
    Typescript,
    Rust,
    Go,
    Jvm,
    Ruby,
    Php,
    Dotnet,
    CCpp,
    Swift,
    Elixir,
    Dart,
}

/// Framework repéré par un fichier caractéristique (information, sans effet sur les contrôles).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Framework {
    Django,
    Nextjs,
    Nuxt,
    Vite,
    Angular,
    Sveltekit,
    Tauri,
}

/// Racine d'un composant : `.` pour la racine du dépôt, sinon un chemin relatif normalisé.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ComponentRoot(String);

qmp_domain::string_schema!(
    ComponentRoot,
    r"^(\.|(?!\.{1,2}(/|$))[^/\\\x00-\x1f\x7f-\x9f]+(/(?!\.{1,2}(/|$))[^/\\\x00-\x1f\x7f-\x9f]+)*)$",
    1,
    1024
);

impl ComponentRoot {
    /// Racine du dépôt.
    #[must_use]
    pub fn repository() -> Self {
        Self(".".to_owned())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Le chemin `path` est-il dans ce composant ?
    #[must_use]
    pub fn contains(&self, path: &str) -> bool {
        self.0 == "."
            || path
                .strip_prefix(self.0.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    }
}

impl TryFrom<String> for ComponentRoot {
    type Error = InvalidValue;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value == "." {
            return Ok(Self(value));
        }
        RelativeDocPath::try_from(value)
            .map(|p| Self(p.into()))
            .map_err(|_| InvalidValue::new("component", "`.` ou chemin relatif normalise attendu"))
    }
}

impl From<ComponentRoot> for String {
    fn from(value: ComponentRoot) -> Self {
        value.0
    }
}

/// Composant détecté : un manifeste d'un écosystème pris en charge et l'arborescence sous sa racine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DetectedComponent {
    pub root: ComponentRoot,
    pub language: Language,
    /// Manifestes trouvés à la racine du composant (`pyproject.toml`, `package.json`...).
    pub manifests: Vec<RelativeDocPath>,
    /// Fichiers de verrouillage. Absents : les versions des dépendances ne sont pas figées.
    pub lockfiles: Vec<RelativeDocPath>,
    pub frameworks: Vec<Framework>,
    /// Retenu par le périmètre de la campagne.
    pub selected: bool,
}

/// Raison pour laquelle une technologie est signalée non vérifiée.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UnverifiedReason {
    /// Aucun adaptateur V1 pour ce langage.
    UnsupportedLanguage,
    /// Sources d'un langage pris en charge, hors de tout composant (aucun manifeste).
    NoManifest,
}

/// Technologie signalée non vérifiée : aucun contrôle ne s'exécute pour elle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnverifiedTechnology {
    pub language: Language,
    pub reason: UnverifiedReason,
    /// Au plus [`MAX_EVIDENCE`] chemins, triés.
    pub evidence: Vec<RelativeDocPath>,
    /// Nombre total de fichiers concernés.
    pub file_count: u64,
}

/// Outil du registre d'adaptateurs.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Pytest,
    PipAudit,
    Bandit,
    /// Scripts de test existants du `package.json`.
    NpmTest,
    NpmAudit,
    CargoTest,
    CargoAudit,
    /// Recherche de secrets (gitleaks) sur les fichiers de l'instantané, quel que soit le langage.
    Gitleaks,
}

/// Statut prévu d'un contrôle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlannedStatus {
    /// S'exécutera après approbation.
    Planned,
    /// Ne s'exécutera pas : le résultat sera « non vérifié ».
    NotVerified,
}

/// Raison d'un contrôle prévu non vérifié.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotVerifiedReason {
    /// Aucun outil déterministe enregistré pour cet axe et ce langage.
    NoRegisteredTool,
}

/// Contrôle prévu pour un composant et un axe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannedControl {
    pub component: ComponentRoot,
    pub axis: Axis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<Tool>,
    pub status: PlannedStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<NotVerifiedReason>,
}

/// Outil prévu, avec sa version.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannedTool {
    pub tool: Tool,
    /// Version exacte ; absente tant que l'adaptateur ne l'a pas figée (T07-T09) : l'outil ne
    /// peut alors pas s'exécuter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Image de conteneur prévue.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannedImage {
    /// Langage de l'adaptateur ; absent pour l'image d'un outil commun à tous les langages
    /// (recherche de secrets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<Language>,
    /// Référence de l'image, sans étiquette.
    pub reference: String,
    /// Référence épinglée `nom@sha256:...` ; absente tant que le runner ne l'a pas figée (T06) :
    /// l'image ne peut alors pas être utilisée.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<ImageDigest>,
}

/// Source de téléchargement autorisée pendant la préparation (jamais pendant les tests).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DownloadSource {
    /// Paquets Python (pypi.org, files.pythonhosted.org).
    Pypi,
    /// Base d'avis de sécurité interrogée par `pip-audit` (`PyPI` JSON API).
    PypiAdvisories,
    /// Paquets npm (registry.npmjs.org), y compris l'audit npm.
    Npm,
    /// Crates Rust (index.crates.io, static.crates.io).
    CratesIo,
    /// Base `RustSec` (github.com/rustsec/advisory-db).
    RustsecAdvisories,
    /// Binaire publié de cargo-audit (github.com/rustsec/rustsec, releases), vérifié par son
    /// empreinte.
    RustsecReleases,
}

/// Accès réseau.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetworkPolicy {
    /// Réseau pendant la préparation, limité aux sources de téléchargement du plan.
    pub preparation: bool,
    /// Réseau pendant l'exécution des contrôles : toujours coupé en V1.
    pub tests: bool,
}

/// Budget de ressources de la campagne (F05 : fini).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceBudget {
    #[schemars(range(min = 1, max = 16))]
    pub cpus: u32,
    #[schemars(range(min = 256, max = 65536))]
    pub memory_mib: u32,
    #[schemars(range(min = 256, max = 262_144))]
    pub disk_mib: u32,
    #[schemars(range(min = 1, max = 1440))]
    pub wall_clock_minutes: u32,
}

impl ResourceBudget {
    /// Budget par défaut d'une campagne.
    pub const DEFAULT: Self = Self {
        cpus: 2,
        memory_mib: 4096,
        disk_mib: 10_240,
        wall_clock_minutes: 60,
    };

    /// Toutes les valeurs sont dans les bornes du schéma.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        matches!(self.cpus, 1..=16)
            && matches!(self.memory_mib, 256..=65_536)
            && matches!(self.disk_mib, 256..=262_144)
            && matches!(self.wall_clock_minutes, 1..=1440)
    }
}

/// Fournisseur IA facultatif (F08). Claude Code et Codex reçoivent des données : ce sont des
/// fournisseurs cloud. Ollama est local.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AiProvider {
    ClaudeCode,
    Codex,
    Ollama,
}

impl AiProvider {
    #[must_use]
    pub const fn is_cloud(self) -> bool {
        matches!(self, Self::ClaudeCode | Self::Codex)
    }
}

/// Usage de l'IA dans la campagne. Désactivée par défaut.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AiPolicy {
    pub providers: BTreeSet<AiProvider>,
    /// Des données du dépôt partent vers un fournisseur cloud (F15 : consentement explicite).
    pub cloud_data: bool,
}

/// Permission dont l'élargissement exige une nouvelle approbation.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// Composants ou axes nouveaux : plus de code exécuté.
    Scope,
    Tools,
    Images,
    Downloads,
    Network,
    Resources,
    AiProviders,
    CloudData,
    /// Tests complémentaires nouveaux ou modifiés : plus de code exécuté.
    Supplements,
    /// Patch candidat nouveau ou modifié.
    Patch,
}

/// Fichier d'un patch candidat : remplacé ou ajouté sur la copie jetable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchedFile {
    pub path: RelativeDocPath,
    /// Empreinte du fichier d'origine dans l'instantané ; absente pour un fichier ajouté.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<ArtifactRef>,
}

/// Patch candidat d'une campagne de requalification (F10, T12) : appliqué à la copie jetable
/// avant chaque étape, jamais au dépôt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannedPatch {
    /// Campagne terminée dont le résultat sert de référence (avant).
    pub base_campaign: CampaignId,
    /// Empreinte SHA-256 du patch (artefact de la campagne).
    pub overlay: ArtifactRef,
    /// Triés par chemin.
    #[schemars(length(min = 1, max = 20))]
    pub files: Vec<PatchedFile>,
}

/// Tests complémentaires indépendants (F05, T12) : fichiers ajoutés à la copie jetable du
/// dépôt, jamais au dépôt, puis exécutés par l'outil de test du composant. Rapportés à part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannedSupplement {
    pub component: ComponentRoot,
    /// Outil de test qui les exécute (`pytest` en V1).
    pub tool: Tool,
    /// Empreinte SHA-256 du lot (artefact de la campagne) : ce qui est approuvé.
    pub overlay: ArtifactRef,
    /// Fichiers ajoutés, relatifs à la racine du dépôt, triés.
    #[schemars(length(min = 1, max = 20))]
    pub files: Vec<RelativeDocPath>,
}

/// Plan d'une campagne, présenté à l'utilisateur pour une approbation unique.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignPlan {
    pub commit_sha: CommitSha,
    /// Axes retenus.
    pub axes: BTreeSet<Axis>,
    pub components: Vec<DetectedComponent>,
    pub unverified: Vec<UnverifiedTechnology>,
    pub controls: Vec<PlannedControl>,
    pub tools: Vec<PlannedTool>,
    pub images: Vec<PlannedImage>,
    pub downloads: BTreeSet<DownloadSource>,
    pub network: NetworkPolicy,
    pub resources: ResourceBudget,
    pub ai: AiPolicy,
    /// Au plus un lot par composant et outil.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supplements: Vec<PlannedSupplement>,
    /// Requalification d'un patch candidat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<PlannedPatch>,
}

fn widened<T: Ord + Clone>(
    approved: impl IntoIterator<Item = T>,
    candidate: impl IntoIterator<Item = T>,
) -> bool {
    let approved: BTreeSet<T> = approved.into_iter().collect();
    candidate.into_iter().any(|item| !approved.contains(&item))
}

impl CampaignPlan {
    /// Composants et axes réellement exécutés (contrôles prévus).
    fn executed_scope(&self) -> BTreeSet<(ComponentRoot, Axis, Option<Tool>)> {
        self.controls
            .iter()
            .filter(|c| c.status == PlannedStatus::Planned)
            .map(|c| (c.component.clone(), c.axis, c.tool))
            .collect()
    }

    /// Permissions de `self` plus larges que celles du plan `approved`, triées. Vide : le plan
    /// reste couvert par l'approbation existante.
    #[must_use]
    pub fn widenings(&self, approved: &Self) -> Vec<Permission> {
        let mut out = Vec::new();
        if widened(approved.executed_scope(), self.executed_scope()) {
            out.push(Permission::Scope);
        }
        if widened(approved.tools.iter().cloned(), self.tools.iter().cloned()) {
            out.push(Permission::Tools);
        }
        if widened(approved.images.iter().cloned(), self.images.iter().cloned()) {
            out.push(Permission::Images);
        }
        if widened(
            approved.downloads.iter().copied(),
            self.downloads.iter().copied(),
        ) {
            out.push(Permission::Downloads);
        }
        if (self.network.preparation && !approved.network.preparation)
            || (self.network.tests && !approved.network.tests)
        {
            out.push(Permission::Network);
        }
        let (a, c) = (approved.resources, self.resources);
        if c.cpus > a.cpus
            || c.memory_mib > a.memory_mib
            || c.disk_mib > a.disk_mib
            || c.wall_clock_minutes > a.wall_clock_minutes
        {
            out.push(Permission::Resources);
        }
        if widened(
            approved.ai.providers.iter().copied(),
            self.ai.providers.iter().copied(),
        ) {
            out.push(Permission::AiProviders);
        }
        if self.ai.cloud_data && !approved.ai.cloud_data {
            out.push(Permission::CloudData);
        }
        if self
            .supplements
            .iter()
            .any(|s| !approved.supplements.contains(s))
        {
            out.push(Permission::Supplements);
        }
        if self.patch.is_some() && self.patch != approved.patch {
            out.push(Permission::Patch);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_root_accepts_repository_and_relative_paths_only() {
        for ok in [".", "backend", "apps/web"] {
            assert!(ComponentRoot::try_from(ok.to_owned()).is_ok(), "{ok}");
        }
        for bad in ["", "./a", "a/..", "/abs", "a//b", "a\\b", ".."] {
            assert!(ComponentRoot::try_from(bad.to_owned()).is_err(), "{bad}");
        }
    }

    #[test]
    fn component_root_contains_only_its_subtree() {
        let root = ComponentRoot::try_from("apps/web".to_owned()).unwrap_or_else(|e| panic!("{e}"));
        assert!(root.contains("apps/web/src/a.ts"));
        assert!(!root.contains("apps/webapp/a.ts"));
        assert!(!root.contains("apps/web"));
        assert!(ComponentRoot::repository().contains("x/y"));
    }
}
