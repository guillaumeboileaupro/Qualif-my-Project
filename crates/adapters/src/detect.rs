//! Détection par chemins : manifestes, lockfiles et arborescence (F03).

use std::collections::{BTreeMap, BTreeSet};

use qmp_contracts::plan::{
    ComponentRoot, DetectedComponent, Language, MAX_EVIDENCE, UnverifiedReason,
    UnverifiedTechnology,
};
use qmp_domain::RelativeDocPath;

use crate::registry::{AdapterSpec, REGISTRY, UNSUPPORTED_EXTENSIONS, UNSUPPORTED_MARKERS};

/// Dossiers de dépendances ou de sorties générées, ignorés par la détection.
pub const EXCLUDED_DIRS: &[&str] = &[
    ".mypy_cache",
    ".pytest_cache",
    ".tox",
    ".venv",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    "site-packages",
    "target",
    "vendor",
    "venv",
];

/// Résultat de la détection, trié et indépendant de l'ordre des chemins reçus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    /// Composants des écosystèmes pris en charge, triés par racine puis langage.
    pub components: Vec<DetectedComponent>,
    /// Technologies non vérifiées, triées par langage puis raison.
    pub unverified: Vec<UnverifiedTechnology>,
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn extension(path: &str) -> Option<&str> {
    file_name(path)
        .rsplit_once('.')
        .and_then(|(stem, ext)| (!stem.is_empty()).then_some(ext))
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(dir, _)| dir)
}

fn is_excluded(path: &str) -> bool {
    let mut segments: Vec<&str> = path.split('/').collect();
    segments.pop();
    segments.iter().any(|s| EXCLUDED_DIRS.contains(s))
}

/// Dossiers ancêtres stricts d'un chemin, du plus proche à la racine (`.`).
/// `a/b/c.rs` donne `a/b`, `a`, `.` ; `.` n'en a aucun.
fn strict_ancestors(path: &str) -> impl Iterator<Item = &str> {
    let mut current = (path != ".").then_some(path);
    std::iter::from_fn(move || {
        let next = current?.rsplit_once('/').map_or(".", |(dir, _)| dir);
        current = (next != ".").then_some(next);
        Some(next)
    })
}

/// Racine (parmi `roots`, deux à deux non imbriquées) qui contient `path`, s'il y en a une.
fn owner<'r>(roots: &BTreeSet<&'r str>, path: &str) -> Option<&'r str> {
    strict_ancestors(path).find_map(|dir| roots.get(dir).copied())
}

/// Composants d'un adaptateur : un dossier contenant un manifeste, sauf s'il est déjà sous un
/// autre dossier à manifeste du même écosystème (membre d'espace de travail). Coût linéaire en
/// nombre de chemins (fois la profondeur) : chaque chemin est rattaché à sa racine par ses
/// ancêtres, sans comparaison entre racines.
fn components_of<'a>(
    adapter: &AdapterSpec,
    paths: &[&'a RelativeDocPath],
) -> (Vec<DetectedComponent>, BTreeSet<&'a str>) {
    let dirs: BTreeSet<&str> = paths
        .iter()
        .map(|p| p.as_str())
        .filter(|p| adapter.manifests.contains(&file_name(p)))
        .map(parent)
        .collect();
    let roots: BTreeSet<&str> = dirs
        .iter()
        .copied()
        .filter(|dir| !strict_ancestors(dir).any(|a| dirs.contains(a)))
        .collect();
    let mut subtrees: BTreeMap<&str, Vec<&RelativeDocPath>> =
        roots.iter().map(|r| (*r, Vec::new())).collect();
    for path in paths {
        if let Some(root) = owner(&roots, path.as_str()) {
            subtrees.entry(root).or_default().push(path);
        }
    }
    let components = subtrees
        .into_iter()
        .filter_map(|(root, subtree)| {
            let root = ComponentRoot::try_from(root.to_owned()).ok()?;
            let named = |names: &[&str]| -> Vec<RelativeDocPath> {
                subtree
                    .iter()
                    .filter(|p| names.contains(&file_name(p.as_str())))
                    .map(|p| (*p).clone())
                    .collect()
            };
            let root_files: BTreeSet<&str> = subtree
                .iter()
                .map(|p| p.as_str())
                .filter(|p| parent(p) == root.as_str())
                .map(file_name)
                .collect();
            let marker = adapter
                .language_marker
                .and_then(|(name, language)| root_files.contains(name).then_some(language));
            let by_sources = subtree
                .iter()
                .filter_map(|p| {
                    let ext = extension(p.as_str())?;
                    adapter
                        .sources
                        .iter()
                        .find(|(e, _)| *e == ext)
                        .map(|(_, l)| *l)
                })
                .filter(|l| *l != adapter.language)
                .min();
            let mut frameworks: Vec<_> = adapter
                .frameworks
                .iter()
                .filter(|(name, _)| root_files.contains(name))
                .map(|(_, f)| *f)
                .collect();
            frameworks.sort_unstable();
            frameworks.dedup();
            Some(DetectedComponent {
                language: marker.or(by_sources).unwrap_or(adapter.language),
                manifests: named(adapter.manifests),
                lockfiles: named(adapter.lockfiles),
                frameworks,
                selected: true,
                root,
            })
        })
        .collect();
    (components, roots)
}

/// Ajoute un fichier à la technologie non vérifiée `(language, reason)`.
fn note<'a>(
    acc: &mut BTreeMap<(Language, UnverifiedReason), Vec<&'a RelativeDocPath>>,
    language: Language,
    reason: UnverifiedReason,
    path: &'a RelativeDocPath,
) {
    acc.entry((language, reason)).or_default().push(path);
}

/// Détecte les composants et les technologies non vérifiées à partir des chemins de
/// l'instantané. Fonction pure : aucune lecture de contenu, aucun accès au disque.
pub fn detect<'a>(files: impl IntoIterator<Item = &'a RelativeDocPath>) -> Detection {
    let mut paths: Vec<&RelativeDocPath> = files
        .into_iter()
        .filter(|p| !is_excluded(p.as_str()))
        .collect();
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    paths.dedup_by(|a, b| a.as_str() == b.as_str());

    let mut components = Vec::new();
    let mut roots_by_adapter = Vec::with_capacity(REGISTRY.len());
    for adapter in &REGISTRY {
        let (found, roots) = components_of(adapter, &paths);
        components.extend(found);
        roots_by_adapter.push(roots);
    }

    let mut unverified: BTreeMap<(Language, UnverifiedReason), Vec<&RelativeDocPath>> =
        BTreeMap::new();
    for path in &paths {
        let name = file_name(path.as_str());
        let ext = extension(path.as_str());
        if let Some((_, language)) = UNSUPPORTED_MARKERS.iter().find(|(n, _)| *n == name) {
            note(
                &mut unverified,
                *language,
                UnverifiedReason::UnsupportedLanguage,
                path,
            );
            continue;
        }
        let Some(ext) = ext else { continue };
        if let Some((_, language)) = UNSUPPORTED_EXTENSIONS.iter().find(|(e, _)| *e == ext) {
            note(
                &mut unverified,
                *language,
                UnverifiedReason::UnsupportedLanguage,
                path,
            );
            continue;
        }
        for (i, adapter) in REGISTRY.iter().enumerate() {
            let Some((_, language)) = adapter.sources.iter().find(|(e, _)| *e == ext) else {
                continue;
            };
            if owner(&roots_by_adapter[i], path.as_str()).is_none() {
                note(
                    &mut unverified,
                    *language,
                    UnverifiedReason::NoManifest,
                    path,
                );
            }
        }
    }

    components.sort_by(|a, b| (&a.root, a.language).cmp(&(&b.root, b.language)));
    Detection {
        components,
        unverified: unverified
            .into_iter()
            .map(|((language, reason), files)| UnverifiedTechnology {
                language,
                reason,
                file_count: files.len() as u64,
                evidence: files.into_iter().take(MAX_EVIDENCE).cloned().collect(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use qmp_contracts::plan::Framework;

    use super::*;

    fn paths(list: &[&str]) -> Vec<RelativeDocPath> {
        list.iter()
            .map(|p| RelativeDocPath::try_from((*p).to_owned()).unwrap_or_else(|e| panic!("{e}")))
            .collect()
    }

    fn roots(d: &Detection) -> Vec<(&str, Language)> {
        d.components
            .iter()
            .map(|c| (c.root.as_str(), c.language))
            .collect()
    }

    #[test]
    fn mixed_repository_yields_one_component_per_ecosystem_root() {
        let files = paths(&[
            "Cargo.toml",
            "Cargo.lock",
            "crates/core/Cargo.toml",
            "crates/core/src/lib.rs",
            "web/package.json",
            "web/pnpm-lock.yaml",
            "web/tsconfig.json",
            "web/vite.config.ts",
            "web/src/main.ts",
            "tools/py/pyproject.toml",
            "tools/py/app.py",
            "web/node_modules/left-pad/package.json",
            "web/node_modules/left-pad/index.js",
        ]);
        let d = detect(&files);
        assert_eq!(
            roots(&d),
            vec![
                (".", Language::Rust),
                ("tools/py", Language::Python),
                ("web", Language::Typescript)
            ]
        );
        let rust = &d.components[0];
        assert_eq!(
            rust.manifests.len(),
            2,
            "membre d'espace de travail absorbé"
        );
        assert_eq!(rust.lockfiles, paths(&["Cargo.lock"]));
        assert!(d.components[1].lockfiles.is_empty());
        assert_eq!(d.components[2].frameworks, vec![Framework::Vite]);
        assert_eq!(
            d.components[2].manifests,
            paths(&["web/package.json"]),
            "node_modules ignore"
        );
        assert!(d.unverified.is_empty(), "{:?}", d.unverified);
    }

    #[test]
    fn javascript_without_typescript_marker_stays_javascript() {
        let d = detect(&paths(&["package.json", "index.js", "next.config.mjs"]));
        assert_eq!(roots(&d), vec![(".", Language::Javascript)]);
        assert_eq!(d.components[0].frameworks, vec![Framework::Nextjs]);
    }

    #[test]
    fn unsupported_languages_and_loose_sources_are_reported_unverified() {
        let d = detect(&paths(&[
            "go.mod",
            "main.go",
            "cmd/tool/main.go",
            "scripts/build.py",
            "app/pyproject.toml",
            "app/main.py",
        ]));
        assert_eq!(roots(&d), vec![("app", Language::Python)]);
        let summary: Vec<_> = d
            .unverified
            .iter()
            .map(|u| (u.language, u.reason, u.file_count))
            .collect();
        assert_eq!(
            summary,
            vec![
                (Language::Python, UnverifiedReason::NoManifest, 1),
                (Language::Go, UnverifiedReason::UnsupportedLanguage, 3),
            ]
        );
    }

    #[test]
    fn evidence_is_bounded_and_counted() {
        let names: Vec<String> = (0..25).map(|i| format!("src/f{i:02}.rb")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let d = detect(&paths(&refs));
        assert_eq!(d.unverified.len(), 1);
        assert_eq!(d.unverified[0].file_count, 25);
        assert_eq!(d.unverified[0].evidence.len(), MAX_EVIDENCE);
    }

    #[test]
    fn dependency_and_build_directories_create_no_component() {
        let d = detect(&paths(&[
            "pyproject.toml",
            "app.py",
            "node_modules/x/package.json",
            "node_modules/x/index.js",
            "target/debug/build/Cargo.toml",
            ".venv/lib/site.py",
        ]));
        assert_eq!(roots(&d), vec![(".", Language::Python)]);
        assert!(d.unverified.is_empty(), "{:?}", d.unverified);
    }

    #[test]
    fn strict_ancestors_walk_up_to_the_repository_root() {
        assert_eq!(
            strict_ancestors("a/b/c.rs").collect::<Vec<_>>(),
            vec!["a/b", "a", "."]
        );
        assert_eq!(strict_ancestors("a").collect::<Vec<_>>(), vec!["."]);
        assert_eq!(strict_ancestors(".").count(), 0);
    }

    #[test]
    fn many_sibling_manifests_are_detected_in_linear_time() {
        // Limite de la passerelle : 100 000 fichiers. Une comparaison de chaque racine à toutes
        // les autres prendrait ici des minutes ; le rattachement par ancêtres, quelques dixièmes.
        let names: Vec<String> = (0..50_000)
            .flat_map(|i| [format!("p{i:05}/package.json"), format!("p{i:05}/i.js")])
            .collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let files = paths(&refs);
        let start = std::time::Instant::now();
        let d = detect(&files);
        assert_eq!(d.components.len(), 50_000);
        assert!(d.unverified.is_empty());
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn sibling_prefix_is_not_a_parent() {
        let d = detect(&paths(&["app/package.json", "application/package.json"]));
        assert_eq!(
            roots(&d),
            vec![
                ("app", Language::Javascript),
                ("application", Language::Javascript)
            ]
        );
    }

    #[test]
    fn input_order_does_not_change_the_result() {
        let mut files = paths(&[
            "web/package.json",
            "web/a.ts",
            "Cargo.toml",
            "src/lib.rs",
            "x.rb",
            "pyproject.toml",
        ]);
        let first = detect(&files);
        files.reverse();
        assert_eq!(detect(&files), first);
        files.extend(files.clone());
        assert_eq!(detect(&files), first, "doublons sans effet");
    }
}
