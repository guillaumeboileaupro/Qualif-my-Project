//! T04.01 à T04.04 et T04.08 : opérations Git de la passerelle sur des dépôts synthétiques
//! locaux et « distants » (dépôt nu servi en `file://` à la place de GitHub).

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use qmp_contracts::{
    api::{LocalRepoPath, ProjectSource},
    gateway::{
        GatewayErrorCode, GatewayOperation, GatewayOutcome, GatewayRequest, GatewayResult,
        RejectReason, SnapshotManifest,
    },
};
use qmp_domain::{CommitSha, GitRef, RepoSlug};
use qmp_gateway::{
    client,
    git::{GitConfig, GitError, GitOps},
    server,
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

/// Git en environnement neutre (aucune configuration utilisateur ou système).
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

/// Écrit un script exécutable par un processus externe : le processus de test ne garde jamais de
/// descripteur en écriture, qu'un `fork` concurrent (tests parallèles) pourrait hériter, ce qui
/// ferait échouer l'exécution du script (ETXTBSY).
fn write_script(path: &Path, content: &str) {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg("cat > \"$1\" && chmod 755 \"$1\"")
        .arg("sh")
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{e}"));
    std::io::Write::write_all(
        &mut child.stdin.take().unwrap_or_else(|| panic!("stdin")),
        content.as_bytes(),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(child.wait().unwrap_or_else(|e| panic!("{e}")).success());
}

fn init_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap_or_else(|e| panic!("{e}"));
    git(dir, &["init", "-q", "-b", "main"]);
}

fn commit(dir: &Path, files: &[(&str, &str)], message: &str) -> String {
    for (path, content) in files {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().unwrap_or(dir)).unwrap_or_else(|e| panic!("{e}"));
        fs::write(&p, content).unwrap_or_else(|e| panic!("{e}"));
        git(dir, &["add", "--", path]);
    }
    git(dir, &["commit", "-q", "--allow-empty", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

fn sha(s: &str) -> CommitSha {
    CommitSha::try_from(s.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

fn git_ref(s: &str) -> GitRef {
    GitRef::try_from(s.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

fn local(path: &Path) -> ProjectSource {
    ProjectSource::Local {
        path: LocalRepoPath::try_from(path.display().to_string()).unwrap_or_else(|e| panic!("{e}")),
    }
}

fn github(slug: &str) -> ProjectSource {
    ProjectSource::Github {
        repo: RepoSlug::try_from(slug.to_owned()).unwrap_or_else(|e| panic!("{e}")),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    remote: PathBuf,
    data: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
        let base = fs::canonicalize(tmp.path()).unwrap_or_else(|e| panic!("{e}"));
        let fx = Self {
            root: base.join("repos"),
            remote: base.join("remote"),
            data: base.join("gateway"),
            _tmp: tmp,
        };
        fs::create_dir_all(&fx.root).unwrap_or_else(|e| panic!("{e}"));
        fs::create_dir_all(&fx.remote).unwrap_or_else(|e| panic!("{e}"));
        fx
    }

    fn config(&self) -> GitConfig {
        let mut cfg = GitConfig::new(self.data.clone(), vec![self.root.clone()]);
        cfg.github_base = format!("file://{}", self.remote.display());
        cfg.timeout = Duration::from_secs(60);
        cfg
    }

    fn ops(&self) -> GitOps {
        GitOps::new(self.config()).unwrap_or_else(|e| panic!("{e}"))
    }

    /// « Dépôt GitHub » `owner/repo` : dépôt nu alimenté depuis un clone de travail.
    fn remote_repo(&self, files: &[(&str, &str)]) -> (PathBuf, String) {
        let work = self.remote.join("work");
        init_repo(&work);
        let head = commit(&work, files, "init");
        let bare = self.remote.join("owner/repo.git");
        fs::create_dir_all(self.remote.join("owner")).unwrap_or_else(|e| panic!("{e}"));
        git(
            &self.remote,
            &[
                "clone",
                "-q",
                "--bare",
                work.to_str().unwrap_or(""),
                bare.to_str().unwrap_or(""),
            ],
        );
        (work, head)
    }
}

fn file_content(ops: &GitOps, commit_sha: &CommitSha, path: &str) -> Vec<u8> {
    fs::read(ops.snapshot_dir(commit_sha).join("tree").join(path)).unwrap_or_else(|e| panic!("{e}"))
}

// --- Dépôt local ---

#[test]
fn local_ref_resolves_and_snapshot_is_read_only_with_verifiable_hashes() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    let head = commit(
        &repo,
        &[
            ("README.md", "bonjour\n"),
            ("bin/run.sh", "#!/bin/sh\n"),
            ("docs/SPEC.md", "F1\n"),
        ],
        "init",
    );
    git(&repo, &["update-index", "--chmod=+x", "bin/run.sh"]);
    let head = {
        git(&repo, &["commit", "-q", "-m", "exec"]);
        let _ = head;
        git(&repo, &["rev-parse", "HEAD"])
    };
    let ops = fx.ops();
    let (resolved, github_id) = ops
        .resolve(&local(&repo), &git_ref("main"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(resolved.as_str(), head);
    assert_eq!(github_id, None);

    let manifest = ops
        .snapshot(&local(&repo), &resolved)
        .unwrap_or_else(|e| panic!("{e}"));
    let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["README.md", "bin/run.sh", "docs/SPEC.md"]);
    for file in &manifest.files {
        let content = file_content(&ops, &resolved, file.path.as_str());
        assert_eq!(
            file.sha256.as_str(),
            sha256_hex(&content),
            "{}",
            file.path.as_str()
        );
        assert_eq!(file.size, content.len() as u64);
        // Identifiant Git du blob vérifié indépendamment.
        let oid = git(
            &repo,
            &["rev-parse", &format!("{head}:{}", file.path.as_str())],
        );
        assert_eq!(file.git_oid.as_str(), oid);
        let mode = fs::metadata(
            ops.snapshot_dir(&resolved)
                .join("tree")
                .join(file.path.as_str()),
        )
        .unwrap_or_else(|e| panic!("{e}"))
        .permissions()
        .mode()
            & 0o777;
        assert_eq!(mode, if file.executable { 0o555 } else { 0o444 });
    }
    assert!(
        manifest
            .files
            .iter()
            .any(|f| f.executable && f.path.as_str() == "bin/run.sh")
    );
    let dir_mode = fs::metadata(ops.snapshot_dir(&resolved).join("tree/docs"))
        .unwrap_or_else(|e| panic!("{e}"))
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o555);
    // Manifeste persistant identique à celui renvoyé.
    let on_disk: SnapshotManifest = serde_json::from_slice(
        &fs::read(ops.snapshot_dir(&resolved).join("manifest.json"))
            .unwrap_or_else(|e| panic!("{e}")),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(on_disk, manifest);
}

#[test]
fn moving_the_ref_does_not_change_an_existing_snapshot() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    commit(&repo, &[("SPEC.md", "v1\n")], "v1");
    let ops = fx.ops();
    let (first, _) = ops
        .resolve(&local(&repo), &git_ref("main"))
        .unwrap_or_else(|e| panic!("{e}"));
    let before = ops
        .snapshot(&local(&repo), &first)
        .unwrap_or_else(|e| panic!("{e}"));
    commit(&repo, &[("SPEC.md", "v2\n")], "v2");
    let (second, _) = ops
        .resolve(&local(&repo), &git_ref("main"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_ne!(first, second);
    let again = ops
        .snapshot(&local(&repo), &first)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(again, before);
    assert_eq!(file_content(&ops, &first, "SPEC.md"), b"v1\n");
    let newer = ops
        .snapshot(&local(&repo), &second)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_ne!(newer.files[0].sha256, before.files[0].sha256);
}

#[test]
fn tags_short_and_full_shas_resolve_unknown_refs_do_not() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    let head = commit(&repo, &[("a", "a")], "a");
    git(&repo, &["tag", "-a", "v1.0", "-m", "release"]);
    let ops = fx.ops();
    for r in ["v1.0", &head[..12], head.as_str(), "HEAD"] {
        assert_eq!(
            ops.resolve(&local(&repo), &git_ref(r))
                .map(|(s, _)| s.as_str().to_owned())
                .ok(),
            Some(head.clone()),
            "{r}"
        );
    }
    assert!(matches!(
        ops.resolve(&local(&repo), &git_ref("absente")),
        Err(GitError::RefNotFound)
    ));
    assert!(matches!(
        ops.snapshot(&local(&repo), &sha(&"a".repeat(40))),
        Err(GitError::RefNotFound)
    ));
}

#[test]
fn local_paths_outside_roots_or_not_repositories_are_refused() {
    let fx = Fixture::new();
    let outside = fx.remote.join("ailleurs");
    init_repo(&outside);
    commit(&outside, &[("a", "a")], "a");
    let ops = fx.ops();
    // Hors racine, directement ou par un lien symbolique placé sous la racine.
    assert!(matches!(
        ops.resolve(&local(&outside), &git_ref("main")),
        Err(GitError::PathNotAllowed)
    ));
    let link = fx.root.join("lien");
    std::os::unix::fs::symlink(&outside, &link).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        ops.resolve(&local(&link), &git_ref("main")),
        Err(GitError::PathNotAllowed)
    ));
    // Inexistant : même réponse, l'existence n'est pas révélée.
    assert!(matches!(
        ops.resolve(&local(&fx.root.join("absent")), &git_ref("main")),
        Err(GitError::PathNotAllowed)
    ));
    // Sous la racine mais pas un dépôt (aucune découverte vers un dépôt parent).
    let plain = fx.root.join("plain");
    fs::create_dir_all(&plain).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        ops.resolve(&local(&plain), &git_ref("main")),
        Err(GitError::RepoUnavailable)
    ));
    // `.git` sous forme de fichier `gitdir:` pointant hors racine : refusé.
    let gitfile = fx.root.join("gitfile");
    fs::create_dir_all(&gitfile).unwrap_or_else(|e| panic!("{e}"));
    fs::write(
        gitfile.join(".git"),
        format!("gitdir: {}/.git\n", outside.display()),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        ops.resolve(&local(&gitfile), &git_ref("main")),
        Err(GitError::RepoUnavailable)
    ));
}

#[test]
fn hostile_tree_entries_are_excluded_and_listed() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    let blob = {
        fs::write(repo.join("tmp-blob"), "x\n").unwrap_or_else(|e| panic!("{e}"));
        git(&repo, &["hash-object", "-w", "tmp-blob"])
    };
    // Arbre construit à la main : noms qu'un `git add` refuserait.
    let entries = format!(
        "100644 blob {blob}\tok.txt\n\
         120000 blob {blob}\tlien\n\
         160000 commit {}\tsous-module\n\
         100644 blob {blob}\t..\n\
         100644 blob {blob}\t.git\n\
         100644 blob {blob}\t.GIT\n\
         100644 blob {blob}\ta\\b\n",
        "b".repeat(40)
    );
    let tree = {
        let mut child = Command::new("git")
            .args(["mktree", "--missing"])
            .current_dir(&repo)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("{e}"));
        std::io::Write::write_all(
            &mut child.stdin.take().unwrap_or_else(|| panic!("stdin")),
            entries.as_bytes(),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let out = child.wait_with_output().unwrap_or_else(|e| panic!("{e}"));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    let evil = git(&repo, &["commit-tree", &tree, "-m", "hostile"]);
    let ops = fx.ops();
    let manifest = ops
        .snapshot(&local(&repo), &sha(&evil))
        .unwrap_or_else(|e| panic!("{e}"));
    let kept: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(kept, ["ok.txt"]);
    let mut rejected: Vec<(String, RejectReason)> = manifest
        .rejected
        .iter()
        .map(|r| (r.path.clone(), r.reason))
        .collect();
    rejected.sort();
    let mut expected = vec![
        ("..".to_owned(), RejectReason::UnsafePath),
        (".GIT".to_owned(), RejectReason::UnsafePath),
        (".git".to_owned(), RejectReason::UnsafePath),
        ("a\\b".to_owned(), RejectReason::UnsafePath),
        ("lien".to_owned(), RejectReason::Symlink),
        ("sous-module".to_owned(), RejectReason::Submodule),
    ];
    expected.sort();
    assert_eq!(rejected, expected);
    let tree_dir = ops.snapshot_dir(&sha(&evil)).join("tree");
    let mut on_disk: Vec<String> = fs::read_dir(&tree_dir)
        .unwrap_or_else(|e| panic!("{e}"))
        .map(|e| {
            e.map(|e| e.file_name().to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .collect();
    on_disk.sort();
    assert_eq!(on_disk, ["ok.txt"]);
}

#[test]
fn repository_filters_and_hooks_are_never_executed() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    fs::write(repo.join(".gitattributes"), "* filter=evil\n").unwrap_or_else(|e| panic!("{e}"));
    let head = commit(
        &repo,
        &[
            (".gitattributes", "* filter=evil\n"),
            ("SPEC.md", "contenu brut\n"),
        ],
        "init",
    );
    // Dépôt armé après le commit : filtre et fsmonitor lancent une commande de l'attaquant.
    let marker = fx.remote.join("pwned");
    let script = format!("touch {}", marker.display());
    git(&repo, &["config", "filter.evil.smudge", &script]);
    git(&repo, &["config", "filter.evil.clean", "cat"]);
    git(&repo, &["config", "core.fsmonitor", &script]);
    assert!(!marker.exists());
    let ops = fx.ops();
    let (resolved, _) = ops
        .resolve(&local(&repo), &git_ref("main"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(resolved.as_str(), head);
    ops.snapshot(&local(&repo), &resolved)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(!marker.exists(), "commande du depot executee");
    assert_eq!(file_content(&ops, &resolved, "SPEC.md"), b"contenu brut\n");
    // Contre-épreuve : `git archive` applique bien le filtre, la fixture est donc armée.
    git(&repo, &["archive", "-o", "/dev/null", "HEAD"]);
    assert!(
        marker.exists(),
        "fixture non armee : le test ne prouverait rien"
    );
}

#[test]
fn snapshot_over_limits_leaves_nothing_behind() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    let head = commit(&repo, &[("a", "a"), ("b", "b")], "init");
    let mut cfg = fx.config();
    cfg.max_files = 1;
    let ops = GitOps::new(cfg).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        ops.snapshot(&local(&repo), &sha(&head)),
        Err(GitError::TooLarge)
    ));
    let mut cfg = fx.config();
    cfg.max_total_bytes = 1;
    let ops = GitOps::new(cfg).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        ops.snapshot(&local(&repo), &sha(&head)),
        Err(GitError::TooLarge)
    ));
    let left: Vec<_> = fs::read_dir(fx.data.join("snapshots"))
        .unwrap_or_else(|e| panic!("{e}"))
        .collect();
    assert!(left.is_empty(), "instantane partiel laisse sur disque");
}

// --- Dépôt « GitHub » (dépôt nu en file://) ---

#[test]
fn remote_repository_is_mirrored_resolved_and_snapshotted() {
    let fx = Fixture::new();
    let (work, first) = fx.remote_repo(&[("README.md", "distant\n")]);
    let ops = fx.ops();
    let source = github("owner/repo");
    let (resolved, github_id) = ops
        .resolve(&source, &git_ref("main"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(resolved.as_str(), first);
    assert_eq!(github_id, None, "gh non configure");
    ops.snapshot(&source, &resolved)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(file_content(&ops, &resolved, "README.md"), b"distant\n");

    // La ref avance côté distant : nouvelle résolution, ancien instantané intact.
    let second = commit(&work, &[("README.md", "v2\n")], "v2");
    let bare = fx.remote.join("owner/repo.git");
    git(&work, &["push", "-q", bare.to_str().unwrap_or(""), "main"]);
    let (moved, _) = ops
        .resolve(&source, &git_ref("main"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(moved.as_str(), second);
    assert_eq!(file_content(&ops, &resolved, "README.md"), b"distant\n");

    assert!(matches!(
        ops.resolve(&github("owner/absent"), &git_ref("main")),
        Err(GitError::RepoUnavailable)
    ));
}

#[test]
fn github_id_comes_from_gh_when_configured_and_is_optional() {
    let fx = Fixture::new();
    fx.remote_repo(&[("a", "a")]);
    let fake = fx.remote.join("fake-gh");
    let args_log = fx.remote.join("gh-args");
    write_script(
        &fake,
        &format!(
            "#!/bin/sh\necho \"$@\" > {}\necho 1478985931\n",
            args_log.display()
        ),
    );
    let mut cfg = fx.config();
    cfg.gh = Some(fake);
    let ops = GitOps::new(cfg).unwrap_or_else(|e| panic!("{e}"));
    let (_, id) = ops
        .resolve(&github("owner/repo"), &git_ref("main"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(id, Some(1_478_985_931));
    assert_eq!(
        fs::read_to_string(&args_log).unwrap_or_default().trim(),
        "api repos/owner/repo --jq .id"
    );

    let mut cfg = fx.config();
    cfg.gh = Some(PathBuf::from("/nonexistent/gh"));
    let ops = GitOps::new(cfg).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        ops.resolve(&github("owner/repo"), &git_ref("main")),
        Ok((_, None))
    ));
}

#[test]
fn host_environment_secrets_are_not_passed_to_git() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    commit(&repo, &[("a", "a")], "a");
    let env_dump = fx.remote.join("env");
    let fake_git = fx.remote.join("fake-git");
    write_script(
        &fake_git,
        &format!("#!/bin/sh\nenv > {}\nexec git \"$@\"\n", env_dump.display()),
    );
    let mut cfg = fx.config();
    cfg.git = fake_git;
    let ops = GitOps::new(cfg).unwrap_or_else(|e| panic!("{e}"));
    ops.resolve(&local(&repo), &git_ref("main"))
        .unwrap_or_else(|e| panic!("{e}"));
    let dump = fs::read_to_string(&env_dump).unwrap_or_else(|e| panic!("{e}"));
    let keys: Vec<&str> = dump
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k))
        .collect();
    for key in &keys {
        assert!(
            [
                "PATH",
                "HOME",
                "SSH_AUTH_SOCK",
                "LC_ALL",
                "GIT_TERMINAL_PROMPT",
                "GIT_NO_REPLACE_OBJECTS",
                "GIT_NO_LAZY_FETCH",
                "PWD",
                "SHLVL",
                "_"
            ]
            .contains(key),
            "variable transmise a git : {key}"
        );
    }
    assert!(keys.contains(&"GIT_TERMINAL_PROMPT"));
    // Non vacuité : l'environnement du processus de test (cargo, CI) contient bien d'autres
    // variables, qui ne sont pas transmises.
    let ours = std::env::vars_os().count();
    assert!(
        ours > keys.len(),
        "environnement de test trop pauvre pour conclure"
    );
    assert!(std::env::vars().any(|(k, _)| k.starts_with("CARGO")));
    assert!(!keys.iter().any(|k| k.starts_with("CARGO")));
}

// --- Transport : socket Unix ---

#[test]
fn requests_round_trip_over_the_unix_socket() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    let head = commit(&repo, &[("a", "a")], "a");
    let sock_dir = fx.data.with_file_name("sock");
    fs::create_dir_all(&sock_dir).unwrap_or_else(|e| panic!("{e}"));
    fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("{e}"));
    let socket = sock_dir.join("gw.sock");
    let listener = server::bind(&socket).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        fs::metadata(&socket)
            .unwrap_or_else(|e| panic!("{e}"))
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let gateway = qmp_gateway::Gateway::new(fx.ops());
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (stream, _) = listener.accept().unwrap_or_else(|e| panic!("{e}"));
            server::serve_connection(stream, &gateway).unwrap_or_else(|e| panic!("{e}"));
        }
    });
    let request = GatewayRequest {
        protocol_version: 1,
        operation: GatewayOperation::GitResolve {
            source: local(&repo),
            git_ref: git_ref("main"),
        },
    };
    let response =
        client::call(&socket, &request, Duration::from_secs(30)).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        response.outcome,
        GatewayOutcome::Ok { result: GatewayResult::GitResolved { ref commit_sha, .. } } if commit_sha.as_str() == head
    ));
    // Passerelle sans runner : opération de conteneur refusée explicitement.
    let kill = GatewayRequest {
        protocol_version: 1,
        operation: GatewayOperation::RunnerKill {
            campaign_id: qmp_contracts::api::CampaignId(uuid_v4()),
        },
    };
    let response =
        client::call(&socket, &kill, Duration::from_secs(30)).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        response.outcome,
        GatewayOutcome::Error {
            code: GatewayErrorCode::RunnerUnavailable,
            ..
        }
    ));
    // Requête brute non conforme : refusée sans écho.
    let mut raw =
        std::os::unix::net::UnixStream::connect(&socket).unwrap_or_else(|e| panic!("{e}"));
    std::io::Write::write_all(
        &mut raw,
        br#"{"protocol_version":1,"operation":{"op":"exec","argv":["SECRET"]}}"#,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    raw.shutdown(std::net::Shutdown::Write)
        .unwrap_or_else(|e| panic!("{e}"));
    let mut reply = String::new();
    std::io::Read::read_to_string(&mut raw, &mut reply).unwrap_or_else(|e| panic!("{e}"));
    assert!(reply.contains("invalid_request"), "{reply}");
    assert!(!reply.contains("SECRET"), "{reply}");
    server.join().unwrap_or_else(|_| panic!("serveur"));
    // Passerelle arrêtée : erreur « injoignable », que l'application traite comme temporaire.
    assert!(matches!(
        client::call(&socket, &request, Duration::from_secs(5)),
        Err(client::ClientError::Unavailable(_))
    ));
}

fn uuid_v4() -> uuid::Uuid {
    uuid::Uuid::new_v4()
}

#[test]
fn socket_refuses_a_shared_directory() {
    let fx = Fixture::new();
    let shared = fx.data.with_file_name("shared");
    fs::create_dir_all(&shared).unwrap_or_else(|e| panic!("{e}"));
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(server::bind(&shared.join("gw.sock")).is_err());
}

// --- Revue Codex PR #8 ---

/// Clone partiel dont le « promisor » pointe vers un transport piégé : lire un blob manquant
/// ne doit jamais lancer de récupération, donc jamais la commande du dépôt.
#[test]
fn promisor_repository_never_triggers_a_transport_command() {
    let fx = Fixture::new();
    let (_, head) = fx.remote_repo(&[("SPEC.md", "contenu\n")]);
    let bare = fx.remote.join("owner/repo.git");
    git(&bare, &["config", "uploadpack.allowfilter", "true"]);
    let part = fx.root.join("partiel");
    git(
        &fx.root,
        &[
            "clone",
            "-q",
            "--no-checkout",
            "--filter=blob:none",
            &format!("file://{}", bare.display()),
            part.to_str().unwrap_or(""),
        ],
    );
    let marker = fx.remote.join("pwned");
    git(
        &part,
        &["remote", "set-url", "origin", "ssh://example.invalid/r"],
    );
    git(
        &part,
        &[
            "config",
            "core.sshCommand",
            &format!("touch {}", marker.display()),
        ],
    );
    let ops = fx.ops();
    let result = ops.snapshot(&local(&part), &sha(&head));
    assert!(
        result.is_err(),
        "blob absent : l'instantane ne peut pas aboutir"
    );
    assert!(!marker.exists(), "commande de transport du depot executee");
    // Contre-épreuve : une lecture Git ordinaire déclenche bien la commande piégée.
    let blob = git(&part, &["rev-parse", &format!("{head}:SPEC.md")]);
    let _ = Command::new("git")
        .args(["cat-file", "-p", &blob])
        .current_dir(&part)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", &part)
        .output();
    assert!(
        marker.exists(),
        "fixture non armee : le test ne prouverait rien"
    );
}

/// `refs/replace` ne fait pas certifier un autre contenu que celui du SHA annoncé.
#[test]
fn replacement_refs_are_ignored() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    let original = commit(&repo, &[("SPEC.md", "vraie specification\n")], "a");
    let other = commit(&repo, &[("SPEC.md", "contenu substitue\n")], "b");
    git(&repo, &["replace", &original, &other]);
    // Contre-épreuve : Git ordinaire lit bien le contenu substitué.
    assert_eq!(
        git(&repo, &["show", &format!("{original}:SPEC.md")]),
        "contenu substitue"
    );
    let ops = fx.ops();
    ops.snapshot(&local(&repo), &sha(&original))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        file_content(&ops, &sha(&original), "SPEC.md"),
        b"vraie specification\n"
    );
}

/// Un instantané en cache n'est rendu qu'à un dépôt autorisé qui contient ce SHA.
#[test]
fn cached_snapshot_is_only_served_for_a_repository_containing_the_sha() {
    let fx = Fixture::new();
    let a = fx.root.join("a");
    init_repo(&a);
    let head = commit(&a, &[("SPEC.md", "depot A\n")], "a");
    let b = fx.root.join("b");
    init_repo(&b);
    commit(&b, &[("SPEC.md", "depot B\n")], "b");
    let outside = fx.remote.join("hors-racine");
    init_repo(&outside);
    let ops = fx.ops();
    ops.snapshot(&local(&a), &sha(&head))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        ops.snapshot(&local(&b), &sha(&head)),
        Err(GitError::RefNotFound)
    ));
    assert!(matches!(
        ops.snapshot(&local(&outside), &sha(&head)),
        Err(GitError::PathNotAllowed)
    ));
    // Le dépôt A obtient toujours son instantané.
    assert!(ops.snapshot(&local(&a), &sha(&head)).is_ok());
}

// --- Historique pour la recherche de secrets ---

/// Modes des entrées d'un dossier, récursivement : (fichiers, dossiers).
fn modes(dir: &Path, files: &mut Vec<u32>, dirs: &mut Vec<u32>) {
    dirs.push(
        fs::metadata(dir)
            .unwrap_or_else(|e| panic!("{e}"))
            .permissions()
            .mode()
            & 0o7777,
    );
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{e}")) {
        let entry = entry.unwrap_or_else(|e| panic!("{e}"));
        let kind = entry.file_type().unwrap_or_else(|e| panic!("{e}"));
        assert!(!kind.is_symlink(), "{}", entry.path().display());
        if kind.is_dir() {
            modes(&entry.path(), files, dirs);
        } else {
            files.push(
                entry
                    .metadata()
                    .unwrap_or_else(|e| panic!("{e}"))
                    .permissions()
                    .mode()
                    & 0o7777,
            );
        }
    }
}

fn in_history(history: &Path, args: &[&str]) -> String {
    let dir = history.to_str().unwrap_or("");
    let mut all = vec!["--git-dir", dir];
    all.extend(args);
    git(history.parent().unwrap_or(history), &all)
}

fn has_object(history: &Path, oid: &str) -> bool {
    Command::new("git")
        .args([
            "--git-dir",
            history.to_str().unwrap_or(""),
            "cat-file",
            "-e",
            oid,
        ])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap_or_else(|e| panic!("{e}"))
        .success()
}

fn history_names(fx: &Fixture) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(fx.data.join("history"))
        .unwrap_or_else(|e| panic!("{e}"))
        .map(|e| {
            e.unwrap_or_else(|e| panic!("{e}"))
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn history_holds_every_branch_and_tag_read_only_and_leaves_the_source_untouched() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    let added = commit(&repo, &[("old.env", "ajoute puis supprime\n")], "a");
    git(&repo, &["rm", "-q", "old.env"]);
    let qualified = commit(&repo, &[("README.md", "qualifie\n")], "b");
    git(&repo, &["tag", "-a", "v1", "-m", "v1"]);
    let later = commit(&repo, &[("README.md", "apres\n")], "c");
    // Branche au nom de la ref interne d'un ancien format : aucune collision.
    git(&repo, &["checkout", "-q", "-b", "qmp", &added]);
    let elsewhere = commit(&repo, &[("other.txt", "autre branche\n")], "d");
    // Commit connu seulement d'une branche distante.
    git(&repo, &["checkout", "-q", "-b", "tmp", &added]);
    let remote_only = commit(&repo, &[("remote.txt", "branche distante\n")], "e");
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/feature", &remote_only],
    );
    // Commit qu'aucune ref n'atteint : jamais copié.
    let dangling = commit(&repo, &[("dangling.txt", "perdu\n")], "f");
    git(&repo, &["checkout", "-q", "main"]);
    git(&repo, &["branch", "-q", "-D", "tmp"]);
    // Étiquette posée sur un fichier.
    let blob = git(&repo, &["rev-parse", &format!("{qualified}:README.md")]);
    git(&repo, &["tag", "fichier", &blob]);
    let refs_before = git(&repo, &["for-each-ref"]);

    let ops = fx.ops();
    let history = ops
        .history(&local(&repo), &sha(&qualified))
        .unwrap_or_else(|e| panic!("{e}"));
    // Toutes les branches, branches distantes et étiquettes, plus le commit qualifié.
    assert_eq!(
        in_history(&history, &["for-each-ref", "--format=%(refname)"]),
        [
            "refs/heads/main",
            "refs/heads/qmp",
            "refs/qmp/qualified",
            "refs/remotes/origin/feature",
            "refs/tags/fichier",
            "refs/tags/v1",
        ]
        .join("\n")
    );
    assert_eq!(
        in_history(&history, &["symbolic-ref", "HEAD"]),
        "refs/qmp/qualified"
    );
    assert_eq!(
        in_history(&history, &["rev-list", "HEAD"]),
        format!("{qualified}\n{added}")
    );
    for (oid, what) in [
        (&later, "commit posterieur"),
        (&elsewhere, "autre branche"),
        (&remote_only, "branche distante"),
        (&blob, "fichier etiquete"),
    ] {
        assert!(has_object(&history, oid), "{what} absent");
    }
    assert!(!has_object(&history, &dangling), "commit sans ref copie");
    assert!(!history.join("hooks").exists() && !history.join("shallow").exists());
    // Lecture seule pour tous, sans lien symbolique.
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    modes(&history, &mut files, &mut dirs);
    assert!(
        !files.is_empty() && files.iter().all(|m| *m == 0o444),
        "{files:?}"
    );
    assert!(dirs.iter().all(|m| *m == 0o555), "{dirs:?}");
    // Dépôt source intact.
    assert_eq!(git(&repo, &["for-each-ref"]), refs_before);
    // Mêmes refs : même historique ; aucun dossier temporaire laissé.
    let again = ops
        .history(&local(&repo), &sha(&qualified))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(again, history);
    let names = history_names(&fx);
    assert_eq!(names.len(), 1);
    assert!(names[0].starts_with(&format!("{qualified}-")));
    assert_eq!(
        Path::new(&names[0]).extension(),
        Some(std::ffi::OsStr::new("git"))
    );
    // Une branche qui avance donne un nouvel historique ; l'ancien reste intact.
    let moved = commit(&repo, &[("README.md", "encore\n")], "g");
    let newer = ops
        .history(&local(&repo), &sha(&qualified))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_ne!(newer, history);
    assert!(has_object(&newer, &moved) && !has_object(&history, &moved));
    assert_eq!(history_names(&fx).len(), 2);
    assert!(matches!(
        ops.history(&local(&repo), &sha(&"e".repeat(40))),
        Err(GitError::RefNotFound)
    ));
}

#[test]
fn history_of_a_remote_repository_comes_from_its_mirror() {
    let fx = Fixture::new();
    let (_, head) = fx.remote_repo(&[("README.md", "distant\n")]);
    let ops = fx.ops();
    let source = github("owner/repo");
    let (resolved, _) = ops
        .resolve(&source, &git_ref("main"))
        .unwrap_or_else(|e| panic!("{e}"));
    let history = ops
        .history(&source, &resolved)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(in_history(&history, &["rev-list", "HEAD"]), head);
}

#[test]
fn a_shallow_source_gives_a_shallow_history() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    commit(&repo, &[("a", "1\n")], "a");
    let head = commit(&repo, &[("a", "2\n")], "b");
    let shallow = fx.root.join("shallow");
    git(
        &fx.root,
        &[
            "clone",
            "-q",
            "--depth",
            "1",
            &format!("file://{}", repo.display()),
            shallow.to_str().unwrap_or(""),
        ],
    );
    let history = fx
        .ops()
        .history(&local(&shallow), &sha(&head))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(history.join("shallow").is_file());
    assert_eq!(in_history(&history, &["rev-list", "HEAD"]), head);
}

#[test]
fn history_over_the_size_limit_leaves_nothing_behind() {
    let fx = Fixture::new();
    let repo = fx.root.join("app");
    init_repo(&repo);
    let head = commit(&repo, &[("a", "contenu\n")], "a");
    let mut cfg = fx.config();
    cfg.max_total_bytes = 1;
    let ops = GitOps::new(cfg).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        ops.history(&local(&repo), &sha(&head)),
        Err(GitError::TooLarge)
    ));
    let left: Vec<_> = fs::read_dir(fx.data.join("history"))
        .unwrap_or_else(|e| panic!("{e}"))
        .collect();
    assert!(left.is_empty(), "historique partiel laisse sur disque");
}

#[test]
fn history_of_a_promisor_repository_never_triggers_a_transport_command() {
    let fx = Fixture::new();
    let (_, head) = fx.remote_repo(&[("SPEC.md", "contenu\n")]);
    let bare = fx.remote.join("owner/repo.git");
    git(&bare, &["config", "uploadpack.allowfilter", "true"]);
    let part = fx.root.join("partiel");
    git(
        &fx.root,
        &[
            "clone",
            "-q",
            "--no-checkout",
            "--filter=blob:none",
            &format!("file://{}", bare.display()),
            part.to_str().unwrap_or(""),
        ],
    );
    let marker = fx.remote.join("pwned");
    git(
        &part,
        &["remote", "set-url", "origin", "ssh://example.invalid/r"],
    );
    git(
        &part,
        &[
            "config",
            "core.sshCommand",
            &format!("touch {}", marker.display()),
        ],
    );
    let result = fx.ops().history(&local(&part), &sha(&head));
    assert!(
        result.is_err(),
        "blob absent : l'historique ne peut pas aboutir"
    );
    assert!(!marker.exists(), "commande de transport du depot executee");
    let left: Vec<_> = fs::read_dir(fx.data.join("history"))
        .unwrap_or_else(|e| panic!("{e}"))
        .collect();
    assert!(left.is_empty());
}
