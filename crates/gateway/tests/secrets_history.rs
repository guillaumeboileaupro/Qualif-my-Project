//! Recherche de secrets dans l'historique Git, de bout en bout sur Docker réel : dépôt local
//! construit à l'exécution, passerelle sur son socket, instantané et historique préparés par elle,
//! étape gitleaks du registre figé, normalisation de l'adaptateur.
//!
//! Prérequis : l'image gitleaks épinglée. Sans elle, le test s'arrête en le signalant ; avec
//! `QMP_REQUIRE_DOCKER=1` (CI), c'est un échec.

use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};

use qmp_adapters::{
    normalize,
    observation::{Finding, HistoryScope, Observation, ToolOutcome},
    secrets, step_for, step_registry,
};
use qmp_contracts::{
    api::{CampaignId, LocalRepoPath, ProjectSource},
    gateway::{
        GATEWAY_PROTOCOL_VERSION, GatewayOperation, GatewayOutcome, GatewayRequest, GatewayResult,
        ResourceLimits, RunReport, StepId,
    },
    plan::{ComponentRoot, Tool},
};
use qmp_domain::{CommitSha, ImageDigest};
use qmp_gateway::{
    Gateway, client,
    git::{GitConfig, GitOps},
    server,
};
use qmp_runner::{Runner, RunnerConfig};
use tempfile::TempDir;
use uuid::Uuid;

/// Secrets factices assemblés à l'exécution : le source ne ressemble à aucun secret (détection
/// de secrets de la CI).
fn stripe() -> String {
    format!("sk_live_{}", "4eC39HqLyjWDarjtT1zdp7dc")
}

fn github() -> String {
    format!("ghp_{}", "0123456789abcdefghijABCDEFGHIJKLmnop")
}

fn aws() -> String {
    format!("AKIA{}", "QWERTYUIOPASDFGH")
}

fn image() -> ImageDigest {
    ImageDigest::try_from(secrets::IMAGE.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

fn ready() -> bool {
    let required = std::env::var_os("QMP_REQUIRE_DOCKER").is_some_and(|v| v == "1");
    let ok = Command::new("docker")
        .args(["image", "inspect", secrets::IMAGE])
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(ok || !required, "Docker ou l'image gitleaks indisponible");
    if !ok {
        eprintln!("IGNORE : Docker ou l'image gitleaks indisponible");
    }
    ok
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        out.status.success(),
        "git {args:?} : {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn write(repo: &Path, path: &str, content: &str) {
    let p = repo.join(path);
    fs::create_dir_all(p.parent().unwrap_or(repo)).unwrap_or_else(|e| panic!("{e}"));
    fs::write(p, content).unwrap_or_else(|e| panic!("{e}"));
}

/// Dépôt à deux commits : le premier ajoute des secrets, dont certains supprimés par le second.
/// Retourne (premier commit, commit qualifié).
fn repository(repo: &Path) -> (String, String) {
    fs::create_dir_all(repo).unwrap_or_else(|e| panic!("{e}"));
    git(repo, &["init", "-q", "-b", "main"]);
    // Restent dans le commit qualifié.
    write(
        repo,
        "app/settings.py",
        &format!("DEBUG = True\nSTRIPE = \"{}\"\n", stripe()),
    );
    write(
        repo,
        "app/.env",
        &format!("X={} # gitleaks:allow\n", github()),
    );
    write(repo, "other/k.txt", &format!("{}\n", aws()));
    write(repo, "my app/readme.md", "Composant au nom avec espace.\n");
    // Supprimés ensuite : seul l'historique les garde.
    write(repo, "app/old.py", &format!("OLD = \"{}\"\n", stripe()));
    write(repo, "my app/k.txt", &format!("{}\n", aws()));
    // Masqué par le dépôt : `-diff` ferait afficher « binaire » à `git log -p`.
    write(repo, "app/hidden.txt", &format!("{}\n", github()));
    write(repo, ".gitattributes", "* -diff\n");
    // Configuration et exceptions du dépôt : ignorées.
    write(repo, ".gitleaks.toml", "[allowlist]\npaths = ['''.*''']\n");
    write(
        repo,
        ".gitleaksignore",
        "app/old.py:stripe-access-token:1\n",
    );
    write(
        repo,
        "app/.gitleaksignore",
        "settings.py:stripe-access-token:2\n",
    );
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", "ajout"]);
    let first = git(repo, &["rev-parse", "HEAD"]);
    git(
        repo,
        &["rm", "-q", "app/old.py", "my app/k.txt", "app/hidden.txt"],
    );
    git(repo, &["commit", "-q", "-m", "suppression"]);
    (first, git(repo, &["rev-parse", "HEAD"]))
}

struct Env {
    _tmp: TempDir,
    socket: PathBuf,
    root: PathBuf,
}

fn env() -> Env {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let base = fs::canonicalize(tmp.path()).unwrap_or_else(|e| panic!("{e}"));
    let root = base.join("repos");
    fs::create_dir_all(&root).unwrap_or_else(|e| panic!("{e}"));
    let ops = GitOps::new(GitConfig::new(base.join("gateway"), vec![root.clone()]))
        .unwrap_or_else(|e| panic!("{e}"));
    let runner =
        Runner::new(RunnerConfig::new(BTreeSet::from([image()]))).unwrap_or_else(|e| panic!("{e}"));
    let gateway = Gateway::new(ops).with_runner(runner, step_registry());
    let sock_dir = base.join("sock");
    fs::create_dir_all(&sock_dir).unwrap_or_else(|e| panic!("{e}"));
    fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("{e}"));
    let socket = sock_dir.join("gw.sock");
    let listener = server::bind(&socket).unwrap_or_else(|e| panic!("{e}"));
    thread::spawn(move || {
        let _ = server::serve(&listener, &gateway);
    });
    Env {
        _tmp: tmp,
        socket,
        root,
    }
}

fn scan(env: &Env, repo: &Path, sha: &str, root: &str) -> RunReport {
    let outcome = client::call(
        &env.socket,
        &GatewayRequest {
            protocol_version: GATEWAY_PROTOCOL_VERSION,
            operation: GatewayOperation::RunnerRun {
                campaign_id: CampaignId(Uuid::new_v4()),
                source: ProjectSource::Local {
                    path: LocalRepoPath::try_from(repo.display().to_string())
                        .unwrap_or_else(|e| panic!("{e}")),
                },
                commit_sha: CommitSha::try_from(sha.to_owned()).unwrap_or_else(|e| panic!("{e}")),
                component: ComponentRoot::try_from(root.to_owned())
                    .unwrap_or_else(|e| panic!("{e}")),
                image: image(),
                step: StepId::try_from(step_for(Tool::Gitleaks).to_owned())
                    .unwrap_or_else(|e| panic!("{e}")),
                limits: ResourceLimits {
                    cpu_millis: 2000,
                    memory_mib: 512,
                    pids: 128,
                    timeout_seconds: 300,
                    scratch_mib: 256,
                },
                overlay: Vec::new(),
                patch: Vec::new(),
            },
        },
        Duration::from_secs(400),
    )
    .unwrap_or_else(|e| panic!("{e:?}"))
    .outcome;
    match outcome {
        GatewayOutcome::Ok {
            result: GatewayResult::RunnerFinished { report },
        } => report,
        other => panic!("{other:?}"),
    }
}

/// (chemin, ligne, règle, commit) dans l'ordre de l'observation.
fn located(o: &Observation) -> Vec<(String, u32, String, Option<String>)> {
    o.findings
        .iter()
        .map(|f| match f {
            Finding::Secret {
                rule,
                path,
                line,
                commit,
            } => (
                path.clone(),
                *line,
                rule.clone(),
                commit.as_ref().map(|c| c.as_str().to_owned()),
            ),
            other => panic!("{other:?}"),
        })
        .collect()
}

fn f(
    path: &str,
    line: u32,
    rule: &str,
    commit: Option<&str>,
) -> (String, u32, String, Option<String>) {
    (
        path.to_owned(),
        line,
        rule.to_owned(),
        commit.map(str::to_owned),
    )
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

fn observe(report: &RunReport) -> Observation {
    assert_no_value(report);
    assert!(!report.network);
    let o = normalize(Tool::Gitleaks, report);
    assert_eq!(o.outcome, ToolOutcome::Completed, "{report:?}");
    o
}

#[test]
fn secrets_removed_from_the_tree_are_found_in_its_history() {
    if !ready() {
        return;
    }
    let env = env();
    let repo = env.root.join("app");
    let (first, qualified) = repository(&repo);
    let c = Some(first.as_str());
    // Contre-épreuve : la fixture est armée, un `git log -p` ordinaire ne montre pas ce secret.
    let plain = git(
        &repo,
        &["log", "-p", "--format=", &first, "--", "app/hidden.txt"],
    );
    assert!(plain.contains("Binary files"), "{plain}");
    assert!(!plain.contains(&github()[4..16]), "fixture non armee");

    // Tout le dépôt : les fichiers du commit qualifié, puis chaque ajout de l'historique, y compris
    // ceux supprimés depuis et celui que le `.gitattributes` du dépôt voulait masquer.
    let o = observe(&scan(&env, &repo, &qualified, "."));
    assert_eq!(o.history, Some(HistoryScope::Complete));
    assert_eq!(
        located(&o),
        [
            f("app/.env", 1, "github-pat", None),
            f("app/settings.py", 2, "stripe-access-token", None),
            f("other/k.txt", 1, "aws-access-token", None),
            f("app/.env", 1, "github-pat", c),
            f("app/hidden.txt", 1, "github-pat", c),
            f("app/old.py", 1, "stripe-access-token", c),
            f("app/settings.py", 2, "stripe-access-token", c),
            f("my app/k.txt", 1, "aws-access-token", c),
            f("other/k.txt", 1, "aws-access-token", c),
        ]
    );
    assert_eq!(o.findings_total, 9);

    // Composant choisi : son dossier seulement, chemins relatifs à sa racine, pour l'arbre comme
    // pour l'historique.
    let o = observe(&scan(&env, &repo, &qualified, "app"));
    assert_eq!(
        located(&o),
        [
            f(".env", 1, "github-pat", None),
            f("settings.py", 2, "stripe-access-token", None),
            f(".env", 1, "github-pat", c),
            f("hidden.txt", 1, "github-pat", c),
            f("old.py", 1, "stripe-access-token", c),
            f("settings.py", 2, "stripe-access-token", c),
        ]
    );

    // Chemin avec espace : jamais découpé.
    let o = observe(&scan(&env, &repo, &qualified, "my app"));
    assert_eq!(located(&o), [f("k.txt", 1, "aws-access-token", c)]);

    // Rien dans l'historique d'un autre dossier.
    let docs = repo.join("docs");
    assert!(!docs.exists());
    let o = observe(&scan(&env, &repo, &qualified, "other"));
    assert_eq!(
        located(&o),
        [
            f("k.txt", 1, "aws-access-token", None),
            f("k.txt", 1, "aws-access-token", c),
        ]
    );
}

#[test]
fn a_shallow_clone_is_scanned_and_declared_shallow() {
    if !ready() {
        return;
    }
    let env = env();
    let full = env.root.join("full");
    let (_, qualified) = repository(&full);
    let shallow = env.root.join("shallow");
    git(
        &env.root,
        &[
            "clone",
            "-q",
            "--depth",
            "1",
            &format!("file://{}", full.display()),
            shallow.to_str().unwrap_or(""),
        ],
    );
    let o = observe(&scan(&env, &shallow, &qualified, "."));
    assert_eq!(o.history, Some(HistoryScope::Shallow));
    // Le commit racine du clone ajoute tout son arbre : les secrets supprimés avant lui manquent.
    let q = Some(qualified.as_str());
    assert_eq!(
        located(&o),
        [
            f("app/.env", 1, "github-pat", None),
            f("app/settings.py", 2, "stripe-access-token", None),
            f("other/k.txt", 1, "aws-access-token", None),
            f("app/.env", 1, "github-pat", q),
            f("app/settings.py", 2, "stripe-access-token", q),
            f("other/k.txt", 1, "aws-access-token", q),
        ]
    );
}

#[test]
fn secrets_left_on_other_branches_and_tags_are_found() {
    if !ready() {
        return;
    }
    let env = env();
    let repo = env.root.join("app");
    let (first, qualified) = repository(&repo);
    // Une branche qui n'a jamais été fusionnée.
    git(&repo, &["checkout", "-q", "-b", "feature", &qualified]);
    write(&repo, "app/branch.env", &format!("S={}\n", stripe()));
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "branche"]);
    let branch = git(&repo, &["rev-parse", "HEAD"]);
    // Un commit que seule une étiquette atteint.
    git(&repo, &["checkout", "-q", "--detach", &qualified]);
    write(&repo, "app/tagged.txt", &format!("{}\n", aws()));
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "etiquete"]);
    let tagged = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["tag", "-a", "v0", "-m", "v0"]);
    git(&repo, &["checkout", "-q", "main"]);

    let (c, b, t) = (
        Some(first.as_str()),
        Some(branch.as_str()),
        Some(tagged.as_str()),
    );
    let o = observe(&scan(&env, &repo, &qualified, "app"));
    assert_eq!(o.history, Some(HistoryScope::Complete));
    assert_eq!(
        located(&o),
        [
            f(".env", 1, "github-pat", None),
            f("settings.py", 2, "stripe-access-token", None),
            f(".env", 1, "github-pat", c),
            f("branch.env", 1, "stripe-access-token", b),
            f("hidden.txt", 1, "github-pat", c),
            f("old.py", 1, "stripe-access-token", c),
            f("settings.py", 2, "stripe-access-token", c),
            f("tagged.txt", 1, "aws-access-token", t),
        ]
    );
}
