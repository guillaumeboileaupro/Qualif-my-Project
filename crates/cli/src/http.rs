//! Client HTTP/1.1 minimal de l'API locale : boucle locale uniquement, une requête par connexion.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    time::Duration,
};

use qmp_contracts::api::{ApiError, MAX_EXPORT_BYTES};
use serde_json::Value;

/// Réponse lue au plus.
const MAX_RESPONSE: u64 = MAX_EXPORT_BYTES as u64 + (1 << 20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Enregistrer un dépôt peut demander un clonage (15 min au plus côté passerelle).
const READ_TIMEOUT: Duration = Duration::from_mins(16);

#[derive(Debug)]
pub struct Client {
    addr: SocketAddr,
    token: String,
}

impl Client {
    /// # Errors
    /// Adresse hors de la boucle locale (le jeton circulerait en clair), ou jeton mal formé.
    pub fn new(addr: SocketAddr, token: String) -> Result<Self, String> {
        if !addr.ip().is_loopback() {
            return Err("serveur hors de la boucle locale refuse".to_owned());
        }
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("jeton mal forme".to_owned());
        }
        Ok(Self { addr, token })
    }

    /// # Errors
    /// Serveur injoignable, réponse illisible ou refus de l'API.
    pub fn get(&self, path: &str) -> Result<Value, String> {
        self.request("GET", path, None)
    }

    /// # Errors
    /// Comme [`Self::get`].
    pub fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.request("POST", path, Some(body))
    }

    /// # Errors
    /// Comme [`Self::get`].
    pub fn delete(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.request("DELETE", path, Some(body))
    }

    /// Corps brut d'une réponse.
    ///
    /// # Errors
    /// Comme [`Self::get`].
    pub fn download(&self, path: &str) -> Result<Vec<u8>, String> {
        self.send("GET", path, None)
    }

    fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        serde_json::from_slice(&self.send(method, path, body)?)
            .map_err(|_| "reponse du serveur illisible".to_owned())
    }

    fn send(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Vec<u8>, String> {
        let raw = self
            .exchange(method, path, body)
            .map_err(|e| format!("serveur {} injoignable : {e}", self.addr))?;
        let (status, body) = parse(&raw).ok_or("reponse du serveur illisible")?;
        if (200..300).contains(&status) {
            return Ok(body.to_vec());
        }
        Err(match serde_json::from_slice::<ApiError>(body) {
            Ok(e) if e.fields.is_empty() => format!("{} ({status})", e.message),
            Ok(e) => format!("{} ({status}) : {}", e.message, e.fields.join(", ")),
            Err(_) => format!("erreur HTTP {status}"),
        })
    }

    fn exchange(&self, method: &str, path: &str, body: Option<&Value>) -> std::io::Result<Vec<u8>> {
        let body = body.map(Value::to_string).unwrap_or_default();
        let mut stream = TcpStream::connect_timeout(&self.addr, CONNECT_TIMEOUT)?;
        stream.set_read_timeout(Some(READ_TIMEOUT))?;
        stream.set_write_timeout(Some(READ_TIMEOUT))?;
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
             Authorization: Bearer {}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n",
            self.addr,
            self.token,
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(body.as_bytes())?;
        let mut raw = Vec::new();
        stream.take(MAX_RESPONSE).read_to_end(&mut raw)?;
        Ok(raw)
    }
}

/// Statut et corps. L'API annonce toujours `Content-Length` : une réponse coupée est refusée.
fn parse(raw: &[u8]) -> Option<(u16, &[u8])> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..split]).ok()?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()?
        .strip_prefix("HTTP/1.1 ")?
        .get(..3)?
        .parse()
        .ok()?;
    let length = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))?
        .1
        .trim()
        .parse::<usize>()
        .ok()?;
    Some((status, raw.get(split + 4..)?.get(..length)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_truncated_or_foreign_response_is_refused() {
        let ok = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(parse(ok), Some((200, &b"{}"[..])));
        for bad in [
            &b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\n{}"[..],
            b"HTTP/1.1 200 OK\r\n\r\n{}",
            b"SSH-2.0-OpenSSH\r\n\r\n",
            b"",
        ] {
            assert_eq!(parse(bad), None);
        }
    }

    #[test]
    fn the_token_never_leaves_the_loopback() {
        let token = || "t".repeat(32);
        assert!(Client::new(([127, 0, 0, 1], 1).into(), token()).is_ok());
        assert!(Client::new(([192, 168, 1, 2], 1).into(), token()).is_err());
        assert!(Client::new(([127, 0, 0, 1], 1).into(), "a\r\nX: y".to_owned()).is_err());
    }
}
