//! Binaire `qmp-server` : API locale, sur la boucle locale uniquement. Il n'a aucun privilège Git
//! ou Docker : il parle à `qmp-gateway` par son socket Unix.

mod diagnostics;

use std::{io, net::SocketAddr, path::PathBuf, process::ExitCode, sync::Arc};

use axum::http::HeaderValue;
use clap::Parser;
use diagnostics::say;
use qmp_ai::ollama::Ollama;
use qmp_api::{ApiConfig, ApiToken, router};
use qmp_contracts::local;
use qmp_report::signing::KEY_FILE;
use qmp_storage::Storage;
use uuid::Uuid;

#[derive(Debug, Parser)]
#[command(
    name = "qmp-server",
    version,
    about = "API locale de Qualif-my-Project"
)]
struct Args {
    /// Adresse d'écoute, sur la boucle locale.
    #[arg(long, default_value = local::DEFAULT_ADDR)]
    listen: SocketAddr,
    /// Dossier de données [défaut : `~/.local/share/qualif-my-project`].
    #[arg(long, env = "QMP_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// Socket Unix de `qmp-gateway`.
    #[arg(long)]
    gateway_socket: PathBuf,
    /// Serveur Ollama local (analyse IA consultative, facultative).
    #[arg(long, requires = "ollama_model")]
    ollama: Option<SocketAddr>,
    /// Modèle Ollama installé.
    #[arg(long, requires = "ollama")]
    ollama_model: Option<String>,
}

#[tokio::main]
async fn main() -> ExitCode {
    match serve(Args::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            say(io::stderr(), &format!("qmp-server: {message}"));
            ExitCode::FAILURE
        }
    }
}

async fn serve(args: Args) -> Result<(), String> {
    diagnostics::install()?;
    if !args.listen.ip().is_loopback() {
        return Err("adresse d'ecoute hors de la boucle locale refusee".to_owned());
    }
    let ollama = match (args.ollama, &args.ollama_model) {
        (Some(addr), Some(model)) => Some(Ollama::new(addr, model)?),
        _ => None,
    };
    let data = args
        .data_dir
        .or_else(local::default_data_dir)
        .ok_or("dossier de donnees inconnu : preciser --data-dir")?;
    let storage = Storage::open(&data).await.map_err(|e| e.to_string())?;
    let token_file = data.join(local::TOKEN_FILE);
    // Deux UUID v4 : 244 bits du générateur aléatoire du système.
    let fresh = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let token = local::create_token(&token_file, &fresh)
        .and_then(|()| local::read_token(&token_file))
        .map_err(|e| format!("{} : {e}", token_file.display()))?;
    let token = ApiToken::new(&token)?;
    // Le dossier est verrouillé : aucune autre instance n'exécute ces campagnes.
    let paused = storage
        .pause_interrupted()
        .await
        .map_err(|e| e.to_string())?;
    if !paused.is_empty() {
        let count = paused.len();
        let line = format!("qmp-server: {count} campagne(s) interrompue(s) mise(s) en pause");
        say(io::stderr(), &line);
    }
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|e| format!("{} : {e}", args.listen))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    // Le dashboard, servi par ce même serveur, est la seule origine navigateur admise.
    let allowed_origins = [
        format!("http://{addr}"),
        format!("http://localhost:{}", addr.port()),
    ]
    .iter()
    .map(|o| HeaderValue::from_str(o).map_err(|e| e.to_string()))
    .collect::<Result<_, _>>()?;
    let app = router(
        ApiConfig {
            token,
            allowed_origins,
            gateway_socket: args.gateway_socket,
            ollama,
            signing_key: data.join(KEY_FILE),
        },
        Arc::new(storage),
    )?;
    say(io::stdout(), &format!("ecoute sur http://{addr}"));
    let file = token_file.display();
    let line = format!("jeton a coller dans le dashboard : {file}");
    say(io::stdout(), &line);
    axum::serve(listener, app)
        .with_graceful_shutdown(stopped())
        .await
        .map_err(|e| e.to_string())
}

/// Ctrl-C ou `SIGTERM` (`docker stop`, systemd). Une campagne en cours est mise en pause au
/// prochain démarrage.
async fn stopped() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}
