//! Parcours de la CLI contre l'API réelle, sur un port local : la passerelle de test n'a pas de
//! moteur de conteneurs, une campagne lancée se met donc en pause.

#[path = "../../api/tests/common/mod.rs"]
mod common;

use std::{fs, net::SocketAddr, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

use common::{Env, TOKEN, commit, env, finished, silent_gateway};
use serde_json::Value;

/// Sert l'API courante de `env` sur un port libre.
async fn serve(env: &Env) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
    let app = env.app.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

struct Cli {
    env: Env,
    addr: SocketAddr,
    token: PathBuf,
}

impl Cli {
    async fn new() -> Self {
        let env = env(true).await;
        commit(
            &env.repo,
            &[
                ("pyproject.toml", "[project]\nname = \"x\"\n"),
                ("tests/test_x.py", "def test_x(): pass\n"),
            ],
        );
        let addr = serve(&env).await;
        let token = env.tmp.path().join("token");
        qmp_contracts::local::create_token(&token, TOKEN).unwrap_or_else(|e| panic!("{e}"));
        Self { env, addr, token }
    }

    /// Code de succès, sortie standard, sortie d'erreur.
    async fn run(&self, args: &[&str]) -> (bool, String, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_qmp"));
        command
            .env_remove("QMP_SERVER")
            .env("QMP_TOKEN_FILE", &self.token)
            .args(["--server", &self.addr.to_string()])
            .args(args);
        let out = tokio::task::spawn_blocking(move || command.output())
            .await
            .unwrap_or_else(|e| panic!("{e}"))
            .unwrap_or_else(|e| panic!("{e}"));
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (out.status.success(), text(&out.stdout), text(&out.stderr))
    }

    async fn ok(&self, args: &[&str]) -> String {
        let (ok, out, err) = self.run(args).await;
        assert!(ok, "{args:?} : {err}");
        out
    }

    async fn json(&self, args: &[&str]) -> Value {
        let args: Vec<&str> = args.iter().copied().chain(["--json"]).collect();
        let out = self.ok(&args).await;
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e} : {out}"))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_campaign_is_driven_from_the_command_line() {
    let mut cli = Cli::new().await;
    let repo = cli.env.repo.display().to_string();
    let project = cli.json(&["register", "--path", &repo]).await;
    let (id, sha) = (
        project["id"].as_str().unwrap_or_default(),
        project["commit_sha"].as_str().unwrap_or_default(),
    );
    let shown = cli.ok(&["register", "--path", &repo]).await;
    assert!(shown.contains(&format!("qmp start {id} {sha}")), "{shown}");
    assert!(cli.ok(&["projects"]).await.contains(&repo));

    let args = ["start", id, sha, "--axes", "functional", "--component", "."];
    let campaign = cli.json(&args).await;
    assert_eq!(
        campaign["scope"],
        serde_json::json!({"mode": "custom", "axes": ["functional"], "components": ["."]})
    );
    let cid = campaign["id"].as_str().unwrap_or_default();
    let plan = campaign["planning"]["sha256"].as_str().unwrap_or_default();
    // Le plan complet et la commande d'approbation exacte sont affichés.
    let status = cli.ok(&["status", cid]).await;
    for text in [
        "awaiting_approval",
        "pytest",
        "python@sha256:",
        "telechargements",
        &format!("qmp approve {cid} {plan}"),
    ] {
        assert!(status.contains(text), "{text} : {status}");
    }
    // Une autre empreinte n'approuve rien ; des résultats n'existent pas encore.
    let (ok, _, err) = cli.run(&["approve", cid, &"a".repeat(64)]).await;
    assert!(!ok && err.contains("409"), "{err}");
    let (ok, _, err) = cli.run(&["results", cid]).await;
    assert!(!ok && err.contains("409"), "{err}");
    assert!(cli.ok(&["approve", cid, plan]).await.contains("running"));
    assert!(cli.ok(&["status", cid, "--wait"]).await.contains("paused"));
    // Seule une campagne en cours s'annule. Passerelle muette : elle le reste après la reprise.
    let (ok, _, err) = cli.run(&["cancel", cid]).await;
    assert!(!ok && err.contains("409"), "{err}");
    let _silent = silent_gateway(&mut cli.env);
    cli.addr = serve(&cli.env).await;
    assert!(cli.ok(&["resume", cid]).await.contains("running"));
    assert!(cli.ok(&["cancel", cid]).await.contains("cancelled"));
    let list = cli.ok(&["campaigns"]).await;
    assert!(list.contains(cid) && list.contains("cancelled"), "{list}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusals_are_reported_and_the_token_stays_private() {
    let cli = Cli::new().await;
    let outside = cli.env.outside.display().to_string();
    let (ok, out, err) = cli.run(&["register", "--path", &outside]).await;
    assert!(!ok && out.is_empty(), "{out}");
    assert!(err.contains("hors des racines autorisees"), "{err}");
    // Ni source, ni deux sources.
    assert!(!cli.run(&["register"]).await.0);
    let both = ["register", "--path", &outside, "--github", "o/r"];
    assert!(!cli.run(&both).await.0);
    // Serveur distant refusé avant toute connexion.
    let (ok, _, err) = cli.run(&["projects", "--server", "192.0.2.1:80"]).await;
    assert!(!ok && err.contains("boucle locale"), "{err}");
    // Jeton faux, puis lisible par d'autres.
    let wrong = cli.env.tmp.path().join("wrong");
    qmp_contracts::local::create_token(&wrong, &"x".repeat(40)).unwrap_or_else(|e| panic!("{e}"));
    let wrong = wrong.display().to_string();
    let (ok, _, err) = cli.run(&["projects", "--token-file", &wrong]).await;
    assert!(!ok && err.contains("401") && !err.contains("xxxx"), "{err}");
    fs::set_permissions(&cli.token, fs::Permissions::from_mode(0o644))
        .unwrap_or_else(|e| panic!("{e}"));
    let (ok, _, err) = cli.run(&["projects"]).await;
    assert!(!ok && err.contains("chmod 600"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archive_is_exported_verified_and_required_to_purge() {
    let mut cli = Cli::new().await;
    let first = cli.env.app.clone();
    let _silent = silent_gateway(&mut cli.env);
    let silent = std::mem::replace(&mut cli.env.app, first);
    let id = finished(&cli.env, &silent).await;
    let other = finished(&cli.env, &silent).await;
    let path = |name: &str| cli.env.tmp.path().join(name).display().to_string();
    let (zip, foreign) = (path("a.zip"), path("b.zip"));

    let out = cli.ok(&["export", &id, "--output", &zip]).await;
    assert!(out.contains("exported") && out.contains(&zip), "{out}");
    let mode = fs::metadata(&zip).map(|m| m.permissions().mode() & 0o777);
    assert_eq!(mode.ok(), Some(0o600));
    // Un fichier existant n'est jamais remplacé.
    let before = fs::read(&zip).unwrap_or_default();
    let (ok, _, err) = cli.run(&["export", &other, "--output", &zip]).await;
    assert!(!ok, "{err}");
    assert_eq!(fs::read(&zip).unwrap_or_default(), before);

    // Vérification sans serveur ni jeton.
    let verify = Command::new(env!("CARGO_BIN_EXE_qmp"))
        .args(["verify", &zip, "--token-file", "/nonexistent"])
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    let text = String::from_utf8_lossy(&verify.stdout);
    assert!(verify.status.success() && text.contains(&id), "{text}");
    let value = cli.json(&["verify", &zip]).await;
    assert_eq!(value["manifest"]["campaign_id"], id.as_str());

    // Auteur : prouvé par sa clé publique, par aucune autre.
    let (mine, stranger) = (path("mine.pem"), path("stranger.pem"));
    let pem = cli.ok(&["public-key"]).await;
    fs::write(&mine, &pem).unwrap_or_else(|e| panic!("{e}"));
    let out = cli.ok(&["verify", &zip]).await;
    assert!(out.contains("auteur non verifie"), "{out}");
    let out = cli.ok(&["verify", &zip, "--public-key", &mine]).await;
    assert!(out.contains("signature valide"), "{out}");
    let other_key = cli.env.tmp.path().join("other-private.pem");
    let other_key = qmp_report::signing::Signer::load_or_create(&other_key);
    let other_key = other_key.unwrap_or_else(|e| panic!("{e}")).public_key();
    let other_key = other_key.to_pem().unwrap_or_else(|e| panic!("{e}"));
    fs::write(&stranger, other_key).unwrap_or_else(|e| panic!("{e}"));
    let (ok, _, err) = cli.run(&["verify", &zip, "--public-key", &stranger]).await;
    assert!(!ok && err.contains("signature"), "{err}");

    // Archive abîmée ou d'une autre campagne : refusée, rien n'est supprimé.
    let mut bytes = before.clone();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    let damaged = path("c.zip");
    fs::write(&damaged, bytes).unwrap_or_else(|e| panic!("{e}"));
    assert!(!cli.run(&["verify", &damaged]).await.0);
    assert!(!cli.run(&["purge", &id, &damaged]).await.0);
    cli.ok(&["export", &other, "--output", &foreign]).await;
    let (ok, _, err) = cli.run(&["purge", &id, &foreign]).await;
    assert!(!ok && err.contains("autre campagne"), "{err}");
    assert!(cli.ok(&["status", &id]).await.contains("exported"));

    let out = cli.ok(&["purge", &id, &zip, "--keep-summary"]).await;
    assert!(out.contains("purged") && out.contains("resume"), "{out}");
    let (ok, _, err) = cli.run(&["export", &id, "--output", &path("d.zip")]).await;
    assert!(!ok && err.contains("409"), "{err}");
    assert!(cli.ok(&["status", &other]).await.contains("exported"));
}
