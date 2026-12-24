//! Opérations Git typées de la passerelle (T04.02 à T04.04, docs T01 §3-4).
//!
//! - Dépôt GitHub : miroir nu sous `mirrors/<owner>/<repo>.git`, mis à jour par `git fetch` avec les
//!   identifiants de l'hôte (agent SSH, assistant `gh`). Dépôt local : chemin canonique
//!   obligatoirement sous une racine autorisée, `.git` réel (pas de fichier `gitdir:`).
//! - Résolution : `rev-parse --verify <ref>^{commit}` ; la ref est validée par `GitRef` (aucune
//!   option possible).
//! - Instantané : `ls-tree -r -z` puis `cat-file --batch`, qui lisent les objets bruts. `git archive`
//!   est écarté : il applique les filtres d'attributs, que la configuration d'un dépôt local hostile
//!   peut associer à des commandes. Liens symboliques, sous-modules et chemins dangereux sont exclus
//!   et listés ; fichiers en lecture seule ; manifeste avec le SHA-256 de chaque fichier.

use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use qmp_contracts::{
    api::ProjectSource,
    gateway::{
        ArtifactRef, GatewayErrorCode, RejectReason, RejectedEntry, SnapshotFile, SnapshotManifest,
    },
};
use qmp_domain::{CommitSha, GitRef, RelativeDocPath, RepoSlug};
use sha2::{Digest, Sha256};

use crate::process::{self, RunError, Running};

/// Ref du commit qualifié dans un historique, hors des espaces de noms du dépôt source.
pub const QUALIFIED_REF: &str = "refs/qmp/qualified";

/// Configuration des opérations Git.
#[derive(Debug, Clone)]
pub struct GitConfig {
    /// Exécutable Git.
    pub git: PathBuf,
    /// Base des URL des dépôts GitHub (`https://github.com` ; `file://...` pour les tests).
    pub github_base: String,
    /// Racines sous lesquelles un dépôt local est accepté.
    pub local_roots: Vec<PathBuf>,
    /// Dossier de travail de la passerelle (miroirs et instantanés), créé en 0700.
    pub data_dir: PathBuf,
    /// `gh`, pour l'identifiant numérique GitHub ; absent : identifiant non résolu.
    pub gh: Option<PathBuf>,
    pub timeout: Duration,
    pub max_files: usize,
    pub max_total_bytes: u64,
}

impl GitConfig {
    #[must_use]
    pub fn new(data_dir: PathBuf, local_roots: Vec<PathBuf>) -> Self {
        Self {
            git: PathBuf::from("git"),
            github_base: "https://github.com".to_owned(),
            local_roots,
            data_dir,
            gh: None,
            timeout: Duration::from_secs(600),
            max_files: 100_000,
            max_total_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

/// Échec d'une opération Git. Les messages sont fixes : ni chemin hôte, ni sortie de Git.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("dossier local hors des racines autorisees")]
    PathNotAllowed,
    #[error("depot introuvable ou inaccessible")]
    RepoUnavailable,
    #[error("reference introuvable")]
    RefNotFound,
    #[error("instantane trop volumineux")]
    TooLarge,
    #[error("delai depasse")]
    Timeout,
    #[error("erreur interne de la passerelle")]
    Internal(String),
}

impl GitError {
    #[must_use]
    pub const fn code(&self) -> GatewayErrorCode {
        match self {
            Self::PathNotAllowed => GatewayErrorCode::PathNotAllowed,
            Self::RepoUnavailable => GatewayErrorCode::RepoUnavailable,
            Self::RefNotFound => GatewayErrorCode::RefNotFound,
            Self::TooLarge => GatewayErrorCode::SnapshotTooLarge,
            Self::Timeout => GatewayErrorCode::Timeout,
            Self::Internal(_) => GatewayErrorCode::Internal,
        }
    }
}

impl From<std::io::Error> for GitError {
    fn from(e: std::io::Error) -> Self {
        Self::Internal(e.to_string())
    }
}

impl From<RunError> for GitError {
    fn from(e: RunError) -> Self {
        match e {
            RunError::Timeout => Self::Timeout,
            RunError::TooLarge => Self::TooLarge,
            RunError::Spawn(e) | RunError::Io(e) => Self::Internal(e.to_string()),
        }
    }
}

/// Dépôt sur lequel lancer Git : `--git-dir` explicite, jamais de découverte vers les parents.
struct Repo {
    git_dir: PathBuf,
    /// Dépôt fourni par l'utilisateur : aucune opération réseau n'y est jamais permise.
    local: bool,
}

pub(crate) fn create_private_dir(path: &Path) -> Result<(), GitError> {
    fs::create_dir_all(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Rend un arbre à nouveau modifiable puis le supprime (instantané interrompu).
pub(crate) fn remove_tree(path: &Path) -> Result<(), GitError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if meta.is_dir() {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(path)? {
            remove_tree(&entry?.path())?;
        }
        fs::remove_dir(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Valide un chemin de l'arbre Git : chemin relatif normalisé, sans composant `.git`.
fn safe_path(raw: &[u8]) -> Option<RelativeDocPath> {
    let s = std::str::from_utf8(raw).ok()?;
    if s.split('/').any(|c| c.eq_ignore_ascii_case(".git")) {
        return None;
    }
    RelativeDocPath::try_from(s.to_owned()).ok()
}

/// Opérations Git de la passerelle.
#[derive(Debug)]
pub struct GitOps {
    cfg: GitConfig,
    roots: Vec<PathBuf>,
}

impl GitOps {
    /// Prépare les dossiers et supprime les instantanés interrompus.
    ///
    /// # Errors
    /// Dossier de données non créable ou racine locale inexistante.
    pub fn new(cfg: GitConfig) -> Result<Self, GitError> {
        create_private_dir(&cfg.data_dir)?;
        create_private_dir(&cfg.data_dir.join("mirrors"))?;
        for cache in ["snapshots", "history"] {
            let dir = cfg.data_dir.join(cache);
            create_private_dir(&dir)?;
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                if entry.file_name().to_string_lossy().starts_with(".tmp-") {
                    remove_tree(&entry.path())?;
                }
            }
        }
        let roots = cfg
            .local_roots
            .iter()
            .map(fs::canonicalize)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { cfg, roots })
    }

    /// Dossier de données de la passerelle.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.cfg.data_dir
    }

    /// Dossier d'instantané d'un SHA (contenu sous `tree/`, manifeste `manifest.json`).
    #[must_use]
    pub fn snapshot_dir(&self, sha: &CommitSha) -> PathBuf {
        self.cfg.data_dir.join("snapshots").join(sha.as_str())
    }

    /// Commande Git sur un dépôt :
    /// - `--no-replace-objects` : les `refs/replace` d'un dépôt ne substituent jamais un autre
    ///   contenu à celui du SHA demandé ;
    /// - dépôt local : `protocol.allow=never` interdit tout transport, donc toute récupération
    ///   implicite (clone partiel « promisor ») et toute commande de transport du dépôt
    ///   (`core.sshCommand`...) ; `GIT_NO_LAZY_FETCH` renforce ce refus avec les Git récents.
    fn git(&self, repo: &Repo, args: &[&str]) -> std::process::Command {
        let mut all: Vec<std::ffi::OsString> = vec![
            "--no-replace-objects".into(),
            "-c".into(),
            "core.fsmonitor=false".into(),
            "-c".into(),
            "core.hooksPath=/dev/null".into(),
            "-c".into(),
            "protocol.ext.allow=never".into(),
        ];
        if repo.local {
            all.extend(["-c".into(), "protocol.allow=never".into()]);
        }
        all.extend(["--git-dir".into(), repo.git_dir.clone().into_os_string()]);
        all.extend(args.iter().map(Into::into));
        let mut cmd = process::command(&self.cfg.git, all);
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1");
        if repo.local {
            cmd.env("GIT_NO_LAZY_FETCH", "1");
        }
        cmd
    }

    fn run_ok(&self, repo: &Repo, args: &[&str]) -> Result<Option<Vec<u8>>, GitError> {
        let (status, out) =
            process::output(self.git(repo, args), self.cfg.timeout, 64 * 1024 * 1024)?;
        Ok(status.success().then_some(out))
    }

    fn local_repo(&self, path: &str) -> Result<Repo, GitError> {
        // Existence non révélée hors des racines : tout échec vaut refus.
        let canonical = fs::canonicalize(path).map_err(|_| GitError::PathNotAllowed)?;
        if !self.roots.iter().any(|root| canonical.starts_with(root)) {
            return Err(GitError::PathNotAllowed);
        }
        let dot_git = canonical.join(".git");
        match fs::symlink_metadata(&dot_git) {
            Ok(meta) if meta.is_dir() => Ok(Repo {
                git_dir: dot_git,
                local: true,
            }),
            // Dépôt nu.
            Err(_) if canonical.join("HEAD").is_file() && canonical.join("objects").is_dir() => {
                Ok(Repo {
                    git_dir: canonical,
                    local: true,
                })
            }
            // `.git` fichier (`gitdir:` vers un autre emplacement), lien, ou pas de dépôt : refusé.
            _ => Err(GitError::RepoUnavailable),
        }
    }

    fn mirror(&self, slug: &RepoSlug, fetch: bool) -> Result<Repo, GitError> {
        let (owner, name) = slug
            .as_str()
            .split_once('/')
            .ok_or_else(|| GitError::Internal("slug".to_owned()))?;
        let owner_dir = self.cfg.data_dir.join("mirrors").join(owner);
        create_private_dir(&owner_dir)?;
        let repo = Repo {
            git_dir: owner_dir.join(format!("{name}.git")),
            local: false,
        };
        if !repo.git_dir.join("HEAD").is_file() {
            let init = process::command(
                &self.cfg.git,
                [
                    std::ffi::OsStr::new("init"),
                    std::ffi::OsStr::new("--bare"),
                    std::ffi::OsStr::new("--quiet"),
                    repo.git_dir.as_os_str(),
                ],
            );
            let (status, _) = process::output(init, self.cfg.timeout, 1024 * 1024)?;
            if !status.success() {
                return Err(GitError::Internal("init du miroir".to_owned()));
            }
        }
        if fetch {
            let url = format!("{}/{}/{}.git", self.cfg.github_base, owner, name);
            let fetched = self.run_ok(
                &repo,
                &[
                    "fetch",
                    "--quiet",
                    "--prune",
                    "--no-tags",
                    &url,
                    "+refs/heads/*:refs/heads/*",
                    "+refs/tags/*:refs/tags/*",
                ],
            )?;
            if fetched.is_none() {
                return Err(GitError::RepoUnavailable);
            }
        }
        Ok(repo)
    }

    fn repo(&self, source: &ProjectSource, fetch: bool) -> Result<Repo, GitError> {
        match source {
            ProjectSource::Github { repo } => self.mirror(repo, fetch),
            ProjectSource::Local { path } => self.local_repo(path.as_str()),
        }
    }

    fn rev_parse(&self, repo: &Repo, rev: &str) -> Result<Option<CommitSha>, GitError> {
        if rev.starts_with('-') {
            return Ok(None);
        }
        let target = format!("{rev}^{{commit}}");
        Ok(self
            .run_ok(repo, &["rev-parse", "--verify", "--quiet", &target])?
            .and_then(|out| String::from_utf8(out).ok())
            .and_then(|s| CommitSha::try_from(s.trim().to_owned()).ok()))
    }

    /// Résout une ref en SHA exact, et l'identifiant numérique GitHub si `gh` est configuré.
    ///
    /// # Errors
    /// Voir [`GitError`].
    pub fn resolve(
        &self,
        source: &ProjectSource,
        git_ref: &GitRef,
    ) -> Result<(CommitSha, Option<u64>), GitError> {
        let repo = self.repo(source, true)?;
        let sha = self
            .rev_parse(&repo, git_ref.as_str())?
            .ok_or(GitError::RefNotFound)?;
        let github_id = match source {
            ProjectSource::Github { repo } => self.github_id(repo),
            ProjectSource::Local { .. } => None,
        };
        Ok((sha, github_id))
    }

    /// Identifiant numérique via `gh api` (décision D7). Facultatif : tout échec donne `None`.
    fn github_id(&self, slug: &RepoSlug) -> Option<u64> {
        let gh = self.cfg.gh.as_ref()?;
        let endpoint = format!("repos/{}", slug.as_str());
        let cmd = process::command(gh, ["api", endpoint.as_str(), "--jq", ".id"]);
        let (status, out) = process::output(cmd, Duration::from_secs(30), 1024).ok()?;
        if !status.success() {
            return None;
        }
        String::from_utf8(out).ok()?.trim().parse().ok()
    }

    /// Instantané en lecture seule d'un SHA ; idempotent (un instantané existant est réutilisé).
    ///
    /// # Errors
    /// Voir [`GitError`]. Aucun instantané partiel ne subsiste en cas d'échec.
    pub fn snapshot(
        &self,
        source: &ProjectSource,
        sha: &CommitSha,
    ) -> Result<SnapshotManifest, GitError> {
        // Le dépôt demandé est validé et doit contenir le SHA avant toute réutilisation du
        // cache : un instantané produit pour un autre dépôt ne sert jamais de preuve à celui-ci.
        let repo = self.checked_repo(source, sha)?;
        let final_dir = self.snapshot_dir(sha);
        let manifest_path = final_dir.join("manifest.json");
        if manifest_path.is_file() {
            let manifest: SnapshotManifest = serde_json::from_slice(&fs::read(&manifest_path)?)
                .map_err(|e| GitError::Internal(e.to_string()))?;
            if manifest.commit_sha == *sha {
                return Ok(manifest);
            }
            return Err(GitError::Internal("manifeste incoherent".to_owned()));
        }
        let tmp = self
            .cfg
            .data_dir
            .join("snapshots")
            .join(format!(".tmp-{}", uuid::Uuid::new_v4()));
        let result = self.write_snapshot(&repo, sha, &tmp);
        match result {
            Ok(manifest) => {
                fs::rename(&tmp, &final_dir)?;
                fs::set_permissions(&final_dir, fs::Permissions::from_mode(0o555))?;
                Ok(manifest)
            }
            Err(e) => {
                let _ = remove_tree(&tmp);
                Err(e)
            }
        }
    }

    /// Dépôt validé contenant le SHA ; un miroir GitHub est mis à jour s'il ne l'a pas encore.
    fn checked_repo(&self, source: &ProjectSource, sha: &CommitSha) -> Result<Repo, GitError> {
        let mut repo = self.repo(source, false)?;
        if self.rev_parse(&repo, sha.as_str())?.as_ref() != Some(sha) {
            // SHA absent du miroir : une mise à jour peut l'apporter.
            if matches!(source, ProjectSource::Github { .. }) {
                repo = self.repo(source, true)?;
            }
            if self.rev_parse(&repo, sha.as_str())?.as_ref() != Some(sha) {
                return Err(GitError::RefNotFound);
            }
        }
        Ok(repo)
    }

    /// Historique d'un SHA, pour la recherche de secrets : dépôt nu propre à la passerelle, en
    /// lecture seule, qui reçoit le SHA (`refs/qmp/qualified`, pointé par `HEAD`) et toutes les
    /// branches, branches distantes et étiquettes du dépôt source, à leur état du moment.
    ///
    /// - Clé de cache : le SHA et la liste des refs (nom et objet). Un historique existant pour
    ///   les mêmes refs est réutilisé ; une ref qui avance en donne un nouveau.
    /// - Exactement les refs listées sont récupérées (`<objet>:<ref>` par `--stdin`) : aucune
    ///   course entre la liste et la récupération.
    /// - Le dépôt source n'est que lu : aucune ref, aucun objet n'y est écrit.
    /// - Récupération locale seulement (`protocol.allow=never` sauf `file`), sans récupération
    ///   implicite (`GIT_NO_LAZY_FETCH`) ni modèles (`--template=`, donc aucun crochet).
    /// - Dépôt source superficiel : l'historique l'est aussi (fichier `shallow`), et l'étape le
    ///   déclare.
    ///
    /// # Errors
    /// Voir [`GitError`] ; [`GitError::TooLarge`] au-delà de la taille maximale de l'instantané
    /// ou du nombre maximal de fichiers en refs. Aucun historique partiel ne subsiste en cas
    /// d'échec.
    pub fn history(&self, source: &ProjectSource, sha: &CommitSha) -> Result<PathBuf, GitError> {
        let repo = self.checked_repo(source, sha)?;
        let refs = self.refs(&repo)?;
        let mut hasher = Sha256::new();
        hasher.update(sha.as_str().as_bytes());
        for (oid, name) in &refs {
            hasher.update(b"\n");
            hasher.update(oid.as_str().as_bytes());
            hasher.update(b" ");
            hasher.update(name.as_bytes());
        }
        let key = to_hex(&hasher.finalize());
        let final_dir =
            self.cfg
                .data_dir
                .join("history")
                .join(format!("{}-{}.git", sha.as_str(), &key[..16]));
        if final_dir.join("HEAD").is_file() {
            return Ok(final_dir);
        }
        let tmp = self
            .cfg
            .data_dir
            .join("history")
            .join(format!(".tmp-{}", uuid::Uuid::new_v4()));
        match self.write_history(&repo, sha, &refs, &tmp) {
            Ok(()) => {
                fs::rename(&tmp, &final_dir)?;
                Ok(final_dir)
            }
            Err(e) => {
                let _ = remove_tree(&tmp);
                Err(e)
            }
        }
    }

    /// Branches, branches distantes et étiquettes d'un dépôt : (objet, nom), triées par nom.
    fn refs(&self, repo: &Repo) -> Result<Vec<(CommitSha, String)>, GitError> {
        let out = self
            .run_ok(
                repo,
                &[
                    "for-each-ref",
                    "--format=%(objectname) %(refname)",
                    "refs/heads",
                    "refs/remotes",
                    "refs/tags",
                ],
            )?
            .ok_or_else(|| GitError::Internal("refs".to_owned()))?;
        let text = String::from_utf8(out).map_err(|_| GitError::Internal("refs".to_owned()))?;
        let mut refs = Vec::new();
        for line in text.lines() {
            let (oid, name) = line
                .split_once(' ')
                .ok_or_else(|| GitError::Internal("refs".to_owned()))?;
            // Nom validé par Git ; contrôlé quand même avant d'en faire une refspec.
            if !name.starts_with("refs/")
                || name
                    .chars()
                    .any(|c| c == ':' || c.is_whitespace() || c.is_control())
            {
                return Err(GitError::Internal("refs".to_owned()));
            }
            let oid = CommitSha::try_from(oid.to_owned())
                .map_err(|_| GitError::Internal("refs".to_owned()))?;
            refs.push((oid, name.to_owned()));
        }
        if refs.len() > self.cfg.max_files {
            return Err(GitError::TooLarge);
        }
        refs.sort_by(|a, b| a.1.cmp(&b.1));
        Ok(refs)
    }

    fn write_history(
        &self,
        source: &Repo,
        sha: &CommitSha,
        refs: &[(CommitSha, String)],
        tmp: &Path,
    ) -> Result<(), GitError> {
        let init = process::command(
            &self.cfg.git,
            [
                std::ffi::OsStr::new("init"),
                std::ffi::OsStr::new("--bare"),
                std::ffi::OsStr::new("--quiet"),
                std::ffi::OsStr::new("--template="),
                tmp.as_os_str(),
            ],
        );
        let (status, _) = process::output(init, self.cfg.timeout, 1024 * 1024)?;
        if !status.success() {
            return Err(GitError::Internal("init de l'historique".to_owned()));
        }
        fs::set_permissions(tmp, fs::Permissions::from_mode(0o700))?;
        let history = Repo {
            git_dir: tmp.to_path_buf(),
            local: true,
        };
        let from = source
            .git_dir
            .to_str()
            .ok_or_else(|| GitError::Internal("chemin du depot".to_owned()))?;
        let mut fetch = self.git(
            &history,
            &[
                "-c",
                "protocol.file.allow=always",
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-recurse-submodules",
                "--update-shallow",
                "--stdin",
                from,
            ],
        );
        fetch.env("GIT_NO_LAZY_FETCH", "1");
        let mut running = Running::spawn(fetch, self.cfg.timeout, true)?;
        let mut stdin = running
            .stdin
            .take()
            .ok_or_else(|| GitError::Internal("stdin".to_owned()))?;
        let specs: String = std::iter::once(format!("{}:{QUALIFIED_REF}\n", sha.as_str()))
            .chain(
                refs.iter()
                    .map(|(oid, name)| format!("{}:{name}\n", oid.as_str())),
            )
            .collect();
        let writer = std::thread::spawn(move || stdin.write_all(specs.as_bytes()));
        let _ = std::io::copy(&mut running.stdout, &mut std::io::sink());
        let written = writer
            .join()
            .map_err(|_| GitError::Internal("stdin".to_owned()))?;
        let (status, _) = running.wait()?;
        written?;
        // `fetch` peut réussir en refusant une ref : seuls les objets obtenus font foi.
        if !status.success() || self.rev_parse(&history, QUALIFIED_REF)?.as_ref() != Some(sha) {
            return Err(GitError::Internal("historique".to_owned()));
        }
        let fetched = self
            .run_ok(
                &history,
                &["for-each-ref", "--format=%(objectname) %(refname)"],
            )?
            .ok_or_else(|| GitError::Internal("historique".to_owned()))?;
        let mut expected: Vec<String> = refs
            .iter()
            .map(|(oid, name)| format!("{} {name}", oid.as_str()))
            .chain([format!("{} {QUALIFIED_REF}", sha.as_str())])
            .collect();
        expected.sort();
        let mut got: Vec<String> = String::from_utf8_lossy(&fetched)
            .lines()
            .map(str::to_owned)
            .collect();
        got.sort();
        if got != expected {
            return Err(GitError::Internal("historique incomplet".to_owned()));
        }
        if self
            .run_ok(&history, &["symbolic-ref", "HEAD", QUALIFIED_REF])?
            .is_none()
        {
            return Err(GitError::Internal("historique".to_owned()));
        }
        if tree_size(tmp)? > self.cfg.max_total_bytes {
            return Err(GitError::TooLarge);
        }
        seal_readable(tmp)
    }

    fn write_snapshot(
        &self,
        repo: &Repo,
        sha: &CommitSha,
        tmp: &Path,
    ) -> Result<SnapshotManifest, GitError> {
        create_private_dir(tmp)?;
        let tree = tmp.join("tree");
        create_private_dir(&tree)?;
        let listing = self
            .run_ok(repo, &["ls-tree", "-r", "-z", "--full-tree", sha.as_str()])?
            .ok_or(GitError::RefNotFound)?;
        let mut blobs: Vec<(RelativeDocPath, bool, String)> = Vec::new();
        let mut rejected = Vec::new();
        for entry in listing.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            let tab = entry
                .iter()
                .position(|b| *b == b'\t')
                .ok_or_else(|| GitError::Internal("ls-tree".to_owned()))?;
            let (meta, raw_path) = (&entry[..tab], &entry[tab + 1..]);
            let meta = std::str::from_utf8(meta).map_err(|e| GitError::Internal(e.to_string()))?;
            let mut parts = meta.split(' ');
            let (mode, oid) = (parts.next().unwrap_or(""), parts.nth(1).unwrap_or(""));
            let shown: String = String::from_utf8_lossy(raw_path)
                .chars()
                .take(1024)
                .collect();
            let reason = match mode {
                "100644" | "100755" => None,
                "120000" => Some(RejectReason::Symlink),
                "160000" => Some(RejectReason::Submodule),
                _ => Some(RejectReason::UnsupportedMode),
            };
            let path = safe_path(raw_path);
            match (reason, path) {
                (Some(reason), _) => rejected.push(RejectedEntry {
                    path: shown,
                    reason,
                }),
                (None, None) => rejected.push(RejectedEntry {
                    path: shown,
                    reason: RejectReason::UnsafePath,
                }),
                (None, Some(path)) => blobs.push((path, mode == "100755", oid.to_owned())),
            }
        }
        if blobs.len() > self.cfg.max_files {
            return Err(GitError::TooLarge);
        }
        let files = self.write_blobs(repo, &tree, &blobs)?;
        let manifest = SnapshotManifest {
            commit_sha: sha.clone(),
            files,
            rejected,
        };
        let json = serde_json::to_vec(&manifest).map_err(|e| GitError::Internal(e.to_string()))?;
        write_new(&tmp.join("manifest.json"), &json, 0o444)?;
        seal(&tree)?;
        Ok(manifest)
    }

    /// Lit les blobs avec `cat-file --batch` (contenu brut, aucun filtre) et les écrit.
    fn write_blobs(
        &self,
        repo: &Repo,
        tree: &Path,
        blobs: &[(RelativeDocPath, bool, String)],
    ) -> Result<Vec<SnapshotFile>, GitError> {
        let mut running = Running::spawn(
            self.git(repo, &["cat-file", "--batch"]),
            self.cfg.timeout,
            true,
        )?;
        let mut stdin = running
            .stdin
            .take()
            .ok_or_else(|| GitError::Internal("stdin".to_owned()))?;
        let oids: Vec<String> = blobs.iter().map(|(_, _, oid)| oid.clone()).collect();
        let writer = std::thread::spawn(move || -> std::io::Result<()> {
            for oid in oids {
                writeln!(stdin, "{oid}")?;
            }
            Ok(())
        });
        let result = self.read_blobs(&mut BufReader::new(&mut running.stdout), tree, blobs);
        if result.is_err() {
            running.kill();
        }
        let _ = writer.join();
        let waited = running.wait();
        let files = result?;
        let (status, _) = waited?;
        if !status.success() {
            return Err(GitError::Internal("cat-file".to_owned()));
        }
        Ok(files)
    }

    fn read_blobs(
        &self,
        out: &mut impl BufRead,
        tree: &Path,
        blobs: &[(RelativeDocPath, bool, String)],
    ) -> Result<Vec<SnapshotFile>, GitError> {
        let mut files = Vec::with_capacity(blobs.len());
        let mut total = 0_u64;
        let mut header = String::new();
        let mut buf = vec![0_u8; 64 * 1024];
        for (path, executable, oid) in blobs {
            header.clear();
            out.read_line(&mut header)?;
            let mut fields = header.trim_end().split(' ');
            let (got, kind, size) = (fields.next(), fields.next(), fields.next());
            if got != Some(oid.as_str()) || kind != Some("blob") {
                return Err(GitError::Internal("objet inattendu".to_owned()));
            }
            let size: u64 = size
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| GitError::Internal("taille".to_owned()))?;
            total += size;
            if total > self.cfg.max_total_bytes {
                return Err(GitError::TooLarge);
            }
            let dest = tree.join(path.as_str());
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&dest)?;
            let mut hasher = Sha256::new();
            let mut left = size;
            while left > 0 {
                let want = usize::try_from(left.min(buf.len() as u64)).unwrap_or(buf.len());
                let n = out.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(GitError::Internal("blob tronque".to_owned()));
                }
                hasher.update(&buf[..n]);
                file.write_all(&buf[..n])?;
                left -= n as u64;
            }
            let mut newline = [0_u8; 1];
            out.read_exact(&mut newline)?;
            file.sync_all()?;
            drop(file);
            fs::set_permissions(
                &dest,
                fs::Permissions::from_mode(if *executable { 0o555 } else { 0o444 }),
            )?;
            files.push(SnapshotFile {
                path: path.clone(),
                executable: *executable,
                size,
                sha256: ArtifactRef::try_from(to_hex(&hasher.finalize()))
                    .map_err(|e| GitError::Internal(e.to_string()))?,
                git_oid: CommitSha::try_from(oid.clone())
                    .map_err(|e| GitError::Internal(e.to_string()))?,
            });
        }
        Ok(files)
    }
}

fn write_new(path: &Path, content: &[u8], mode: u32) -> Result<(), GitError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(content)?;
    file.sync_all()?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// Taille cumulée des fichiers d'un dossier (liens non suivis).
fn tree_size(dir: &Path) -> Result<u64, GitError> {
    let mut total = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        total += if meta.is_dir() {
            tree_size(&entry.path())?
        } else {
            meta.len()
        };
    }
    Ok(total)
}

/// Lecture seule pour tous : fichiers 0444, dossiers 0555, des feuilles vers la racine. Les liens
/// symboliques (aucun attendu dans un dépôt nu créé sans modèles) sont refusés.
fn seal_readable(dir: &Path) -> Result<(), GitError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            seal_readable(&entry.path())?;
        } else if kind.is_file() {
            fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o444))?;
        } else {
            return Err(GitError::Internal("entree inattendue".to_owned()));
        }
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555))?;
    Ok(())
}

/// Passe les dossiers de l'arbre en lecture seule (0555), des feuilles vers la racine.
fn seal(dir: &Path) -> Result<(), GitError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            seal(&entry.path())?;
        }
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555))?;
    Ok(())
}
