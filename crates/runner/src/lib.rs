//! Exécuteur isolé (F07 ; T06), utilisé par la passerelle hôte `qmp-gateway`.
//!
//! - Conteneur durci à options fixes ([`args`]) : non-root, aucune capability,
//!   `no-new-privileges`, racine en lecture seule, réseau coupé (sauf étape de préparation),
//!   limites CPU, mémoire, PID, tmpfs bornés, image épinglée par digest et jamais téléchargée
//!   implicitement.
//! - Source : arbre de l'instantané monté en lecture seule, copié dans un espace jetable.
//! - Délai : le conteneur est tué par le moteur (`docker kill`), pas seulement le client.
//! - Diagnostic : `docker inspect` distingue fin normale, délai, mémoire dépassée et arrêt demandé.
//! - Nettoyage : `docker rm -f` après chaque étape, quelle qu'en soit l'issue, puis vérification
//!   qu'aucun conteneur de l'étape ne subsiste.
//! - Sorties : bornées puis expurgées ([`redact`]).
//! - Dépendances préparées (T07) : l'étape de préparation écrit sur sa sortie standard une archive
//!   de `/work/deps`, conservée sur l'hôte dans une taille bornée et jamais extraite sur l'hôte ;
//!   les étapes suivantes la reçoivent en lecture seule et la restaurent dans leur tmpfs.

pub mod args;
pub use qmp_domain::redact;

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use qmp_contracts::{
    api::CampaignId,
    gateway::{ResourceLimits, RunOutcome, RunReport, StepId},
    plan::ComponentRoot,
};
use qmp_domain::ImageDigest;

use crate::args::{CAMPAIGN_LABEL, ContainerSpec, MANAGED_LABEL};

/// Octets conservés par flux de sortie (avant expurgation, plus une marge).
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const CAPTURE_MARGIN: usize = 16 * 1024;
/// Délai des commandes d'administration Docker (`inspect`, `kill`, `rm`, `ps`).
const ADMIN_TIMEOUT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(50);
/// Attente maximale de l'indicateur `OOMKilled` après une fin par SIGKILL.
const OOM_SETTLE: Duration = Duration::from_secs(3);

/// Vérifie les chemins à monter ; rend l'historique à monter, exigé par une étape
/// [`Step::history`] et ignoré pour les autres.
fn mountable<'a>(job: &Job<'a>) -> Result<Option<&'a Path>, RunnerError> {
    if !args::mountable(job.source) || !job.source.is_dir() {
        return Err(RunnerError::Internal("source non montable".to_owned()));
    }
    if job.deps_archive.is_some_and(|a| !args::mountable(a)) {
        return Err(RunnerError::Internal("archive non montable".to_owned()));
    }
    if job
        .overlay
        .is_some_and(|o| !args::mountable(o) || !o.is_dir())
    {
        return Err(RunnerError::Internal("complement non montable".to_owned()));
    }
    if !job.step.history {
        return Ok(None);
    }
    match job.history {
        Some(h) if args::mountable(h) && h.is_dir() => Ok(Some(h)),
        _ => Err(RunnerError::Internal("historique non montable".to_owned())),
    }
}

/// Étape du registre figé : la commande exécutée dans le conteneur et son accès réseau.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub argv: Vec<String>,
    /// Étape de préparation (téléchargements approuvés) : réseau ouvert.
    pub network: bool,
    pub deps: Deps,
    /// Reçoit l'historique Git du commit qualifié, en lecture seule ([`args::HISTORY_MOUNT`]).
    pub history: bool,
}

/// Rôle d'une étape vis-à-vis des dépendances préparées.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deps {
    /// Aucune dépendance préparée.
    None,
    /// Prépare : la sortie standard est l'archive tar de `/work/deps`, conservée si l'étape
    /// réussit et ne dépasse pas la taille de l'espace de travail.
    Produce,
    /// Utilise l'archive préparée, si elle existe, restaurée dans `/work/deps`.
    Consume,
}

/// Exécution demandée.
#[derive(Debug, Clone, Copy)]
pub struct Job<'a> {
    pub campaign: CampaignId,
    pub image: &'a ImageDigest,
    /// Arbre de l'instantané sur l'hôte.
    pub source: &'a Path,
    pub component: &'a ComponentRoot,
    pub step: &'a Step,
    pub limits: ResourceLimits,
    /// Archive des dépendances : destination ([`Deps::Produce`]) ou origine ([`Deps::Consume`]).
    pub deps_archive: Option<&'a Path>,
    /// Dossier des fichiers complémentaires sur l'hôte, copiés sur la copie de travail.
    pub overlay: Option<&'a Path>,
    /// Historique Git (dépôt nu) sur l'hôte : exigé par une étape [`Step::history`], ignoré
    /// par les autres.
    pub history: Option<&'a Path>,
}

/// Registre figé des étapes. Construit par le code (adaptateurs T07-T09), jamais par une requête.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepRegistry(BTreeMap<String, Step>);

impl StepRegistry {
    /// Registre V1 : vide tant que les adaptateurs (T07-T09) n'y ont pas inscrit leurs étapes.
    #[must_use]
    pub fn v1() -> Self {
        Self::default()
    }

    /// Ajoute une étape (code uniquement).
    #[must_use]
    pub fn with(mut self, id: &StepId, step: Step) -> Self {
        self.0.insert(id.as_str().to_owned(), step);
        self
    }

    #[must_use]
    pub fn get(&self, id: &StepId) -> Option<&Step> {
        self.0.get(id.as_str())
    }
}

/// Configuration du runner (côté hôte).
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    /// Binaire du client Docker.
    pub docker: PathBuf,
    /// Images autorisées, par digest.
    pub allowed_images: BTreeSet<ImageDigest>,
    /// Plafonds appliqués à toute demande.
    pub caps: ResourceLimits,
    /// Délai maximal d'un téléchargement d'image.
    pub pull_timeout: Duration,
}

impl RunnerConfig {
    /// Plafonds par défaut.
    pub const DEFAULT_CAPS: ResourceLimits = ResourceLimits {
        cpu_millis: 4000,
        memory_mib: 8192,
        pids: 1024,
        timeout_seconds: 3600,
        scratch_mib: 8192,
    };

    #[must_use]
    pub fn new(allowed_images: BTreeSet<ImageDigest>) -> Self {
        Self {
            docker: PathBuf::from("docker"),
            allowed_images,
            caps: Self::DEFAULT_CAPS,
            pull_timeout: Duration::from_mins(30),
        }
    }
}

/// Erreurs du runner. Les messages ne contiennent ni sortie brute ni chemin hôte.
#[derive(Debug, thiserror::Error)]
pub enum RunnerError {
    #[error("image hors de la liste autorisee")]
    ImageNotAllowed,
    #[error("image absente localement")]
    ImageUnavailable,
    #[error("moteur Docker injoignable")]
    Unavailable,
    #[error("delai depasse")]
    Timeout,
    #[error("erreur interne du runner")]
    Internal(String),
}

impl From<std::io::Error> for RunnerError {
    fn from(e: std::io::Error) -> Self {
        Self::Internal(e.to_string())
    }
}

/// Exécuteur. Partageable entre fils : un arrêt de campagne peut interrompre une étape en cours.
#[derive(Debug)]
pub struct Runner {
    cfg: RunnerConfig,
    /// Conteneurs arrêtés sur demande (`kill_campaign`), pour qualifier leur issue.
    killed: Mutex<BTreeSet<String>>,
}

/// Issue brute d'un conteneur.
struct Executed {
    outcome: RunOutcome,
    exit_code: Option<i32>,
    stdout: (String, bool),
    stderr: (String, bool),
    /// Préparation : octets d'archive écrits, et échec (taille dépassée, écriture).
    archive_bytes: u64,
    archive_failed: bool,
}

/// Plafonne chaque limite demandée.
#[must_use]
pub fn clamp(requested: ResourceLimits, caps: ResourceLimits) -> ResourceLimits {
    ResourceLimits {
        cpu_millis: requested.cpu_millis.min(caps.cpu_millis),
        memory_mib: requested.memory_mib.min(caps.memory_mib),
        pids: requested.pids.min(caps.pids),
        timeout_seconds: requested.timeout_seconds.min(caps.timeout_seconds),
        scratch_mib: requested.scratch_mib.min(caps.scratch_mib),
    }
}

/// Lit un flux en conservant au plus `keep` octets, puis vide le reste sans le garder.
fn capture(
    mut stream: impl Read + Send + 'static,
    keep: usize,
) -> thread::JoinHandle<(Vec<u8>, bool)> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0_u8; 8192];
        let mut overflow = false;
        loop {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = keep.saturating_sub(kept.len());
                    kept.extend_from_slice(&buf[..n.min(room)]);
                    overflow |= n > room;
                }
            }
        }
        (kept, overflow)
    })
}

/// Écrit un flux dans un fichier jusqu'à `max` octets ; au-delà, vide le reste sans l'écrire.
fn capture_to_file(
    mut stream: impl Read + Send + 'static,
    mut file: File,
    max: u64,
) -> thread::JoinHandle<(u64, bool)> {
    thread::spawn(move || {
        let mut written = 0_u64;
        let mut buf = vec![0_u8; 65536];
        let mut failed = false;
        loop {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let len = n as u64;
                    if failed || written + len > max {
                        failed = true;
                        continue;
                    }
                    if file.write_all(&buf[..n]).is_err() {
                        failed = true;
                        continue;
                    }
                    written += len;
                }
            }
        }
        failed |= file.sync_all().is_err();
        (written, failed)
    })
}

/// Marge de l'archive au-delà de l'espace de travail (en-têtes tar).
const ARCHIVE_MARGIN: u64 = 16 << 20;

/// Attend la fin d'un processus jusqu'à `deadline` ; au-delà, le tue, l'attend et renvoie `None`.
fn wait_until(
    child: &mut Child,
    deadline: Instant,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(POLL);
    }
}

/// Sortie bornée, expurgée puis tronquée à [`MAX_OUTPUT_BYTES`].
fn finish_output(raw: &[u8], overflow: bool) -> (String, bool) {
    let text = String::from_utf8_lossy(raw);
    let clean = redact::redact(&text);
    let (cut, truncated) = redact::truncate(&clean, MAX_OUTPUT_BYTES);
    (cut.to_owned(), truncated || overflow)
}

impl Runner {
    /// # Errors
    /// [`RunnerError::Unavailable`] si le moteur Docker ne répond pas.
    pub fn new(cfg: RunnerConfig) -> Result<Self, RunnerError> {
        let runner = Self {
            cfg,
            killed: Mutex::new(BTreeSet::new()),
        };
        let out = runner.admin(&["version", "--format", "{{.Server.Version}}"])?;
        if !out.status.success() {
            return Err(RunnerError::Unavailable);
        }
        Ok(runner)
    }

    #[must_use]
    pub const fn config(&self) -> &RunnerConfig {
        &self.cfg
    }

    /// Client Docker avec un environnement réduit (aucun secret de l'hôte transmis).
    fn docker<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = Command::new(&self.cfg.docker);
        cmd.args(args).env_clear().env("LC_ALL", "C");
        for key in [
            "PATH",
            "HOME",
            "DOCKER_HOST",
            "DOCKER_CONFIG",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd.stdin(Stdio::null());
        cmd
    }

    /// Commande d'administration bornée dans le temps.
    fn admin(&self, args: &[&str]) -> Result<Output, RunnerError> {
        let mut child = self
            .docker(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| RunnerError::Unavailable)?;
        let out = capture(
            child.stdout.take().ok_or(RunnerError::Unavailable)?,
            1 << 20,
        );
        let err = capture(
            child.stderr.take().ok_or(RunnerError::Unavailable)?,
            1 << 16,
        );
        let status = wait_until(&mut child, Instant::now() + ADMIN_TIMEOUT)?
            .ok_or(RunnerError::Unavailable)?;
        Ok(Output {
            status,
            stdout: out.join().map(|(b, _)| b).unwrap_or_default(),
            stderr: err.join().map(|(b, _)| b).unwrap_or_default(),
        })
    }

    fn check_image(&self, image: &ImageDigest) -> Result<(), RunnerError> {
        if !self.cfg.allowed_images.contains(image) {
            return Err(RunnerError::ImageNotAllowed);
        }
        Ok(())
    }

    fn image_present(&self, image: &ImageDigest) -> Result<bool, RunnerError> {
        Ok(self
            .admin(&["image", "inspect", "--format", "{{.Id}}", image.as_str()])?
            .status
            .success())
    }

    /// Télécharge une image autorisée et renvoie les noms des variables d'environnement qu'elle
    /// définit (inventaire T01 ; les valeurs ne sont pas transmises).
    ///
    /// # Errors
    /// Image non autorisée, téléchargement impossible, moteur injoignable.
    pub fn pull(&self, image: &ImageDigest) -> Result<Vec<String>, RunnerError> {
        self.check_image(image)?;
        if !self.image_present(image)? {
            let mut child = self
                .docker(["pull", "--quiet", image.as_str()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| RunnerError::Unavailable)?;
            // Un téléchargement bloqué ne doit pas occuper la passerelle indéfiniment.
            match wait_until(&mut child, Instant::now() + self.cfg.pull_timeout)? {
                Some(status) if status.success() => {}
                Some(_) => return Err(RunnerError::ImageUnavailable),
                None => return Err(RunnerError::Timeout),
            }
        }
        self.env_names(image)
    }

    /// Noms des variables `ENV` d'une image.
    ///
    /// # Errors
    /// Image absente ou moteur injoignable.
    pub fn env_names(&self, image: &ImageDigest) -> Result<Vec<String>, RunnerError> {
        let out = self.admin(&[
            "image",
            "inspect",
            "--format",
            "{{json .Config.Env}}",
            image.as_str(),
        ])?;
        if !out.status.success() {
            return Err(RunnerError::ImageUnavailable);
        }
        let env: Option<Vec<String>> = serde_json::from_slice(&out.stdout)
            .map_err(|e| RunnerError::Internal(e.to_string()))?;
        let mut names: Vec<String> = env
            .unwrap_or_default()
            .iter()
            .map(|kv| {
                kv.split_once('=')
                    .map_or(kv.as_str(), |(k, _)| k)
                    .to_owned()
            })
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// Exécute une étape jusqu'à sa fin et nettoie son conteneur. Une étape de préparation
    /// invalide d'abord l'archive existante : réussie, elle la remplace ; refusée ou échouée,
    /// elle n'en laisse aucune (jamais d'environnement d'une préparation antérieure).
    ///
    /// # Errors
    /// Image non autorisée ou absente, source non montable, moteur injoignable.
    pub fn run(&self, job: &Job<'_>) -> Result<RunReport, RunnerError> {
        let step = job.step;
        if let (Deps::Produce, Some(dest)) = (step.deps, job.deps_archive) {
            match fs::remove_file(dest) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.check_image(job.image)?;
        let history = mountable(job)?;
        if !self.image_present(job.image)? {
            return Err(RunnerError::ImageUnavailable);
        }
        let limits = clamp(job.limits, self.cfg.caps);
        let name = format!(
            "qmp-{}-{}",
            job.campaign.0.simple(),
            uuid::Uuid::new_v4().simple()
        );
        // Préparation : archive écrite à côté de sa destination puis renommée si l'étape réussit.
        let produce = match (step.deps, job.deps_archive) {
            (Deps::Produce, Some(dest)) => {
                Some((dest, dest.with_extension(format!("part-{name}"))))
            }
            (Deps::Produce, None) => {
                return Err(RunnerError::Internal(
                    "archive de preparation absente".to_owned(),
                ));
            }
            _ => None,
        };
        let mounted = match step.deps {
            Deps::Consume => job.deps_archive.filter(|a| a.is_file()),
            Deps::None | Deps::Produce => None,
        };
        let spec = ContainerSpec {
            name: &name,
            campaign: job.campaign,
            image: job.image,
            source: job.source,
            component: job.component.as_str(),
            deps_archive: mounted,
            overlay: job.overlay,
            history,
            argv: &step.argv,
            network: step.network,
            limits,
        };
        let sink = match &produce {
            Some((_, part)) => Some((
                File::create(part)?,
                u64::from(limits.scratch_mib) * (1 << 20) + ARCHIVE_MARGIN,
            )),
            None => None,
        };
        let started = Instant::now();
        let result = self.execute(&spec, sink);
        // Nettoyage quelle que soit l'issue, puis vérification.
        let cleaned = self.remove(&name);
        self.killed
            .lock()
            .map_err(|_| RunnerError::Internal("verrou".to_owned()))?
            .remove(&name);
        let finished = result.and_then(|r| cleaned.map(|()| r));
        let prepared_bytes = match (&produce, &finished) {
            (Some((dest, part)), Ok(r))
                if r.outcome == RunOutcome::Exited
                    && r.exit_code == Some(0)
                    && !r.archive_failed =>
            {
                fs::rename(part, dest)?;
                Some(r.archive_bytes)
            }
            (Some((_, part)), _) => {
                let _ = fs::remove_file(part);
                None
            }
            (None, _) => None,
        };
        let r = finished?;
        Ok(RunReport {
            outcome: r.outcome,
            exit_code: r.exit_code,
            stdout: r.stdout.0,
            stderr: r.stderr.0,
            stdout_truncated: r.stdout.1,
            stderr_truncated: r.stderr.1,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            limits,
            network: step.network,
            prepared_bytes,
        })
    }

    fn execute(
        &self,
        spec: &ContainerSpec<'_>,
        archive: Option<(File, u64)>,
    ) -> Result<Executed, RunnerError> {
        let mut child: Child = self
            .docker(args::run_args(spec))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| RunnerError::Unavailable)?;
        let keep = MAX_OUTPUT_BYTES + CAPTURE_MARGIN;
        let stdout = child.stdout.take().ok_or(RunnerError::Unavailable)?;
        let out = match archive {
            Some((file, max)) => Err(capture_to_file(stdout, file, max)),
            None => Ok(capture(stdout, keep)),
        };
        let err = capture(child.stderr.take().ok_or(RunnerError::Unavailable)?, keep);
        let deadline = Instant::now() + Duration::from_secs(u64::from(spec.limits.timeout_seconds));
        let mut timed_out = false;
        let mut grace: Option<Instant> = None;
        loop {
            if child.try_wait()?.is_some() {
                break;
            }
            let now = Instant::now();
            if !timed_out && now >= deadline {
                // Le client seul ne suffit pas : le conteneur est arrêté par le moteur (T01).
                timed_out = true;
                let _ = self.admin(&["kill", spec.name]);
                grace = Some(now + ADMIN_TIMEOUT);
            }
            if grace.is_some_and(|g| now >= g) {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            thread::sleep(POLL);
        }
        let (stdout, (archive_bytes, archive_failed)) = match out {
            Ok(text) => {
                let (raw, over) = text.join().unwrap_or_default();
                (finish_output(&raw, over), (0, false))
            }
            Err(file) => ((String::new(), false), file.join().unwrap_or((0, true))),
        };
        let (raw_err, over_err) = err.join().unwrap_or_default();
        let killed = self
            .killed
            .lock()
            .map_err(|_| RunnerError::Internal("verrou".to_owned()))?
            .contains(spec.name);
        // Un arrêt demandé peut avoir déjà supprimé le conteneur : pas d'inspection alors.
        let (outcome, exit_code) = if killed {
            (RunOutcome::Killed, None)
        } else {
            let (mut oom, exit_code) = self.state(spec.name)?;
            // SIGKILL (137) sans délai ni arrêt demandé : l'événement OOM du moteur peut arriver
            // après celui de la sortie. Relire l'état un court instant avant de conclure.
            if !timed_out && !oom && exit_code == Some(137) {
                let settle = Instant::now() + OOM_SETTLE;
                while !oom && Instant::now() < settle {
                    thread::sleep(Duration::from_millis(100));
                    oom = self.state(spec.name)?.0;
                }
            }
            let outcome = if timed_out {
                RunOutcome::TimedOut
            } else if oom {
                RunOutcome::OutOfMemory
            } else {
                RunOutcome::Exited
            };
            (outcome, exit_code)
        };
        let exit_code = (outcome == RunOutcome::Exited)
            .then_some(exit_code)
            .flatten();
        Ok(Executed {
            outcome,
            exit_code,
            stdout,
            stderr: finish_output(&raw_err, over_err),
            archive_bytes,
            archive_failed,
        })
    }

    /// Indicateur `OOMKilled` et code de sortie d'un conteneur terminé.
    fn state(&self, name: &str) -> Result<(bool, Option<i32>), RunnerError> {
        let state = self.admin(&[
            "inspect",
            "--format",
            "{{.State.OOMKilled}} {{.State.ExitCode}}",
            name,
        ])?;
        if !state.status.success() {
            // Conteneur jamais créé : échec du moteur (pas une issue de l'étape).
            return Err(RunnerError::Internal(
                "conteneur non cree par le moteur".to_owned(),
            ));
        }
        let text = String::from_utf8_lossy(&state.stdout);
        let mut fields = text.split_whitespace();
        let oom = fields.next() == Some("true");
        Ok((oom, fields.next().and_then(|c| c.parse().ok())))
    }

    /// Supprime un conteneur et vérifie qu'il n'existe plus. Une suppression concurrente (arrêt
    /// de campagne) peut être en cours : la vérification attend, dans une limite de temps.
    fn remove(&self, name: &str) -> Result<(), RunnerError> {
        let _ = self.admin(&["rm", "--force", "--volumes", name])?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let left = self.admin(&[
                "ps",
                "--all",
                "--quiet",
                "--filter",
                &format!("name=^/{name}$"),
            ])?;
            if !left.stdout.iter().any(|b| !b.is_ascii_whitespace()) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(RunnerError::Internal("conteneur residuel".to_owned()));
            }
            thread::sleep(Duration::from_millis(200));
            let _ = self.admin(&["rm", "--force", "--volumes", name])?;
        }
    }

    /// Noms des conteneurs portant une étiquette.
    fn containers_with(&self, label: &str) -> Result<Vec<String>, RunnerError> {
        let out = self.admin(&[
            "ps",
            "--all",
            "--filter",
            &format!("label={label}"),
            "--format",
            "{{.Names}}",
        ])?;
        if !out.status.success() {
            return Err(RunnerError::Unavailable);
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Arrête et supprime les conteneurs d'une campagne ; renvoie leur nombre.
    ///
    /// # Errors
    /// Moteur injoignable ou conteneur impossible à supprimer.
    pub fn kill_campaign(&self, campaign: CampaignId) -> Result<u32, RunnerError> {
        let names = self.containers_with(&format!("{CAMPAIGN_LABEL}={}", campaign.0))?;
        {
            let mut killed = self
                .killed
                .lock()
                .map_err(|_| RunnerError::Internal("verrou".to_owned()))?;
            killed.extend(names.iter().cloned());
        }
        for name in &names {
            let _ = self.admin(&["kill", name])?;
            self.remove(name)?;
        }
        Ok(u32::try_from(names.len()).unwrap_or(u32::MAX))
    }

    /// Supprime tous les conteneurs laissés par un arrêt brutal de la passerelle.
    ///
    /// # Errors
    /// Moteur injoignable ou conteneur impossible à supprimer.
    pub fn sweep(&self) -> Result<u32, RunnerError> {
        let names = self.containers_with(&format!("{MANAGED_LABEL}=1"))?;
        for name in &names {
            self.remove(name)?;
        }
        Ok(u32::try_from(names.len()).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stalled_process_is_killed_and_reaped_at_the_deadline() {
        let mut child = Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap_or_else(|e| panic!("{e}"));
        let start = Instant::now();
        let status = wait_until(&mut child, Instant::now() + Duration::from_millis(200))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(status.is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        // Processus récolté : plus rien à attendre.
        assert!(child.try_wait().unwrap_or_else(|e| panic!("{e}")).is_some());
    }

    #[test]
    fn requested_limits_are_capped_never_raised() {
        let caps = RunnerConfig::DEFAULT_CAPS;
        let huge = ResourceLimits {
            cpu_millis: 8000,
            memory_mib: 16384,
            pids: 4096,
            timeout_seconds: 21600,
            scratch_mib: 16384,
        };
        assert_eq!(clamp(huge, caps), caps);
        let small = ResourceLimits {
            cpu_millis: 100,
            memory_mib: 64,
            pids: 16,
            timeout_seconds: 1,
            scratch_mib: 16,
        };
        assert_eq!(clamp(small, caps), small);
    }

    #[test]
    fn outputs_are_redacted_then_bounded() {
        let (text, truncated) = finish_output(b"TOKEN=abc ghp_0123456789abcdefghijABCD", false);
        assert_eq!(text, "TOKEN=[EXPURGE] [EXPURGE]");
        assert!(!truncated);
        let big = vec![b'a'; MAX_OUTPUT_BYTES + 10];
        let (text, truncated) = finish_output(&big, false);
        assert_eq!(text.len(), MAX_OUTPUT_BYTES);
        assert!(truncated);
        assert!(finish_output(b"x", true).1, "debordement signale");
    }
}
