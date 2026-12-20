//! Critères T03 (`DEV_PLAN.md`) : reprise, intégrité, purge ; plus migrations et verrou du dossier.

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

use qmp_contracts::{
    api::{CampaignId, CampaignScope, ProjectId, ProjectSource},
    gateway::{ArtifactRef, StepId},
    result::{BudgetUse, CampaignResult, Limit, StatusCounts},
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
    // Une source n'est enregistrée qu'une fois : un dépôt distinct par campagne de test.
    let source = ProjectSource::Github {
        repo: RepoSlug::try_from(format!("owner/r-{}", project.0.simple()))
            .unwrap_or_else(|e| panic!("{e}")),
    };
    storage
        .insert_project(project, &source)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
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

async fn put(storage: &Storage, campaign: CampaignId, content: &[u8]) -> ArtifactRef {
    storage
        .put_artifact(campaign, content)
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
    let proof = put(storage, campaign, evidence).await;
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
    let manifest = put(
        storage,
        campaign,
        format!("manifest {}", campaign.0).as_bytes(),
    )
    .await;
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
    assert_eq!(applied, vec![1, 2, 3, 4, 5]);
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
            .transition_campaign(campaign, CampaignState::Prepared)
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
    let campaign = running_campaign(&storage).await;
    let a = put(&storage, campaign, b"rapport").await;
    let b = put(&storage, campaign, b"rapport").await;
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
    let campaign = running_campaign(&storage).await;
    let digest = put(&storage, campaign, b"preuve").await;
    fs::write(object_path(dir.path(), &digest), b"falsifie").unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.artifacts().read(&digest),
        Err(StorageError::ArtifactCorrupt(_))
    ));
    assert_eq!(put(&storage, campaign, b"preuve").await, digest);
    assert!(storage.artifacts().verify(&digest).is_ok());
}

#[tokio::test]
async fn symlinked_artifact_is_not_followed() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    let digest = put(&storage, campaign, b"preuve").await;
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
    let campaign = running_campaign(&storage).await;
    let kept = put(&storage, campaign, b"garde").await;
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
    let proof = put(&storage, campaign, b"junit").await;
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
    let missing = put(&storage, campaign, b"preuve a").await;
    let corrupt = put(&storage, campaign, b"preuve b").await;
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
    let good = put(&storage, campaign, b"ok").await;
    let unknown = ArtifactRef::try_from("cd".repeat(32)).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage
            .complete_step(campaign, &s, &[good.clone(), unknown])
            .await,
        Err(StorageError::NotFound(_))
    ));
    let corrupt = put(&storage, campaign, b"sera altere").await;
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
    let manifest = put(&storage, campaign, b"manifest").await;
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
    let other = running_campaign(&storage).await;
    let shared = put(&storage, other, b"commun").await;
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
    let shared = put(&storage, other, b"commun").await;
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

// --- Revue Codex PR #6 : propriété des artefacts, transitions réservées, concurrence ---

#[tokio::test]
async fn export_and_purge_states_are_reserved_to_their_operations() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    storage
        .transition_campaign(campaign, CampaignState::Completed)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage
            .transition_campaign(campaign, CampaignState::Exported)
            .await,
        Err(StorageError::ReservedTransition(CampaignState::Exported))
    ));
    let (exported, _, _) = exported_campaign(&storage, b"preuve").await;
    assert!(matches!(
        storage
            .transition_campaign(exported, CampaignState::Purged)
            .await,
        Err(StorageError::ReservedTransition(CampaignState::Purged))
    ));
    assert_eq!(
        storage.campaign(exported).await.ok().map(|c| c.state),
        Some(CampaignState::Exported)
    );
}

#[tokio::test]
async fn closed_campaigns_accept_no_new_artifact() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let (campaign, _, _) = exported_campaign(&storage, b"preuve").await;
    assert!(matches!(
        storage.put_artifact(campaign, &b"tardif"[..]).await,
        Err(StorageError::CampaignClosed(CampaignState::Exported))
    ));
    storage
        .purge_campaign(campaign, PurgeOptions::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.put_artifact(campaign, &b"tardif"[..]).await,
        Err(StorageError::CampaignClosed(CampaignState::Purged))
    ));
    assert!(matches!(
        storage
            .put_artifact(CampaignId(Uuid::new_v4()), &b"x"[..])
            .await,
        Err(StorageError::NotFound(_))
    ));
}

#[tokio::test]
async fn evidence_replaced_by_a_replay_and_unattached_artifacts_are_purged() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    let s = step("unit-tests");
    let old = put(&storage, campaign, b"ancienne preuve").await;
    done_step(&storage, campaign, "unit-tests", std::slice::from_ref(&old)).await;
    fs::write(object_path(dir.path(), &old), b"altere").unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.begin_step(campaign, &s).await,
        Ok(StepDecision::Run {
            replay: Some(Replay::EvidenceIncomplete),
            ..
        })
    ));
    let new = put(&storage, campaign, b"nouvelle preuve").await;
    storage
        .complete_step(campaign, &s, std::slice::from_ref(&new))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    // Écrit par une étape interrompue, jamais rattaché.
    let unattached = put(&storage, campaign, b"brouillon").await;
    storage
        .transition_campaign(campaign, CampaignState::Completed)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let manifest = put(&storage, campaign, b"manifest").await;
    storage
        .record_verified_export(campaign, &manifest)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let report = storage
        .purge_campaign(campaign, PurgeOptions::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    for digest in [&old, &new, &unattached, &manifest] {
        assert!(
            report.removed_artifacts.contains(digest),
            "{} non purge",
            digest.as_str()
        );
        assert!(!object_path(dir.path(), digest).exists());
    }
    // Plus aucune ligne d'artefact : rien ne survit à la réouverture.
    storage.close().await;
    let mut conn = raw_connection(dir.path()).await;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM artifacts")
        .fetch_one(&mut conn)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(left, 0);
}

/// Purge d'une campagne et écriture du même contenu par une autre, en parallèle : l'artefact de
/// la seconde doit rester présent et intact. Test de fumée seulement : la fenêtre de course
/// (entre la validation de la purge et la suppression des fichiers) est trop courte pour être
/// atteinte de façon fiable, et ce test passe aussi sans `artifact_lock` (contre-épreuve faite).
/// La correction repose sur le verrou partagé, documenté dans `Storage`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_purge_never_deletes_a_freshly_written_artifact() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = std::sync::Arc::new(open(dir.path()).await);
    for round in 0..25 {
        let content = format!("contenu partage {round}").into_bytes();
        let (purged, shared, _) = exported_campaign(&storage, &content).await;
        let writer = running_campaign(&storage).await;
        let purge = {
            let storage = storage.clone();
            tokio::spawn(async move {
                storage
                    .purge_campaign(purged, PurgeOptions::default())
                    .await
            })
        };
        let write = {
            let storage = storage.clone();
            let content = content.clone();
            tokio::spawn(async move { storage.put_artifact(writer, content.as_slice()).await })
        };
        purge
            .await
            .unwrap_or_else(|e| panic!("{e}"))
            .unwrap_or_else(|e| panic!("{e}"));
        let written = write
            .await
            .unwrap_or_else(|e| panic!("{e}"))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(written, shared);
        assert!(
            storage.artifacts().verify(&written).is_ok(),
            "tour {round} : artefact supprime"
        );
        done_step(&storage, writer, "lint", std::slice::from_ref(&written)).await;
    }
}

// --- T04 : projets, instantanés, documents ---

fn github_source(slug: &str) -> ProjectSource {
    ProjectSource::Github {
        repo: RepoSlug::try_from(slug.to_owned()).unwrap_or_else(|e| panic!("{e}")),
    }
}

fn doc_path(p: &str) -> qmp_domain::RelativeDocPath {
    qmp_domain::RelativeDocPath::try_from(p.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

#[tokio::test]
async fn registering_the_same_source_twice_returns_the_same_project() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let source = github_source("owner/app");
    let main = qmp_domain::GitRef::try_from("main".to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let dev = qmp_domain::GitRef::try_from("dev".to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let (id, created) = storage
        .register_project(&source, &main, Some(42))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(created);
    let (again, created) = storage
        .register_project(&source, &dev, None)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(!created);
    assert_eq!(again, id);
    let record = storage
        .project(id)
        .await
        .unwrap_or_else(|e| panic!("{e}"))
        .unwrap_or_else(|| panic!("projet"));
    assert_eq!(record.git_ref, Some(dev));
    assert_eq!(
        record.github_id,
        Some(42),
        "identifiant inconnu : l'ancien est garde"
    );
    assert_eq!(record.source, source);
}

#[tokio::test]
async fn documents_are_idempotent_replaceable_and_validated_ones_are_frozen() {
    use qmp_contracts::api::ReceiptStatus;
    use qmp_domain::{DocumentKind, Provenance};
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let main = qmp_domain::GitRef::try_from("main".to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let (project, _) = storage
        .register_project(&github_source("owner/docs"), &main, None)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let sha = CommitSha::try_from(SHA.to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let version = storage
        .ensure_version(project, &sha)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let manifest = storage
        .attach_snapshot(version, b"{\"manifeste\":1}")
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        storage.version_snapshot(project, &sha).await.ok(),
        Some(Some((version, manifest.clone())))
    );
    // Un second manifeste différent n'écrase pas le premier et ne laisse pas d'orphelin.
    assert_eq!(
        storage.attach_snapshot(version, b"autre").await.ok(),
        Some(manifest)
    );

    let spec = doc_path("SPEC.md");
    let put = |content: &'static [u8], provenance| {
        let storage = &storage;
        let spec = spec.clone();
        async move {
            storage
                .put_document(
                    version,
                    &spec,
                    DocumentKind::Specification,
                    provenance,
                    content,
                )
                .await
        }
    };
    assert_eq!(
        put(b"v1", Provenance::Inferred).await.ok(),
        Some(ReceiptStatus::Created)
    );
    assert_eq!(
        put(b"v1", Provenance::Inferred).await.ok(),
        Some(ReceiptStatus::Unchanged)
    );
    assert_eq!(
        put(b"v2", Provenance::Inferred).await.ok(),
        Some(ReceiptStatus::Replaced)
    );
    // Validé par l'utilisateur : le skill ne peut plus le remplacer.
    assert_eq!(
        put(b"v2", Provenance::Validated).await.ok(),
        Some(ReceiptStatus::Replaced)
    );
    assert!(matches!(
        put(b"v3", Provenance::Inferred).await,
        Err(StorageError::AlreadyExists(_))
    ));
    assert_eq!(
        storage.document_summary(version).await.ok(),
        Some(vec![(DocumentKind::Specification, Provenance::Validated)])
    );
    storage.close().await;
    // Seuls le manifeste et la version courante du document restent stockés.
    let mut conn = raw_connection(dir.path()).await;
    let artifacts: i64 = sqlx::query_scalar("SELECT count(*) FROM artifacts")
        .fetch_one(&mut conn)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(artifacts, 2);
}

#[tokio::test]
async fn a_document_batch_is_all_or_nothing() {
    use qmp_contracts::api::ReceiptStatus;
    use qmp_domain::{DocumentKind, Provenance};
    use qmp_storage::NewDocument;
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let main = qmp_domain::GitRef::try_from("main".to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let (project, _) = storage
        .register_project(&github_source("owner/batch"), &main, None)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let sha = CommitSha::try_from(SHA.to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let version = storage
        .ensure_version(project, &sha)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let spec = doc_path("SPEC.md");
    let readme = doc_path("README.md");
    let doc = |path, provenance, content| NewDocument {
        path,
        kind: DocumentKind::Specification,
        provenance,
        content,
    };
    assert_eq!(
        storage
            .put_documents(version, &[doc(&spec, Provenance::Validated, b"valide")])
            .await
            .ok(),
        Some(vec![ReceiptStatus::Created])
    );
    // Un document nouveau puis la modification d'un document validé : le lot entier est refusé.
    let refused = storage
        .put_documents(
            version,
            &[
                doc(&readme, Provenance::Inferred, b"neuf"),
                doc(&spec, Provenance::Inferred, b"autre"),
            ],
        )
        .await;
    assert!(matches!(refused, Err(StorageError::AlreadyExists(_))));
    assert_eq!(
        storage.document_summary(version).await.ok(),
        Some(vec![(DocumentKind::Specification, Provenance::Validated)])
    );
    // Un lot valide est accepté en entier, statut par document.
    assert_eq!(
        storage
            .put_documents(
                version,
                &[
                    doc(&readme, Provenance::Inferred, b"neuf"),
                    doc(&spec, Provenance::Validated, b"valide"),
                ],
            )
            .await
            .ok(),
        Some(vec![ReceiptStatus::Created, ReceiptStatus::Unchanged])
    );
    storage.close().await;
    let mut conn = raw_connection(dir.path()).await;
    let documents: i64 = sqlx::query_scalar("SELECT count(*) FROM documents")
        .fetch_one(&mut conn)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(documents, 2);
}

#[tokio::test]
async fn purge_keeps_artifacts_still_referenced_by_documents_or_snapshots() {
    use qmp_domain::{DocumentKind, Provenance};
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let main = qmp_domain::GitRef::try_from("main".to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let (project, _) = storage
        .register_project(&github_source("owner/shared"), &main, None)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let sha = CommitSha::try_from(SHA.to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let version = storage
        .ensure_version(project, &sha)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    storage
        .put_document(
            version,
            &doc_path("SPEC.md"),
            DocumentKind::Specification,
            Provenance::Documented,
            b"commun",
        )
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let snapshot = storage
        .attach_snapshot(version, b"manifeste partage")
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    // Une campagne produit les mêmes contenus comme preuves, puis est purgée.
    let campaign = running_campaign(&storage).await;
    let shared = put(&storage, campaign, b"commun").await;
    let same_as_snapshot = put(&storage, campaign, b"manifeste partage").await;
    assert_eq!(same_as_snapshot, snapshot);
    done_step(&storage, campaign, "s", &[shared.clone(), snapshot.clone()]).await;
    storage
        .transition_campaign(campaign, CampaignState::Completed)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let manifest = put(&storage, campaign, b"export").await;
    storage
        .record_verified_export(campaign, &manifest)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let report = storage
        .purge_campaign(campaign, PurgeOptions::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(report.removed_artifacts, vec![manifest]);
    assert!(storage.artifacts().verify(&shared).is_ok());
    assert!(storage.artifacts().verify(&snapshot).is_ok());
}

// --- Résultats (T10) ---

fn result_of(campaign: CampaignId) -> CampaignResult {
    CampaignResult {
        campaign_id: campaign,
        commit_sha: CommitSha::try_from(SHA.to_owned()).unwrap_or_else(|e| panic!("{e}")),
        plan_sha256: ArtifactRef::try_from("0".repeat(64)).unwrap_or_else(|e| panic!("{e}")),
        controls_summary: StatusCounts::default(),
        requirements_summary: StatusCounts::default(),
        controls: Vec::new(),
        requirements: Vec::new(),
        unverified: Vec::new(),
        limits: vec![Limit::NotACertification],
        budget: BudgetUse {
            allowed_seconds: 60,
            used_seconds: 1,
            exhausted: false,
        },
        ai: None,
        comparison: None,
    }
}

#[tokio::test]
async fn a_result_completes_a_running_campaign_once_and_is_purged_with_it() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    let result = result_of(campaign);
    assert_eq!(storage.campaign_result(campaign).await.ok(), Some(None));
    let digest = storage
        .complete_campaign(campaign, &result)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        storage.campaign(campaign).await.ok().map(|c| c.state),
        Some(CampaignState::Completed)
    );
    assert_eq!(
        storage.campaign_result(campaign).await.ok(),
        Some(Some(result.clone()))
    );
    assert!(
        storage.complete_campaign(campaign, &result).await.is_err(),
        "un seul resultat par campagne"
    );
    let manifest = put(&storage, campaign, b"manifeste").await;
    storage
        .record_verified_export(campaign, &manifest)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    storage
        .purge_campaign(campaign, PurgeOptions::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(storage.campaign_result(campaign).await.ok(), Some(None));
    assert!(!object_path(dir.path(), &digest).exists());
}

#[tokio::test]
async fn a_cancelled_campaign_receives_no_result() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let campaign = running_campaign(&storage).await;
    storage
        .transition_campaign(campaign, CampaignState::Cancelled)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    // Erreurs que le moteur reconnaît comme une annulation, et non comme un échec interne.
    let refused = storage
        .complete_campaign(campaign, &result_of(campaign))
        .await;
    assert!(
        matches!(
            refused,
            Err(StorageError::WrongState { .. } | StorageError::CampaignClosed(_))
        ),
        "{refused:?}"
    );
    assert_eq!(storage.campaign_result(campaign).await.ok(), Some(None));
}

#[tokio::test]
async fn only_running_campaigns_are_paused_after_a_restart() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let (interrupted, cancelled) = (
        running_campaign(&storage).await,
        running_campaign(&storage).await,
    );
    storage
        .transition_campaign(cancelled, CampaignState::Cancelled)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    storage.close().await;
    let storage = open(dir.path()).await;
    assert_eq!(
        storage.pause_interrupted().await.ok(),
        Some(vec![interrupted])
    );
    assert_eq!(storage.pause_interrupted().await.ok(), Some(Vec::new()));
    for (id, expected) in [
        (interrupted, CampaignState::Paused),
        (cancelled, CampaignState::Cancelled),
    ] {
        assert_eq!(
            storage.campaign(id).await.ok().map(|c| c.state),
            Some(expected)
        );
    }
}

// --- Cache des avis IA (T11) ---

#[tokio::test]
async fn ai_cache_entries_are_shared_verified_and_purged_with_their_campaign() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let key = "c".repeat(64);
    let (owner, proof, manifest) = exported_campaign(&storage, b"preuve").await;
    let _ = (proof, manifest);
    assert_eq!(storage.ai_cached(&key).await.ok(), Some(None));
    // Entrée créée par une autre campagne, encore en cours, puis réutilisée.
    let writer = running_campaign(&storage).await;
    let record = put(&storage, writer, b"{\"answer\":1}").await;
    storage
        .remember_ai(writer, &key, &record)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    // Une clé déjà présente est conservée.
    let other = put(&storage, writer, b"{\"answer\":2}").await;
    storage
        .remember_ai(writer, &key, &other)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        storage.ai_cached(&key).await.ok(),
        Some(Some(b"{\"answer\":1}".to_vec()))
    );
    assert!(storage.remember_ai(writer, "court", &record).await.is_err());
    // Artefact altéré : absence de cache, l'appel sera refait.
    fs::write(object_path(dir.path(), &record), b"altere").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(storage.ai_cached(&key).await.ok(), Some(None));
    fs::write(object_path(dir.path(), &record), b"{\"answer\":1}")
        .unwrap_or_else(|e| panic!("{e}"));
    // Purger une autre campagne ne touche pas au cache.
    storage
        .purge_campaign(owner, PurgeOptions::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(storage.ai_cached(&key).await, Ok(Some(_))));
    // Purger la campagne qui l'a produit le supprime, avec son artefact.
    storage
        .transition_campaign(writer, CampaignState::Completed)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let manifest = put(&storage, writer, b"manifeste ia").await;
    storage
        .record_verified_export(writer, &manifest)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let report = storage
        .purge_campaign(writer, PurgeOptions::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(report.removed_artifacts.contains(&record));
    assert_eq!(storage.ai_cached(&key).await.ok(), Some(None));
    assert!(!object_path(dir.path(), &record).exists());
}

#[tokio::test]
async fn lists_are_recent_first_and_bounded() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let storage = open(dir.path()).await;
    let empty = storage.campaigns().await.unwrap_or_else(|e| panic!("{e}"));
    assert!(empty.campaigns.is_empty() && !empty.truncated);
    let mut ids = Vec::new();
    for _ in 0..qmp_contracts::api::MAX_LISTED {
        ids.push(running_campaign(&storage).await);
    }
    let full = storage.campaigns().await.unwrap_or_else(|e| panic!("{e}"));
    assert!(!full.truncated);
    ids.push(running_campaign(&storage).await);
    let list = storage.campaigns().await.unwrap_or_else(|e| panic!("{e}"));
    assert!(list.truncated);
    let listed: Vec<CampaignId> = list.campaigns.iter().map(|c| c.id).collect();
    let expected: Vec<CampaignId> = ids.iter().rev().copied().take(200).collect();
    assert_eq!(listed, expected);
    assert_eq!(list.campaigns[0].state, CampaignState::Running);
    let projects = storage.projects().await.unwrap_or_else(|e| panic!("{e}"));
    assert!(projects.truncated);
    assert_eq!(projects.projects.len(), 200);
    assert_eq!(projects.projects[0].id, list.campaigns[0].project_id);
    assert_eq!(projects.projects[0].source, list.campaigns[0].source);
}
