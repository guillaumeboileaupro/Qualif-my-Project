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

/// Vérifie les fichiers contre l'instantané `tree` et le composant.
pub(crate) fn check(
    tree: &Path,
    component: &ComponentRoot,
    files: &[OverlayFile],
) -> Result<(), Failure> {
    if files.len() > MAX_SUPPLEMENT_FILES {
        return Err(refused("trop de fichiers complementaires"));
    }
    let size = serde_json::to_vec(files).map_or(usize::MAX, |b| b.len());
    if size > MAX_OVERLAY_BYTES {
        return Err(refused("fichiers complementaires trop volumineux"));
    }
    let mut seen = BTreeSet::new();
    for file in files {
        let path = file.path.as_str();
        if !seen.insert(path) {
            return Err(refused("fichier complementaire en double"));
        }
        if !component.contains(path) {
            return Err(refused("fichier complementaire hors du composant"));
        }
        // Chaque dossier parent existant doit être un dossier ; le fichier ne doit pas exister.
        let mut at = tree.to_path_buf();
        let segments: Vec<&str> = path.split('/').collect();
        for (i, segment) in segments.iter().enumerate() {
            at.push(segment);
            let last = i + 1 == segments.len();
            match fs::symlink_metadata(&at) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Ok(meta) if meta.is_dir() && !last => {}
                _ => {
                    return Err(refused(
                        "fichier complementaire deja present dans l'instantane",
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Écrit les fichiers dans un dossier neuf sous `root` (dossiers 0755, fichiers 0644 : lisibles
/// par l'utilisateur non privilégié du conteneur).
pub(crate) fn write(root: &Path, files: &[OverlayFile]) -> Result<OverlayDir, Failure> {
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
