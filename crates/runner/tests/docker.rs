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
    thread::{self, ScopedJoinHandle},
    time::{Duration, Instant},
};

use qmp_contracts::{
    api::CampaignId,
    gateway::{ResourceLimits, RunOutcome, RunReport},
    plan::ComponentRoot,
};
use qmp_domain::ImageDigest;
use qmp_runner::{Deps, Job, Runner, RunnerConfig, RunnerError, Step};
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
        deps: Deps::None,
        history: false,
    }
}

fn root() -> ComponentRoot {
    ComponentRoot::repository()
}

fn job<'a>(
    campaign: CampaignId,
    image: &'a ImageDigest,
    tree: &'a Path,
    component: &'a ComponentRoot,
    step: &'a Step,
    limits: ResourceLimits,
) -> Job<'a> {
    Job {
        campaign,
        image,
        source: tree,
        component,
        step,
        limits,
        deps_archive: None,
        overlay: None,
        history: None,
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
    let (image, root) = (image(), root());
    let report = runner
        .run(&job(campaign, &image, tree, &root, step, limits))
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
fn supplementary_files_join_the_disposable_copy_only() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    let extra = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let overlay = extra.path().join("overlay");
    fs::create_dir_all(overlay.join("sub/new")).unwrap_or_else(|e| panic!("{e}"));
    fs::write(overlay.join("sub/new/t.txt"), "ajout\n").unwrap_or_else(|e| panic!("{e}"));
    for dir in [
        overlay.join("sub/new"),
        overlay.join("sub"),
        overlay.clone(),
    ] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|e| panic!("{e}"));
    }
    let campaign = CampaignId(Uuid::new_v4());
    let (image, root) = (image(), root());
    let step = shell("cat hello.txt sub/data.txt sub/new/t.txt && echo w > sub/new/t.txt");
    let mut with_overlay = job(campaign, &image, &tree, &root, &step, limits(30));
    with_overlay.overlay = Some(&overlay);
    let r = runner.run(&with_overlay).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        (r.exit_code, r.stdout.as_str()),
        (Some(0), "bonjour\nx\najout\n"),
        "{r:?}"
    );
    assert!(!tree.join("sub/new").exists(), "instantane intact");
    assert_eq!(
        fs::read_to_string(overlay.join("sub/new/t.txt")).unwrap_or_default(),
        "ajout\n"
    );
    assert_eq!(leftovers(campaign), "");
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
    // Allocation progressive (pas un seul bloc que l'hôte pourrait refuser d'emblée) : seule la
    // limite du conteneur l'arrête. Le processus tué est l'étape elle-même, puis son enfant.
    let steps = ["exec tail /dev/zero", "tail /dev/zero; exit 1"].map(shell);
    // Répété : le moteur perdait environ un signalement sur dix quand le conteneur finissait avec
    // le processus tué.
    let missed: Vec<_> = thread::scope(|s| {
        let workers: Vec<_> = (0..6)
            .map(|_| {
                s.spawn(|| {
                    let runs = steps.iter().cycle().take(4);
                    runs.map(|step| run(&runner, &tree, step, l))
                        .filter(|r| (r.outcome, r.exit_code) != (RunOutcome::OutOfMemory, None))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let joined = workers.into_iter().map(ScopedJoinHandle::join);
        joined
            .flat_map(|r| r.unwrap_or_else(|_| panic!("exécution interrompue")))
            .collect()
    });
    assert!(missed.is_empty(), "{} sur 24 : {missed:?}", missed.len());
}

/// L'amorce rend le code de l'étape tel quel ; un SIGKILL sans dépassement n'est pas une mémoire
/// dépassée.
#[test]
fn the_exit_code_is_the_one_of_the_step() {
    let Some(runner) = runner() else { return };
    let (_tmp, tree) = source();
    for (script, code) in [("exit 0", 0), ("exit 3", 3), ("kill -9 $$", 137)] {
        let r = run(&runner, &tree, &shell(script), limits(60));
        let expected = (RunOutcome::Exited, Some(code));
        assert_eq!((r.outcome, r.exit_code), expected, "{script} : {r:?}");
    }
    // Amorce en échec (composant absent) : l'étape n'est pas lancée.
    let absent = ComponentRoot::try_from("absent".to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let (campaign, image, step) = (CampaignId(Uuid::new_v4()), image(), shell("echo lancee"));
    let r = runner.run(&job(campaign, &image, &tree, &absent, &step, limits(60)));
    let r = r.unwrap_or_else(|e| panic!("{e}"));
    assert!(r.exit_code != Some(0) && r.stdout.is_empty(), "{r:?}");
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
            let (image, root, step) = (image(), root(), shell("sleep 120"));
            runner.run(&job(campaign, &image, &tree, &root, &step, limits(300)))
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
    let (root, step) = (root(), shell("true"));
    assert!(matches!(
        runner.run(&job(campaign, &other, &tree, &root, &step, limits(5))),
        Err(RunnerError::ImageNotAllowed)
    ));
    let absent = Runner::new(RunnerConfig::new(BTreeSet::from([other.clone()])))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        absent.run(&job(campaign, &other, &tree, &root, &step, limits(5))),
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

/// Archive des dépendances préparées : produite par une étape, restaurée par les suivantes.
#[test]
fn prepared_dependencies_are_archived_then_restored_in_the_component() {
    let Some(runner) = runner() else { return };
    let (tmp, tree) = source();
    let campaign = CampaignId(Uuid::new_v4());
    let (image, sub) = (
        image(),
        ComponentRoot::try_from("sub".to_owned()).unwrap_or_else(|e| panic!("{e}")),
    );
    let archive = tmp.path().join("deps.tar");
    let mut prepare = shell(
        "pwd >&2; mkdir /work/deps/lib && echo prepare > /work/deps/lib/x && tar -C /work/deps -cf - .",
    );
    prepare.deps = Deps::Produce;
    let mut with_archive = job(campaign, &image, &tree, &sub, &prepare, limits(30));
    with_archive.deps_archive = Some(&archive);
    let r = runner.run(&with_archive).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(r.stderr, "/work/repo/sub\n", "{r:?}");
    assert_eq!(r.stdout, "", "l'archive ne passe pas par le rapport");
    let size = fs::metadata(&archive).map(|m| m.len()).unwrap_or_default();
    assert!(size > 0 && r.prepared_bytes == Some(size), "{r:?}");
    let mut check = shell("cat /work/deps/lib/x data.txt; echo x > /work/deps/lib/x");
    check.deps = Deps::Consume;
    let mut with_archive = job(campaign, &image, &tree, &sub, &check, limits(30));
    with_archive.deps_archive = Some(&archive);
    let r = runner.run(&with_archive).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        (r.stdout.as_str(), r.exit_code),
        ("prepare\nx\n", Some(0)),
        "{r:?}"
    );
    assert_eq!(r.prepared_bytes, None);
    // Une étape qui consomme ne modifie pas l'archive de l'hôte.
    assert_eq!(fs::metadata(&archive).map(|m| m.len()).ok(), Some(size));
    assert_eq!(leftovers(campaign), "");
}

/// Une préparation refusée, en échec ou trop volumineuse ne laisse aucune archive, même si une
/// préparation antérieure avait réussi : les étapes suivantes ne retrouvent jamais un ancien
/// environnement.
#[test]
fn failed_or_oversized_preparation_leaves_no_archive() {
    let Some(runner) = runner() else { return };
    let (tmp, tree) = source();
    let campaign = CampaignId(Uuid::new_v4());
    let (image, root) = (image(), root());
    let archive = tmp.path().join("deps.tar");
    let prepare_with = |script: &str, image: &ImageDigest| {
        let mut prepare = shell(script);
        prepare.deps = Deps::Produce;
        let mut l = limits(60);
        l.scratch_mib = 16;
        let mut with_archive = job(campaign, image, &tree, &root, &prepare, l);
        with_archive.deps_archive = Some(&archive);
        runner.run(&with_archive)
    };
    let succeed = || {
        let r = prepare_with(
            "echo v1 > /work/deps/v && tar -C /work/deps -cf - .",
            &image,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(r.prepared_bytes.is_some() && archive.exists(), "{r:?}");
    };
    let residue = || {
        fs::read_dir(tmp.path())
            .unwrap_or_else(|e| panic!("{e}"))
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect::<Vec<_>>()
    };
    // Échec, puis 40 Mo sur la sortie pour un espace de travail de 16 Mio (marge de 16 Mio).
    for script in [
        "tar -C /work/deps -cf - . ; exit 3",
        "head -c 40000000 /dev/zero",
    ] {
        succeed();
        let r = prepare_with(script, &image).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.prepared_bytes, None, "{script}: {r:?}");
        assert!(!archive.exists(), "{script} : archive precedente conservee");
        assert_eq!(
            residue().len(),
            1,
            "fichier partiel residuel : {:?}",
            residue()
        );
    }
    // Préparation refusée avant tout conteneur (image non autorisée).
    succeed();
    let other = ImageDigest::try_from(format!("busybox@sha256:{}", "0".repeat(64)))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        prepare_with("true", &other),
        Err(RunnerError::ImageNotAllowed)
    ));
    assert!(!archive.exists(), "refus : archive precedente conservee");
    assert_eq!(leftovers(campaign), "");
}

#[test]
fn the_history_is_read_only_and_required_by_the_steps_that_ask_for_it() {
    let Some(runner) = runner() else {
        return;
    };
    let (_tmp, tree) = source();
    let (_hist_tmp, history) = source();
    let campaign = CampaignId(Uuid::new_v4());
    let (image, root) = (image(), root());
    let step = Step {
        history: true,
        ..shell("cat /history/hello.txt && touch /history/x 2>/dev/null && echo ECRIT; true")
    };
    // Demandé mais absent : refusé avant tout conteneur.
    let refused = runner.run(&job(campaign, &image, &tree, &root, &step, limits(30)));
    assert!(
        matches!(refused, Err(RunnerError::Internal(_))),
        "{refused:?}"
    );
    assert_eq!(leftovers(campaign), "");
    // Fourni : monté en lecture seule.
    let report = runner
        .run(&Job {
            history: Some(&history),
            ..job(campaign, &image, &tree, &root, &step, limits(30))
        })
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(report.stdout, "bonjour\n", "{report:?}");
    // Non demandé : jamais monté, même fourni.
    let plain = shell("test -e /history && echo PRESENT; true");
    let report = runner
        .run(&Job {
            history: Some(&history),
            ..job(campaign, &image, &tree, &root, &plain, limits(30))
        })
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(report.stdout, "", "{report:?}");
    assert_eq!(leftovers(campaign), "");
}
