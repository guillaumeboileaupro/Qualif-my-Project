//! Binaire `qmp-gateway`, lancé par l'utilisateur sur l'hôte (décision D2). Il porte les
//! privilèges Git et Docker de l'hôte ; l'application ne lui parle que par le socket Unix.

use std::{collections::BTreeSet, path::PathBuf, process::ExitCode, time::Duration};

use clap::Parser;
use qmp_domain::ImageDigest;
use qmp_gateway::{
    Gateway,
    git::{GitConfig, GitOps},
    log, server,
};
use qmp_runner::{Runner, RunnerConfig};

#[derive(Debug, Parser)]
#[command(
    name = "qmp-gateway",
    version,
    about = "Passerelle hote de Qualif-my-Project"
)]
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
    /// Client Docker.
    #[arg(long, default_value = "docker")]
    docker: PathBuf,
    /// Image autorisée en plus de celles des adaptateurs, épinglée par digest `nom@sha256:...`
    /// (répétable).
    #[arg(long = "allow-image", value_parser = parse_image)]
    allowed_images: Vec<ImageDigest>,
}

fn parse_image(value: &str) -> Result<ImageDigest, String> {
    ImageDigest::try_from(value.to_owned()).map_err(|e| e.to_string())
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
            log(&format!("qmp-gateway: initialisation impossible : {e}"));
            return ExitCode::FAILURE;
        }
    };
    // Images des adaptateurs (épinglées dans le code) et images ajoutées explicitement.
    let allowed: BTreeSet<ImageDigest> = qmp_adapters::REGISTRY
        .iter()
        .filter_map(|a| a.image_digest)
        .filter_map(|d| ImageDigest::try_from(d.to_owned()).ok())
        .chain(args.allowed_images)
        .collect();
    let mut runner_cfg = RunnerConfig::new(allowed);
    runner_cfg.docker = args.docker;
    let gateway = match Runner::new(runner_cfg) {
        Ok(runner) => {
            // Conteneurs laissés par un arrêt brutal précédent.
            match runner.sweep() {
                Ok(0) => {}
                Ok(n) => log(&format!(
                    "qmp-gateway: {n} conteneur(s) residuel(s) supprime(s)"
                )),
                Err(e) => {
                    log(&format!("qmp-gateway: nettoyage impossible : {e}"));
                    return ExitCode::FAILURE;
                }
            }
            Gateway::new(ops).with_runner(runner, qmp_adapters::step_registry())
        }
        Err(e) => {
            log(&format!("qmp-gateway: {e} : operations Git seules"));
            Gateway::new(ops)
        }
    };
    let listener = match server::bind(&args.socket) {
        Ok(l) => l,
        Err(e) => {
            log(&format!("qmp-gateway: socket : {e}"));
            return ExitCode::FAILURE;
        }
    };
    match server::serve(&listener, &gateway) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log(&format!("qmp-gateway: arret : {e}"));
            ExitCode::FAILURE
        }
    }
}
