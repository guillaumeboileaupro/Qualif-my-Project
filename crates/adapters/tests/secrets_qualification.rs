//! Qualification de la recherche de secrets sur Docker réel : un dépôt scellé, construit à
//! l'exécution, dont les secrets factices sont connus d'avance.
//!
//! Prérequis : l'image gitleaks épinglée. Sans elle, le test s'arrête en le signalant ; avec
//! `QMP_REQUIRE_DOCKER=1` (CI), c'est un échec.

mod common;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use qmp_adapters::{
    normalize,
    observation::{Finding, Observation, ToolOutcome},
    secrets, step_for, step_registry,
};
use qmp_contracts::{
    api::CampaignId,
    gateway::{RunReport, StepId},
    plan::{ComponentRoot, Tool},
};
use qmp_runner::{Job, Runner};
use tempfile::TempDir;
use uuid::Uuid;

use common::LIMITS;

/// Secrets factices assemblés à l'exécution : le source ne ressemble à aucun secret (détection
/// de secrets de la CI). La clé Stripe n'est pas reconnue par l'expurgation du runner : si elle
/// sortait du conteneur, rien ne la masquerait, et le test le verrait.
fn stripe() -> String {
    format!("sk_live_{}", "4eC39HqLyjWDarjtT1zdp7dc")
}

fn github() -> String {
    format!("ghp_{}", "0123456789abcdefghijABCDEFGHIJKLmnop")
}

fn aws() -> String {
    format!("AKIA{}", "QWERTYUIOPASDFGH")
}

/// Dépôt scellé comme un instantané (dossiers 0555, fichiers 0444).
fn sealed(tmp: &Path) -> PathBuf {
    let tree = tmp.join("tree");
    let files = [
        (
            "app/settings.py",
            format!("DEBUG = True\nSTRIPE = \"{}\"\n", stripe()),
        ),
        // Commentaire d'exception du dépôt : ignoré.
        ("app/.env", format!("X={} # gitleaks:allow\n", github())),
        ("other/k.txt", format!("{}\n", aws())),
        ("docs/readme.md", "Aucun secret ici.\n".to_owned()),
        // Configuration et exceptions du dépôt : ignorées, le dépôt ne règle pas son analyse.
        (
            ".gitleaks.toml",
            "[allowlist]\npaths = ['''.*''']\n".to_owned(),
        ),
        (
            ".gitleaksignore",
            "app/.env:github-pat:1\nother/k.txt:aws-access-token:1\n".to_owned(),
        ),
        (
            "app/.gitleaksignore",
            "settings.py:stripe-access-token:2\n".to_owned(),
        ),
    ];
    for (path, content) in &files {
        let target = tree.join(path);
        let parent = target.parent().unwrap_or_else(|| panic!("{path}"));
        fs::create_dir_all(parent).unwrap_or_else(|e| panic!("{e}"));
        fs::write(&target, content).unwrap_or_else(|e| panic!("{e}"));
        fs::set_permissions(&target, fs::Permissions::from_mode(0o444))
            .unwrap_or_else(|e| panic!("{e}"));
    }
    for dir in ["app", "other", "docs", ""] {
        fs::set_permissions(tree.join(dir), fs::Permissions::from_mode(0o555))
            .unwrap_or_else(|e| panic!("{e}"));
    }
    tree
}

fn scan(runner: &Runner, tree: &Path, root: &str) -> RunReport {
    let registry = step_registry();
    let id =
        StepId::try_from(step_for(Tool::Gitleaks).to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let step = registry.get(&id).unwrap_or_else(|| panic!("étape absente"));
    let component = ComponentRoot::try_from(root.to_owned()).unwrap_or_else(|e| panic!("{e}"));
    runner
        .run(&Job {
            campaign: CampaignId(Uuid::new_v4()),
            image: &common::digest(secrets::IMAGE),
            source: tree,
            component: &component,
            step,
            limits: LIMITS,
            deps_archive: None,
            overlay: None,
        })
        .unwrap_or_else(|e| panic!("{e}"))
}

fn located(o: &Observation) -> Vec<(&str, u32, &str)> {
    o.findings
        .iter()
        .map(|f| match f {
            Finding::Secret { rule, path, line } => (path.as_str(), *line, rule.as_str()),
            other => panic!("{other:?}"),
        })
        .collect()
}

/// Ni la valeur, ni une partie reconnaissable, dans ce qui sort du conteneur.
fn assert_no_value(report: &RunReport) {
    for secret in [stripe(), github(), aws()] {
        let tail = &secret[secret.len() - 12..];
        for (name, out) in [("stdout", &report.stdout), ("stderr", &report.stderr)] {
            assert!(!out.contains(tail), "{name} : {out}");
        }
    }
}

#[test]
fn secrets_are_located_whatever_the_repository_allows_and_never_copied() {
    let Some(runner) = common::runner(secrets::IMAGE) else {
        return;
    };
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let tree = sealed(tmp.path());

    let whole = scan(&runner, &tree, ".");
    assert_no_value(&whole);
    let o = normalize(Tool::Gitleaks, &whole);
    assert_eq!(o.outcome, ToolOutcome::Completed, "{whole:?}");
    assert_eq!(
        located(&o),
        [
            ("app/.env", 1, "github-pat"),
            ("app/settings.py", 2, "stripe-access-token"),
            ("other/k.txt", 1, "aws-access-token"),
        ],
        "{whole:?}"
    );
    assert_eq!(o.findings_total, 3);
    assert!(!whole.network);

    // Composant choisi : ses fichiers seulement, chemins relatifs à sa racine. Le
    // `.gitleaksignore` à sa racine est retiré de la copie comme celui du dépôt.
    let app = scan(&runner, &tree, "app");
    assert_no_value(&app);
    let o = normalize(Tool::Gitleaks, &app);
    assert_eq!(
        located(&o),
        [
            (".env", 1, "github-pat"),
            ("settings.py", 2, "stripe-access-token")
        ],
        "{app:?}"
    );

    let docs = scan(&runner, &tree, "docs");
    let o = normalize(Tool::Gitleaks, &docs);
    assert_eq!(o.outcome, ToolOutcome::Completed, "{docs:?}");
    assert!(o.findings.is_empty() && o.findings_total == 0);
}
