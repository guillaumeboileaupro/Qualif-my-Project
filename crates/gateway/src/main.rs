//! Binaire `qmp-gateway`, lancé par l'utilisateur sur l'hôte (décision D2). Il porte les
//! privilèges Git de l'hôte ; l'application ne lui parle que par le socket Unix.

use std::{path::PathBuf, process::ExitCode, time::Duration};

use clap::Parser;
use qmp_gateway::{
    git::{GitConfig, GitOps},
    server,
};

#[derive(Debug, Parser)]
#[command(name = "qmp-gateway", about = "Passerelle hote de Qualif-my-Project")]
struct Args {
    /// Socket Unix d'écoute (dans un dossier 0700).
    #[arg(long)]
    socket: PathBuf,
    /// Dossier de travail : miroirs Git et instantanés.
    #[arg(long)]
    data_dir: PathBuf,
    /// Racine sous laquelle un dépôt local est accepté (répétable).
    #[arg(long = "local-root")]
    local_roots: Vec<PathBuf>,
    /// Base des URL GitHub.
    #[arg(long, default_value = "https://github.com")]
    github_base: String,
    /// Chemin de `gh` pour résoudre l'identifiant numérique GitHub (facultatif).
    #[arg(long)]
    gh: Option<PathBuf>,
    /// Délai maximal d'une commande Git (secondes).
    #[arg(long, default_value_t = 600)]
    timeout_secs: u64,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let mut cfg = GitConfig::new(args.data_dir, args.local_roots);
    cfg.github_base = args.github_base;
    cfg.gh = args.gh;
    cfg.timeout = Duration::from_secs(args.timeout_secs);
    let ops = match GitOps::new(cfg) {
        Ok(ops) => ops,
        Err(e) => {
            eprintln!("qmp-gateway: initialisation impossible : {e}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match server::bind(&args.socket) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("qmp-gateway: socket : {e}");
            return ExitCode::FAILURE;
        }
    };
    match server::serve(&listener, &ops) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("qmp-gateway: arret : {e}");
            ExitCode::FAILURE
        }
    }
}
