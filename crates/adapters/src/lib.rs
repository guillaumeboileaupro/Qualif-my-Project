//! Adaptateurs par technologie (F03 ; T05, puis T07-T09 pour l'exécution).
//!
//! T05 fournit le registre déterministe et la détection : à partir des seuls chemins de
//! l'instantané (manifestes, lockfiles, arborescence), [`detect`] trouve les composants des
//! écosystèmes pris en charge et signale les autres technologies comme non vérifiées. Le
//! contenu des fichiers n'est jamais lu ni exécuté : un dépôt hostile ne peut rien déclencher.

mod detect;
mod registry;

pub use detect::{Detection, EXCLUDED_DIRS, detect};
pub use registry::{AdapterSpec, REGISTRY, adapter_for, downloads_for};
