//! Client de la passerelle, utilisé par l'application. Bloquant : depuis du code asynchrone,
//! l'appeler via `spawn_blocking`.

use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    sync::LazyLock,
    time::Duration,
};

use qmp_contracts::gateway::{GatewayRequest, GatewayResponse, MAX_GATEWAY_RESPONSE_BYTES};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// Passerelle injoignable ou connexion interrompue : erreur temporaire.
    #[error("passerelle injoignable : {0}")]
    Unavailable(std::io::ErrorKind),
    /// Réponse non conforme au protocole.
    #[error("reponse de la passerelle non conforme")]
    Protocol,
}

static VALIDATOR: LazyLock<Option<jsonschema::Validator>> =
    LazyLock::new(|| qmp_contracts::validator("gateway-response").ok());

/// Envoie une requête et attend la réponse, validée par le schéma `gateway-response`.
///
/// # Errors
/// Voir [`ClientError`].
pub fn call(
    socket: &Path,
    request: &GatewayRequest,
    timeout: Duration,
) -> Result<GatewayResponse, ClientError> {
    let unavailable = |e: std::io::Error| ClientError::Unavailable(e.kind());
    let mut stream = UnixStream::connect(socket).map_err(unavailable)?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(unavailable)?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(unavailable)?;
    let body = serde_json::to_vec(request).map_err(|_| ClientError::Protocol)?;
    stream.write_all(&body).map_err(unavailable)?;
    stream
        .shutdown(std::net::Shutdown::Write)
        .map_err(unavailable)?;
    let mut bytes = Vec::new();
    (&mut stream)
        .take(MAX_GATEWAY_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(unavailable)?;
    if bytes.len() > MAX_GATEWAY_RESPONSE_BYTES {
        return Err(ClientError::Protocol);
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| ClientError::Protocol)?;
    let validator = VALIDATOR.as_ref().ok_or(ClientError::Protocol)?;
    if !validator.is_valid(&value) {
        return Err(ClientError::Protocol);
    }
    serde_json::from_value(value).map_err(|_| ClientError::Protocol)
}
