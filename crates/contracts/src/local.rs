//! Conventions partagées par le serveur local et ses clients : adresse, dossier de données, jeton.

use std::{
    env, fs, io,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// Adresse d'écoute par défaut.
pub const DEFAULT_ADDR: &str = "127.0.0.1:8787";
/// Fichier du jeton d'accès, dans le dossier de données.
pub const TOKEN_FILE: &str = "api-token";
/// Lu au plus dans un fichier de jeton.
const MAX_TOKEN: u64 = 4096;

/// Dossier de données par défaut : `$XDG_DATA_HOME/qualif-my-project`, sinon
/// `~/.local/share/qualif-my-project`.
#[must_use]
pub fn default_data_dir() -> Option<PathBuf> {
    let absolute = |name: &str| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_DATA_HOME")
        .or_else(|| absolute("HOME").map(|h| h.join(".local/share")))
        .map(|d| d.join("qualif-my-project"))
}

/// Lit le jeton. Refusé si le fichier est accessible à d'autres que son propriétaire.
///
/// # Errors
/// Fichier absent, illisible ou trop ouvert.
pub fn read_token(path: &Path) -> io::Result<String> {
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "jeton accessible a d'autres utilisateurs (chmod 600 attendu)",
        ));
    }
    let mut text = String::new();
    file.take(MAX_TOKEN).read_to_string(&mut text)?;
    Ok(text.trim().to_owned())
}

/// Crée le fichier du jeton (0600) s'il n'existe pas ; ne remplace jamais un jeton.
///
/// # Errors
/// Erreur d'écriture.
pub fn create_token(path: &Path, token: &str) -> io::Result<()> {
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(mut file) => file.write_all(format!("{token}\n").as_bytes()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}
