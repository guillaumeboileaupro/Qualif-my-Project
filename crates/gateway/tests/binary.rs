//! Binaire `qmp-gateway`, sans Docker : il ne touche aucun conteneur.

use std::{
    fs,
    io::Write,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

use qmp_contracts::{
    api::CampaignId,
    gateway::{GatewayErrorCode, GatewayOperation, GatewayOutcome, GatewayRequest},
};
use qmp_gateway::{client, server::MAX_CONNECTIONS};
use tempfile::TempDir;
use uuid::Uuid;

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Sortie d'erreur fermée : chaque message perdu faisait paniquer le programme au démarrage, puis
/// le fil de la connexion, dont la place n'était jamais rendue.
#[test]
fn a_closed_error_output_does_not_stop_the_gateway() {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let private = fs::Permissions::from_mode(0o700);
    fs::set_permissions(tmp.path(), private).unwrap_or_else(|e| panic!("{e}"));
    let socket = tmp.path().join("gw.sock");
    let (reader, closed) = std::io::pipe().unwrap_or_else(|e| panic!("{e}"));
    drop(reader);
    let child = Command::new(env!("CARGO_BIN_EXE_qmp-gateway"))
        .arg("--socket")
        .arg(&socket)
        .arg("--data-dir")
        .arg(tmp.path().join("data"))
        // Moteur absent : signalé au démarrage, opérations Git seules.
        .args(["--docker", "/nonexistent/docker"])
        .stderr(closed)
        .spawn();
    let mut gateway = Process(child.unwrap_or_else(|e| panic!("{e}")));
    let limit = Instant::now() + Duration::from_secs(20);
    while UnixStream::connect(&socket).is_err() {
        let ended = gateway.0.try_wait().unwrap_or_else(|e| panic!("{e}"));
        assert!(ended.is_none() && Instant::now() < limit, "{ended:?}");
        thread::sleep(Duration::from_millis(20));
    }
    // Clients partis sans lire la réponse : chacun est signalé.
    for _ in 0..2 * MAX_CONNECTIONS {
        let mut stream = UnixStream::connect(&socket).unwrap_or_else(|e| panic!("{e}"));
        let _ = stream.write_all(b"{}");
    }
    let request = GatewayRequest {
        protocol_version: 1,
        operation: GatewayOperation::RunnerRelease {
            campaign_id: CampaignId(Uuid::new_v4()),
        },
    };
    // Les connexions abandonnées finissent d'être traitées, puis leurs places sont rendues.
    let limit = Instant::now() + Duration::from_secs(10);
    loop {
        let response = client::call(&socket, &request, Duration::from_secs(10));
        let response = response.unwrap_or_else(|e| panic!("{e}"));
        match response.outcome {
            GatewayOutcome::Error {
                code: GatewayErrorCode::Busy,
                ..
            } => assert!(Instant::now() < limit, "places jamais rendues"),
            _ => break,
        }
        thread::sleep(Duration::from_millis(50));
    }
}
