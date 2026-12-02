//! Critères T03 (`DEV_PLAN.md`) : reprise, intégrité, purge ; plus migrations et verrou du dossier.

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

use qmp_contracts::{
    api::{CampaignId, CampaignScope, ProjectId, ProjectSource},
    gateway::{ArtifactRef, StepId},
};
use qmp_domain::{CampaignState, CommitSha, RepoSlug};
use qmp_storage::{PurgeOptions, Replay, StepDecision, StepStatus, Storage, StorageError};
use sqlx::{Connection, SqliteConnection};
use tempfile::TempDir;
use uuid::Uuid;

const SHA: &str = "460bbbb847ee2fdaa06fdfce7432c12e6a270383";

fn step(name: &str) -> StepId {
    StepId::try_from(name.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

fn object_path(dir: &Path, digest: &ArtifactRef) -> PathBuf {
    let hex = digest.as_str();
    dir.join("artifacts/objects")
        .join(&hex[..2])
        .join(&hex[2..])
}

async fn open(dir: &Path) -> Storage {
    Storage::open(dir).await.unwrap_or_else(|e| panic!("{e}"))
}

/// Projet, version et campagne amenée à `running`.
async fn running_campaign(storage: &Storage) -> CampaignId {
    let project = ProjectId(Uuid::new_v4());
    let source = ProjectSource::Github {
        repo: RepoSlug::try_from("owner/repo".to_owned()).unwrap_or_else(|e| panic!("{e}")),
    };
    // Un même projet peut déjà exister : on n'ignore que ce cas.
    match storage.insert_project(project, &source).await {
        Ok(()) | Err(StorageError::AlreadyExists(_)) => {}
        Err(e) => panic!("{e}"),
    }
    let sha = CommitSha::try_from(SHA.to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let version = storage
        .ensure_version(project, &sha)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let campaign = CampaignId(Uuid::new_v4());
    storage
        .create_campaign(campaign, version, &CampaignScope::Automatic {})
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    for to in [CampaignState::AwaitingApproval, CampaignState::Running] {
        storage
            .transition_campaign(campaign, to)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
    }
    campaign
}

async fn put(storage: &Storage, content: &[u8]) -> ArtifactRef {
    storage
        .put_artifact(content)
        .await
        .unwrap_or_else(|e| panic!("{e}"))
}

/// Étape terminée avec les preuves données.
async fn done_step(storage: &Storage, campaign: CampaignId, name: &str, evidence: &[ArtifactRef]) {
    let s = step(name);
    storage
        .begin_step(campaign, &s)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    storage
        .complete_step(campaign, &s, evidence)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
}

/// Campagne terminée et exportée, avec une preuve et un manifeste.
async fn exported_campaign(
    storage: &Storage,
    evidence: &[u8],
) -> (CampaignId, ArtifactRef, ArtifactRef) {
    let campaign = running_campaign(storage).await;
    let proof = put(storage, evidence).await;
    done_step(
        storage,
        campaign,
        "unit-tests",
        std::slice::from_ref(&proof),
    )
    .await;
    storage
        .transition_campaign(campaign, CampaignState::Completed)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let manifest = put(storage, format!("manifest {}", campaign.0).as_bytes()).await;
    storage
        .record_verified_export(campaign, &manifest)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    (campaign, proof, manifest)
}

async fn raw_connection(dir: &Path) -> SqliteConnection {
    let url = format!("sqlite://{}", dir.join(Storage::DB_FILE).display());
    SqliteConnection::connect(&url)
        .await
        .unwrap_or_else(|e| panic!("{e}"))
}

// --- Migrations et dossier de données ---

#[tokio::test]
async fn open_applies_migrations_once_and_reopens() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    open(dir.path()).await.close().await;
    open(dir.path()).await.close().await;
    let mut conn = raw_connection(dir.path()).await;
    let applied: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success")
            .fetch_all(&mut conn)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(applied, vec![1]);
    let mode = fs::metadata(dir.path())
        .unwrap_or_else(|e| panic!("{e}"))
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700, "dossier de donnees prive");
}

#[tokio::test]
async fn database_from_a_newer_version_is_refused() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    open(dir.path()).await.close().await;
    let mut conn = raw_connection(dir.path()).await;
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (9999, 'future', TRUE, x'00', 0)",
    )
    .execute(&mut conn)
    .await
    .unwrap_or_else(|e| panic!("{e}"));
    conn.close().await.unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        Storage::open(dir.path()).await,
        Err(StorageError::Migration(_))
    ));
}

#[tokio::test]
async fn altered_applied_migration_is_detected() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    open(dir.path()).await.close().await;
    let mut conn = raw_connection(dir.path()).await;
    sqlx::query("UPDATE _sqlx_migrations SET checksum = x'00' WHERE version = 1")
        .execute(&mut conn)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    conn.close().await.unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        Storage::open(dir.path()).await,
        Err(StorageError::Migration(_))
    ));
}

#[tokio::test]
async fn a_second_instance_cannot_open_the_same_directory() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let first = open(dir.path()).await;
    assert!(matches!(
        Storage::open(dir.path()).await,
        Err(StorageError::Locked)
    ));
    first.close().await;
    open(dir.path()).await.close().await;
}

#[tokio::test]
async fn foreign_keys_and_state_rules_are_enforced() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let sha = CommitSha::try_from(SHA.to_owned()).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage
            .ensure_version(ProjectId(Uuid::new_v4()), &sha)
            .await,
        Err(StorageError::NotFound(_))
    ));
    let campaign = running_campaign(&storage).await;
    assert!(matches!(
        storage
            .transition_campaign(campaign, CampaignState::Exported)
            .await,
        Err(StorageError::Transition(_))
    ));
    storage.close().await;
    let storage = open(dir.path()).await;
    let reloaded = storage
        .campaign(campaign)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(reloaded.state, CampaignState::Running);
    assert_eq!(reloaded.commit_sha.as_str(), SHA);
    assert_eq!(reloaded.scope, CampaignScope::Automatic {});
}

// --- Intégrité des artefacts ---

#[tokio::test]
async fn artifacts_are_deduplicated_and_verified_on_read() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let a = put(&storage, b"rapport").await;
    let b = put(&storage, b"rapport").await;
    assert_eq!(a, b);
    // SHA-256("rapport") calculé indépendamment (`printf rapport | sha256sum`).
    assert_eq!(
        a.as_str(),
        "862f957bff971a511b2a804c86639d819d6c5a78cc82800440a14316ce692fd0"
    );
    assert_eq!(
        storage
            .artifacts()
            .read(&a)
            .unwrap_or_else(|e| panic!("{e}")),
        b"rapport"
    );
    let mode = fs::metadata(object_path(dir.path(), &a))
        .unwrap_or_else(|e| panic!("{e}"))
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn corrupted_artifact_is_detected_and_healed_by_rewriting() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let digest = put(&storage, b"preuve").await;
    fs::write(object_path(dir.path(), &digest), b"falsifie").unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.artifacts().read(&digest),
        Err(StorageError::ArtifactCorrupt(_))
    ));
    assert_eq!(put(&storage, b"preuve").await, digest);
    assert!(storage.artifacts().verify(&digest).is_ok());
}

#[tokio::test]
async fn symlinked_artifact_is_not_followed() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let digest = put(&storage, b"preuve").await;
    let outside = dir.path().join("outside");
    fs::write(&outside, b"preuve").unwrap_or_else(|e| panic!("{e}"));
    let object = object_path(dir.path(), &digest);
    fs::remove_file(&object).unwrap_or_else(|e| panic!("{e}"));
    symlink(&outside, &object).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.artifacts().verify(&digest),
        Err(StorageError::ArtifactCorrupt(_))
    ));
}

#[tokio::test]
async fn interrupted_writes_and_orphan_objects_are_cleaned_at_open() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let kept = put(&storage, b"garde").await;
    storage.close().await;
    // Écriture interrompue, et objet écrit sans ligne en base (arrêt entre les deux).
    let tmp = dir.path().join("artifacts/tmp/interrompu");
    fs::write(&tmp, b"x").unwrap_or_else(|e| panic!("{e}"));
    let orphan = object_path(
        dir.path(),
        &ArtifactRef::try_from("ab".repeat(32)).unwrap_or_else(|e| panic!("{e}")),
    );
    fs::create_dir_all(orphan.parent().unwrap_or_else(|| panic!("parent")))
        .unwrap_or_else(|e| panic!("{e}"));
    fs::write(&orphan, b"orphelin").unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    assert!(!tmp.exists());
    assert!(!orphan.exists());
    assert!(storage.artifacts().verify(&kept).is_ok());
}

#[tokio::test]
async fn foreign_file_in_object_store_blocks_open() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    open(dir.path()).await.close().await;
    fs::write(dir.path().join("artifacts/objects/inconnu"), b"x").unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        Storage::open(dir.path()).await,
        Err(StorageError::UnsafePath(_))
    ));
}

// --- Checkpoints et reprise ---

#[tokio::test]
async fn completed_step_with_intact_evidence_is_not_replayed() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    let s = step("unit-tests");
    assert_eq!(
        storage.begin_step(campaign, &s).await.ok(),
        Some(StepDecision::Run {
            attempt: 1,
            replay: None
        })
    );
    let proof = put(&storage, b"junit").await;
    storage
        .complete_step(campaign, &s, std::slice::from_ref(&proof))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    storage.close().await;
    let storage = open(dir.path()).await;
    assert_eq!(
        storage.begin_step(campaign, &s).await.ok(),
        Some(StepDecision::AlreadyDone {
            evidence: vec![proof]
        })
    );
}

#[tokio::test]
async fn interrupted_step_is_replayed_after_restart() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    let s = step("unit-tests");
    storage
        .begin_step(campaign, &s)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    drop(storage); // arrêt brutal : pas de fermeture propre
    let storage = open(dir.path()).await;
    assert_eq!(
        storage.interrupted_steps(campaign).await.ok(),
        Some(vec![s.clone()])
    );
    assert_eq!(
        storage.begin_step(campaign, &s).await.ok(),
        Some(StepDecision::Run {
            attempt: 2,
            replay: Some(Replay::Interrupted)
        })
    );
}

#[tokio::test]
async fn completed_step_with_missing_or_corrupt_evidence_is_replayed() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    let missing = put(&storage, b"preuve a").await;
    let corrupt = put(&storage, b"preuve b").await;
    done_step(&storage, campaign, "a", std::slice::from_ref(&missing)).await;
    done_step(&storage, campaign, "b", std::slice::from_ref(&corrupt)).await;
    fs::remove_file(object_path(dir.path(), &missing)).unwrap_or_else(|e| panic!("{e}"));
    fs::write(object_path(dir.path(), &corrupt), b"altere").unwrap_or_else(|e| panic!("{e}"));
    for name in ["a", "b"] {
        assert_eq!(
            storage.begin_step(campaign, &step(name)).await.ok(),
            Some(StepDecision::Run {
                attempt: 2,
                replay: Some(Replay::EvidenceIncomplete)
            }),
            "{name}"
        );
        assert_eq!(
            storage.step_status(campaign, &step(name)).await.ok(),
            Some(Some((StepStatus::Started, 2)))
        );
    }
}

#[tokio::test]
async fn completion_with_bad_evidence_writes_nothing() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    let s = step("unit-tests");
    assert!(matches!(
        storage.complete_step(campaign, &s, &[]).await,
        Err(StorageError::StepNotStarted(_))
    ));
    storage
        .begin_step(campaign, &s)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let good = put(&storage, b"ok").await;
    let unknown = ArtifactRef::try_from("cd".repeat(32)).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage
            .complete_step(campaign, &s, &[good.clone(), unknown])
            .await,
        Err(StorageError::NotFound(_))
    ));
    let corrupt = put(&storage, b"sera altere").await;
    fs::write(object_path(dir.path(), &corrupt), b"x").unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.complete_step(campaign, &s, &[good, corrupt]).await,
        Err(StorageError::ArtifactCorrupt(_))
    ));
    assert_eq!(
        storage.step_status(campaign, &s).await.ok(),
        Some(Some((StepStatus::Started, 1)))
    );
}

#[tokio::test]
async fn steps_only_run_while_campaign_is_running() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    storage
        .transition_campaign(campaign, CampaignState::Paused)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.begin_step(campaign, &step("x")).await,
        Err(StorageError::WrongState {
            expected: CampaignState::Running,
            actual: CampaignState::Paused
        })
    ));
}

// --- Export vérifié et purge ---

#[tokio::test]
async fn purge_requires_a_verified_export() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    storage
        .transition_campaign(campaign, CampaignState::Completed)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage
            .purge_campaign(campaign, PurgeOptions::default())
            .await,
        Err(StorageError::WrongState { .. })
    ));
    let manifest = put(&storage, b"manifest").await;
    fs::write(object_path(dir.path(), &manifest), b"altere").unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.record_verified_export(campaign, &manifest).await,
        Err(StorageError::ArtifactCorrupt(_))
    ));
    assert_eq!(
        storage.campaign(campaign).await.ok().map(|c| c.state),
        Some(CampaignState::Completed)
    );
}

#[tokio::test]
async fn purge_is_refused_and_deletes_nothing_if_the_export_was_altered() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let (campaign, proof, manifest) = exported_campaign(&storage, b"preuve").await;
    fs::write(object_path(dir.path(), &manifest), b"altere").unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage
            .purge_campaign(campaign, PurgeOptions::default())
            .await,
        Err(StorageError::PurgeRefused(_))
    ));
    assert_eq!(
        storage.campaign(campaign).await.ok().map(|c| c.state),
        Some(CampaignState::Exported)
    );
    assert!(storage.artifacts().verify(&proof).is_ok());
    assert_eq!(
        storage
            .step_status(campaign, &step("unit-tests"))
            .await
            .ok(),
        Some(Some((StepStatus::Completed, 1)))
    );
}

#[tokio::test]
async fn purge_removes_campaign_data_but_keeps_shared_artifacts() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let (purged, proof, manifest) = exported_campaign(&storage, b"preuve").await;
    let shared = put(&storage, b"commun").await;
    let other = running_campaign(&storage).await;
    done_step(&storage, other, "lint", std::slice::from_ref(&shared)).await;
    let report = storage
        .purge_campaign(purged, PurgeOptions::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let mut removed = report.removed_artifacts.clone();
    removed.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    let mut expected = vec![proof.clone(), manifest.clone()];
    expected.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    assert_eq!(removed, expected);
    assert!(!report.summary_kept);
    assert!(!object_path(dir.path(), &proof).exists());
    assert!(!object_path(dir.path(), &manifest).exists());
    assert!(storage.artifacts().verify(&shared).is_ok());
    assert_eq!(
        storage.campaign(purged).await.ok().map(|c| c.state),
        Some(CampaignState::Purged)
    );
    assert_eq!(storage.campaign_summary(purged).await.ok(), Some(None));
    assert_eq!(
        storage.step_status(purged, &step("unit-tests")).await.ok(),
        Some(None)
    );
    assert_eq!(
        storage.step_status(other, &step("lint")).await.ok(),
        Some(Some((StepStatus::Completed, 1)))
    );
    assert!(matches!(
        storage
            .purge_campaign(purged, PurgeOptions::default())
            .await,
        Err(StorageError::WrongState { .. })
    ));
}

#[tokio::test]
async fn evidence_shared_between_campaigns_survives_purge() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let other = running_campaign(&storage).await;
    let shared = put(&storage, b"commun").await;
    done_step(&storage, other, "lint", std::slice::from_ref(&shared)).await;
    let (purged, proof, _) = exported_campaign(&storage, b"commun").await;
    assert_eq!(proof, shared);
    let report = storage
        .purge_campaign(purged, PurgeOptions::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(!report.removed_artifacts.contains(&shared));
    assert!(storage.artifacts().verify(&shared).is_ok());
    assert_eq!(
        storage.begin_step(other, &step("lint")).await.ok(),
        Some(StepDecision::AlreadyDone {
            evidence: vec![shared]
        })
    );
}

#[tokio::test]
async fn summary_is_kept_only_on_request_and_holds_no_evidence() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let (campaign, _, manifest) = exported_campaign(&storage, b"contenu sensible de preuve").await;
    let report = storage
        .purge_campaign(campaign, PurgeOptions { keep_summary: true })
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(report.summary_kept);
    let summary = storage
        .campaign_summary(campaign)
        .await
        .unwrap_or_else(|e| panic!("{e}"))
        .unwrap_or_else(|| panic!("resume attendu"));
    assert_eq!(summary["commit_sha"], SHA);
    assert_eq!(summary["export_manifest_sha256"], manifest.as_str());
    assert!(!summary.to_string().contains("sensible"));
}
