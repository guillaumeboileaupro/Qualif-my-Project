use qmp_contracts::{
    api::{AiRequest, AxisSet, CampaignScope},
    gateway::{ArtifactRef, SnapshotFile, SnapshotManifest},
    plan::{
        AiProvider, ComponentRoot, DownloadSource, Language, Permission, PlannedStatus,
        ResourceBudget, Tool,
    },
};
use qmp_domain::{Axis, CommitSha, RelativeDocPath};

use super::*;

const SHA: &str = "460bbbb847ee2fdaa06fdfce7432c12e6a270383";

fn manifest(paths: &[&str]) -> SnapshotManifest {
    let sha = CommitSha::try_from(SHA.to_owned()).unwrap_or_else(|e| panic!("{e}"));
    SnapshotManifest {
        commit_sha: sha.clone(),
        files: paths
            .iter()
            .map(|p| SnapshotFile {
                path: RelativeDocPath::try_from((*p).to_owned()).unwrap_or_else(|e| panic!("{e}")),
                executable: false,
                size: 1,
                sha256: ArtifactRef::try_from("0".repeat(64)).unwrap_or_else(|e| panic!("{e}")),
                git_oid: sha.clone(),
            })
            .collect(),
        rejected: Vec::new(),
    }
}

fn mixed() -> SnapshotManifest {
    manifest(&[
        "Cargo.toml",
        "Cargo.lock",
        "src/main.rs",
        "web/package.json",
        "web/tsconfig.json",
        "web/src/app.ts",
        "api/pyproject.toml",
        "api/app.py",
        "legacy/Main.java",
    ])
}

fn automatic() -> CampaignScope {
    CampaignScope::Automatic {}
}

fn custom(axes: &[Axis], components: Option<&[&str]>) -> CampaignScope {
    CampaignScope::Custom {
        axes: AxisSet::try_from(axes.to_vec()).unwrap_or_else(|e| panic!("{e}")),
        components: components.map(|c| {
            c.iter()
                .map(|r| ComponentRoot::try_from((*r).to_owned()).unwrap_or_else(|e| panic!("{e}")))
                .collect()
        }),
    }
}

fn plan(m: &SnapshotManifest, scope: &CampaignScope, ai: &AiRequest) -> CampaignPlan {
    build_plan(m, scope, ai, None).unwrap_or_else(|e| panic!("{e}"))
}

fn digest(p: &CampaignPlan) -> ArtifactRef {
    canonical(p).unwrap_or_else(|e| panic!("{e}")).1
}

#[test]
fn same_input_gives_the_same_plan_and_digest() {
    let m = mixed();
    let first = plan(&m, &automatic(), &AiRequest::default());
    let mut shuffled = m.clone();
    shuffled.files.reverse();
    let second = plan(&shuffled, &automatic(), &AiRequest::default());
    assert_eq!(first, second);
    assert_eq!(digest(&first), digest(&second));
}

#[test]
fn automatic_plan_is_explicit_for_a_mixed_repository() {
    let p = plan(&mixed(), &automatic(), &AiRequest::default());
    let components: Vec<_> = p
        .components
        .iter()
        .map(|c| (c.root.as_str(), c.language, c.selected))
        .collect();
    assert_eq!(
        components,
        vec![
            (".", Language::Rust, true),
            ("api", Language::Python, true),
            ("web", Language::Typescript, true)
        ]
    );
    assert_eq!(p.axes.len(), 4);
    // Java : signalé non vérifié, aucun contrôle.
    assert_eq!(p.unverified.len(), 1);
    assert_eq!(p.unverified[0].language, Language::Jvm);
    assert!(p.controls.iter().all(|c| c.component.as_str() != "legacy"));
    // Robustesse et performances : mesurées avec l'outil de test du composant (T10).
    assert!(
        p.controls
            .iter()
            .all(|c| c.status == PlannedStatus::Planned && c.tool.is_some())
    );
    for axis in [Axis::Robustness, Axis::Performance] {
        let tools: Vec<_> = p
            .controls
            .iter()
            .filter(|c| c.axis == axis)
            .filter_map(|c| c.tool)
            .collect();
        assert_eq!(
            tools,
            [Tool::CargoTest, Tool::Pytest, Tool::NpmTest],
            "{axis:?}"
        );
    }
    let tools: Vec<Tool> = p.tools.iter().map(|t| t.tool).collect();
    assert_eq!(
        tools,
        vec![
            Tool::Pytest,
            Tool::PipAudit,
            Tool::Bandit,
            Tool::NpmTest,
            Tool::NpmAudit,
            Tool::CargoTest,
            Tool::CargoAudit,
            Tool::Gitleaks
        ]
    );
    // Secrets : une recherche sur tout le dépôt, Java compris, avec sa propre image sans langage.
    let secrets: Vec<_> = p
        .controls
        .iter()
        .filter(|c| c.tool == Some(Tool::Gitleaks))
        .map(|c| (c.component.as_str(), c.axis))
        .collect();
    assert_eq!(secrets, [(".", Axis::Security)]);
    assert!(
        p.images
            .iter()
            .any(|i| i.language.is_none() && i.reference == qmp_adapters::secrets::REFERENCE)
    );
    // Outils et images figés pour Python (T07), JS/TS (T08) et Rust (T09).
    assert!(p.tools.iter().all(|t| t.version.is_some()), "{:?}", p.tools);
    assert!(
        p.images.iter().all(|i| i.digest.is_some()),
        "{:?}",
        p.images
    );
    assert!(
        p.tools
            .iter()
            .any(|t| t.version.as_deref() == Some("9.2.0"))
    );
    assert_eq!(p.images.len(), 4);
    assert_eq!(p.downloads.len(), 6);
    assert!(p.network.preparation && !p.network.tests);
    assert_eq!(p.resources, ResourceBudget::DEFAULT);
    assert!(p.ai.providers.is_empty() && !p.ai.cloud_data);
}

#[test]
fn custom_scope_restricts_axes_and_components() {
    let p = plan(
        &mixed(),
        &custom(&[Axis::Security], Some(&["api"])),
        &AiRequest::default(),
    );
    let selected: Vec<_> = p
        .components
        .iter()
        .filter(|c| c.selected)
        .map(|c| c.root.as_str())
        .collect();
    assert_eq!(selected, vec!["api"]);
    assert!(p.controls.iter().all(|c| c.component.as_str() == "api"));
    assert!(p.controls.iter().all(|c| c.axis == Axis::Security));
    // Secrets cherchés dans le seul composant choisi.
    assert!(
        p.controls
            .iter()
            .any(|c| c.tool == Some(Tool::Gitleaks) && c.component.as_str() == "api")
    );
    let downloads: Vec<_> = p.downloads.iter().copied().collect();
    assert_eq!(
        downloads,
        vec![DownloadSource::Pypi, DownloadSource::PypiAdvisories]
    );
}

#[test]
fn unknown_component_consent_and_budget_are_refused() {
    let m = mixed();
    assert_eq!(
        build_plan(
            &m,
            &custom(&[Axis::Functional], Some(&["legacy"])),
            &AiRequest::default(),
            None
        ),
        Err(PlanError::UnknownComponent("legacy".to_owned()))
    );
    let cloud = AiRequest {
        providers: [AiProvider::Codex].into(),
        cloud_data_consent: false,
    };
    assert_eq!(
        build_plan(&m, &automatic(), &cloud, None),
        Err(PlanError::CloudConsentMissing)
    );
    let local = AiRequest {
        providers: [AiProvider::Ollama].into(),
        cloud_data_consent: false,
    };
    assert!(!plan(&m, &automatic(), &local).ai.cloud_data);
    let mut budget = ResourceBudget::DEFAULT;
    budget.cpus = 0;
    assert_eq!(
        build_plan(&m, &automatic(), &AiRequest::default(), Some(budget)),
        Err(PlanError::InvalidResources)
    );
}

#[test]
fn repository_without_supported_technology_only_has_its_secrets_searched() {
    let m = manifest(&["go.mod", "main.go", "README.md"]);
    let p = plan(&m, &automatic(), &AiRequest::default());
    assert!(p.components.is_empty());
    let controls: Vec<_> = p
        .controls
        .iter()
        .map(|c| (c.component.as_str(), c.axis, c.tool, c.status))
        .collect();
    assert_eq!(
        controls,
        [(
            ".",
            Axis::Security,
            Some(Tool::Gitleaks),
            PlannedStatus::Planned
        )]
    );
    // Aucun téléchargement : l'image seule, sans réseau pendant l'analyse.
    assert!(p.downloads.is_empty() && !p.network.preparation);
    assert_eq!(p.unverified.len(), 1);
    // Sans l'axe sécurité, rien à exécuter.
    let functional = plan(
        &m,
        &custom(&[Axis::Functional], None),
        &AiRequest::default(),
    );
    assert!(functional.controls.is_empty() && functional.tools.is_empty());
    assert!(functional.images.is_empty());
}

#[test]
fn approval_is_required_first_then_only_when_permissions_widen() {
    let m = mixed();
    let narrow = plan(
        &m,
        &custom(&[Axis::Functional], Some(&["api"])),
        &AiRequest::default(),
    );
    let first = approval(&narrow, None);
    assert!(first.required && first.approved_plan_sha256.is_none());

    let d = digest(&narrow);
    let same = approval(&narrow, Some((&narrow, &d)));
    assert!(!same.required && same.widened.is_empty());

    // Réduire le périmètre ou le budget n'élargit rien.
    let mut smaller = narrow.clone();
    smaller.resources.memory_mib = 1024;
    assert!(smaller.widenings(&narrow).is_empty());

    let wide = plan(
        &m,
        &automatic(),
        &AiRequest {
            providers: [AiProvider::ClaudeCode].into(),
            cloud_data_consent: true,
        },
    );
    assert_eq!(
        wide.widenings(&narrow),
        vec![
            Permission::Scope,
            Permission::Tools,
            Permission::Images,
            Permission::Downloads,
            Permission::AiProviders,
            Permission::CloudData
        ]
    );
    assert!(narrow.widenings(&wide).is_empty());
    let mut more = narrow.clone();
    more.resources.wall_clock_minutes += 1;
    assert_eq!(more.widenings(&narrow), vec![Permission::Resources]);
    let mut net = narrow.clone();
    net.network.tests = true;
    assert_eq!(net.widenings(&narrow), vec![Permission::Network]);
}
