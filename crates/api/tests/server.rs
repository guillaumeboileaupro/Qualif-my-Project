//! Binaire `qmp-server` : jeton privé, boucle locale, dossier de données exclusif.

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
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
    answer(addr, token, "/v1/campaigns")
}

/// Code de la réponse à un `GET`.
fn answer(addr: &str, token: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap_or_else(|e| panic!("{e}"));
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\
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

/// Lancé par un programme qui ne lit pas ses messages, ou plus : le serveur sert quand même.
#[test]
fn closed_outputs_do_not_stop_the_server() {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let data = tmp.path().join("data");
    // Port libre d'une adresse de boucle locale propre à ce test : l'adresse ne peut pas être lue
    // sur la sortie.
    let free = TcpListener::bind("127.77.0.1:0").and_then(|l| l.local_addr());
    let addr = free.unwrap_or_else(|e| panic!("{e}")).to_string();
    let closed = || {
        let (reader, writer) = std::io::pipe().unwrap_or_else(|e| panic!("{e}"));
        drop(reader);
        writer
    };
    let child = command(&data, &addr)
        .stdout(closed())
        .stderr(closed())
        .spawn();
    let mut server = Server(child.unwrap_or_else(|e| panic!("{e}")));
    let limit = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(&addr).is_err() {
        let ended = server.0.try_wait().unwrap_or_else(|e| panic!("{e}"));
        assert!(ended.is_none() && Instant::now() < limit, "{ended:?}");
        thread::sleep(Duration::from_millis(20));
    }
    let token = local::read_token(&data.join(local::TOKEN_FILE)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(status(&addr, &token), "200");
    // Une erreur de lancement garde son code, même sans personne pour lire le message.
    let refused = command(&data, "0.0.0.0:0").stderr(closed()).status();
    assert_eq!(refused.ok().and_then(|s| s.code()), Some(1));
}

/// Une erreur interne se lit sur la sortie d'erreur, en une ligne et sans secret reconnu.
#[test]
fn internal_errors_are_explained_on_the_error_output() {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    // Jeton factice assemblé à l'exécution (détection de secrets de la CI).
    let secret = format!("ghp_{}", "0123456789abcdefghijABCDEFGHIJ");
    let data = tmp.path().join(format!("a\nERROR faux {secret}"));
    let mut child = command(&data, "127.0.0.1:0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{e}"));
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let server = Server(child);
    let mut line = String::new();
    let mut out = BufReader::new(out.unwrap_or_else(|| panic!("stdout")));
    out.read_line(&mut line).unwrap_or_else(|e| panic!("{e}"));
    let addr = line.trim().trim_start_matches("ecoute sur http://");
    fs::write(data.join("signing-key.pem"), "abimee").unwrap_or_else(|e| panic!("{e}"));
    let token = local::read_token(&data.join(local::TOKEN_FILE)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(answer(addr, &token, "/v1/signing-key"), "500");
    drop(server);
    let mut log = String::new();
    let mut err = err.unwrap_or_else(|| panic!("stderr"));
    err.read_to_string(&mut log)
        .unwrap_or_else(|e| panic!("{e}"));
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 1, "{log}");
    assert!(lines[0].contains(" ERROR qmp_api"), "{log}");
    assert!(lines[0].contains("cle de signature") && lines[0].contains("signing-key.pem"));
    assert!(log.contains("[EXPURGE]") && !log.contains(&secret), "{log}");
    assert!(!log.contains(&token));
}

/// `docker stop` et systemd envoient `SIGTERM` : le serveur s'arrête aussitôt, proprement.
#[test]
fn sigterm_stops_the_server_cleanly() {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let (mut server, _) = start(&tmp.path().join("data"));
    let pid = server.0.id().to_string();
    let sent = Command::new("kill").args(["-TERM", &pid]).status();
    assert!(sent.is_ok_and(|s| s.success()));
    let limit = Instant::now() + Duration::from_secs(5);
    let ended = loop {
        if let Some(status) = server.0.try_wait().unwrap_or_else(|e| panic!("{e}")) {
            break status;
        }
        assert!(Instant::now() < limit, "toujours actif après SIGTERM");
        thread::sleep(Duration::from_millis(20));
    };
    assert!(ended.success(), "{ended:?}");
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
