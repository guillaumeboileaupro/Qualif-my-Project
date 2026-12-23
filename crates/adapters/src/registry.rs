//! Registre des adaptateurs V1 : table statique, ordonnée, sans état. La même entrée donne
//! toujours le même résultat.

use qmp_contracts::plan::{DownloadSource, Framework, Language, Tool};
use qmp_domain::Axis;

/// Description d'un adaptateur : comment le détecter et ce qu'il exécutera.
#[derive(Debug)]
pub struct AdapterSpec {
    /// Identifiant stable de l'écosystème.
    pub name: &'static str,
    /// Noms de fichiers qui définissent un composant à leur dossier.
    pub manifests: &'static [&'static str],
    /// Noms de fichiers de verrouillage des dépendances.
    pub lockfiles: &'static [&'static str],
    /// Extensions de sources et langage associé.
    pub sources: &'static [(&'static str, Language)],
    /// Fichier qui, à la racine du composant, fait passer le langage au second de la paire.
    pub language_marker: Option<(&'static str, Language)>,
    /// Langage par défaut du composant.
    pub language: Language,
    /// Fichiers caractéristiques d'un framework, à la racine du composant.
    pub frameworks: &'static [(&'static str, Framework)],
    /// Outils par axe. Robustesse et performances réutilisent l'outil de test : répétition à
    /// l'identique et mesures de ressources. Un axe absent n'a pas d'outil déterministe : contrôle non vérifié.
    pub tools: &'static [(Axis, Tool)],
    /// Image de base (référence sans étiquette).
    pub image: &'static str,
    /// Image épinglée `nom@sha256:...` utilisée par les étapes ; absente tant que l'adaptateur
    /// n'a pas d'étapes : ses outils ne peuvent alors pas s'exécuter.
    pub image_digest: Option<&'static str>,
}

impl AdapterSpec {
    /// Langages que cet adaptateur prend en charge.
    pub fn languages(&self) -> impl Iterator<Item = Language> + '_ {
        std::iter::once(self.language)
            .chain(self.language_marker.map(|(_, l)| l))
            .chain(self.sources.iter().map(|(_, l)| *l))
    }

    /// Outils prévus pour un axe, dans l'ordre du registre.
    pub fn tools_for(&self, axis: Axis) -> impl Iterator<Item = Tool> + '_ {
        self.tools
            .iter()
            .filter(move |(a, _)| *a == axis)
            .map(|(_, t)| *t)
    }
}

/// Sources réseau nécessaires à la préparation d'un outil (installation, base d'avis).
#[must_use]
pub const fn downloads_for(tool: Tool) -> &'static [DownloadSource] {
    match tool {
        Tool::Pytest | Tool::Bandit => &[DownloadSource::Pypi],
        Tool::PipAudit => &[DownloadSource::Pypi, DownloadSource::PypiAdvisories],
        Tool::NpmTest | Tool::NpmAudit => &[DownloadSource::Npm],
        // La préparation commune télécharge aussi cargo-audit, même sans audit au plan.
        Tool::CargoTest => &[DownloadSource::CratesIo, DownloadSource::RustsecReleases],
        Tool::CargoAudit => &[
            DownloadSource::CratesIo,
            DownloadSource::RustsecAdvisories,
            DownloadSource::RustsecReleases,
        ],
        // Image seule, sans téléchargement ni réseau à l'exécution.
        Tool::Gitleaks => &[],
    }
}

/// Version figée d'un outil.
#[must_use]
pub const fn tool_version(tool: Tool) -> Option<&'static str> {
    match crate::python::version(tool) {
        Some(v) => Some(v),
        None => match crate::node::version(tool) {
            Some(v) => Some(v),
            None => match crate::rust::version(tool) {
                Some(v) => Some(v),
                None => crate::secrets::version(tool),
            },
        },
    }
}

/// Registre V1, dans un ordre fixe.
pub static REGISTRY: [AdapterSpec; 3] = [
    AdapterSpec {
        name: "python",
        manifests: &[
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
            "Pipfile",
        ],
        lockfiles: &["poetry.lock", "Pipfile.lock", "uv.lock", "pdm.lock"],
        sources: &[("py", Language::Python)],
        language_marker: None,
        language: Language::Python,
        frameworks: &[("manage.py", Framework::Django)],
        tools: &[
            (Axis::Functional, Tool::Pytest),
            (Axis::Robustness, Tool::Pytest),
            (Axis::Performance, Tool::Pytest),
            (Axis::Security, Tool::PipAudit),
            (Axis::Security, Tool::Bandit),
        ],
        image: "docker.io/library/python",
        image_digest: Some(crate::python::IMAGE),
    },
    AdapterSpec {
        name: "node",
        manifests: &["package.json"],
        lockfiles: &[
            "package-lock.json",
            "npm-shrinkwrap.json",
            "yarn.lock",
            "pnpm-lock.yaml",
            "bun.lockb",
        ],
        sources: &[
            ("js", Language::Javascript),
            ("mjs", Language::Javascript),
            ("cjs", Language::Javascript),
            ("jsx", Language::Javascript),
            ("ts", Language::Typescript),
            ("tsx", Language::Typescript),
            ("mts", Language::Typescript),
            ("cts", Language::Typescript),
        ],
        language_marker: Some(("tsconfig.json", Language::Typescript)),
        language: Language::Javascript,
        frameworks: &[
            ("next.config.js", Framework::Nextjs),
            ("next.config.mjs", Framework::Nextjs),
            ("next.config.ts", Framework::Nextjs),
            ("nuxt.config.js", Framework::Nuxt),
            ("nuxt.config.ts", Framework::Nuxt),
            ("vite.config.js", Framework::Vite),
            ("vite.config.mjs", Framework::Vite),
            ("vite.config.ts", Framework::Vite),
            ("angular.json", Framework::Angular),
            ("svelte.config.js", Framework::Sveltekit),
            ("svelte.config.ts", Framework::Sveltekit),
        ],
        tools: &[
            (Axis::Functional, Tool::NpmTest),
            (Axis::Robustness, Tool::NpmTest),
            (Axis::Performance, Tool::NpmTest),
            (Axis::Security, Tool::NpmAudit),
        ],
        image: "docker.io/library/node",
        image_digest: Some(crate::node::IMAGE),
    },
    AdapterSpec {
        name: "rust",
        manifests: &["Cargo.toml"],
        lockfiles: &["Cargo.lock"],
        sources: &[("rs", Language::Rust)],
        language_marker: None,
        language: Language::Rust,
        frameworks: &[("tauri.conf.json", Framework::Tauri)],
        tools: &[
            (Axis::Functional, Tool::CargoTest),
            (Axis::Robustness, Tool::CargoTest),
            (Axis::Performance, Tool::CargoTest),
            (Axis::Security, Tool::CargoAudit),
        ],
        image: "docker.io/library/rust",
        image_digest: Some(crate::rust::IMAGE),
    },
];

/// Adaptateur qui prend en charge un langage.
#[must_use]
pub fn adapter_for(language: Language) -> Option<&'static AdapterSpec> {
    REGISTRY
        .iter()
        .find(|a| a.languages().any(|l| l == language))
}

/// Technologies reconnues sans adaptateur V1 : fichiers caractéristiques.
pub(crate) const UNSUPPORTED_MARKERS: &[(&str, Language)] = &[
    ("go.mod", Language::Go),
    ("pom.xml", Language::Jvm),
    ("build.gradle", Language::Jvm),
    ("build.gradle.kts", Language::Jvm),
    ("settings.gradle", Language::Jvm),
    ("settings.gradle.kts", Language::Jvm),
    ("Gemfile", Language::Ruby),
    ("composer.json", Language::Php),
    ("CMakeLists.txt", Language::CCpp),
    ("meson.build", Language::CCpp),
    ("Package.swift", Language::Swift),
    ("mix.exs", Language::Elixir),
    ("pubspec.yaml", Language::Dart),
];

/// Technologies reconnues sans adaptateur V1 : extensions de sources.
pub(crate) const UNSUPPORTED_EXTENSIONS: &[(&str, Language)] = &[
    ("go", Language::Go),
    ("java", Language::Jvm),
    ("kt", Language::Jvm),
    ("kts", Language::Jvm),
    ("scala", Language::Jvm),
    ("groovy", Language::Jvm),
    ("rb", Language::Ruby),
    ("php", Language::Php),
    ("cs", Language::Dotnet),
    ("fs", Language::Dotnet),
    ("csproj", Language::Dotnet),
    ("fsproj", Language::Dotnet),
    ("sln", Language::Dotnet),
    ("c", Language::CCpp),
    ("h", Language::CCpp),
    ("cc", Language::CCpp),
    ("cpp", Language::CCpp),
    ("cxx", Language::CCpp),
    ("hpp", Language::CCpp),
    ("swift", Language::Swift),
    ("ex", Language::Elixir),
    ("exs", Language::Elixir),
    ("dart", Language::Dart),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_language_has_exactly_one_adapter() {
        for language in [
            Language::Python,
            Language::Javascript,
            Language::Typescript,
            Language::Rust,
        ] {
            let count = REGISTRY
                .iter()
                .filter(|a| a.languages().any(|l| l == language))
                .count();
            assert_eq!(count, 1, "{language:?}");
        }
        for (_, language) in UNSUPPORTED_MARKERS.iter().chain(UNSUPPORTED_EXTENSIONS) {
            assert!(adapter_for(*language).is_none(), "{language:?}");
        }
    }

    #[test]
    fn manifests_and_extensions_are_not_claimed_twice() {
        let mut names: Vec<&str> = REGISTRY
            .iter()
            .flat_map(|a| a.manifests.iter().chain(a.lockfiles))
            .copied()
            .chain(UNSUPPORTED_MARKERS.iter().map(|(n, _)| *n))
            .collect();
        let len = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), len);
        let mut exts: Vec<&str> = REGISTRY
            .iter()
            .flat_map(|a| a.sources.iter().map(|(e, _)| *e))
            .chain(UNSUPPORTED_EXTENSIONS.iter().map(|(e, _)| *e))
            .collect();
        let len = exts.len();
        exts.sort_unstable();
        exts.dedup();
        assert_eq!(exts.len(), len);
    }
}
