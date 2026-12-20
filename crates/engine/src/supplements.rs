//! Tests complémentaires indépendants (F05, T12) : lots de fichiers de test soumis par l'API.
//!
//! Un lot est validé contre le plan et l'instantané, puis ajouté au plan, qui doit être approuvé à
//! nouveau. Il n'est jamais écrit dans le dépôt : la passerelle le pose sur la copie jetable de
//! l'étape de test. Règles :
//! - outil dont chaque test se rattache à son fichier : `pytest` (fichiers `.py`). `cargo test`
//!   ne dit pas de quel fichier vient un test, `npm test` ne nomme pas ses tests : refusés ;
//! - contrôle fonctionnel prévu pour ce composant et cet outil ;
//! - fichiers nouveaux uniquement, dans le composant : un lot ne remplace ni ne masque aucun
//!   fichier du dépôt, et ne peut donc pas affaiblir un test existant ;
//! - au plus [`MAX_SUPPLEMENT_FILES`] fichiers et [`MAX_OVERLAY_BYTES`] en JSON.

use std::collections::BTreeSet;

use qmp_contracts::{
    api::SupplementRequest,
    gateway::{ArtifactRef, OverlayFile, SnapshotManifest},
    plan::{
        CampaignPlan, MAX_OVERLAY_BYTES, MAX_SUPPLEMENT_FILES, PlannedStatus, PlannedSupplement,
        Tool,
    },
};
use qmp_domain::Axis;
use sha2::{Digest, Sha256};

/// Lot refusé.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SupplementError {
    #[error("outil sans provenance des tests par fichier : seul pytest est pris en charge")]
    UnsupportedTool,
    #[error("aucun controle fonctionnel prevu pour ce composant et cet outil")]
    NotPlanned,
    #[error("trop de fichiers ou lot trop volumineux")]
    TooLarge,
    #[error("fichier en double : {0}")]
    Duplicate(String),
    #[error("fichier hors du composant : {0}")]
    OutsideComponent(String),
    #[error("fichier non reconnu par l'outil de test : {0}")]
    NotATestFile(String),
    #[error("fichier deja present dans le depot, ou en conflit avec lui : {0}")]
    Exists(String),
    #[error("serialisation du lot")]
    Serialization,
}

/// Lot validé : entrée du plan et contenu à conserver en artefact (JSON canonique, dont
/// l'empreinte est `planned.overlay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Validated {
    pub planned: PlannedSupplement,
    pub bytes: Vec<u8>,
}

/// Chemin relatif au composant.
fn relative<'a>(component: &str, path: &'a str) -> &'a str {
    if component == "." {
        path
    } else {
        path.get(component.len() + 1..).unwrap_or_default()
    }
}

fn extension(path: &str) -> Option<&str> {
    std::path::Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
}

fn recognized(tool: Tool, relative: &str) -> bool {
    match tool {
        // Extension exacte : celle que collecte pytest.
        Tool::Pytest => extension(relative) == Some("py"),
        _ => false,
    }
}

/// Valide un lot. Liste vide : `None`, le lot de ce composant et de cet outil est retiré.
///
/// # Errors
/// [`SupplementError`] si une règle du module n'est pas respectée.
pub fn validate(
    plan: &CampaignPlan,
    manifest: &SnapshotManifest,
    request: &SupplementRequest,
) -> Result<Option<Validated>, SupplementError> {
    let (component, tool) = (&request.component, request.tool);
    if tool != Tool::Pytest {
        return Err(SupplementError::UnsupportedTool);
    }
    let planned = plan.controls.iter().any(|c| {
        c.component == *component
            && c.tool == Some(tool)
            && c.axis == Axis::Functional
            && c.status == PlannedStatus::Planned
    });
    if !planned {
        return Err(SupplementError::NotPlanned);
    }
    if request.files.is_empty() {
        return Ok(None);
    }
    if request.files.len() > MAX_SUPPLEMENT_FILES {
        return Err(SupplementError::TooLarge);
    }
    let existing: BTreeSet<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    let mut seen = BTreeSet::new();
    for file in &request.files {
        let path = file.path.as_str();
        if !seen.insert(path) {
            return Err(SupplementError::Duplicate(path.to_owned()));
        }
        if !component.contains(path) {
            return Err(SupplementError::OutsideComponent(path.to_owned()));
        }
        if !recognized(tool, relative(component.as_str(), path)) {
            return Err(SupplementError::NotATestFile(path.to_owned()));
        }
        // Ni le fichier, ni un fichier parent, ni un dossier du même nom.
        let parent_is_file = path
            .match_indices('/')
            .any(|(i, _)| existing.contains(&path[..i]));
        let prefix = format!("{path}/");
        let is_dir = existing.iter().any(|e| e.starts_with(&prefix));
        // Ni un fichier du patch d'une requalification, ni sous lui, ni au-dessus.
        let patched = plan.patch.iter().flat_map(|p| &p.files).any(|f| {
            let f = f.path.as_str();
            f == path || f.starts_with(&prefix) || path.starts_with(&format!("{f}/"))
        });
        if existing.contains(path) || parent_is_file || is_dir || patched {
            return Err(SupplementError::Exists(path.to_owned()));
        }
    }
    let mut files: Vec<OverlayFile> = request.files.clone();
    files.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
    let bytes = serde_json::to_vec(&files).map_err(|_| SupplementError::Serialization)?;
    if bytes.len() > MAX_OVERLAY_BYTES {
        return Err(SupplementError::TooLarge);
    }
    let overlay = digest(&bytes)?;
    Ok(Some(Validated {
        planned: PlannedSupplement {
            component: component.clone(),
            tool,
            overlay,
            files: files.into_iter().map(|f| f.path).collect(),
        },
        bytes,
    }))
}

fn digest(bytes: &[u8]) -> Result<ArtifactRef, SupplementError> {
    use std::fmt::Write as _;
    let hex = Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    ArtifactRef::try_from(hex).map_err(|_| SupplementError::Serialization)
}

/// Plan avec le lot de `component` et `tool` remplacé par `supplement`, ou retiré.
#[must_use]
pub fn with_supplement(
    plan: &CampaignPlan,
    request: &SupplementRequest,
    supplement: Option<PlannedSupplement>,
) -> CampaignPlan {
    let mut out = plan.clone();
    out.supplements
        .retain(|s| !(s.component == request.component && s.tool == request.tool));
    out.supplements.extend(supplement);
    out.supplements
        .sort_by(|a, b| (a.component.as_str(), a.tool).cmp(&(b.component.as_str(), b.tool)));
    out
}

/// Révision du plan : les lots du plan précédent sont conservés tant que leur contrôle
/// fonctionnel reste prévu ; le patch d'une requalification est toujours conservé.
#[must_use]
pub fn carry_over(previous: &CampaignPlan, mut revised: CampaignPlan) -> CampaignPlan {
    revised.patch.clone_from(&previous.patch);
    revised.supplements = previous
        .supplements
        .iter()
        .filter(|s| {
            revised.controls.iter().any(|c| {
                c.component == s.component
                    && c.tool == Some(s.tool)
                    && c.axis == Axis::Functional
                    && c.status == PlannedStatus::Planned
            })
        })
        .cloned()
        .collect();
    revised
}

#[cfg(test)]
mod tests;
