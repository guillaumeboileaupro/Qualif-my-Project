//! Recette d'isolation (SECURITY.md, T06) avec un vrai moteur Docker.
//!
//! Image : `busybox:1.36` épinglée par digest, jamais téléchargée par ces tests. Sans Docker, les
//! tests s'arrêtent en le signalant ; avec `QMP_REQUIRE_DOCKER=1` (CI), l'absence de Docker ou de
//! l'image est un échec.

use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use qmp_contracts::{
    api::CampaignId,
    gateway::{ResourceLimits, RunOutcome, RunReport},
};
use qmp_domain::ImageDigest;
use qmp_runner::{Runner, RunnerConfig, RunnerError, Step};
use tempfile::TempDir;
use uuid::Uuid;

pub const IMAGE: &str =
    "busybox@sha256:b9598f8c98e24d0ad42c1742c32516772c3aa2151011ebaf639089bd18c605b8";

fn image() -> ImageDigest {
    ImageDigest::try_from(IMAGE.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

/// Runner sur le moteur local, ou `None` (test ignoré, signalé) si Docker est absent.
fn runner() -> Option<Runner> {
    let required = std::env::var_os("QMP_REQUIRE_DOCKER").is_some_and(|v| v == "1");
    let available = Command::new("docker")
        .args(["image", "inspect", IMAGE])
        .output()
        .is_ok_and(|o| o.status.success());
    if !available {
        assert!(!required, "Docker ou l'image {IMAGE} indisponible");
        eprintln!("IGNORE : Docker ou l'image de test indisponible");
        return None;
    }
    Some(
        Runner::new(RunnerConfig::new(BTreeSet::from([image()]))).unwrap_or_else(|e| panic!("{e}")),
    )
}

/// Arbre source scellé comme un instantané : dossiers 0555, fichiers 0444.
fn source() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let tree = tmp.path().join("tree");
    fs::create_dir_all(tree.join("sub")).unwrap_or_else(|e| panic!("{e}"));
    for (path, content) in [("hello.txt", "bonjour\n"), ("sub/data.txt", "x\n")] {
        let p = tree.join(path);
        fs::write(&p, content).unwrap_or_else(|e| panic!("{e}"));
        fs::set_permissions(&p, fs::Permissions::from_mode(0o444))
            .unwrap_or_else(|e| panic!("{e}"));
    }
    for dir in [tree.join("sub"), tree.clone()] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555))
            .unwrap_or_else(|e| panic!("{e}"));
    }
    (tmp, tree)
}

fn limits(timeout_seconds: u32) -> ResourceLimits {
    ResourceLimits {
        cpu_millis: 1000,
        memory_mib: 128,
        pids: 64,
        timeout_seconds,
        scratch_mib: 32,
    }
}

fn shell(script: &str) -> Step {
    Step {
        argv: vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()],
        network: false,
    }
}

fn leftovers(campaign: CampaignId) -> String {
    let out = Command::new("docker")
        .args([
            "ps",
            "--all",
            "--quiet",
            "--filter",
            &format!("label=qmp.campaign={}", campaign.0),
        ])
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Exécute un script et vérifie qu'aucun conteneur de la campagne ne subsiste.
fn run(runner: &Runner, tree: &Path, step: &Step, limits: ResourceLimits) -> RunReport {
    let campaign = CampaignId(Uuid::new_v4());
    let report = runner
        .run(campaign, &image(), tree, step, limits)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(leftovers(campaign), "", "conteneur residuel");
    report
}

#[test]
fn nominal_step_works_on_a_disposable_copy_and_leaves_the_source_intact() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let r = run(
        &runner,
        &tree,
        &shell("cat hello.txt sub/data.txt && echo modifie > hello.txt && cat hello.txt && pwd"),
        limits(30),
    );
    assert_eq!(
        (r.outcome, r.exit_code),
        (RunOutcome::Exited, Some(0)),
        "{r:?}"
    );
    assert_eq!(r.stdout, "bonjour\nx\nmodifie\n/work/repo\n");
    assert_eq!(
        fs::read_to_string(tree.join("hello.txt")).unwrap_or_default(),
        "bonjour\n"
    );
    assert!(!r.network);
}

#[test]
fn source_and_root_filesystem_are_read_only() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    for target in ["/src/hello.txt", "/etc/qmp", "/usr/bin/qmp"] {
        let r = run(
            &runner,
            &tree,
            &shell(&format!("echo x > {target}")),
            limits(30),
        );
        assert_eq!(r.outcome, RunOutcome::Exited);
        assert_ne!(r.exit_code, Some(0), "{target}");
        assert!(
            r.stderr.contains("Read-only file system"),
            "{target} : {}",
            r.stderr
        );
    }
}

#[test]
fn process_is_unprivileged_without_capabilities() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let r = run(
        &runner,
        &tree,
        &shell(
            "id -u; id -g; grep -E '^(CapPrm|CapEff|CapBnd|CapAmb|NoNewPrivs)' /proc/self/status",
        ),
        limits(30),
    );
    assert_eq!(
        r.stdout,
        "65534\n65534\nCapPrm:\t0000000000000000\nCapEff:\t0000000000000000\nCapBnd:\t0000000000000000\nCapAmb:\t0000000000000000\nNoNewPrivs:\t1\n",
        "{r:?}"
    );
}

#[test]
fn network_is_cut_except_for_preparation_steps() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let probe = "ls /sys/class/net; wget -q -T 3 -O /dev/null http://1.1.1.1/ && echo JOIGNABLE || echo INJOIGNABLE";
    let cut = run(&runner, &tree, &shell(probe), limits(30));
    assert_eq!(cut.stdout, "lo\nINJOIGNABLE\n", "{cut:?}");
    let mut prepare = shell("ls /sys/class/net");
    prepare.network = true;
    let open = run(&runner, &tree, &prepare, limits(30));
    assert!(open.network);
    assert!(
        open.stdout.lines().any(|l| l.starts_with("eth")),
        "{open:?}"
    );
}

#[test]
fn fork_bomb_is_bounded_by_the_pid_limit() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let mut l = limits(60);
    l.pids = 32;
    let r = run(
        &runner,
        &tree,
        &shell("i=0; while [ $i -lt 200 ]; do sleep 2 & i=$((i+1)); done; wait"),
        l,
    );
    assert!(r.stderr.contains("can't fork"), "{r:?}");
}

#[test]
fn memory_overrun_is_reported_as_out_of_memory() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let mut l = limits(60);
    l.memory_mib = 64;
    let r = run(
        &runner,
        &tree,
        &shell("dd if=/dev/zero of=/dev/null bs=256M count=1"),
        l,
    );
    assert_eq!(
        (r.outcome, r.exit_code),
        (RunOutcome::OutOfMemory, None),
        "{r:?}"
    );
}

#[test]
fn disposable_workspace_is_bounded() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let r = run(
        &runner,
        &tree,
        &shell("dd if=/dev/zero of=/work/big bs=1M count=64"),
        limits(60),
    );
    assert_ne!(r.exit_code, Some(0));
    assert!(r.stderr.contains("No space left on device"), "{r:?}");
}

#[test]
fn timeout_kills_the_container_through_the_engine() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let start = Instant::now();
    let r = run(&runner, &tree, &shell("echo debut; sleep 60"), limits(2));
    assert_eq!(
        (r.outcome, r.exit_code),
        (RunOutcome::TimedOut, None),
        "{r:?}"
    );
    assert_eq!(r.stdout, "debut\n");
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn kill_request_stops_a_running_step_and_removes_it() {
    let Some(runner) = runner() else { return };
    let runner = Arc::new(runner);
    let (_tmp, tree) = source();
    let campaign = CampaignId(Uuid::new_v4());
    let worker = {
        let runner = runner.clone();
        let tree = tree.clone();
        thread::spawn(move || {
            runner.run(campaign, &image(), &tree, &shell("sleep 120"), limits(300))
        })
    };
    // Attendre le démarrage du conteneur.
    let deadline = Instant::now() + Duration::from_secs(30);
    while leftovers(campaign).is_empty() {
        assert!(Instant::now() < deadline, "conteneur jamais demarre");
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(runner.kill_campaign(campaign).ok(), Some(1));
    let report = worker
        .join()
        .unwrap_or_else(|_| panic!("fil"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(report.outcome, RunOutcome::Killed, "{report:?}");
    assert_eq!(leftovers(campaign), "");
}

#[test]
fn outputs_are_bounded_and_redacted_and_host_env_is_not_inherited() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let r = run(
        &runner,
        &tree,
        // Jeton factice assemblé à l'exécution (détection de secrets de la CI).
        &shell(&format!(
            "echo GITHUB_TOKEN={}{}; env | sort; head -c 1048576 /dev/zero | tr '\\0' a >&2",
            "ghp_", "0123456789abcdefghijABCDEFGHIJ"
        )),
        limits(30),
    );
    assert!(!r.stdout.contains("ghp_0123456789"), "{}", r.stdout);
    assert!(r.stdout.contains("GITHUB_TOKEN=[EXPURGE]"));
    assert!(r.stdout.contains("HOME=/work"));
    let host_home = std::env::var("HOME").unwrap_or_default();
    assert!(host_home.is_empty() || !r.stdout.contains(&host_home));
    assert!(r.stderr_truncated);
    assert_eq!(r.stderr.len(), qmp_runner::MAX_OUTPUT_BYTES);
}

#[test]
fn unlisted_or_absent_images_are_refused() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let other = ImageDigest::try_from(format!("busybox@sha256:{}", "0".repeat(64)))
        .unwrap_or_else(|e| panic!("{e}"));
    let campaign = CampaignId(Uuid::new_v4());
    assert!(matches!(
        runner.run(campaign, &other, &tree, &shell("true"), limits(5)),
        Err(RunnerError::ImageNotAllowed)
    ));
    let absent = Runner::new(RunnerConfig::new(BTreeSet::from([other.clone()])))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        absent.run(campaign, &other, &tree, &shell("true"), limits(5)),
        Err(RunnerError::ImageUnavailable)
    ));
    assert_eq!(leftovers(campaign), "");
}

#[test]
fn image_environment_is_inventoried_by_name_only() {
    let Some(runner) = runner() else { return };
    let names = runner.env_names(&image()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(names, vec!["PATH".to_owned()]);
}
