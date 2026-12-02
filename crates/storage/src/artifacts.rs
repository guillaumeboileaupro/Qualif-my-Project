//! Artefacts lourds sur disque, adressés par leur SHA-256 (F13, SECURITY.md).
//!
//! - Écriture atomique : fichier temporaire créé en exclusif (`O_EXCL`, aucun lien suivi), `fsync`,
//!   puis `rename` vers `objects/<2 premiers hex>/<62 suivants>`. Un contenu déjà présent n'est pas
//!   réécrit, sauf s'il est corrompu.
//! - Les chemins ne dérivent que de l'empreinte (64 hex) : aucune entrée externe, donc aucune traversée.
//! - Tout objet est revérifié à la lecture ; un lien symbolique ou un type inattendu est refusé.
//!
//! Les opérations sont bloquantes (système de fichiers) : depuis du code asynchrone, les gros contenus
//! passent par `tokio::task::spawn_blocking`.

use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use qmp_contracts::gateway::ArtifactRef;
use sha2::{Digest, Sha256};

use crate::StorageError;

const BUFFER: usize = 64 * 1024;

/// Crée un dossier privé (0700) ; refuse un lien symbolique à la place du dossier.
pub(crate) fn create_private_dir(path: &Path) -> Result<(), StorageError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(StorageError::UnsafePath(path.display().to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir_all(path)?,
        Err(e) => return Err(e.into()),
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

fn digest_of(hasher: Sha256) -> ArtifactRef {
    // 32 octets -> 64 hex minuscules : toujours une empreinte valide.
    ArtifactRef::try_from(to_hex(&hasher.finalize()))
        .unwrap_or_else(|_| unreachable!("SHA-256 hexadecimal"))
}

/// Magasin d'artefacts d'un dossier de données.
#[derive(Debug, Clone)]
pub struct ArtifactStore {
    objects: PathBuf,
    tmp: PathBuf,
}

impl ArtifactStore {
    /// Ouvre le magasin et supprime les écritures interrompues (`tmp/`).
    pub(crate) fn open(root: &Path) -> Result<Self, StorageError> {
        create_private_dir(root)?;
        let store = Self {
            objects: root.join("objects"),
            tmp: root.join("tmp"),
        };
        create_private_dir(&store.objects)?;
        create_private_dir(&store.tmp)?;
        for entry in fs::read_dir(&store.tmp)? {
            remove_if_present(&entry?.path())?;
        }
        Ok(store)
    }

    fn object_path(&self, digest: &ArtifactRef) -> PathBuf {
        let hex = digest.as_str();
        self.objects.join(&hex[..2]).join(&hex[2..])
    }

    /// Écrit un contenu lu en flux et renvoie son empreinte et sa taille. Idempotent.
    pub(crate) fn write(&self, mut content: impl Read) -> Result<(ArtifactRef, u64), StorageError> {
        let tmp_path = self.tmp.join(uuid::Uuid::new_v4().to_string());
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)?;
            let mut hasher = Sha256::new();
            let mut size = 0_u64;
            let mut buf = vec![0_u8; BUFFER];
            loop {
                let n = match content.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(StorageError::from(e)),
                };
                hasher.update(&buf[..n]);
                file.write_all(&buf[..n])?;
                size += n as u64;
            }
            file.sync_all()?;
            let digest = digest_of(hasher);
            let dest = self.object_path(&digest);
            match self.verify(&digest) {
                Ok(_) => return Ok((digest, size)),
                Err(StorageError::ArtifactMissing(_) | StorageError::ArtifactCorrupt(_)) => {}
                Err(e) => return Err(e),
            }
            let parent = dest
                .parent()
                .ok_or_else(|| StorageError::UnsafePath(dest.display().to_string()))?;
            create_private_dir(parent)?;
            // `rename` remplace atomiquement un objet corrompu (ou un lien) sans suivre de lien.
            fs::rename(&tmp_path, &dest)?;
            fs::File::open(parent)?.sync_all()?;
            Ok((digest, size))
        })();
        remove_if_present(&tmp_path)?;
        result
    }

    /// Vérifie qu'un objet existe, est un fichier ordinaire et a l'empreinte attendue. Renvoie sa taille.
    ///
    /// # Errors
    /// [`StorageError::ArtifactMissing`], [`StorageError::ArtifactCorrupt`] (empreinte différente,
    /// lien symbolique ou type inattendu) ou erreur d'entrée/sortie.
    pub fn verify(&self, digest: &ArtifactRef) -> Result<u64, StorageError> {
        let (actual, size) = self.hash_object(digest, |_| Ok(()))?;
        if actual == *digest {
            Ok(size)
        } else {
            Err(StorageError::ArtifactCorrupt(digest.as_str().to_owned()))
        }
    }

    /// Lit un objet en entier après vérification de son empreinte.
    ///
    /// # Errors
    /// Comme [`Self::verify`] ; aucun octet n'est rendu si l'empreinte diffère.
    pub fn read(&self, digest: &ArtifactRef) -> Result<Vec<u8>, StorageError> {
        let mut out = Vec::new();
        let (actual, _) = self.hash_object(digest, |chunk| {
            out.extend_from_slice(chunk);
            Ok(())
        })?;
        if actual == *digest {
            Ok(out)
        } else {
            Err(StorageError::ArtifactCorrupt(digest.as_str().to_owned()))
        }
    }

    fn hash_object(
        &self,
        digest: &ArtifactRef,
        mut sink: impl FnMut(&[u8]) -> Result<(), StorageError>,
    ) -> Result<(ArtifactRef, u64), StorageError> {
        let path = self.object_path(digest);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(StorageError::ArtifactMissing(digest.as_str().to_owned()));
            }
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() {
            return Err(StorageError::ArtifactCorrupt(digest.as_str().to_owned()));
        }
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        let mut hasher = Sha256::new();
        let mut size = 0_u64;
        let mut buf = vec![0_u8; BUFFER];
        loop {
            let n = match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            hasher.update(&buf[..n]);
            sink(&buf[..n])?;
            size += n as u64;
        }
        Ok((digest_of(hasher), size))
    }

    /// Supprime un objet (absent : sans effet).
    pub(crate) fn remove(&self, digest: &ArtifactRef) -> Result<(), StorageError> {
        remove_if_present(&self.object_path(digest))
    }

    /// Empreintes des objets présents sur disque ; les entrées étrangères sont signalées à part.
    pub(crate) fn list(&self) -> Result<(Vec<ArtifactRef>, Vec<PathBuf>), StorageError> {
        let mut objects = Vec::new();
        let mut foreign = Vec::new();
        for shard in fs::read_dir(&self.objects)? {
            let shard = shard?;
            let shard_name = shard.file_name().to_string_lossy().into_owned();
            if !shard.file_type()?.is_dir() {
                foreign.push(shard.path());
                continue;
            }
            for entry in fs::read_dir(shard.path())? {
                let entry = entry?;
                let name = format!("{shard_name}{}", entry.file_name().to_string_lossy());
                match ArtifactRef::try_from(name) {
                    Ok(digest) if entry.file_type()?.is_file() => objects.push(digest),
                    _ => foreign.push(entry.path()),
                }
            }
        }
        Ok((objects, foreign))
    }
}

fn remove_if_present(path: &Path) -> Result<(), StorageError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
