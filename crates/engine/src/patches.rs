//! Patch candidat (F10, T12) : validation, puis comparaison avant / après ([`compare`]).
//!
//! Un patch remplace ou ajoute des fichiers sur la copie jetable d'une campagne de requalification,
//! jamais dans le dépôt. Règles :
//! - jamais un fichier de test, ni sa configuration de collecte (`conftest.py`) : un patch ne
//!   corrige pas un test pour masquer une anomalie ;
//! - un fichier remplacé est un fichier de l'instantané, avec un contenu différent ; un fichier
//!   ajouté n'est ni sous un fichier, ni à la place d'un dossier ;
//! - aucun chemin commun avec les lots de tests complémentaires repris du plan ;
//! - au plus [`MAX_SUPPLEMENT_FILES`] fichiers ; patch et plus grand lot tiennent ensemble dans
//!   [`MAX_OVERLAY_BYTES`].
//!
//! Ces règles ne suffisent pas à exclure un affaiblissement (configuration des tests, tests
//! intégrés au code source) : la comparaison vérifie aussi les comptes de tests.

use std::collections::{BTreeMap, BTreeSet};

use qmp_contracts::{
    api::CampaignId,
    gateway::{ArtifactRef, OverlayFile, SnapshotManifest},
    observation::MAX_FINDINGS,
    plan::{CampaignPlan, MAX_OVERLAY_BYTES, MAX_SUPPLEMENT_FILES, PatchedFile, PlannedPatch},
    result::{
        AnomalyChange, CampaignResult, Comparison, ControlResult, PatchOutcome, StatusChange,
        TestChange, VerdictReason, Weakening,
    },
};
use qmp_domain::{Axis, ControlStatus, RelativeDocPath};
use sha2::{Digest, Sha256};

use crate::verdict::is_test_tool;

/// Patch refusé.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatchError {
    #[error("trop de fichiers ou patch trop volumineux")]
    TooLarge,
    #[error("fichier en double : {0}")]
    Duplicate(String),
    #[error("fichier de test : un patch ne modifie jamais les tests : {0}")]
    TestFile(String),
    #[error("fichier en conflit avec le depot ou un lot de tests : {0}")]
    Conflict(String),
    #[error("contenu identique a l'original : {0}")]
    Unchanged(String),
    #[error("serialisation du patch")]
    Serialization,
}

/// Fichier de test, ou qui règle la collecte des tests, quel que soit le langage.
#[must_use]
pub fn is_test_path(path: &str) -> bool {
    let mut segments = path.split('/').collect::<Vec<_>>();
    let name = segments.pop().unwrap_or_default();
    segments
        .iter()
        .any(|s| matches!(*s, "test" | "tests" | "__tests__" | "spec" | "testing"))
        || name == "conftest.py"
        || (name.starts_with("test_")
            && std::path::Path::new(name)
                .extension()
                .is_some_and(|e| e == "py"))
        || name.ends_with("_test.py")
        || name.ends_with("_test.rs")
        || name.contains(".test.")
        || name.contains(".spec.")
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn digest(bytes: &[u8]) -> Result<ArtifactRef, PatchError> {
    ArtifactRef::try_from(hex(bytes)).map_err(|_| PatchError::Serialization)
}

/// Patch validé : entrée du plan et contenu à conserver en artefact (JSON canonique).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Validated {
    pub planned: PlannedPatch,
    pub bytes: Vec<u8>,
}

/// Valide un patch pour une requalification de `base` (plan approuvé `plan`). `largest_batch` :
/// taille JSON du plus grand lot de tests complémentaires du plan.
///
/// # Errors
/// [`PatchError`] si une règle du module n'est pas respectée.
pub fn validate(
    base: CampaignId,
    plan: &CampaignPlan,
    manifest: &SnapshotManifest,
    files: &[OverlayFile],
    largest_batch: usize,
) -> Result<Validated, PatchError> {
    if files.is_empty() || files.len() > MAX_SUPPLEMENT_FILES {
        return Err(PatchError::TooLarge);
    }
    let existing: BTreeMap<&str, &ArtifactRef> = manifest
        .files
        .iter()
        .map(|f| (f.path.as_str(), &f.sha256))
        .collect();
    let batches: Vec<&str> = plan
        .supplements
        .iter()
        .flat_map(|s| s.files.iter().map(RelativeDocPath::as_str))
        .collect();
    let mut seen = BTreeSet::new();
    let mut planned = Vec::new();
    for file in files {
        let path = file.path.as_str();
        if !seen.insert(path) {
            return Err(PatchError::Duplicate(path.to_owned()));
        }
        if is_test_path(path) {
            return Err(PatchError::TestFile(path.to_owned()));
        }
        let nested = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
        let conflict = path
            .match_indices('/')
            .any(|(i, _)| existing.contains_key(&path[..i]))
            || existing.keys().any(|e| nested(e, path))
            || batches
                .iter()
                .any(|b| *b == path || nested(b, path) || nested(path, b));
        if conflict {
            return Err(PatchError::Conflict(path.to_owned()));
        }
        let base_sha256 = existing.get(path).map(|s| (*s).clone());
        if base_sha256
            .as_ref()
            .is_some_and(|s| s.as_str() == hex(file.content.as_bytes()))
        {
            return Err(PatchError::Unchanged(path.to_owned()));
        }
        planned.push(PatchedFile {
            path: file.path.clone(),
            base_sha256,
        });
    }
    let mut sorted = files.to_vec();
    sorted.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
    planned.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
    let bytes = serde_json::to_vec(&sorted).map_err(|_| PatchError::Serialization)?;
    if bytes.len().saturating_add(largest_batch) > MAX_OVERLAY_BYTES {
        return Err(PatchError::TooLarge);
    }
    Ok(Validated {
        planned: PlannedPatch {
            base_campaign: base,
            overlay: digest(&bytes)?,
            files: planned,
        },
        bytes,
    })
}

/// Clé stable d'un contrôle entre deux campagnes du même plan : composant, axe, outil, lot.
fn key(c: &ControlResult) -> (String, Axis, String, Option<String>) {
    (
        c.component.as_str().to_owned(),
        c.axis,
        format!("{:?}", c.tool),
        c.supplement.as_ref().map(|s| s.as_str().to_owned()),
    )
}

/// Rang d'un statut : plus grand, plus favorable.
const fn rank(s: ControlStatus) -> u8 {
    match s {
        ControlStatus::NonConforme => 0,
        ControlStatus::NonVerifie | ControlStatus::NonApplicable => 1,
        ControlStatus::Conforme => 2,
    }
}

fn failures(c: &ControlResult) -> BTreeSet<String> {
    c.anomalies
        .iter()
        .filter_map(|a| match &a.finding {
            qmp_contracts::observation::Finding::TestFailure { test, .. } => Some(test.clone()),
            _ => None,
        })
        .collect()
}

fn status_change(id: &str, before: ControlStatus, after: ControlStatus) -> Option<StatusChange> {
    (before != after).then(|| StatusChange {
        id: id.to_owned(),
        before,
        after,
    })
}

/// Une non-conformité qui n'est plus vérifiée n'est pas corrigée.
const fn unproven(before: ControlStatus, after: ControlStatus) -> bool {
    matches!(before, ControlStatus::NonConforme)
        && matches!(
            after,
            ControlStatus::NonVerifie | ControlStatus::NonApplicable
        )
}

/// Des échecs du contrôle manquent dans sa liste nommée. L'union de deux exécutions peut dépasser
/// [`MAX_FINDINGS`] en étant tronquée : seul un total qui tient dans la limite est complet.
fn truncated(c: &ControlResult) -> bool {
    let total = usize::try_from(c.anomalies_total).unwrap_or(usize::MAX);
    total > c.anomalies.len() || total > MAX_FINDINGS
}

/// Le contrôle a été exécuté et jugé, même sans conclure.
const fn assessed(reason: VerdictReason) -> bool {
    !matches!(
        reason,
        VerdictReason::PartialAnalysis
            | VerdictReason::ToolNotRun { .. }
            | VerdictReason::StepRefused { .. }
            | VerdictReason::BudgetExhausted
            | VerdictReason::NoRegisteredTool
            | VerdictReason::NoSupplementaryTest
    )
}

/// L'analyse d'après ne couvre plus ce que couvrait celle d'avant : moins d'anomalies n'y prouve
/// aucune correction.
fn analysis_lost(b: &ControlResult, a: &ControlResult) -> bool {
    let (old, new) = (b.not_analysed.unwrap_or(0), a.not_analysed.unwrap_or(0));
    unproven(b.status, a.status)
        || (assessed(b.reason) && !assessed(a.reason))
        || new > old
        || (new > 0 && a.anomalies_total < b.anomalies_total)
}

/// Échecs et comptes de tests d'un contrôle fonctionnel.
fn compare_tests(out: &mut Comparison, b: &ControlResult, a: &ControlResult) {
    let control = || a.id.clone();
    let changes = |from: &BTreeSet<String>, to: &BTreeSet<String>| -> Vec<TestChange> {
        from.difference(to)
            .map(|t| TestChange {
                control: control(),
                test: t.clone(),
            })
            .collect()
    };
    let (old, new) = (failures(b), failures(a));
    let appeared = changes(&new, &old);
    let failed = |c: &ControlResult| c.tests.map_or(0, |t| t.failed.saturating_add(t.errors));
    // Une liste tronquée avant fait passer un ancien échec pour nouveau ; tronquée après, elle
    // cache un nouvel échec. De même si le nombre d'échecs augmente sans nom nouveau.
    if truncated(a)
        || (truncated(b) && !appeared.is_empty())
        || (failed(a) > failed(b) && appeared.is_empty())
    {
        out.weakened
            .push(Weakening::NotCheckable { control: control() });
    } else {
        out.fixed.extend(changes(&old, &new));
        out.regressions.extend(appeared);
    }
    match (b.tests, a.tests) {
        (Some(tb), Some(ta)) => {
            if ta.total < tb.total {
                out.weakened.push(Weakening::TestsRemoved {
                    control: control(),
                    before: tb.total,
                    after: ta.total,
                });
            }
            if ta.skipped > tb.skipped {
                out.weakened.push(Weakening::TestsSkipped {
                    control: control(),
                    before: tb.skipped,
                    after: ta.skipped,
                });
            }
        }
        // Outil non exécuté des deux côtés : rien à comparer.
        (None, None) if b.status == ControlStatus::NonVerifie && a.status == b.status => {}
        _ => out
            .weakened
            .push(Weakening::NotCheckable { control: control() }),
    }
}

/// Périmètre réduit par une révision du plan : contrôles et exigences qui ne sont plus jugés.
fn dropped(before: &CampaignResult, after: &CampaignResult) -> Vec<String> {
    let controls = before
        .controls
        .iter()
        .filter(|b| !after.controls.iter().any(|a| key(a) == key(b)))
        .map(|b| b.id.clone());
    let requirements = before
        .requirements
        .iter()
        .filter(|b| !after.requirements.iter().any(|a| a.id == b.id))
        .map(|b| b.id.clone());
    controls.chain(requirements).collect()
}

fn outcome(c: &Comparison) -> PatchOutcome {
    let changes = || c.controls.iter().chain(&c.requirements);
    let worse = changes().any(|s| rank(s.after) < rank(s.before))
        || c.anomalies.iter().any(|a| a.after > a.before)
        || !c.regressions.is_empty();
    let better = changes().any(|s| s.after == ControlStatus::Conforme)
        || c.anomalies.iter().any(|a| a.after < a.before)
        || !c.fixed.is_empty();
    if c.weakened
        .iter()
        .any(|w| !matches!(w, Weakening::NotCheckable { .. }))
    {
        PatchOutcome::Weakens
    } else if !c.weakened.is_empty() {
        PatchOutcome::Unverified
    } else if worse {
        PatchOutcome::Regresses
    } else if better {
        PatchOutcome::Improves
    } else {
        PatchOutcome::NoChange
    }
}

/// Compare la requalification `after` au résultat d'origine `before`.
#[must_use]
pub fn compare(base: CampaignId, before: &CampaignResult, after: &CampaignResult) -> Comparison {
    let mut out = Comparison {
        base_campaign: base,
        outcome: PatchOutcome::NoChange,
        controls: Vec::new(),
        requirements: Vec::new(),
        fixed: Vec::new(),
        regressions: Vec::new(),
        anomalies: Vec::new(),
        weakened: Vec::new(),
    };
    for a in &after.controls {
        let Some(b) = before.controls.iter().find(|b| key(b) == key(a)) else {
            continue;
        };
        out.controls
            .extend(status_change(&a.id, b.status, a.status));
        if analysis_lost(b, a) {
            out.weakened.push(Weakening::NotCheckable {
                control: a.id.clone(),
            });
        } else if a.tool.is_some_and(is_test_tool) && a.axis == Axis::Functional {
            compare_tests(&mut out, b, a);
        } else if a.anomalies_total != b.anomalies_total {
            out.anomalies.push(AnomalyChange {
                control: a.id.clone(),
                before: b.anomalies_total,
                after: a.anomalies_total,
            });
        }
    }
    for a in &after.requirements {
        let Some(b) = before.requirements.iter().find(|b| b.id == a.id) else {
            continue;
        };
        out.requirements
            .extend(status_change(&a.id, b.status, a.status));
        if unproven(b.status, a.status) {
            out.weakened.push(Weakening::NotCheckable {
                control: a.id.clone(),
            });
        }
    }
    out.weakened.extend(
        dropped(before, after)
            .into_iter()
            .map(|control| Weakening::NotCheckable { control }),
    );
    out.outcome = outcome(&out);
    out
}

#[cfg(test)]
mod tests;
