//! Diagnostics de `qmp-server`, sur la sortie d'erreur. Les réponses de l'API disent seulement
//! « erreur interne » : c'est ici que le détail est lisible.

use std::io::{self, Write};

use qmp_domain::redact::log_line;
use tracing::Level;

/// Écrit une ligne. Une sortie fermée n'arrête pas le serveur, contrairement à `println!`, qui
/// panique.
pub fn say(mut out: impl Write, line: &str) {
    let _ = writeln!(out, "{line}");
}

/// Reçoit un événement entier par écriture, déjà mis en forme.
struct Journal;

impl Write for Journal {
    fn write(&mut self, event: &[u8]) -> io::Result<usize> {
        say(io::stderr(), &log_line(&String::from_utf8_lossy(event)));
        Ok(event.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Installe le collecteur `tracing` du processus.
///
/// # Errors
/// Un collecteur est déjà installé.
pub fn install() -> Result<(), String> {
    tracing_subscriber::fmt()
        .with_max_level(Level::INFO)
        // Sinon la bibliothèque appelle `eprintln!` quand une écriture échoue.
        .log_internal_errors(false)
        .with_writer(|| Journal)
        .try_init()
        .map_err(|e| e.to_string())
}
