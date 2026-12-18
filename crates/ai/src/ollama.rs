//! Client Ollama minimal : HTTP/1.1 sur la boucle locale uniquement, sans dépendance réseau
//! supplémentaire. Le modèle est identifié par son nom et son empreinte (`/api/tags`), qui
//! entrent dans la clé de cache.

use std::{net::SocketAddr, time::Duration};

use qmp_contracts::result::AiFailure;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

/// Réponse HTTP lue au plus.
const MAX_RESPONSE: u64 = 4 << 20;
/// Délai de la lecture des modèles installés.
const TAGS_TIMEOUT: Duration = Duration::from_secs(10);

/// Serveur Ollama local et modèle choisi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ollama {
    addr: SocketAddr,
    model: String,
}

impl Ollama {
    /// # Errors
    /// Adresse hors de la boucle locale, ou nom de modèle vide ou trop long.
    pub fn new(addr: SocketAddr, model: &str) -> Result<Self, &'static str> {
        if !addr.ip().is_loopback() {
            return Err("Ollama doit ecouter sur la boucle locale");
        }
        let valid = (1..=128).contains(&model.len())
            && model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-/".contains(&b));
        if !valid {
            return Err("nom de modele invalide");
        }
        Ok(Self {
            addr,
            model: model.to_owned(),
        })
    }

    /// Nom et empreinte du modèle installé, `timeout` au plus (10 s au plus).
    ///
    /// # Errors
    /// [`AiFailure::Unavailable`] : serveur injoignable ou modèle absent.
    pub async fn model_id(&self, timeout: Duration) -> Result<String, AiFailure> {
        #[derive(Deserialize)]
        struct Tags {
            models: Vec<Tag>,
        }
        #[derive(Deserialize)]
        struct Tag {
            name: String,
            digest: String,
        }
        let (status, body) = self
            .request("GET", "/api/tags", None, timeout.min(TAGS_TIMEOUT))
            .await?;
        if status != 200 {
            return Err(AiFailure::Unavailable);
        }
        let tags: Tags = serde_json::from_slice(&body).map_err(|_| AiFailure::Unavailable)?;
        tags.models
            .into_iter()
            .find(|t| t.name == self.model)
            .filter(|t| t.digest.len() <= 128 && t.digest.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|t| format!("{}@{}", t.name, t.digest))
            .ok_or(AiFailure::Unavailable)
    }

    /// Génère une réponse contrainte par `schema` (sortie structurée d'Ollama), température 0.
    ///
    /// # Errors
    /// [`AiFailure::Unavailable`] : serveur injoignable, erreur HTTP ou délai dépassé ;
    /// [`AiFailure::InvalidOutput`] : réponse illisible.
    pub async fn generate(
        &self,
        prompt: &str,
        schema: &Value,
        timeout: Duration,
    ) -> Result<String, AiFailure> {
        #[derive(Deserialize)]
        struct Generated {
            response: String,
            done: bool,
        }
        let body = json!({
            "model": self.model,
            "prompt": prompt,
            "stream": false,
            "format": schema,
            "options": {"temperature": 0, "seed": 0},
        });
        let body = serde_json::to_vec(&body).map_err(|_| AiFailure::InvalidOutput)?;
        let (status, bytes) = self
            .request("POST", "/api/generate", Some(&body), timeout)
            .await?;
        if status != 200 {
            return Err(AiFailure::Unavailable);
        }
        let out: Generated =
            serde_json::from_slice(&bytes).map_err(|_| AiFailure::InvalidOutput)?;
        if !out.done {
            return Err(AiFailure::InvalidOutput);
        }
        Ok(out.response)
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), AiFailure> {
        let exchange = async {
            let mut stream = TcpStream::connect(self.addr).await.ok()?;
            let body = body.unwrap_or_default();
            let head = format!(
                "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                self.addr,
                body.len()
            );
            stream.write_all(head.as_bytes()).await.ok()?;
            stream.write_all(body).await.ok()?;
            let mut raw = Vec::new();
            (&mut stream)
                .take(MAX_RESPONSE + 1)
                .read_to_end(&mut raw)
                .await
                .ok()?;
            Some(raw)
        };
        let raw = tokio::time::timeout(timeout, exchange)
            .await
            .ok()
            .flatten()
            .ok_or(AiFailure::Unavailable)?;
        if raw.len() as u64 > MAX_RESPONSE {
            return Err(AiFailure::InvalidOutput);
        }
        parse_response(&raw).ok_or(AiFailure::InvalidOutput)
    }
}

/// Statut et corps d'une réponse HTTP/1.1 complète (`Content-Length`, découpage `chunked` ou
/// fermeture de connexion).
fn parse_response(raw: &[u8]) -> Option<(u16, Vec<u8>)> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..split]).ok()?;
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()?
        .strip_prefix("HTTP/1.")?
        .get(2..5)?
        .parse()
        .ok()?;
    let mut chunked = false;
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.eq_ignore_ascii_case("chunked");
        } else if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.parse::<usize>().ok()?);
        }
    }
    let body = if chunked {
        dechunk(body)?
    } else if let Some(n) = length {
        body.get(..n)?.to_vec()
    } else {
        body.to_vec()
    };
    Some((status, body))
}

fn dechunk(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let end = data.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&data[..end]).ok()?;
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        data = &data[end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(data.get(..size)?);
        data = data.get(size..)?.strip_prefix(b"\r\n")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_are_read_by_length_by_chunks_or_until_close() {
        let length = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokEXTRA";
        assert_eq!(parse_response(length), Some((200, b"ok".to_vec())));
        let chunked = b"HTTP/1.1 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n1;x\r\nc\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked), Some((404, b"abc".to_vec())));
        let close = b"HTTP/1.0 200 OK\r\nServer: x\r\n\r\n{}";
        assert_eq!(parse_response(close), Some((200, b"{}".to_vec())));
        for bad in [
            &b"garbage"[..],
            b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab\r\n",
            b"HTTP/1.1 2x0 OK\r\n\r\n",
        ] {
            assert_eq!(
                parse_response(bad),
                None,
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn only_loopback_servers_and_plain_model_names_are_accepted() {
        let local: SocketAddr = ([127, 0, 0, 1], 11434).into();
        assert!(Ollama::new(local, "qwen2.5-coder:7b").is_ok());
        assert!(Ollama::new(([192, 168, 1, 2], 11434).into(), "m").is_err());
        assert!(Ollama::new(([0, 0, 0, 0], 11434).into(), "m").is_err());
        for bad in ["", "a b", "m\r\nHost: x", &"m".repeat(129)] {
            assert!(Ollama::new(local, bad).is_err(), "{bad:?}");
        }
    }
}
