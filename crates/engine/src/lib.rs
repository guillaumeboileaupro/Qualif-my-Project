//! Moteur de qualification : planification (T05), exécution reprise aux checkpoints
//! ([`execution`]), exigences ([`requirements`]) et verdicts ([`verdict`]) (T10).
//!
//! [`build_plan`] transforme la détection d'un instantané et le périmètre demandé en un plan
//! explicite et déterministe : même instantané, même demande, même plan octet pour octet, donc
//! même empreinte. [`approval`] compare le plan courant au dernier plan approuvé.

pub mod advice;
pub mod execution;
pub mod patches;
pub mod requirements;
pub mod supplements;
pub mod verdict;

use std::collections::BTreeSet;

use qmp_adapters::{adapter_for, detect, downloads_for, secrets, tool_version};
use qmp_contracts::{
    api::{AiRequest, Approval, CampaignScope},
    gateway::{ArtifactRef, SnapshotManifest},
    plan::{
        AiPolicy, CampaignPlan, ComponentRoot, NetworkPolicy, NotVerifiedReason, PlannedControl,
        PlannedImage, PlannedStatus, PlannedTool, ResourceBudget, Tool,
    },
};
use qmp_domain::{Axis, ImageDigest};
use sha2::{Digest, Sha256};

/// Demande de plan refusée.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    /// Composant demandé absent de la détection.
    #[error("composant inconnu : {0}")]
    UnknownComponent(String),
    /// Fournisseur IA cloud demandé sans consentement explicite à l'envoi de données (F15).
    #[error("consentement requis pour un fournisseur IA cloud")]
    CloudConsentMissing,
    /// Budget hors bornes.
    #[error("budget de ressources hors bornes")]
    InvalidResources,
    /// Sérialisation impossible (ne devrait pas arriver).
    #[error("serialisation du plan")]
    Serialization,
}

const ALL_AXES: [Axis; 4] = [
    Axis::Functional,
    Axis::Security,
    Axis::Robustness,
    Axis::Performance,
];

/// Construit le plan d'une campagne.
///
/// # Errors
/// [`PlanError`] si le périmètre cite un composant inconnu, si un fournisseur cloud est demandé
/// sans consentement, ou si le budget est hors bornes.
pub fn build_plan(
    manifest: &SnapshotManifest,
    scope: &CampaignScope,
    ai: &AiRequest,
    resources: Option<ResourceBudget>,
) -> Result<CampaignPlan, PlanError> {
    let resources = resources.unwrap_or(ResourceBudget::DEFAULT);
    if !resources.is_valid() {
        return Err(PlanError::InvalidResources);
    }
    let cloud = ai.providers.iter().any(|p| p.is_cloud());
    if cloud && !ai.cloud_data_consent {
        return Err(PlanError::CloudConsentMissing);
    }

    let detection = detect(manifest.files.iter().map(|f| &f.path));
    let mut components = detection.components;
    let (axes, wanted): (BTreeSet<Axis>, Option<&BTreeSet<ComponentRoot>>) = match scope {
        CampaignScope::Automatic {} => (ALL_AXES.into_iter().collect(), None),
        CampaignScope::Custom { axes, components } => (axes.axes().clone(), components.as_ref()),
    };
    if let Some(wanted) = wanted {
        if let Some(missing) = wanted
            .iter()
            .find(|root| !components.iter().any(|c| c.root == **root))
        {
            return Err(PlanError::UnknownComponent(missing.as_str().to_owned()));
        }
        for component in &mut components {
            component.selected = wanted.contains(&component.root);
        }
    }

    let mut controls = Vec::new();
    let mut tools = BTreeSet::new();
    let mut images = BTreeSet::new();
    let mut downloads = BTreeSet::new();
    for component in components.iter().filter(|c| c.selected) {
        let Some(adapter) = adapter_for(component.language) else {
            continue;
        };
        for &axis in &axes {
            let mut any = false;
            for tool in adapter.tools_for(axis) {
                any = true;
                controls.push(PlannedControl {
                    component: component.root.clone(),
                    axis,
                    tool: Some(tool),
                    status: PlannedStatus::Planned,
                    reason: None,
                });
                tools.insert(PlannedTool {
                    tool,
                    version: tool_version(tool).map(str::to_owned),
                });
                downloads.extend(downloads_for(tool).iter().copied());
                images.insert(PlannedImage {
                    language: Some(component.language),
                    reference: adapter.image.to_owned(),
                    digest: adapter
                        .image_digest
                        .and_then(|d| ImageDigest::try_from(d.to_owned()).ok()),
                });
            }
            if !any {
                controls.push(PlannedControl {
                    component: component.root.clone(),
                    axis,
                    tool: None,
                    status: PlannedStatus::NotVerified,
                    reason: Some(NotVerifiedReason::NoRegisteredTool),
                });
            }
        }
    }
    if axes.contains(&Axis::Security) {
        plan_secret_scan(wanted, &mut controls, &mut tools, &mut images);
    }
    Ok(CampaignPlan {
        commit_sha: manifest.commit_sha.clone(),
        axes,
        components,
        unverified: detection.unverified,
        controls,
        tools: tools.into_iter().collect(),
        images: images.into_iter().collect(),
        network: NetworkPolicy {
            preparation: !downloads.is_empty(),
            tests: false,
        },
        downloads,
        resources,
        ai: AiPolicy {
            cloud_data: cloud,
            providers: ai.providers.clone(),
        },
        supplements: Vec::new(),
        patch: None,
    })
}

/// Recherche de secrets : tout le dépôt, langages non pris en charge compris ; seulement les
/// composants choisis si le périmètre en désigne.
fn plan_secret_scan(
    wanted: Option<&BTreeSet<ComponentRoot>>,
    controls: &mut Vec<PlannedControl>,
    tools: &mut BTreeSet<PlannedTool>,
    images: &mut BTreeSet<PlannedImage>,
) {
    let roots: Vec<ComponentRoot> = wanted.map_or_else(
        || vec![ComponentRoot::repository()],
        |w| w.iter().cloned().collect(),
    );
    for root in roots {
        controls.push(PlannedControl {
            component: root,
            axis: Axis::Security,
            tool: Some(Tool::Gitleaks),
            status: PlannedStatus::Planned,
            reason: None,
        });
    }
    tools.insert(PlannedTool {
        tool: Tool::Gitleaks,
        version: tool_version(Tool::Gitleaks).map(str::to_owned),
    });
    images.insert(PlannedImage {
        language: None,
        reference: secrets::REFERENCE.to_owned(),
        digest: ImageDigest::try_from(secrets::IMAGE.to_owned()).ok(),
    });
}

/// Forme canonique d'un plan (JSON compact) et son empreinte SHA-256.
///
/// # Errors
/// [`PlanError::Serialization`] si le plan ne se sérialise pas.
pub fn canonical(plan: &CampaignPlan) -> Result<(Vec<u8>, ArtifactRef), PlanError> {
    use std::fmt::Write as _;
    let bytes = serde_json::to_vec(plan).map_err(|_| PlanError::Serialization)?;
    let hex = Sha256::digest(&bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    let digest = ArtifactRef::try_from(hex).map_err(|_| PlanError::Serialization)?;
    Ok((bytes, digest))
}

/// État d'approbation du plan `current` au regard du dernier plan approuvé.
#[must_use]
pub fn approval(
    current: &CampaignPlan,
    approved: Option<(&CampaignPlan, &ArtifactRef)>,
) -> Approval {
    match approved {
        None => Approval {
            approved_plan_sha256: None,
            required: true,
            widened: Vec::new(),
        },
        Some((plan, digest)) => {
            let widened = current.widenings(plan);
            Approval {
                approved_plan_sha256: Some(digest.clone()),
                required: !widened.is_empty(),
                widened,
            }
        }
    }
}

#[cfg(test)]
mod tests;
