//! Adaptateurs par technologie (F03 ; T05, puis T07-T09 pour l'exécution).
//!
//! T05 fournit le registre déterministe et la détection : à partir des seuls chemins de
//! l'instantané (manifestes, lockfiles, arborescence), [`detect`] trouve les composants des
//! écosystèmes pris en charge et signale les autres technologies comme non vérifiées. Le
//! contenu des fichiers n'est jamais lu ni exécuté : un dépôt hostile ne peut rien déclencher.
//!
//! T07 et T08 ajoutent les adaptateurs Python ([`python`]) et JS/TS ([`node`]) : étapes
//! conteneurisées inscrites au registre figé de la passerelle ([`step_registry`]) et normalisation
//! de leurs sorties en [`observation`]s.

mod detect;
pub mod node;
pub mod observation;
pub mod python;
mod registry;
mod summary;

pub use detect::{Detection, EXCLUDED_DIRS, detect};
pub use registry::{AdapterSpec, REGISTRY, adapter_for, downloads_for, tool_version};

/// Registre figé des étapes des adaptateurs, pour la passerelle.
#[must_use]
pub fn step_registry() -> qmp_runner::StepRegistry {
    python::steps()
        .into_iter()
        .chain(node::steps())
        .fold(qmp_runner::StepRegistry::v1(), |reg, (id, step)| {
            reg.with(&id, step)
        })
}
