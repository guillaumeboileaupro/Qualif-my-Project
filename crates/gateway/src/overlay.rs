//! Fichiers complémentaires d'une étape (T12) : validés contre l'instantané, écrits dans un
//! dossier temporaire monté en lecture seule, supprimé après l'étape.
//!
//! Un fichier complémentaire est toujours nouveau : jamais un fichier de l'instantané, jamais sous
//! un fichier existant, toujours dans le composant de l'étape. Les chemins sont des
//! [`RelativeDocPath`](qmp_domain::RelativeDocPath) : ni `..`, ni chemin absolu.

use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use qmp_contracts::{
    gateway::{GatewayErrorCode, OverlayFile},
    plan::{ComponentRoot, MAX_OVERLAY_BYTES, MAX_SUPPLEMENT_FILES},
};

use crate::{Failure, git};

fn refused(message: &str) -> Failure {
    Failure {
        code: GatewayErrorCode::InvalidRequest,
        message: message.to_owned(),
        detail: None,
    }
}

/// Dossier temporaire, supprimé à la fin de l'étape quelle qu'en soit l'issue.
pub(crate) struct OverlayDir(PathBuf);

impl OverlayDir {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for OverlayDir {
    fn drop(&mut self) {
        let _ = git::remove_tree(&self.0);
    }
}

/// Chemin dans l'instantané : `Ok(true)` si c'est un fichier régulier, `Ok(false)` s'il est
/// absent ; refusé s'il passe par un fichier ou désigne autre chose qu'un fichier.
fn existing_file(tree: &Path, path: &str) -> Result<bool, Failure> {
    let mut at = tree.to_path_buf();
    let segments: Vec<&str> = path.split('/').collect();
    for (i, segment) in segments.iter().enumerate() {
        at.push(segment);
        let last = i + 1 == segments.len();
        match fs::symlink_metadata(&at) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Ok(meta) if meta.is_dir() && !last => {}
            Ok(meta) if meta.is_file() && last => return Ok(true),
            _ => return Err(refused("chemin en conflit avec l'instantane")),
        }
    }
    Ok(false)
}

/// Vérifie le patch et les fichiers complémentaires contre l'instantané `tree` et le composant.
/// Le patch peut remplacer un fichier de l'instantané ; un fichier complémentaire est toujours
/// nouveau, dans le composant. Aucun chemin n'en contient un autre.
pub(crate) fn check(
    tree: &Path,
    component: &ComponentRoot,
    patch: &[OverlayFile],
    files: &[OverlayFile],
) -> Result<(), Failure> {
    if files.len() > MAX_SUPPLEMENT_FILES || patch.len() > MAX_SUPPLEMENT_FILES {
        return Err(refused("trop de fichiers complementaires"));
    }
    let size = |f: &[OverlayFile]| serde_json::to_vec(f).map_or(usize::MAX, |b| b.len());
    if size(files).saturating_add(size(patch)) > MAX_OVERLAY_BYTES {
        return Err(refused("fichiers complementaires trop volumineux"));
    }
    let mut seen = BTreeSet::new();
    for file in patch.iter().chain(files) {
        if !seen.insert(file.path.as_str()) {
            return Err(refused("fichier complementaire en double"));
        }
    }
    // Au plus 40 chemins : comparaison deux à deux.
    let nested = seen.iter().any(|outer| {
        seen.iter().any(|inner| {
            inner
                .strip_prefix(outer)
                .is_some_and(|r| r.starts_with('/'))
        })
    });
    if nested {
        return Err(refused("fichiers complementaires imbriques"));
    }
    for file in patch {
        existing_file(tree, file.path.as_str())?;
    }
    for file in files {
        let added = file.path.as_str();
        if !component.contains(added) {
            return Err(refused("fichier complementaire hors du composant"));
        }
        if existing_file(tree, added)? {
            return Err(refused(
                "fichier complementaire deja present dans l'instantane",
            ));
        }
    }
    Ok(())
}

/// Écrit les fichiers dans un dossier neuf sous `root` (dossiers 0755, fichiers 0644 : lisibles
/// par l'utilisateur non privilégié du conteneur).
pub(crate) fn write(root: &Path, files: &[&OverlayFile]) -> Result<OverlayDir, Failure> {
    let io = |e: std::io::Error| Failure::internal(&format!("complement : {e}"));
    git::create_private_dir(root).map_err(Failure::from)?;
    let dir = OverlayDir(root.join(uuid::Uuid::new_v4().simple().to_string()));
    fs::create_dir(dir.path()).map_err(io)?;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).map_err(io)?;
    for file in files {
        let target = dir.path().join(file.path.as_str());
        let mut parent = dir.path().to_path_buf();
        let segments: Vec<&str> = file.path.as_str().split('/').collect();
        for segment in &segments[..segments.len() - 1] {
            parent.push(segment);
            match fs::create_dir(&parent) {
                Ok(()) => {
                    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).map_err(io)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(io(e)),
            }
        }
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&target)
            .map_err(io)?;
        out.write_all(file.content.as_bytes()).map_err(io)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).map_err(io)?;
    }
    Ok(dir)
}
