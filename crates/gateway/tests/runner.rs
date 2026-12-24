//! Opérations de conteneur de bout en bout (T06) : socket Unix, instantané Git réel, Docker réel.
//! Sans Docker, les tests s'arrêtent en le signalant ; `QMP_REQUIRE_DOCKER=1` en fait un échec.

use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use qmp_contracts::{
    api::{CampaignId, LocalRepoPath, ProjectSource},
    gateway::{
        GATEWAY_PROTOCOL_VERSION, GatewayErrorCode, GatewayOperation, GatewayOutcome,
        GatewayRequest, GatewayResult, OverlayFile, ResourceLimits, RunOutcome, StepId,
    },
    plan::ComponentRoot,
};
use qmp_domain::{CommitSha, ImageDigest, RelativeDocPath};
use qmp_gateway::{
    Gateway, client,
    git::{GitConfig, GitOps},
    server,
};
use qmp_runner::{Deps, Runner, RunnerConfig, Step, StepRegistry};
use tempfile::TempDir;
use uuid::Uuid;

const IMAGE: &str =
    "busybox@sha256:b9598f8c98e24d0ad42c1742c32516772c3aa2151011ebaf639089bd18c605b8";
/// Seconde image, pour un autre écosystème du même dossier.
const OTHER_IMAGE: &str = qmp_adapters::python::IMAGE;

fn docker_ready() -> bool {
    let required = std::env::var_os("QMP_REQUIRE_DOCKER").is_some_and(|v| v == "1");
    let ok = Command::new("docker")
        .args(["image", "inspect", IMAGE])
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(ok || !required, "Docker ou l'image {IMAGE} indisponible");
    if !ok {
        eprintln!("IGNORE : Docker ou l'image de test indisponible");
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
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn step(id: &str) -> StepId {
    StepId::try_from(id.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

fn image() -> ImageDigest {
    ImageDigest::try_from(IMAGE.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

fn other_image() -> ImageDigest {
    ImageDigest::try_from(OTHER_IMAGE.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

/// Seconde image présente ; son absence n'est un échec qu'avec `QMP_REQUIRE_DOCKER=1`.
fn other_image_ready() -> bool {
    let required = std::env::var_os("QMP_REQUIRE_DOCKER").is_some_and(|v| v == "1");
    let ok = Command::new("docker")
        .args(["image", "inspect", OTHER_IMAGE])
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(ok || !required, "image {OTHER_IMAGE} indisponible");
    if !ok {
        eprintln!("IGNORE : image {OTHER_IMAGE} indisponible");
    }
    ok
}

struct Env {
    _tmp: TempDir,
    socket: PathBuf,
    source: ProjectSource,
    sha: CommitSha,
    /// Données de la passerelle.
    data: PathBuf,
}

/// Dépôt local commité, passerelle (avec ou sans runner) servie sur un socket privé.
fn env(with_runner: bool) -> Env {
    env_limited(with_runner, server::MAX_CONNECTIONS)
}

/// Comme [`env`], avec une limite d'opérations simultanées choisie.
fn env_limited(with_runner: bool, limit: usize) -> Env {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let base = fs::canonicalize(tmp.path()).unwrap_or_else(|e| panic!("{e}"));
    let root = base.join("repos");
    let repo = root.join("app");
    fs::create_dir_all(repo.join("src")).unwrap_or_else(|e| panic!("{e}"));
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("README.md"), "lisez-moi\n").unwrap_or_else(|e| panic!("{e}"));
    fs::write(repo.join("src/app.py"), "print(1)\n").unwrap_or_else(|e| panic!("{e}"));
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "c"]);
    let sha =
        CommitSha::try_from(git(&repo, &["rev-parse", "HEAD"])).unwrap_or_else(|e| panic!("{e}"));

    let ops = GitOps::new(GitConfig::new(base.join("gateway"), vec![root]))
        .unwrap_or_else(|e| panic!("{e}"));
    let mut gateway = Gateway::new(ops);
    if with_runner {
        let runner = Runner::new(RunnerConfig::new(BTreeSet::from([image(), other_image()])))
            .unwrap_or_else(|e| panic!("{e}"));
        let shell = |script: &str, deps: Deps| Step {
            argv: vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()],
            network: false,
            deps,
            history: false,
        };
        let steps = StepRegistry::default()
            .with(
                &step("list"),
                shell("find . -type f | sort; cat README.md", Deps::None),
            )
            .with(&step("slow"), shell("sleep 120", Deps::None))
            .with(
                &step("prepare"),
                shell(
                    "pwd > /work/deps/where && tar -C /work/deps -cf - .",
                    Deps::Produce,
                ),
            )
            .with(
                &step("use"),
                shell("cat /work/deps/where 2>&1; pwd", Deps::Consume),
            );
        gateway = gateway.with_runner(runner, steps);
    }
    let sock_dir = base.join("sock");
    fs::create_dir_all(&sock_dir).unwrap_or_else(|e| panic!("{e}"));
    fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("{e}"));
    let socket = sock_dir.join("gw.sock");
    let listener = server::bind(&socket).unwrap_or_else(|e| panic!("{e}"));
    // Fil détaché : il se termine avec le processus de test.
    thread::spawn(move || {
        let _ = server::serve_with_limit(&listener, &gateway, limit);
    });
    Env {
        _tmp: tmp,
        socket,
        source: ProjectSource::Local {
            path: LocalRepoPath::try_from(repo.display().to_string())
                .unwrap_or_else(|e| panic!("{e}")),
        },
        sha,
        data: base.join("gateway"),
    }
}

fn call(env: &Env, operation: GatewayOperation) -> GatewayOutcome {
    client::call(
        &env.socket,
        &GatewayRequest {
            protocol_version: GATEWAY_PROTOCOL_VERSION,
            operation,
        },
        Duration::from_secs(300),
    )
    .unwrap_or_else(|e| panic!("{e:?}"))
    .outcome
}

fn run(env: &Env, campaign: CampaignId, id: &str, image: ImageDigest) -> GatewayOutcome {
    run_in(env, campaign, id, image, ".")
}

fn component(path: &str) -> ComponentRoot {
    ComponentRoot::try_from(path.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

fn run_in(
    env: &Env,
    campaign: CampaignId,
    id: &str,
    image: ImageDigest,
    root: &str,
) -> GatewayOutcome {
    run_with(env, campaign, id, image, root, Vec::new())
}

fn run_with(
    env: &Env,
    campaign: CampaignId,
    id: &str,
    image: ImageDigest,
    root: &str,
    overlay: Vec<OverlayFile>,
) -> GatewayOutcome {
    run_patched(env, campaign, id, image, root, Vec::new(), overlay)
}

fn run_patched(
    env: &Env,
    campaign: CampaignId,
    id: &str,
    image: ImageDigest,
    root: &str,
    patch: Vec<OverlayFile>,
    overlay: Vec<OverlayFile>,
) -> GatewayOutcome {
    call(
        env,
        GatewayOperation::RunnerRun {
            campaign_id: campaign,
            source: env.source.clone(),
            commit_sha: env.sha.clone(),
            component: component(root),
            image,
            step: step(id),
            limits: ResourceLimits {
                cpu_millis: 1000,
                memory_mib: 128,
                pids: 64,
                timeout_seconds: 300,
                scratch_mib: 32,
            },
            overlay,
            patch,
        },
    )
}

fn error_code(outcome: &GatewayOutcome) -> Option<GatewayErrorCode> {
    match outcome {
        GatewayOutcome::Error { code, .. } => Some(*code),
        GatewayOutcome::Ok { .. } => None,
    }
}

#[test]
fn a_registered_step_runs_on_the_snapshot_of_the_sha() {
    if !docker_ready() {
        return;
    }
    let env = env(true);
    let outcome = run(&env, CampaignId(Uuid::new_v4()), "list", image());
    let GatewayOutcome::Ok {
        result: GatewayResult::RunnerFinished { report },
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        (report.outcome, report.exit_code),
        (RunOutcome::Exited, Some(0))
    );
    assert_eq!(report.stdout, "./README.md\n./src/app.py\nlisez-moi\n");
}

#[test]
fn unknown_steps_unlisted_images_and_unknown_shas_are_refused() {
    if !docker_ready() {
        return;
    }
    let env = env(true);
    let campaign = CampaignId(Uuid::new_v4());
    assert_eq!(
        error_code(&run(&env, campaign, "rm-rf", image())),
        Some(GatewayErrorCode::UnknownStep)
    );
    let other = ImageDigest::try_from(format!("busybox@sha256:{}", "1".repeat(64)))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        error_code(&run(&env, campaign, "list", other)),
        Some(GatewayErrorCode::ImageNotAllowed)
    );
    let mut missing = env.sha.clone();
    missing =
        CommitSha::try_from("0".repeat(missing.as_str().len())).unwrap_or_else(|e| panic!("{e}"));
    let outcome = call(
        &env,
        GatewayOperation::RunnerRun {
            campaign_id: campaign,
            source: env.source.clone(),
            commit_sha: missing,
            component: ComponentRoot::repository(),
            image: image(),
            step: step("list"),
            limits: ResourceLimits {
                cpu_millis: 1000,
                memory_mib: 128,
                pids: 64,
                timeout_seconds: 30,
                scratch_mib: 32,
            },
            overlay: Vec::new(),
            patch: Vec::new(),
        },
    );
    assert_eq!(error_code(&outcome), Some(GatewayErrorCode::RefNotFound));
}

fn file(path: &str, content: &str) -> OverlayFile {
    OverlayFile {
        path: RelativeDocPath::try_from(path.to_owned()).unwrap_or_else(|e| panic!("{e}")),
        content: content.to_owned(),
    }
}

/// Dossier temporaire des fichiers complémentaires vide ou absent.
fn no_overlay_left(env: &Env) -> bool {
    fs::read_dir(env.data.join("overlays")).map_or(true, |mut d| d.next().is_none())
}

#[test]
fn supplementary_files_are_added_to_the_copy_and_removed_afterwards() {
    if !docker_ready() {
        return;
    }
    let env = env(true);
    let campaign = CampaignId(Uuid::new_v4());
    let added = vec![
        file("src/tests/test_new.py", "nouveau\n"),
        file("NEW.md", "n\n"),
    ];
    let outcome = run_with(&env, campaign, "list", image(), ".", added);
    let GatewayOutcome::Ok {
        result: GatewayResult::RunnerFinished { report },
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        report.stdout,
        "./NEW.md\n./README.md\n./src/app.py\n./src/tests/test_new.py\nlisez-moi\n"
    );
    assert!(no_overlay_left(&env));
    // Le même SHA, sans complément : l'instantané est resté intact.
    let outcome = run(&env, campaign, "list", image());
    assert!(
        matches!(&outcome, GatewayOutcome::Ok { result: GatewayResult::RunnerFinished { report } }
            if report.stdout == "./README.md\n./src/app.py\nlisez-moi\n"),
        "{outcome:?}"
    );
}

#[test]
fn supplementary_files_never_replace_or_escape_the_snapshot() {
    if !docker_ready() {
        return;
    }
    let env = env(true);
    let campaign = CampaignId(Uuid::new_v4());
    for (root, files) in [
        // Fichier existant : un complément ne remplace jamais un fichier du dépôt.
        (".", vec![file("src/app.py", "print(2)\n")]),
        // Sous un fichier existant.
        (".", vec![file("README.md/x.py", "x")]),
        // Hors du composant.
        ("src", vec![file("other/x.py", "x")]),
        // En double.
        (".", vec![file("a.py", "1"), file("a.py", "2")]),
    ] {
        let outcome = run_with(&env, campaign, "list", image(), root, files.clone());
        assert_eq!(
            error_code(&outcome),
            Some(GatewayErrorCode::InvalidRequest),
            "{files:?}"
        );
    }
    // Trop volumineux pour un lot : chaque fichier est valide, leur somme dépasse la limite.
    let part = "x".repeat(25 * 1024);
    let big = vec![file("big1.py", &part), file("big2.py", &part)];
    assert_eq!(
        error_code(&run_with(&env, campaign, "list", image(), ".", big)),
        Some(GatewayErrorCode::InvalidRequest)
    );
    assert!(no_overlay_left(&env));
}

#[test]
fn a_kill_request_is_served_while_a_step_is_running() {
    if !docker_ready() {
        return;
    }
    let env = std::sync::Arc::new(env(true));
    let campaign = CampaignId(Uuid::new_v4());
    let worker = {
        let env = env.clone();
        thread::spawn(move || run(&env, campaign, "slow", image()))
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let out = Command::new("docker")
            .args([
                "ps",
                "-q",
                "--filter",
                &format!("label=qmp.campaign={}", campaign.0),
            ])
            .output()
            .unwrap_or_else(|e| panic!("{e}"));
        if !out.stdout.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "etape jamais demarree");
        thread::sleep(Duration::from_millis(100));
    }
    // Serveur séquentiel : cet appel attendrait la fin de l'étape (120 s).
    let started = Instant::now();
    let killed = call(
        &env,
        GatewayOperation::RunnerKill {
            campaign_id: campaign,
        },
    );
    assert!(
        matches!(
            killed,
            GatewayOutcome::Ok {
                result: GatewayResult::RunnerKilled { removed: 1 }
            }
        ),
        "{killed:?}"
    );
    let outcome = worker.join().unwrap_or_else(|_| panic!("fil"));
    assert!(started.elapsed() < Duration::from_secs(60));
    assert!(
        matches!(&outcome, GatewayOutcome::Ok { result: GatewayResult::RunnerFinished { report } } if report.outcome == RunOutcome::Killed),
        "{outcome:?}"
    );
}

/// Attend qu'un conteneur de la campagne tourne.
fn wait_running(campaign: CampaignId) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let out = Command::new("docker")
            .args([
                "ps",
                "-q",
                "--filter",
                &format!("label=qmp.campaign={}", campaign.0),
            ])
            .output()
            .unwrap_or_else(|e| panic!("{e}"));
        if !out.stdout.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "etape jamais demarree");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_saturated_gateway_still_serves_kill_requests() {
    if !docker_ready() {
        return;
    }
    // Une seule opération simultanée : l'étape lente sature la passerelle.
    let env = std::sync::Arc::new(env_limited(true, 1));
    let campaign = CampaignId(Uuid::new_v4());
    let worker = {
        let env = env.clone();
        thread::spawn(move || run(&env, campaign, "slow", image()))
    };
    wait_running(campaign);
    let resolve = call(
        &env,
        GatewayOperation::GitSnapshot {
            source: env.source.clone(),
            commit_sha: env.sha.clone(),
        },
    );
    assert_eq!(error_code(&resolve), Some(GatewayErrorCode::Busy));
    let killed = call(
        &env,
        GatewayOperation::RunnerKill {
            campaign_id: campaign,
        },
    );
    assert!(
        matches!(
            killed,
            GatewayOutcome::Ok {
                result: GatewayResult::RunnerKilled { removed: 1 }
            }
        ),
        "{killed:?}"
    );
    let outcome = worker.join().unwrap_or_else(|_| panic!("fil"));
    assert!(
        matches!(&outcome, GatewayOutcome::Ok { result: GatewayResult::RunnerFinished { report } } if report.outcome == RunOutcome::Killed),
        "{outcome:?}"
    );
    // Libérée (dès que la connexion de l'étape est close), la passerelle sert de nouveau tout.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let snapshot = call(
            &env,
            GatewayOperation::GitSnapshot {
                source: env.source.clone(),
                commit_sha: env.sha.clone(),
            },
        );
        if matches!(snapshot, GatewayOutcome::Ok { .. }) {
            break;
        }
        assert_eq!(error_code(&snapshot), Some(GatewayErrorCode::Busy));
        assert!(Instant::now() < deadline, "passerelle toujours saturee");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn without_a_runner_container_operations_are_unavailable() {
    let env = env(false);
    assert_eq!(
        error_code(&run(&env, CampaignId(Uuid::new_v4()), "list", image())),
        Some(GatewayErrorCode::RunnerUnavailable)
    );
    assert_eq!(
        error_code(&call(&env, GatewayOperation::RunnerPull { image: image() })),
        Some(GatewayErrorCode::RunnerUnavailable)
    );
}

fn finished(outcome: GatewayOutcome) -> qmp_contracts::gateway::RunReport {
    match outcome {
        GatewayOutcome::Ok {
            result: GatewayResult::RunnerFinished { report },
        } => report,
        other => panic!("{other:?}"),
    }
}

/// T07 : dépendances préparées par composant, retrouvées par les étapes suivantes, libérées.
#[test]
fn prepared_dependencies_follow_the_component_and_are_released() {
    if !docker_ready() {
        return;
    }
    let env = env(true);
    let campaign = CampaignId(Uuid::new_v4());
    // Avant toute préparation : rien à restaurer.
    let r = finished(run_in(&env, campaign, "use", image(), "src"));
    assert!(r.stdout.ends_with("/work/repo/src\n"), "{r:?}");
    assert!(r.stdout.contains("No such file"), "{r:?}");
    let r = finished(run_in(&env, campaign, "prepare", image(), "src"));
    assert!(r.prepared_bytes.is_some_and(|b| b > 0), "{r:?}");
    let r = finished(run_in(&env, campaign, "use", image(), "src"));
    assert_eq!(r.stdout, "/work/repo/src\n/work/repo/src\n");
    // Autre composant, autre campagne : archive distincte, absente.
    for (c, root) in [(campaign, "."), (CampaignId(Uuid::new_v4()), "src")] {
        let r = finished(run_in(&env, c, "use", image(), root));
        assert!(r.stdout.contains("No such file"), "{root}: {r:?}");
    }
    // Même dossier, autre image (autre écosystème) : archive distincte, qui n'écrase pas la
    // première.
    if other_image_ready() {
        let r = finished(run_in(&env, campaign, "use", other_image(), "src"));
        assert!(r.stdout.contains("No such file"), "{r:?}");
        let r = finished(run_in(&env, campaign, "prepare", other_image(), "src"));
        assert!(r.prepared_bytes.is_some_and(|b| b > 0), "{r:?}");
        let r = finished(run_in(&env, campaign, "use", image(), "src"));
        assert_eq!(r.stdout, "/work/repo/src\n/work/repo/src\n");
    }
    // Composant absent ou fichier : refusé avant tout conteneur.
    for root in ["absent", "README.md"] {
        assert_eq!(
            error_code(&run_in(&env, campaign, "list", image(), root)),
            Some(GatewayErrorCode::InvalidRequest),
            "{root}"
        );
    }
    let release = |c| call(&env, GatewayOperation::RunnerRelease { campaign_id: c });
    assert_eq!(
        release(campaign),
        GatewayOutcome::Ok {
            result: GatewayResult::RunnerReleased { removed: true }
        }
    );
    let r = finished(run_in(&env, campaign, "use", image(), "src"));
    assert!(r.stdout.contains("No such file"), "{r:?}");
    assert_eq!(
        release(CampaignId(Uuid::new_v4())),
        GatewayOutcome::Ok {
            result: GatewayResult::RunnerReleased { removed: false }
        }
    );
}

#[test]
fn a_patch_replaces_files_of_the_copy_only() {
    if !docker_ready() {
        return;
    }
    let env = env(true);
    let campaign = CampaignId(Uuid::new_v4());
    let patch = vec![file("README.md", "corrige\n"), file("src/new.py", "n\n")];
    let tests = vec![file("src/tests/test_x.py", "t\n")];
    let outcome = run_patched(&env, campaign, "list", image(), ".", patch, tests);
    let GatewayOutcome::Ok {
        result: GatewayResult::RunnerFinished { report },
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        report.stdout,
        "./README.md\n./src/app.py\n./src/new.py\n./src/tests/test_x.py\ncorrige\n"
    );
    assert!(no_overlay_left(&env));
    let outcome = run(&env, campaign, "list", image());
    assert!(
        matches!(&outcome, GatewayOutcome::Ok { result: GatewayResult::RunnerFinished { report } }
            if report.stdout == "./README.md\n./src/app.py\nlisez-moi\n"),
        "{outcome:?}"
    );
}

#[test]
fn a_patch_never_replaces_a_directory_or_collides_with_added_tests() {
    if !docker_ready() {
        return;
    }
    let env = env(true);
    let campaign = CampaignId(Uuid::new_v4());
    for (patch, tests) in [
        // Un dossier n'est jamais remplacé.
        (vec![file("src", "x")], Vec::new()),
        // Sous un fichier.
        (vec![file("README.md/x.py", "x")], Vec::new()),
        // Même chemin dans le patch et les tests.
        (vec![file("src/t.py", "1")], vec![file("src/t.py", "2")]),
        // Imbriqués, malgré un chemin intermédiaire dans l'ordre de tri.
        (
            vec![file("a", "1"), file("a-x", "2")],
            vec![file("a/t.py", "3")],
        ),
        // Un test ajouté ne remplace jamais un fichier, même patché ailleurs.
        (vec![file("NEW.md", "1")], vec![file("src/app.py", "2")]),
    ] {
        let outcome = run_patched(&env, campaign, "list", image(), ".", patch.clone(), tests);
        assert_eq!(
            error_code(&outcome),
            Some(GatewayErrorCode::InvalidRequest),
            "{patch:?}"
        );
    }
    // Patch et tests ajoutés tiennent ensemble dans la limite.
    let part = "x".repeat(25 * 1024);
    let outcome = run_patched(
        &env,
        campaign,
        "list",
        image(),
        ".",
        vec![file("p.py", &part)],
        vec![file("t.py", &part)],
    );
    assert_eq!(error_code(&outcome), Some(GatewayErrorCode::InvalidRequest));
    assert!(no_overlay_left(&env));
}

/// Application arrêtée en pleine étape puis relancée : l'étape orpheline s'arrête avant la reprise.
#[test]
fn a_new_step_replaces_the_orphan_of_the_same_campaign_only() {
    if !docker_ready() {
        return;
    }
    let env = env(true);
    let campaign = CampaignId(Uuid::new_v4());
    let other = CampaignId(Uuid::new_v4());
    thread::scope(|scope| {
        let orphan = scope.spawn(|| run(&env, campaign, "slow", image()));
        let untouched = scope.spawn(|| run(&env, other, "slow", image()));
        wait_running(campaign);
        wait_running(other);
        let start = Instant::now();
        let report = finished(run(&env, campaign, "list", image()));
        assert_eq!(report.exit_code, Some(0), "{report:?}");
        assert!(start.elapsed() < Duration::from_secs(60));
        let orphan = orphan.join().unwrap_or_else(|_| panic!("fil"));
        assert_eq!(finished(orphan).outcome, RunOutcome::Killed);
        assert!(!untouched.is_finished());
        call(&env, GatewayOperation::RunnerKill { campaign_id: other });
        let untouched = untouched.join().unwrap_or_else(|_| panic!("fil"));
        assert_eq!(finished(untouched).outcome, RunOutcome::Killed);
    });
}
