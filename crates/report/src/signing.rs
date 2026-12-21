//! Clé de signature locale (Ed25519), décision du propriétaire du 2026-12-21.
//!
//! La clé privée reste dans le dossier de données de l'utilisateur (0600), au format PKCS#8 PEM
//! qu'`openssl` sait lire. Elle ne sert qu'à signer des manifestes d'export et n'entre jamais dans
//! une archive, une réponse ou un journal.

use std::{
    fmt, fs, io,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

use ed25519_dalek::{
    Signature, Signer as _, SigningKey, VerifyingKey,
    pkcs8::{
        DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey,
        spki::der::pem::LineEnding,
    },
};

/// Fichier de la clé privée, dans le dossier de données.
pub const KEY_FILE: &str = "signing-key.pem";
/// Lu au plus dans un fichier de clé.
const MAX_KEY: u64 = 4096;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub struct Signer(SigningKey);

/// N'affiche jamais la clé.
impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Signer(<masque>)")
    }
}

impl Signer {
    /// Lit la clé, créée au premier appel. Une clé existante n'est jamais remplacée.
    ///
    /// # Errors
    /// Fichier illisible, accessible à d'autres utilisateurs ou contenu inattendu.
    pub fn load_or_create(path: &Path) -> io::Result<Self> {
        if !path.try_exists()? {
            create(path)?;
        }
        let file = fs::File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "cle de signature accessible a d'autres utilisateurs (chmod 600 attendu)",
            ));
        }
        let mut text = String::new();
        file.take(MAX_KEY).read_to_string(&mut text)?;
        SigningKey::from_pkcs8_pem(&text)
            .map(Self)
            .map_err(|_| invalid("cle de signature illisible"))
    }

    pub(crate) fn sign(&self, bytes: &[u8]) -> Vec<u8> {
        self.0.sign(bytes).to_bytes().to_vec()
    }

    #[must_use]
    pub fn public_key(&self) -> PublicKey {
        PublicKey(self.0.verifying_key())
    }
}

/// Écrit une nouvelle clé sous un nom provisoire, puis la publie d'un coup : une interruption ou
/// une création simultanée ne laisse ni clé tronquée, ni clé remplacée.
fn create(path: &Path) -> io::Result<()> {
    let pem = SigningKey::from_bytes(&random()?)
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|_| invalid("cle de signature non creee"))?;
    let unique = u64::from_le_bytes(random()?);
    let tmp = path.with_extension(format!("{unique:016x}.tmp"));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(pem.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| match fs::hard_link(&tmp, path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            other => other,
        });
    let _ = fs::remove_file(&tmp);
    written
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut out = [0; N];
    fs::File::open("/dev/urandom")?.read_exact(&mut out)?;
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey(VerifyingKey);

impl PublicKey {
    /// Clé publique au format PEM (`BEGIN PUBLIC KEY`).
    ///
    /// # Errors
    /// Texte qui n'est pas une clé publique Ed25519.
    pub fn from_pem(text: &str) -> Result<Self, &'static str> {
        VerifyingKey::from_public_key_pem(text.trim_start())
            .map(Self)
            .map_err(|_| "cle publique Ed25519 au format PEM attendue")
    }

    /// # Errors
    /// Erreur d'encodage (non attendue).
    pub fn to_pem(&self) -> Result<String, &'static str> {
        self.0
            .to_public_key_pem(LineEnding::LF)
            .map_err(|_| "cle publique non encodable")
    }

    /// Empreinte SHA-256 de la clé brute, à comparer de vive voix.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        crate::digest(self.0.as_bytes()).map_or_else(String::new, |d| d.as_str().to_owned())
    }

    /// Vérification stricte : refuse les clés faibles et les signatures non canoniques.
    pub(crate) fn accepts(&self, bytes: &[u8], signature: &[u8]) -> bool {
        Signature::from_slice(signature).is_ok_and(|s| self.0.verify_strict(bytes, &s).is_ok())
    }
}
