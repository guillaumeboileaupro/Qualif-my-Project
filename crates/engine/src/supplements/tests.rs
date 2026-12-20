//! Validation des lots de tests complémentaires.

use qmp_contracts::{
    api::{AiRequest, AxisSet, CampaignId, CampaignScope},
    gateway::SnapshotFile,
    plan::{ComponentRoot, PatchedFile, Permission, PlannedPatch},
};
use qmp_domain::{CommitSha, RelativeDocPath};

use super::*;
use crate::build_plan;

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

/// Dépôt mixte : Python à la racine, Rust dans `core`, Node dans `web`.
fn repo() -> SnapshotManifest {
    manifest(&[
        "pyproject.toml",
        "app.py",
        "tests/test_app.py",
        "core/Cargo.toml",
        "core/Cargo.lock",
        "core/src/lib.rs",
        "core/tests/it.rs",
        "web/package.json",
        "web/index.js",
    ])
}

/// Composant Python seul, dans un sous-dossier.
fn svc() -> SnapshotManifest {
    manifest(&["svc/pyproject.toml", "svc/svc.py", "other/readme.txt"])
}

fn plan(m: &SnapshotManifest, axes: &[Axis]) -> CampaignPlan {
    let scope = CampaignScope::Custom {
        axes: AxisSet::try_from(axes.to_vec()).unwrap_or_else(|e| panic!("{e}")),
        components: None,
    };
    build_plan(m, &scope, &AiRequest::default(), None).unwrap_or_else(|e| panic!("{e}"))
}

fn root(path: &str) -> ComponentRoot {
    ComponentRoot::try_from(path.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

fn request(component: &str, tool: Tool, files: &[(&str, &str)]) -> SupplementRequest {
    SupplementRequest {
        component: root(component),
        tool,
        files: files
            .iter()
            .map(|(p, c)| OverlayFile {
                path: RelativeDocPath::try_from((*p).to_owned()).unwrap_or_else(|e| panic!("{e}")),
                content: (*c).to_owned(),
            })
            .collect(),
    }
}

fn check(m: &SnapshotManifest, p: &CampaignPlan, r: &SupplementRequest) -> Option<Validated> {
    validate(p, m, r).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn a_valid_batch_is_canonical_and_identified_by_its_digest() {
    let m = repo();
    let p = plan(&m, &[Axis::Functional]);
    let r = request(
        ".",
        Tool::Pytest,
        &[
            ("tests/test_z.py", "def test_f01(): pass\n"),
            ("tests/extra/test_a.py", ""),
        ],
    );
    let v = check(&m, &p, &r).unwrap_or_else(|| panic!("lot attendu"));
    let files: Vec<&str> = v
        .planned
        .files
        .iter()
        .map(RelativeDocPath::as_str)
        .collect();
    assert_eq!(files, ["tests/extra/test_a.py", "tests/test_z.py"]);
    assert_eq!(
        v.planned.overlay,
        digest(&v.bytes).unwrap_or_else(|e| panic!("{e}"))
    );
    // Même lot dans un autre ordre : même empreinte.
    let mut reversed = r.clone();
    reversed.files.reverse();
    assert_eq!(check(&m, &p, &reversed), Some(v.clone()));
    let stored: Vec<OverlayFile> =
        serde_json::from_slice(&v.bytes).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(stored[1].content, "def test_f01(): pass\n");
    // Composant Python d'un sous-dossier.
    let sub = svc();
    let r = request("svc", Tool::Pytest, &[("svc/tests/test_f02.py", "")]);
    assert!(check(&sub, &plan(&sub, &[Axis::Functional]), &r).is_some());
    // Liste vide : retrait.
    assert_eq!(check(&m, &p, &request(".", Tool::Pytest, &[])), None);
}

#[test]
fn unsupported_tools_and_unplanned_controls_are_refused() {
    let m = repo();
    let functional = plan(&m, &[Axis::Functional]);
    let security = plan(&m, &[Axis::Security]);
    let cases = [
        (
            &functional,
            request("web", Tool::NpmTest, &[("web/a.test.js", "")]),
            SupplementError::UnsupportedTool,
        ),
        (
            &functional,
            request(".", Tool::Bandit, &[("t.py", "")]),
            SupplementError::UnsupportedTool,
        ),
        // Rust : rien ne relie un test à son fichier.
        (
            &functional,
            request("core", Tool::CargoTest, &[("core/tests/f02.rs", "")]),
            SupplementError::UnsupportedTool,
        ),
        (
            &security,
            request(".", Tool::Pytest, &[("tests/test_n.py", "")]),
            SupplementError::NotPlanned,
        ),
        (
            &functional,
            request("web", Tool::Pytest, &[("web/test_n.py", "")]),
            SupplementError::NotPlanned,
        ),
    ];
    for (p, r, expected) in cases {
        assert_eq!(validate(p, &m, &r), Err(expected), "{r:?}");
    }
}

#[test]
fn files_must_be_new_test_files_inside_the_component() {
    let m = repo();
    let p = plan(&m, &[Axis::Functional]);
    let refused = |component: &str, tool: Tool, path: &str| {
        validate(&p, &m, &request(component, tool, &[(path, "x")])).err()
    };
    let exists = |p: &str| Some(SupplementError::Exists(p.to_owned()));
    // Un test existant n'est jamais remplacé.
    assert_eq!(
        refused(".", Tool::Pytest, "tests/test_app.py"),
        exists("tests/test_app.py")
    );
    // Sous un fichier, ou à la place d'un dossier.
    assert_eq!(
        refused(".", Tool::Pytest, "app.py/test_x.py"),
        exists("app.py/test_x.py")
    );
    let dir = manifest(&["pyproject.toml", "pkg.py/inner.txt"]);
    let p2 = plan(&dir, &[Axis::Functional]);
    assert_eq!(
        validate(&p2, &dir, &request(".", Tool::Pytest, &[("pkg.py", "x")])).err(),
        exists("pkg.py")
    );
    // Hors du composant.
    let sub = svc();
    let sub_plan = plan(&sub, &[Axis::Functional]);
    let in_svc = |path: &str| {
        validate(
            &sub_plan,
            &sub,
            &request("svc", Tool::Pytest, &[(path, "x")]),
        )
        .err()
    };
    assert_eq!(in_svc("svc/svc.py"), exists("svc/svc.py"));
    assert_eq!(
        in_svc("other/test_x.py"),
        Some(SupplementError::OutsideComponent(
            "other/test_x.py".to_owned()
        ))
    );
    assert_eq!(
        in_svc("svc/setup.cfg"),
        Some(SupplementError::NotATestFile("svc/setup.cfg".to_owned()))
    );
    // Non reconnu par l'outil : jamais de configuration.
    for (component, tool, path) in [
        (".", Tool::Pytest, "pytest.ini"),
        (".", Tool::Pytest, "tests/data.PY"),
    ] {
        assert_eq!(
            refused(component, tool, path),
            Some(SupplementError::NotATestFile(path.to_owned()))
        );
    }
    // En double.
    let twice = request(".", Tool::Pytest, &[("t_a.py", "1"), ("t_a.py", "2")]);
    assert_eq!(
        validate(&p, &m, &twice),
        Err(SupplementError::Duplicate("t_a.py".to_owned()))
    );
}

#[test]
fn batches_are_bounded() {
    let m = repo();
    let p = plan(&m, &[Axis::Functional]);
    let names: Vec<String> = (0..=MAX_SUPPLEMENT_FILES)
        .map(|i| format!("t{i}.py"))
        .collect();
    let many: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    assert_eq!(
        validate(&p, &m, &request(".", Tool::Pytest, &many)),
        Err(SupplementError::TooLarge)
    );
    assert!(validate(&p, &m, &request(".", Tool::Pytest, &many[1..])).is_ok());
    let big = "x".repeat(MAX_OVERLAY_BYTES);
    assert_eq!(
        validate(
            &p,
            &m,
            &request(".", Tool::Pytest, &[("t.py", big.as_str())])
        ),
        Err(SupplementError::TooLarge)
    );
}

#[test]
fn a_new_or_changed_batch_needs_a_new_approval_and_survives_revisions() {
    let m = repo();
    let approved = plan(&m, &[Axis::Functional, Axis::Security]);
    let r = request(".", Tool::Pytest, &[("tests/test_n.py", "a")]);
    let v = check(&m, &approved, &r);
    let with = with_supplement(&approved, &r, v.map(|v| v.planned));
    assert_eq!(with.supplements.len(), 1);
    assert_eq!(with.widenings(&approved), [Permission::Supplements]);
    assert!(with.widenings(&with).is_empty());
    // Contenu modifié : nouvelle approbation.
    let changed = request(".", Tool::Pytest, &[("tests/test_n.py", "b")]);
    let other = with_supplement(
        &with,
        &changed,
        check(&m, &with, &changed).map(|v| v.planned),
    );
    assert_eq!(other.supplements.len(), 1);
    assert_eq!(other.widenings(&with), [Permission::Supplements]);
    // Retrait : restriction, sans nouvelle approbation.
    let removed = with_supplement(&with, &r, None);
    assert!(removed.supplements.is_empty() && removed.widenings(&with).is_empty());
    // Révision : conservé si le contrôle fonctionnel reste prévu, sinon abandonné.
    let kept = carry_over(&with, plan(&m, &[Axis::Functional]));
    assert_eq!(kept.supplements, with.supplements);
    let dropped = carry_over(&with, plan(&m, &[Axis::Security]));
    assert!(dropped.supplements.is_empty());
}

#[test]
fn a_batch_never_meets_the_patch_which_revisions_keep() {
    let m = repo();
    let mut patched = plan(&m, &[Axis::Functional]);
    let file = |p: &str| PatchedFile {
        path: RelativeDocPath::try_from(p.to_owned()).unwrap_or_else(|e| panic!("{e}")),
        base_sha256: None,
    };
    patched.patch = Some(PlannedPatch {
        base_campaign: CampaignId(uuid::Uuid::nil()),
        overlay: ArtifactRef::try_from("e".repeat(64)).unwrap_or_else(|e| panic!("{e}")),
        files: vec![file("fresh/mod.py"), file("tests/a.py")],
    });
    for conflict in ["tests/a.py", "tests/a.py/test_x.py", "fresh/mod.py"] {
        let r = request(".", Tool::Pytest, &[(conflict, "x")]);
        assert!(
            matches!(validate(&patched, &m, &r), Err(SupplementError::Exists(_))),
            "{conflict}"
        );
    }
    let r = request(".", Tool::Pytest, &[("tests/test_n.py", "x")]);
    assert!(check(&m, &patched, &r).is_some());
    let revised = carry_over(&patched, plan(&m, &[Axis::Functional]));
    assert_eq!(revised.patch, patched.patch);
    assert!(revised.widenings(&patched).is_empty());
    let unpatched = plan(&m, &[Axis::Functional]);
    assert_eq!(patched.widenings(&unpatched), [Permission::Patch]);
}
