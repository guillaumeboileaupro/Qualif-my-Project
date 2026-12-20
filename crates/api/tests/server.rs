//! Binaire `qmp-server` : jeton privé, boucle locale, dossier de données exclusif.

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
};

use qmp_contracts::local;
use tempfile::TempDir;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn command(data: &Path, listen: &str) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_qmp-server"));
    c.args([
        "--listen",
        listen,
        "--gateway-socket",
        "/nonexistent/gw.sock",
    ])
    .arg("--data-dir")
    .arg(data);
    c
}

/// Démarre le serveur et renvoie son adresse, lue sur sa sortie.
fn start(data: &Path) -> (Server, String) {
    let mut child = command(data, "127.0.0.1:0")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{e}"));
    let out = child.stdout.take().unwrap_or_else(|| panic!("stdout"));
    let server = Server(child);
    let mut line = String::new();
    BufReader::new(out)
        .read_line(&mut line)
        .unwrap_or_else(|e| panic!("{e}"));
    let addr = line.trim().strip_prefix("ecoute sur http://");
    let addr = addr.unwrap_or_else(|| panic!("{line}")).to_owned();
    (server, addr)
}

fn status(addr: &str, token: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap_or_else(|e| panic!("{e}"));
    let request = format!(
        "GET /v1/campaigns HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\
         Authorization: Bearer {token}\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .unwrap_or_else(|e| panic!("{e}"));
    let mut text = String::new();
    stream
        .read_to_string(&mut text)
        .unwrap_or_else(|e| panic!("{e}"));
    text.get(9..12).unwrap_or_default().to_owned()
}

#[test]
fn the_server_creates_a_private_token_and_keeps_it() {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let data = tmp.path().join("data");
    let (server, addr) = start(&data);
    let file = data.join(local::TOKEN_FILE);
    let mode = fs::metadata(&file).map(|m| m.permissions().mode() & 0o777);
    assert_eq!(mode.ok(), Some(0o600));
    let token = local::read_token(&file).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(token.len(), 64);
    assert_eq!(status(&addr, &token), "200");
    assert_eq!(status(&addr, &"0".repeat(64)), "401");
    // Une seconde instance sur les mêmes données est refusée.
    let second = command(&data, "127.0.0.1:0").output();
    assert!(second.is_ok_and(|o| !o.status.success() && o.stdout.is_empty()));
    drop(server);
    let (_server, addr) = start(&data);
    assert_eq!(local::read_token(&file).ok().as_deref(), Some(&*token));
    assert_eq!(status(&addr, &token), "200");
}

#[test]
fn unsafe_settings_are_refused() {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let data = tmp.path().join("data");
    let refused = |listen: &str| {
        let out = command(&data, listen)
            .output()
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    assert!(refused("0.0.0.0:0").contains("boucle locale"));
    assert!(!data.exists());
    // Jeton lisible par d'autres, ou trop court.
    let (server, _) = start(&data);
    drop(server);
    let file = data.join(local::TOKEN_FILE);
    let open = fs::Permissions::from_mode(0o640);
    fs::set_permissions(&file, open).unwrap_or_else(|e| panic!("{e}"));
    assert!(refused("127.0.0.1:0").contains("chmod 600"));
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap_or_else(|e| panic!("{e}"));
    fs::write(&file, "court").unwrap_or_else(|e| panic!("{e}"));
    assert!(refused("127.0.0.1:0").contains("jeton trop court"));
}
