//! CLI Linux légère `qmp` (F12). T02 : export et vérification des schémas JSON.
//! Les commandes enregistrer/lancer/état/reprendre/exporter arrivent avec T13.

use std::{fs, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "qmp", version, about = "Qualif-my-Project")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Contrats JSON Schema.
    Schema {
        #[command(subcommand)]
        action: SchemaAction,
    },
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
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Schema {
            action: SchemaAction::Export { dir },
        } => export(&dir),
        Command::Schema {
            action: SchemaAction::Check { dir },
        } => check(&dir),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("erreur : {message}");
            ExitCode::FAILURE
        }
    }
}

fn rendered() -> Result<Vec<(String, String)>, String> {
    qmp_contracts::all_schemas()
        .iter()
        .map(|(name, schema)| {
            qmp_contracts::render(schema)
                .map(|text| (format!("{name}.json"), text))
                .map_err(|e| e.to_string())
        })
        .collect()
}

fn export(dir: &PathBuf) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (file, text) in rendered()? {
        let path = dir.join(&file);
        fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("ecrit {}", path.display());
    }
    Ok(())
}

fn check(dir: &PathBuf) -> Result<(), String> {
    let expected = rendered()?;
    let mut stale = Vec::new();
    for (file, text) in &expected {
        if fs::read_to_string(dir.join(file)).ok().as_deref() != Some(text.as_str()) {
            stale.push(file.clone());
        }
    }
    let present = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in present.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !expected.iter().any(|(f, _)| *f == name) {
            stale.push(format!("{name} (orphelin)"));
        }
    }
    if stale.is_empty() {
        println!("{} schemas a jour dans {}", expected.len(), dir.display());
        Ok(())
    } else {
        Err(format!(
            "schemas obsoletes : {} ; lancer `qmp schema export`",
            stale.join(", ")
        ))
    }
}
