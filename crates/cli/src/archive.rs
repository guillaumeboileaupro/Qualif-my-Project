//! Export, vérification et purge (F13, F14). L'export n'est enregistré qu'après relecture du
//! fichier écrit ; la purge relit l'archive que l'utilisateur présente.

use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use qmp_contracts::api::{Campaign, MAX_EXPORT_BYTES};
use qmp_report::{Verified, signing::PublicKey};
use serde_json::json;
use uuid::Uuid;

use crate::{Show, http::Client};

/// Lit et vérifie un fichier d'archive.
fn load(path: &Path) -> Result<Verified, String> {
    let fail = |e: &dyn std::fmt::Display| format!("{} : {e}", path.display());
    let file = fs::File::open(path).map_err(|e| fail(&e))?;
    let mut bytes = Vec::new();
    let limit = MAX_EXPORT_BYTES as u64 + 1;
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|e| fail(&e))?;
    if bytes.len() > MAX_EXPORT_BYTES {
        return Err(fail(&"archive trop volumineuse"));
    }
    qmp_report::verify(&bytes).map_err(|e| fail(&e))
}

/// Archive intacte de cette campagne.
fn load_for(path: &Path, campaign: Uuid) -> Result<Verified, String> {
    let verified = load(path)?;
    if verified.manifest.campaign_id.0 == campaign {
        Ok(verified)
    } else {
        Err(format!(
            "{} : archive d'une autre campagne ({})",
            path.display(),
            verified.manifest.campaign_id.0
        ))
    }
}

/// Vérifie une archive et, si une clé publique est donnée, sa signature.
pub fn check(path: &Path, public_key: Option<&Path>, json: bool) -> Result<(), String> {
    let verified = load(path)?;
    let signer = public_key
        .map(|file| {
            let fail = |e: &dyn std::fmt::Display| format!("{} : {e}", file.display());
            let text = fs::read_to_string(file).map_err(|e| fail(&e))?;
            let key = PublicKey::from_pem(&text).map_err(|e| fail(&e))?;
            let checked = verified.check_signature(&key);
            checked.map_err(|e| format!("{} : {e}", path.display()))?;
            Ok::<_, String>(key.fingerprint())
        })
        .transpose()?;
    let signature = match (&signer, verified.has_signature()) {
        (Some(_), _) => "valid",
        (None, true) => "not_checked",
        (None, false) => "absent",
    };
    let Verified {
        manifest, sha256, ..
    } = verified;
    if json {
        let value = json!({
            "archive_sha256": sha256,
            "manifest": manifest,
            "signature": signature,
            "public_key_sha256": signer,
        });
        println!("{}", crate::render::json(&value));
        return Ok(());
    }
    println!("archive intacte : {} fichiers", manifest.files.len());
    println!("campagne {}", manifest.campaign_id.0);
    println!("commit   {}", manifest.commit_sha.as_str());
    println!("sha256   {}", sha256.as_str());
    let redacted = manifest.files.iter().filter(|f| f.redacted).count();
    if redacted > 0 {
        println!("{redacted} fichier(s) expurge(s) de secrets reconnus");
    }
    match signer {
        Some(key) => println!("signature valide, cle publique {key}"),
        None if signature == "absent" => println!("non signee : auteur non prouve"),
        None => println!("signee, auteur non verifie : relancer avec --public-key <cle.pem>"),
    }
    Ok(())
}

pub fn export(
    client: &Client,
    show: &Show,
    campaign: Uuid,
    output: Option<PathBuf>,
) -> Result<(), String> {
    let path = output.unwrap_or_else(|| PathBuf::from(format!("qmp-{campaign}.zip")));
    let fail = |e: std::io::Error| format!("{} : {e}", path.display());
    let url = format!("/v1/campaigns/{campaign}/export");
    let bytes = client.download(&url)?;
    // Jamais par-dessus un fichier existant ; lisible par son seul propriétaire.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(fail)?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(fail)?;
    drop(file);
    let sha256 = load_for(&path, campaign)?.sha256;
    let value = client.post(&url, &json!({"archive_sha256": sha256}))?;
    let shown = path.display();
    show.print(value, |c: &Campaign| {
        format!(
            "archive verifiee : {}\nsha256 {}\ncampagne {campaign} : {}\n",
            crate::render::plain(&shown.to_string()),
            sha256.as_str(),
            c.state.as_str()
        )
    })
}

pub fn purge(
    client: &Client,
    show: &Show,
    campaign: Uuid,
    archive: &Path,
    keep_summary: bool,
) -> Result<(), String> {
    let sha256 = load_for(archive, campaign)?.sha256;
    let body = json!({"archive_sha256": sha256, "keep_summary": keep_summary});
    let value = client.delete(&format!("/v1/campaigns/{campaign}"), &body)?;
    show.print(value, crate::render::campaign)
}
