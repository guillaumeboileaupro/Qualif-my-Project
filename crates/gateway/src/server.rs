//! Serveur sur socket Unix : une requête JSON par connexion. Les connexions sont servies en
//! parallèle pour qu'un arrêt de campagne puisse interrompre une étape en cours ; les opérations
//! Git restent sérialisées par [`Gateway`]. L'acceptation ne bloque jamais : au-delà de
//! [`MAX_CONNECTIONS`] opérations en cours, seule une demande d'arrêt (`runner_kill`) est servie,
//! toute autre reçoit `busy`. Le socket est créé
//! dans un dossier 0700 et passé en 0600 : seul l'utilisateur de la passerelle peut s'y connecter.

use std::{
    fs,
    io::{Read, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::Duration,
};

use qmp_contracts::gateway::{
    GatewayErrorCode, GatewayOperation, GatewayResponse, MAX_GATEWAY_MESSAGE_BYTES,
};

use crate::{DecodeError, Gateway, decode_request, handle, log};

/// Opérations servies simultanément ; au-delà, seules les demandes d'arrêt sont servies.
pub const MAX_CONNECTIONS: usize = 16;

/// Crée le socket. Un ancien socket au même chemin est remplacé ; tout autre fichier est refusé.
///
/// # Errors
/// Chemin occupé par autre chose qu'un socket, dossier parent non privé, erreur d'E/S.
pub fn bind(path: &Path) -> std::io::Result<UnixListener> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("socket sans dossier parent"))?;
    if fs::metadata(parent)?.permissions().mode() & 0o077 != 0 {
        return Err(std::io::Error::other(
            "le dossier du socket doit etre prive (0700)",
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(path)?,
        Ok(_) => return Err(std::io::Error::other("chemin du socket deja occupe")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Traite une connexion : lit la requête (bornée), répond, ferme.
///
/// # Errors
/// Erreur d'E/S sur la connexion.
pub fn serve_connection(stream: UnixStream, gateway: &Gateway) -> std::io::Result<()> {
    serve_one(stream, gateway, false)
}

/// Traite une connexion. Saturé, seule une demande d'arrêt est exécutée.
fn serve_one(mut stream: UnixStream, gateway: &Gateway, saturated: bool) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut bytes = Vec::new();
    (&mut stream)
        .take(MAX_GATEWAY_MESSAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let response = match decode_request(&bytes) {
        Ok(request)
            if saturated && !matches!(request.operation, GatewayOperation::RunnerKill { .. }) =>
        {
            GatewayResponse::error(GatewayErrorCode::Busy, "passerelle occupee, reessayer")
        }
        Ok(request) => handle(gateway, &request),
        Err(DecodeError::UnsupportedVersion) => GatewayResponse::error(
            GatewayErrorCode::InvalidRequest,
            "version de protocole non supportee",
        ),
        Err(_) => GatewayResponse::error(GatewayErrorCode::InvalidRequest, "requete refusee"),
    };
    let body = serde_json::to_vec(&response).map_err(std::io::Error::other)?;
    stream.write_all(&body)?;
    stream.shutdown(std::net::Shutdown::Write)
}

/// Boucle d'acceptation avec la limite par défaut [`MAX_CONNECTIONS`].
///
/// # Errors
/// Erreur d'acceptation.
pub fn serve(listener: &UnixListener, gateway: &Gateway) -> std::io::Result<()> {
    serve_with_limit(listener, gateway, MAX_CONNECTIONS)
}

/// Boucle d'acceptation : chaque connexion est servie par son propre fil et l'acceptation ne
/// bloque jamais. Au-delà de `limit` connexions en cours, la connexion est traitée en mode
/// saturé (arrêts seulement). Ne s'arrête qu'en cas d'erreur du socket d'écoute.
///
/// # Errors
/// Erreur d'acceptation.
pub fn serve_with_limit(
    listener: &UnixListener,
    gateway: &Gateway,
    limit: usize,
) -> std::io::Result<()> {
    let active = AtomicUsize::new(0);
    thread::scope(|scope| {
        for stream in listener.incoming() {
            let stream = stream?;
            let saturated = active.fetch_add(1, Ordering::SeqCst) >= limit;
            let active = &active;
            scope.spawn(move || {
                if let Err(e) = serve_one(stream, gateway, saturated) {
                    log(&format!("qmp-gateway: connexion abandonnee : {}", e.kind()));
                }
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
        Ok(())
    })
}
