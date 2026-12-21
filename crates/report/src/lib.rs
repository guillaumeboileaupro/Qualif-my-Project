//! Export d'une campagne (F14) : rapports HTML et JSON, preuves expurgées, tests ajoutés,
//! configuration et versions, dans un ZIP autonome décrit par un manifeste SHA-256.
//!
//! Crate pure et déterministe : la même campagne donne toujours la même archive. Le serveur peut
//! donc reconnaître, par sa seule empreinte, l'archive que l'utilisateur détient. L'archive ne
//! contient ni date d'export, ni chemin local du dépôt. Sa signature Ed25519, elle aussi
//! déterministe, ne change pas cette propriété.

mod html;
mod junit;
mod pdf;
mod sarif;
pub mod signing;
mod text;
mod zip;

use std::{collections::BTreeMap, fmt::Write as _};

use qmp_contracts::{
    api::{CampaignSteps, ExportManifest, MAX_EXPORT_BYTES, ManifestFile},
    gateway::{ArtifactRef, OverlayFile},
    plan::CampaignPlan,
    result::CampaignResult,
};
use qmp_domain::{RelativeDocPath, redact::redact};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};

use signing::{PublicKey, Signer};

const FORMAT_VERSION: u32 = 1;
const MANIFEST: &str = "manifest.json";
/// Signature Ed25519 brute (64 octets) des octets de `manifest.json`.
const SIGNATURE: &str = "manifest.sig";
const SUMS: &str = "SHA256SUMS";

/// Contenu d'une campagne terminée.
#[derive(Debug)]
pub struct Input {
    pub result: CampaignResult,
    /// Plan approuvé et exécuté.
    pub plan: CampaignPlan,
    pub steps: CampaignSteps,
    /// Preuves citées par les étapes et le résultat, par empreinte.
    pub evidence: BTreeMap<String, Vec<u8>>,
    /// Lots de tests ajoutés, dans l'ordre du plan.
    pub tests: Vec<Vec<OverlayFile>>,
    /// Patch candidat, seulement s'il est jugé `improves`.
    pub patch: Vec<OverlayFile>,
}

#[derive(Debug)]
pub struct Archive {
    pub bytes: Vec<u8>,
    pub sha256: ArtifactRef,
    pub manifest: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("archive trop volumineuse")]
    TooLarge,
    #[error("contenu de campagne inattendu : {0}")]
    Invalid(&'static str),
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum VerifyError {
    #[error("ce fichier n'est pas une archive Qualif-my-Project intacte")]
    NotCanonical,
    #[error("manifeste absent ou illisible")]
    Manifest,
    #[error("le contenu ne correspond pas au manifeste : {0}")]
    Mismatch(String),
    #[error("signature absente, ou qui n'est pas celle de cette cle publique")]
    Signature,
}

/// Archive intacte.
#[derive(Debug)]
pub struct Verified {
    pub manifest: ExportManifest,
    /// Empreinte de l'archive entière.
    pub sha256: ArtifactRef,
    signed: Vec<u8>,
    signature: Option<Vec<u8>>,
}

impl Verified {
    /// Une signature est présente ; elle ne prouve rien avant [`Self::check_signature`].
    #[must_use]
    pub const fn has_signature(&self) -> bool {
        self.signature.is_some()
    }

    /// Vérifie que le détenteur de cette clé a signé le manifeste, donc toute l'archive.
    ///
    /// # Errors
    /// [`VerifyError::Signature`] si la signature manque ou vient d'une autre clé.
    pub fn check_signature(&self, key: &PublicKey) -> Result<(), VerifyError> {
        let signature = self.signature.as_deref().ok_or(VerifyError::Signature)?;
        if key.accepts(&self.signed, signature) {
            Ok(())
        } else {
            Err(VerifyError::Signature)
        }
    }
}

fn digest(bytes: &[u8]) -> Option<ArtifactRef> {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(hex, "{byte:02x}");
    }
    ArtifactRef::try_from(hex).ok()
}

/// Expurge tous les textes, sans toucher à la structure ; renvoie le nombre de textes modifiés.
fn scrub(value: &mut Value) -> usize {
    match value {
        Value::String(text) => {
            let clean = redact(text);
            let changed = usize::from(clean != *text);
            *text = clean;
            changed
        }
        Value::Array(items) => items.iter_mut().map(scrub).sum(),
        Value::Object(fields) => fields.values_mut().map(scrub).sum(),
        _ => 0,
    }
}

/// Valeur expurgée, dans son type.
fn clean<T: Serialize + DeserializeOwned>(
    value: &T,
    what: &'static str,
) -> Result<(T, bool), BuildError> {
    let mut json = serde_json::to_value(value).map_err(|_| BuildError::Invalid(what))?;
    let changed = scrub(&mut json) > 0;
    let typed = serde_json::from_value(json).map_err(|_| BuildError::Invalid(what))?;
    Ok((typed, changed))
}

struct File {
    path: String,
    bytes: Vec<u8>,
    redacted: bool,
}

#[derive(Default)]
struct Files(Vec<File>);

impl Files {
    fn add(&mut self, path: impl Into<String>, bytes: Vec<u8>, redacted: bool) {
        self.0.push(File {
            path: path.into(),
            bytes,
            redacted,
        });
    }

    fn json(
        &mut self,
        path: &str,
        value: &impl Serialize,
        redacted: bool,
    ) -> Result<(), BuildError> {
        let bytes = serde_json::to_vec_pretty(value).map_err(|_| BuildError::Invalid("rapport"))?;
        self.add(path, bytes, redacted);
        Ok(())
    }

    fn overlay(&mut self, folder: &str, files: &[OverlayFile]) {
        for (i, f) in files.iter().enumerate() {
            let content = redact(&f.content);
            let original = String::from(f.path.clone());
            // Un chemin aussi peut porter un secret. Il est remplacé par son rang, dans un dossier à
            // part : ni secret, ni collision avec un autre fichier.
            let safe = redact(&original) == original;
            let path = if safe {
                format!("{folder}/{original}")
            } else {
                format!("{folder}-chemins-expurges/{}", i + 1)
            };
            let redacted = !safe || content != f.content;
            self.add(path, content.into_bytes(), redacted);
        }
    }
}

/// Construit l'archive d'une campagne, signée par `signer`.
///
/// # Errors
/// [`BuildError::TooLarge`] au-delà de [`MAX_EXPORT_BYTES`], [`BuildError::Invalid`] si une preuve
/// n'est pas du JSON ou si un contenu ne peut pas être décrit.
pub fn build(input: &Input, signer: &Signer) -> Result<Archive, BuildError> {
    let (result, changed) = clean(&input.result, "resultat")?;
    let (plan, plan_changed) = clean(&input.plan, "plan")?;
    let mut files = Files::default();
    let any = changed || plan_changed;
    let page = html::report(&result, &plan);
    files.add("report.html", page.into_bytes(), any);
    files.json("report.json", &result, changed)?;
    files.add("report.pdf", pdf::report(&result, &plan), any);
    files.add("junit.xml", junit::report(&result).into_bytes(), changed);
    files.json("report.sarif", &sarif::report(&result, &plan), any)?;
    files.json("plan.json", &plan, plan_changed)?;
    files.json("steps.json", &input.steps, false)?;
    for (sha, bytes) in &input.evidence {
        let mut value: Value =
            serde_json::from_slice(bytes).map_err(|_| BuildError::Invalid("preuve"))?;
        let path = format!("evidence/{sha}.json");
        if scrub(&mut value) > 0 {
            files.json(&path, &value, true)?;
        } else {
            // Octets d'origine : l'empreinte du nom reste vérifiable.
            files.add(path, bytes.clone(), false);
        }
    }
    for (i, lot) in input.tests.iter().enumerate() {
        files.overlay(&format!("tests/{}", i + 1), lot);
    }
    files.overlay("patch", &input.patch);

    let total: usize = files.0.iter().map(|f| f.bytes.len()).sum();
    if total > MAX_EXPORT_BYTES {
        return Err(BuildError::TooLarge);
    }
    let mut sums = String::new();
    let mut listed = Vec::with_capacity(files.0.len() + 1);
    for f in &files.0 {
        let entry = listed_file(f)?;
        let _ = writeln!(sums, "{}  {}", entry.sha256.as_str(), f.path);
        listed.push(entry);
    }
    files.add(SUMS, sums.into_bytes(), false);
    listed.extend(files.0.last().map(listed_file).transpose()?);
    let manifest = ExportManifest {
        format_version: FORMAT_VERSION,
        generator_version: env!("CARGO_PKG_VERSION").to_owned(),
        campaign_id: result.campaign_id,
        commit_sha: result.commit_sha,
        plan_sha256: result.plan_sha256,
        files: listed,
    };
    let manifest =
        serde_json::to_vec_pretty(&manifest).map_err(|_| BuildError::Invalid("manifeste"))?;
    let signature = signer.sign(&manifest);
    files.add(MANIFEST, manifest.clone(), false);
    files.add(SIGNATURE, signature, false);

    let entries: Vec<(&str, &[u8])> = files
        .0
        .iter()
        .map(|f| (f.path.as_str(), f.bytes.as_slice()))
        .collect();
    let bytes = zip::write(&entries).ok_or(BuildError::TooLarge)?;
    if bytes.len() > MAX_EXPORT_BYTES {
        return Err(BuildError::TooLarge);
    }
    let sha256 = digest(&bytes).ok_or(BuildError::Invalid("empreinte"))?;
    Ok(Archive {
        bytes,
        sha256,
        manifest,
    })
}

fn listed_file(f: &File) -> Result<ManifestFile, BuildError> {
    let path = RelativeDocPath::try_from(f.path.clone());
    Ok(ManifestFile {
        path: path.map_err(|_| BuildError::Invalid("chemin"))?,
        sha256: digest(&f.bytes).ok_or(BuildError::Invalid("empreinte"))?,
        size: f.bytes.len() as u64,
        redacted: f.redacted,
    })
}

/// Vérifie une archive reçue, sans rien écrire : forme canonique, puis chaque fichier contre le
/// manifeste, sans fichier absent ni ajouté.
///
/// # Errors
/// [`VerifyError`] à la première différence.
pub fn verify(bytes: &[u8]) -> Result<Verified, VerifyError> {
    let mut files = zip::read(bytes).ok_or(VerifyError::NotCanonical)?;
    let signature = files.pop_if(|(name, _)| *name == SIGNATURE);
    let (name, signed) = files.pop().ok_or(VerifyError::Manifest)?;
    if name != MANIFEST {
        return Err(VerifyError::Manifest);
    }
    let manifest: ExportManifest =
        serde_json::from_slice(signed).map_err(|_| VerifyError::Manifest)?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(VerifyError::Manifest);
    }
    if files.len() != manifest.files.len() {
        return Err(VerifyError::Mismatch("nombre de fichiers".to_owned()));
    }
    for ((name, data), listed) in files.iter().zip(&manifest.files) {
        if *name != String::from(listed.path.clone())
            || data.len() as u64 != listed.size
            || digest(data).as_ref() != Some(&listed.sha256)
        {
            return Err(VerifyError::Mismatch((*name).to_owned()));
        }
    }
    Ok(Verified {
        manifest,
        sha256: digest(bytes).ok_or(VerifyError::NotCanonical)?,
        signed: signed.to_vec(),
        signature: signature.map(|(_, bytes)| bytes.to_vec()),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Archive canonique au manifeste choisi.
    fn forged(listed: &[(&str, &str)], held: &[(&str, &str)], version: u32) -> Vec<u8> {
        let files: Vec<Value> = listed
            .iter()
            .map(|(path, text)| {
                let sha = digest(text.as_bytes());
                json!({"path": path, "sha256": sha, "size": text.len(), "redacted": false})
            })
            .collect();
        let manifest = json!({
            "format_version": version, "generator_version": "x",
            "campaign_id": "6f1c1d9e-3c52-4a6a-9d7e-2f0f3f0f9a11",
            "commit_sha": "4".repeat(40), "plan_sha256": "a".repeat(64), "files": files,
        })
        .to_string();
        let mut entries: Vec<(&str, &[u8])> =
            held.iter().map(|(p, t)| (*p, t.as_bytes())).collect();
        entries.push((MANIFEST, manifest.as_bytes()));
        zip::write(&entries).unwrap_or_default()
    }

    #[test]
    fn a_well_formed_archive_must_match_its_manifest_exactly() {
        let two = [("a", "un"), ("b", "deux")];
        let unsigned = verify(&forged(&two, &two, FORMAT_VERSION));
        let unsigned = unsigned.unwrap_or_else(|e| panic!("{e}"));
        assert!(!unsigned.has_signature());
        // Signature retirée : une clé attendue n'est jamais satisfaite.
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let signer =
            Signer::load_or_create(&dir.path().join("k")).unwrap_or_else(|e| panic!("{e}"));
        let checked = unsigned.check_signature(&signer.public_key());
        assert_eq!(checked, Err(VerifyError::Signature));
        let mismatch = |held: &[(&str, &str)]| {
            matches!(
                verify(&forged(&two, held, FORMAT_VERSION)),
                Err(VerifyError::Mismatch(_))
            )
        };
        assert!(mismatch(&[("a", "un"), ("b", "DEUX")]));
        assert!(mismatch(&[("a", "un"), ("c", "deux")]));
        assert!(mismatch(&[("a", "un")]));
        assert!(mismatch(&[("a", "un"), ("b", "deux"), ("c", "")]));
        // Chemin dangereux, format inconnu, manifeste absent.
        let bad = [("../a", "un")];
        for bytes in [
            forged(&bad, &bad, FORMAT_VERSION),
            forged(&two, &two, FORMAT_VERSION + 1),
            zip::write(&[("a", b"un")]).unwrap_or_default(),
        ] {
            assert_eq!(verify(&bytes).err(), Some(VerifyError::Manifest));
        }
    }
}
