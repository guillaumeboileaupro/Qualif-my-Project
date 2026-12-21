//! Types du domaine et invariants de Qualif-my-Project.
//!
//! Chaque type validé refuse les valeurs invalides dès la désérialisation
//! (`#[serde(try_from = "String")]`) : une valeur construite est toujours valide.

/// Implémente `JsonSchema` pour une chaîne validée : `string_schema!(Type, pattern, min, max)`.
/// Le motif doit refléter exactement la validation `TryFrom<String>` du type.
#[macro_export]
macro_rules! string_schema {
    ($ty:ident, $pattern:expr, $min:expr, $max:expr) => {
        impl ::schemars::JsonSchema for $ty {
            fn schema_name() -> ::std::borrow::Cow<'static, str> {
                stringify!($ty).into()
            }
            fn json_schema(_: &mut ::schemars::SchemaGenerator) -> ::schemars::Schema {
                ::schemars::json_schema!({
                    "type": "string",
                    "pattern": $pattern,
                    "minLength": $min,
                    "maxLength": $max
                })
            }
        }
    };
}

mod campaign;
mod ids;
mod paths;
pub mod redact;

pub use campaign::{Axis, CampaignMode, CampaignState, ControlStatus, TransitionError};
pub use ids::{CommitSha, GitRef, ImageDigest, RepoSlug};
pub use paths::RelativeDocPath;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Erreur de validation d'une valeur du domaine.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field} invalide : {reason}")]
pub struct InvalidValue {
    pub field: &'static str,
    pub reason: &'static str,
}

impl InvalidValue {
    #[must_use]
    pub const fn new(field: &'static str, reason: &'static str) -> Self {
        Self { field, reason }
    }
}

/// Provenance d'un document (F02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    /// Document présent dans le dépôt.
    Documented,
    /// Document reconstruit (par un skill ou une IA), non approuvé.
    Inferred,
    /// Document approuvé par l'utilisateur dans Qualif-my-Project.
    Validated,
}

/// Provenance qu'un émetteur externe (skill) a le droit de déclarer.
/// `validated` est exclu : seule l'application, sur décision de l'utilisateur, valide un document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubmittedProvenance {
    Documented,
    Inferred,
}

impl From<SubmittedProvenance> for Provenance {
    fn from(value: SubmittedProvenance) -> Self {
        match value {
            SubmittedProvenance::Documented => Self::Documented,
            SubmittedProvenance::Inferred => Self::Inferred,
        }
    }
}

/// Nature d'un document transmis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentKind {
    Specification,
    Agents,
    Architecture,
    Readme,
    BuildTest,
    Security,
    Other,
}
