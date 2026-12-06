//! Plans de campagne : approbation unique, révision, reprise sans élargissement implicite.

use std::path::Path;

use qmp_contracts::{
    api::{CampaignId, CampaignScope, ProjectId, ProjectSource},
    gateway::ArtifactRef,
    plan::{AiProvider, CampaignPlan, Permission},
};
use qmp_domain::{CampaignState, CommitSha, RepoSlug};
use qmp_storage::{PurgeOptions, Storage, StorageError, VersionId};
use serde_json::json;
use sqlx::{Connection, SqliteConnection};
use tempfile::TempDir;
use uuid::Uuid;

const SHA: &str = "460bbbb847ee2fdaa06fdfce7432c12e6a270383";

fn plan(cpus: u32, providers: &[AiProvider]) -> CampaignPlan {
    let cloud = providers.iter().any(|p| p.is_cloud());
    serde_json::from_value(json!({
        "commit_sha": SHA,
        "axes": ["functional"],
        "components": [{"root": ".", "language": "rust", "manifests": ["Cargo.toml"],
                        "lockfiles": ["Cargo.lock"], "frameworks": [], "selected": true}],
        "unverified": [],
        "controls": [{"component": ".", "axis": "functional", "tool": "cargo_test", "status": "planned"}],
        "tools": [{"tool": "cargo_test"}],
        "images": [{"language": "rust", "reference": "docker.io/library/rust"}],
        "downloads": ["crates_io"],
        "network": {"preparation": true, "tests": false},
        "resources": {"cpus": cpus, "memory_mib": 4096, "disk_mib": 10240, "wall_clock_minutes": 60},
        "ai": {"providers": providers, "cloud_data": cloud}
    }))
    .unwrap_or_else(|e| panic!("{e}"))
}

async fn setup(dir: &Path) -> (Storage, VersionId) {
    let storage = Storage::open(dir).await.unwrap_or_else(|e| panic!("{e}"));
    let project = ProjectId(Uuid::new_v4());
    let source = ProjectSource::Github {
        repo: RepoSlug::try_from("owner/plans".to_owned()).unwrap_or_else(|e| panic!("{e}")),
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
    (storage, version)
}

async fn create(
    storage: &Storage,
    version: VersionId,
    p: &CampaignPlan,
) -> (CampaignId, ArtifactRef) {
    let id = CampaignId(Uuid::new_v4());
    let sha = storage
        .create_planned_campaign(id, version, &CampaignScope::Automatic {}, p)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    (id, sha)
}

async fn state(storage: &Storage, id: CampaignId) -> CampaignState {
    storage
        .campaign(id)
        .await
        .unwrap_or_else(|e| panic!("{e}"))
        .state
}

#[tokio::test]
async fn a_planned_campaign_awaits_one_approval_of_the_exact_plan() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let (storage, version) = setup(dir.path()).await;
    let (id, sha) = create(&storage, version, &plan(2, &[])).await;
    assert_eq!(state(&storage, id).await, CampaignState::AwaitingApproval);
    let stored = storage
        .campaign_plan(id)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((stored.sha256.clone(), stored.revision), (sha.clone(), 1));
    assert!(stored.approved.is_none());

    // Une empreinte périmée ou inventée ne vaut pas approbation.
    let other = ArtifactRef::try_from("f".repeat(64)).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.approve_plan(id, &other).await,
        Err(StorageError::PlanMismatch)
    ));
    assert_eq!(state(&storage, id).await, CampaignState::AwaitingApproval);
    // Reprendre sans approbation est refusé (pas en pause, et jamais approuvé).
    assert!(matches!(
        storage.resume_campaign(id).await,
        Err(StorageError::WrongState { .. })
    ));

    assert_eq!(
        storage.approve_plan(id, &sha).await.ok(),
        Some(CampaignState::Running)
    );
    // Réapprouver le même plan est sans effet ; la révision d'une campagne en cours est refusée.
    assert_eq!(
        storage.approve_plan(id, &sha).await.ok(),
        Some(CampaignState::Running)
    );
    assert!(matches!(
        storage
            .revise_plan(id, &CampaignScope::Automatic {}, &plan(4, &[]))
            .await,
        Err(StorageError::WrongState { .. })
    ));
    let stored = storage
        .campaign_plan(id)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(stored.approved.map(|(_, s)| s), Some(sha));
}

#[tokio::test]
async fn resume_requires_a_new_approval_only_when_permissions_widen() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let (storage, version) = setup(dir.path()).await;
    let (id, sha) = create(&storage, version, &plan(2, &[])).await;
    storage
        .approve_plan(id, &sha)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    storage
        .transition_campaign(id, CampaignState::Paused)
        .await
        .unwrap_or_else(|e| panic!("{e}"));

    // Révision plus étroite : couverte par l'approbation existante.
    storage
        .revise_plan(id, &CampaignScope::Automatic {}, &plan(1, &[]))
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        storage.resume_campaign(id).await.ok(),
        Some(CampaignState::Running)
    );
    storage
        .transition_campaign(id, CampaignState::Paused)
        .await
        .unwrap_or_else(|e| panic!("{e}"));

    // Révision plus large : reprise refusée, permissions élargies nommées.
    let wide = plan(8, &[AiProvider::Codex]);
    storage
        .revise_plan(id, &CampaignScope::Automatic {}, &wide)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    match storage.resume_campaign(id).await {
        Err(StorageError::ApprovalRequired(widened)) => assert_eq!(
            widened,
            vec![
                Permission::Resources,
                Permission::AiProviders,
                Permission::CloudData
            ]
        ),
        other => panic!("reprise acceptee : {other:?}"),
    }
    assert_eq!(state(&storage, id).await, CampaignState::Paused);

    // Nouvelle approbation du plan élargi : enregistrée, la reprise reste explicite.
    let stored = storage
        .campaign_plan(id)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(stored.revision, 3);
    assert_eq!(
        storage.approve_plan(id, &stored.sha256).await.ok(),
        Some(CampaignState::Paused)
    );
    assert_eq!(
        storage.resume_campaign(id).await.ok(),
        Some(CampaignState::Running)
    );
}

#[tokio::test]
async fn a_tampered_plan_is_detected_on_read() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let (storage, version) = setup(dir.path()).await;
    let (id, sha) = create(&storage, version, &plan(2, &[])).await;
    storage.close().await;
    let url = format!("sqlite://{}", dir.path().join(Storage::DB_FILE).display());
    let mut conn = SqliteConnection::connect(&url)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    // Élargir le budget directement en base, sans passer par une révision.
    sqlx::query(
        "UPDATE campaign_plans SET plan_json = json_set(plan_json, '$.resources.cpus', 16)",
    )
    .execute(&mut conn)
    .await
    .unwrap_or_else(|e| panic!("{e}"));
    conn.close().await.unwrap_or_else(|e| panic!("{e}"));
    let storage = Storage::open(dir.path())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        storage.campaign_plan(id).await,
        Err(StorageError::Corrupted(_))
    ));
    assert!(matches!(
        storage.approve_plan(id, &sha).await,
        Err(StorageError::Corrupted(_))
    ));
}

#[tokio::test]
async fn purging_a_campaign_deletes_its_current_and_approved_plans() {
    let dir = TempDir::new().unwrap_or_else(|e| panic!("{e}"));
    let (storage, version) = setup(dir.path()).await;
    let (id, sha) = create(&storage, version, &plan(2, &[AiProvider::Ollama])).await;
    storage
        .approve_plan(id, &sha)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    storage
        .transition_campaign(id, CampaignState::Completed)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let manifest = storage
        .put_artifact(id, &b"manifeste d'export"[..])
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    storage
        .record_verified_export(id, &manifest)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    storage
        .purge_campaign(id, PurgeOptions::default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(state(&storage, id).await, CampaignState::Purged);
    assert!(matches!(
        storage.campaign_plan(id).await,
        Err(StorageError::NotFound(_))
    ));
    storage.close().await;
    let url = format!("sqlite://{}", dir.path().join(Storage::DB_FILE).display());
    let mut conn = SqliteConnection::connect(&url)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM campaign_plans")
        .fetch_one(&mut conn)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(left, 0);
}
