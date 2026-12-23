//! Adaptateurs par technologie (F03 ; T05, puis T07-T09 pour l'exécution).
//!
//! T05 fournit le registre déterministe et la détection : à partir des seuls chemins de
//! l'instantané (manifestes, lockfiles, arborescence), [`detect`] trouve les composants des
//! écosystèmes pris en charge et signale les autres technologies comme non vérifiées. Le
//! contenu des fichiers n'est jamais lu ni exécuté : un dépôt hostile ne peut rien déclencher.
//!
//! T07, T08 et T09 ajoutent les adaptateurs Python ([`python`]), JS/TS ([`node`]) et Rust
//! ([`rust`]), puis la recherche de secrets commune à tous les langages ([`secrets`]) : étapes
//! conteneurisées inscrites au registre figé de la passerelle ([`step_registry`]) et normalisation
//! de leurs sorties en [`observation`]s.

mod detect;
pub mod node;
pub mod python;
mod registry;
pub mod rust;
pub mod secrets;
mod summary;

pub use qmp_contracts::observation;

pub use detect::{Detection, EXCLUDED_DIRS, detect};
pub use registry::{AdapterSpec, REGISTRY, adapter_for, downloads_for, tool_version};

use observation::Observation;
use qmp_contracts::{gateway::RunReport, plan::Tool};

/// Registre figé des étapes des adaptateurs, pour la passerelle.
#[must_use]
pub fn step_registry() -> qmp_runner::StepRegistry {
    python::steps()
        .into_iter()
        .chain(node::steps())
        .chain(rust::steps())
        .chain(secrets::steps())
        .fold(qmp_runner::StepRegistry::v1(), |reg, (id, step)| {
            reg.with(&id, step)
        })
}

/// Étape qui produit l'observation d'un outil.
#[must_use]
pub const fn step_for(tool: Tool) -> &'static str {
    match tool {
        Tool::Pytest => python::TEST,
        Tool::PipAudit => python::AUDIT,
        Tool::Bandit => python::BANDIT,
        Tool::NpmTest => node::TEST,
        Tool::NpmAudit => node::AUDIT,
        Tool::CargoTest => rust::TEST,
        Tool::CargoAudit => rust::AUDIT,
        Tool::Gitleaks => secrets::SCAN,
    }
}

/// Images épinglées que les étapes peuvent utiliser : celles des adaptateurs et celle de la
/// recherche de secrets.
pub fn images() -> impl Iterator<Item = &'static str> {
    REGISTRY
        .iter()
        .filter_map(|a| a.image_digest)
        .chain(std::iter::once(secrets::IMAGE))
}

/// Étape de préparation dont dépend l'étape d'un outil ; aucune pour la recherche de secrets.
#[must_use]
pub const fn prepare_step_for(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::Pytest | Tool::PipAudit | Tool::Bandit => Some(python::PREPARE),
        Tool::NpmTest | Tool::NpmAudit => Some(node::PREPARE),
        Tool::CargoTest | Tool::CargoAudit => Some(rust::PREPARE),
        Tool::Gitleaks => None,
    }
}

/// Normalise le rapport de l'étape d'un outil.
#[must_use]
pub fn normalize(tool: Tool, report: &RunReport) -> Observation {
    match tool {
        Tool::Pytest | Tool::PipAudit | Tool::Bandit => python::normalize(tool, report),
        Tool::NpmTest | Tool::NpmAudit => node::normalize(tool, report),
        Tool::CargoTest | Tool::CargoAudit => rust::normalize(tool, report),
        Tool::Gitleaks => secrets::normalize(report),
    }
}

pub use summary::prepared;
