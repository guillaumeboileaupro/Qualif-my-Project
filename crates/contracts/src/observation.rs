//! Observations normalisées d'un outil (T07) : ce que l'outil a rapporté, sans verdict. Le
//! moteur (T10) les rattache aux exigences et en déduit les statuts de contrôle (F09).

use qmp_domain::CommitSha;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::plan::Tool;

/// Longueur maximale d'un texte conservé (caractères).
pub const MAX_TEXT_CHARS: usize = 500;
/// Constats conservés par outil ; le total réel reste dans [`Observation::findings_total`].
pub const MAX_FINDINGS: usize = 200;
/// Noms de tests réussis conservés.
pub const MAX_PASSED_TESTS: usize = 400;

/// Résultat normalisé d'un outil sur un composant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub tool: Tool,
    pub outcome: ToolOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<TestCounts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
    /// Tests réussis dont le nom porte un identifiant (lettres suivies de chiffres), candidats à
    /// la traçabilité. Liste bornée : une absence ne prouve pas que le test n'existe pas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passed_tests: Vec<String>,
    /// Ressources consommées par le conteneur de l'étape de test.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Dépendances auditées.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<u32>,
    pub findings: Vec<Finding>,
    /// Constats rapportés, y compris ceux au-delà de [`MAX_FINDINGS`].
    pub findings_total: u32,
    /// Fichiers que l'outil n'a pas pu analyser, ou dépendances qu'il a ignorées.
    pub skipped: u32,
    /// Historique Git analysé (recherche de secrets). Absent : historique non analysé.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryScope>,
}

impl Observation {
    /// Outil non exécuté ou sans rapport exploitable : contrôle non vérifié.
    #[must_use]
    pub const fn not_run(tool: Tool, reason: NotRunReason) -> Self {
        Self {
            tool,
            outcome: ToolOutcome::NotRun { reason },
            tests: None,
            coverage: None,
            passed_tests: Vec::new(),
            usage: None,
            dependencies: None,
            findings: Vec::new(),
            findings_total: 0,
            skipped: 0,
            history: None,
        }
    }
}

/// Étendue de l'historique Git analysé : les commits atteints par le commit qualifié et par les
/// branches, branches distantes et étiquettes du dépôt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HistoryScope {
    /// Tout cet historique.
    Complete,
    /// Dépôt source superficiel (clone `--depth`) : les commits antérieurs à sa limite manquent.
    Shallow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolOutcome {
    /// Rapport exploitable.
    Completed,
    /// Pas de rapport exploitable.
    NotRun { reason: NotRunReason },
}

/// Pourquoi un outil n'a pas produit de rapport exploitable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotRunReason {
    /// Préparation absente ou échouée.
    NotPrepared,
    /// Les dépendances du projet n'ont pas pu être installées : les échecs de test ne
    /// distingueraient pas une anomalie d'un environnement incomplet.
    DependenciesNotInstalled,
    /// Aucun test collecté.
    NoTests,
    /// Le code ou ses tests ne compilent pas : aucun test n'a pu s'exécuter.
    BuildFailed,
    TimedOut,
    OutOfMemory,
    Killed,
    /// L'outil a échoué (code de sortie hors de ceux qui signalent des constats).
    ToolError,
    /// Sortie absente, tronquée ou non conforme au résumé attendu.
    InvalidOutput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TestCounts {
    pub total: u32,
    pub passed: u32,
    pub failed: u32,
    pub errors: u32,
    pub skipped: u32,
}

/// Ressources du conteneur, lues dans son cgroup à la fin des tests : outillage (compilation,
/// couverture) et fichiers du tmpfs compris. Mesure informative, sans seuil (F06).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    /// Temps processeur cumulé, en millisecondes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_ms: Option<u64>,
    /// Pic de mémoire, en octets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_peak_bytes: Option<u64>,
}

/// Couverture de lignes, mesurée sur le composant : mesure informative, sans seuil (F05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub covered_lines: u32,
    pub statements: u32,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Undefined,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// Assertion du test non satisfaite.
    Failure,
    /// Erreur pendant le test ou sa préparation.
    Error,
}

/// Constat rapporté par un outil. Anomalie non confirmée tant que le moteur ne l'a pas qualifiée.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Finding {
    TestFailure {
        test: String,
        failure: FailureKind,
        message: String,
    },
    CodeIssue {
        rule: String,
        severity: Level,
        confidence: Level,
        /// Chemin relatif au composant.
        path: String,
        line: u32,
        message: String,
    },
    Vulnerability {
        package: String,
        version: String,
        id: String,
        aliases: Vec<String>,
        fix_versions: Vec<String>,
    },
    /// Secret potentiel : la règle et l'emplacement, jamais la valeur ni la ligne qui la porte.
    Secret {
        rule: String,
        /// Chemin relatif au composant.
        path: String,
        line: u32,
        /// Commit de l'historique qui a ajouté la ligne ; absent : fichier du commit qualifié.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<CommitSha>,
    },
}

/// Texte borné, sans caractère de contrôle.
#[must_use]
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_TEXT_CHARS)
        .collect()
}
