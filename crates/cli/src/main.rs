//! CLI Linux légère `qmp` (F12) : client de l'API locale, le même moteur que le web. Elle ne décide
//! rien : elle envoie les demandes et affiche les réponses.

mod archive;
mod http;
mod render;
mod schemas;

use std::{net::SocketAddr, path::PathBuf, process::ExitCode, thread, time::Duration};

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use qmp_contracts::local;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

use http::Client;

#[derive(Debug, Parser)]
#[command(name = "qmp", version, about = "Qualif-my-Project")]
struct Cli {
    /// Adresse de `qmp-server`.
    #[arg(long, global = true, env = "QMP_SERVER", default_value = local::DEFAULT_ADDR)]
    server: SocketAddr,
    /// Fichier du jeton [défaut : `api-token` du dossier de données].
    #[arg(long, global = true, env = "QMP_TOKEN_FILE")]
    token_file: Option<PathBuf>,
    /// Affiche la réponse JSON complète.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Enregistre un dépôt et fige le commit de sa référence.
    Register(Register),
    /// Liste les projets.
    Projects,
    /// Prépare une campagne et affiche son plan ; rien ne s'exécute avant `approve`.
    Start(Start),
    /// Liste les campagnes.
    Campaigns,
    /// État et plan d'une campagne.
    Status {
        campaign: Uuid,
        /// Attend que la campagne ne soit plus en cours.
        #[arg(long)]
        wait: bool,
    },
    /// Approuve exactement le plan lu et lance la campagne.
    Approve {
        campaign: Uuid,
        /// Empreinte affichée avec le plan.
        plan_sha256: String,
    },
    /// Reprend une campagne en pause.
    Resume { campaign: Uuid },
    /// Arrête une campagne en cours.
    Cancel { campaign: Uuid },
    /// Résultats d'une campagne terminée.
    Results { campaign: Uuid },
    /// Écrit l'archive ZIP d'une campagne terminée, la relit et enregistre l'export.
    Export {
        campaign: Uuid,
        /// Fichier à créer [défaut : `qmp-<campagne>.zip`] ; jamais remplacé.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Vérifie une archive, sans serveur ni jeton.
    Verify {
        archive: PathBuf,
        /// Clé publique de l'auteur (PEM), reçue autrement qu'avec l'archive : la signature doit
        /// alors être la sienne.
        #[arg(long)]
        public_key: Option<PathBuf>,
    },
    /// Affiche la clé publique à transmettre aux destinataires de vos archives.
    PublicKey,
    /// Supprime définitivement une campagne exportée, sur présentation de son archive.
    Purge {
        campaign: Uuid,
        /// Archive de cette campagne : elle est revérifiée avant toute suppression.
        archive: PathBuf,
        /// Garde un résumé (identifiants, commit, périmètre, dates).
        #[arg(long)]
        keep_summary: bool,
    },
    /// Contrats JSON Schema.
    Schema {
        #[command(subcommand)]
        action: SchemaAction,
    },
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("source").required(true)))]
struct Register {
    /// Dépôt local, sous une racine autorisée de la passerelle.
    #[arg(long, group = "source")]
    path: Option<PathBuf>,
    /// Dépôt GitHub `propriétaire/nom`.
    #[arg(long, group = "source")]
    github: Option<String>,
    /// Branche, étiquette ou SHA.
    #[arg(long = "ref", default_value = "main")]
    git_ref: String,
}

#[derive(Debug, Args)]
struct Start {
    project: Uuid,
    /// SHA complet affiché par `register`.
    commit_sha: String,
    /// Axes, séparés par des virgules [défaut : tous].
    #[arg(long, value_delimiter = ',')]
    axes: Vec<Axis>,
    /// Racine d'un composant détecté (répétable) ; demande `--axes`.
    #[arg(long = "component", requires = "axes")]
    components: Vec<String>,
    /// Demande l'avis consultatif du modèle Ollama local du serveur.
    #[arg(long)]
    ollama: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Axis {
    Functional,
    Security,
    Robustness,
    Performance,
}

impl From<Axis> for qmp_domain::Axis {
    fn from(value: Axis) -> Self {
        match value {
            Axis::Functional => Self::Functional,
            Axis::Security => Self::Security,
            Axis::Robustness => Self::Robustness,
            Axis::Performance => Self::Performance,
        }
    }
}

#[derive(Debug, Subcommand)]
enum SchemaAction {
    /// Écrit les schémas générés dans le dossier (défaut : schemas/v1).
    Export {
        #[arg(long, default_value = "schemas/v1")]
        dir: PathBuf,
    },
    /// Échoue si un schéma publié diffère du schéma généré.
    Check {
        #[arg(long, default_value = "schemas/v1")]
        dir: PathBuf,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("erreur : {}", render::plain(&message));
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match &cli.command {
        Command::Schema { action } => {
            return match action {
                SchemaAction::Export { dir } => schemas::export(dir),
                SchemaAction::Check { dir } => schemas::check(dir),
            };
        }
        Command::Verify {
            archive,
            public_key,
        } => return archive::check(archive, public_key.as_deref(), cli.json),
        _ => {}
    }
    let file = cli
        .token_file
        .or_else(|| local::default_data_dir().map(|d| d.join(local::TOKEN_FILE)))
        .ok_or("fichier du jeton inconnu : preciser --token-file")?;
    let token = local::read_token(&file).map_err(|e| format!("{} : {e}", file.display()))?;
    let client = Client::new(cli.server, token)?;
    let show = Show { json: cli.json };
    match cli.command {
        Command::Schema { .. } | Command::Verify { .. } => Ok(()),
        Command::Register(r) => register(&client, &show, r),
        Command::Projects => show.print(client.get("/v1/projects")?, render::projects),
        Command::Start(s) => {
            show.print(client.post("/v1/campaigns", &start(&s))?, render::campaign)
        }
        Command::Campaigns => show.print(client.get("/v1/campaigns")?, render::campaigns),
        Command::Status { campaign, wait } => {
            let path = format!("/v1/campaigns/{campaign}");
            let mut value = client.get(&path)?;
            while wait && value["state"] == "running" {
                thread::sleep(Duration::from_secs(2));
                value = client.get(&path)?;
            }
            show.print(value, render::campaign)
        }
        Command::Approve {
            campaign,
            plan_sha256,
        } => {
            let body = json!({"plan_sha256": plan_sha256});
            act(&client, &show, campaign, "approve", &body)
        }
        Command::Resume { campaign } => act(&client, &show, campaign, "resume", &json!({})),
        Command::Cancel { campaign } => act(&client, &show, campaign, "cancel", &json!({})),
        Command::Results { campaign } => show.print(
            client.get(&format!("/v1/campaigns/{campaign}/results"))?,
            render::result,
        ),
        Command::PublicKey => show.print(
            client.get("/v1/signing-key")?,
            |k: &qmp_contracts::api::PublicSigningKey| k.public_key_pem.clone(),
        ),
        Command::Export { campaign, output } => archive::export(&client, &show, campaign, output),
        Command::Purge {
            campaign,
            archive,
            keep_summary,
        } => archive::purge(&client, &show, campaign, &archive, keep_summary),
    }
}

struct Show {
    json: bool,
}

impl Show {
    /// Affiche la réponse : JSON complet, ou `text` de son type publié.
    fn print<T: DeserializeOwned>(
        &self,
        value: Value,
        text: impl Fn(&T) -> String,
    ) -> Result<(), String> {
        if self.json {
            println!("{}", render::json(&value));
            return Ok(());
        }
        let typed = serde_json::from_value(value)
            .map_err(|_| "reponse inattendue : versions de qmp et qmp-server differentes ?")?;
        print!("{}", text(&typed));
        Ok(())
    }
}

/// Action sur une campagne ; n'affiche que le nouvel état.
fn act(
    client: &Client,
    show: &Show,
    campaign: Uuid,
    action: &str,
    body: &Value,
) -> Result<(), String> {
    let value = client.post(&format!("/v1/campaigns/{campaign}/{action}"), body)?;
    show.print(value, |c: &qmp_contracts::api::Campaign| {
        format!("campagne {campaign} : {}\n", c.state.as_str())
    })
}

fn register(client: &Client, show: &Show, r: Register) -> Result<(), String> {
    let source = match (r.path, r.github) {
        (Some(path), _) => {
            let path = path
                .canonicalize()
                .map_err(|e| format!("{} : {e}", path.display()))?;
            let path = path.to_str().ok_or("chemin non UTF-8")?;
            json!({"kind": "local", "path": path})
        }
        (None, repo) => json!({"kind": "github", "repo": repo}),
    };
    let body = json!({"source": source, "git_ref": r.git_ref});
    let value = client.post("/v1/projects", &body)?;
    show.print(value, |p: &qmp_contracts::api::Project| {
        let (id, sha) = (p.id.0, p.commit_sha.as_str());
        format!("projet {id}\ncommit {sha}\nensuite : qmp start {id} {sha}\n")
    })
}

fn start(s: &Start) -> Value {
    let scope = if s.axes.is_empty() {
        json!({"mode": "automatic"})
    } else {
        let axes: Vec<qmp_domain::Axis> = s.axes.iter().map(|a| (*a).into()).collect();
        let mut scope = json!({"mode": "custom", "axes": axes});
        if !s.components.is_empty() {
            scope["components"] = json!(s.components);
        }
        scope
    };
    let providers: &[&str] = if s.ollama { &["ollama"] } else { &[] };
    json!({
        "project_id": s.project,
        "commit_sha": s.commit_sha,
        "scope": scope,
        "ai": {"providers": providers},
    })
}
