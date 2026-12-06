//! Serveur sur socket Unix : une requête JSON par connexion. Les connexions sont servies en
//! parallèle (au plus [`MAX_CONNECTIONS`]) pour qu'un arrêt de campagne puisse interrompre une
//! étape en cours ; les opérations Git restent sérialisées par [`Gateway`]. Le socket est créé
//! dans un dossier 0700 et passé en 0600 : seul l'utilisateur de la passerelle peut s'y connecter.

use std::{
    fs,
    io::{Read, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::Path,
    sync::{Condvar, Mutex},
    thread,
    time::Duration,
};

use qmp_contracts::gateway::{GatewayErrorCode, GatewayResponse, MAX_GATEWAY_MESSAGE_BYTES};

use crate::{DecodeError, Gateway, decode_request, handle};

/// Connexions servies simultanément ; au-delà, l'acceptation attend.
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
pub fn serve_connection(mut stream: UnixStream, gateway: &Gateway) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut bytes = Vec::new();
    (&mut stream)
        .take(MAX_GATEWAY_MESSAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let response = match decode_request(&bytes) {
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

/// Boucle d'acceptation : chaque connexion est servie par son propre fil, dans la limite de
/// [`MAX_CONNECTIONS`]. Ne s'arrête qu'en cas d'erreur du socket d'écoute.
///
/// # Errors
/// Erreur d'acceptation.
pub fn serve(listener: &UnixListener, gateway: &Gateway) -> std::io::Result<()> {
    let active = Mutex::new(0_usize);
    let freed = Condvar::new();
    thread::scope(|scope| {
        for stream in listener.incoming() {
            let stream = stream?;
            {
                let mut count = active.lock().map_err(|_| std::io::Error::other("verrou"))?;
                while *count >= MAX_CONNECTIONS {
                    count = freed
                        .wait(count)
                        .map_err(|_| std::io::Error::other("verrou"))?;
                }
                *count += 1;
            }
            let (active, freed) = (&active, &freed);
            scope.spawn(move || {
                if let Err(e) = serve_connection(stream, gateway) {
                    eprintln!("qmp-gateway: connexion abandonnee : {}", e.kind());
                }
                if let Ok(mut count) = active.lock() {
                    *count -= 1;
                }
                freed.notify_one();
            });
        }
        Ok(())
    })
}
