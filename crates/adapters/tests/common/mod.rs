//! Outils communs aux tests de qualification des adaptateurs sur Docker réel.

#![allow(dead_code)]

use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use qmp_contracts::{
    api::CampaignId,
    gateway::{ResourceLimits, RunReport, StepId},
    plan::ComponentRoot,
};
use qmp_domain::ImageDigest;
use qmp_runner::{Job, Runner, RunnerConfig, Step};
use tempfile::TempDir;
use uuid::Uuid;

pub const LIMITS: ResourceLimits = ResourceLimits {
    cpu_millis: 2000,
    memory_mib: 1024,
    pids: 256,
    timeout_seconds: 900,
    scratch_mib: 1024,
};

pub fn digest(image: &str) -> ImageDigest {
    ImageDigest::try_from(image.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

/// Runner autorisant `image`, ou `None` (test ignoré, signalé) si Docker ou l'image manque ;
/// avec `QMP_REQUIRE_DOCKER=1` (CI), c'est un échec.
pub fn runner(image: &str) -> Option<Runner> {
    let required = std::env::var_os("QMP_REQUIRE_DOCKER").is_some_and(|v| v == "1");
    let available = Command::new("docker")
        .args(["image", "inspect", image])
        .output()
        .is_ok_and(|o| o.status.success());
    if !available {
        assert!(!required, "Docker ou l'image {image} indisponible");
        eprintln!("IGNORE : Docker ou l'image {image} indisponible");
        return None;
    }
    Some(
        Runner::new(RunnerConfig::new(BTreeSet::from([digest(image)])))
            .unwrap_or_else(|e| panic!("{e}")),
    )
}

/// Copie un dépôt synthétique comme un instantané scellé (dossiers 0555, fichiers 0444) ; un
/// fichier `.fixture` reprend son nom réel.
pub fn seal(fixture: &str, tmp: &Path) -> PathBuf {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap_or_else(|e| panic!("{e}"));
        for entry in fs::read_dir(from).unwrap_or_else(|e| panic!("{e}")) {
            let entry = entry.unwrap_or_else(|e| panic!("{e}"));
            let name = entry.file_name().to_string_lossy().into_owned();
            let target = to.join(name.strip_suffix(".fixture").unwrap_or(&name));
            if entry.path().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), &target).unwrap_or_else(|e| panic!("{e}"));
                fs::set_permissions(&target, fs::Permissions::from_mode(0o444))
                    .unwrap_or_else(|e| panic!("{e}"));
            }
        }
        fs::set_permissions(to, fs::Permissions::from_mode(0o555))
            .unwrap_or_else(|e| panic!("{e}"));
    }
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/qualification")
        .join(fixture);
    let tree = tmp.join("tree");
    copy(&from, &tree);
    tree
}

/// Dépôt synthétique scellé et étapes d'un adaptateur, pour une campagne.
pub struct Session<'a> {
    runner: &'a Runner,
    _tmp: TempDir,
    tree: PathBuf,
    archive: PathBuf,
    image: ImageDigest,
    campaign: CampaignId,
    root: ComponentRoot,
    steps: Vec<(StepId, Step)>,
}

impl<'a> Session<'a> {
    pub fn new(runner: &'a Runner, fixture: &str, image: &str, steps: Vec<(StepId, Step)>) -> Self {
        let tmp = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
        let tree = seal(fixture, tmp.path());
        let archive = tmp.path().join("deps.tar");
        Self {
            runner,
            _tmp: tmp,
            tree,
            archive,
            image: digest(image),
            campaign: CampaignId(Uuid::new_v4()),
            root: ComponentRoot::repository(),
            steps,
        }
    }

    pub fn run(&self, id: &str) -> RunReport {
        let step = self
            .steps
            .iter()
            .find(|(i, _)| i.as_str() == id)
            .map_or_else(|| panic!("{id}"), |(_, s)| s);
        self.runner
            .run(&Job {
                campaign: self.campaign,
                image: &self.image,
                source: &self.tree,
                component: &self.root,
                step,
                limits: LIMITS,
                deps_archive: Some(&self.archive),
                overlay: None,
                history: None,
            })
            .unwrap_or_else(|e| panic!("{id}: {e}"))
    }
}
