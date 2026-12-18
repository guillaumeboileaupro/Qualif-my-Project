//! Exigences lues dans les spécifications et liens avec les tests (F05).
//!
//! Règle déterministe, sans interprétation du texte : une exigence est une ligne qui commence par
//! un identifiant (`F01 : ...`, `- **REQ-12** - ...`, `| F01 | ...`). Un test lui est lié si son
//! nom porte cet identifiant (`test_f01_...`, `req_12_...`, `testF01...`). Rien d'autre n'est
//! déduit : une exigence sans test ainsi nommé reste non vérifiée.

use std::{collections::BTreeMap, sync::LazyLock};

use qmp_contracts::{gateway::ArtifactRef, observation::clean};
use qmp_domain::{Provenance, RelativeDocPath};
use regex::Regex;

/// Exigences évaluées par campagne ; au-delà, elles sont comptées comme ignorées.
pub const MAX_REQUIREMENTS: usize = 500;
/// Lignes plus longues ignorées.
const MAX_LINE: usize = 4000;

/// Spécification reçue, avec son contenu.
#[derive(Debug, Clone)]
pub struct Specification {
    pub path: RelativeDocPath,
    pub sha256: ArtifactRef,
    pub provenance: Provenance,
    pub content: String,
}

/// Exigence identifiée dans une spécification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub id: String,
    pub text: String,
    pub document: RelativeDocPath,
    pub document_sha256: ArtifactRef,
    pub line: u32,
    pub provenance: Provenance,
}

/// Exigences extraites et signalements associés.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extraction {
    pub requirements: Vec<Requirement>,
    /// Identifiants définis plusieurs fois avec des textes différents.
    pub duplicates: Vec<String>,
    /// Exigences au-delà de [`MAX_REQUIREMENTS`].
    pub ignored: u32,
}

static LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(?:(?:[-*+]|[0-9]{1,3}[.)]|#{1,6}|\|)\s*)?(?:\[[ xX]\]\s*)?[*_`]{0,3}",
        r"([A-Z][A-Z]{0,9}(?:[-_][A-Z]{1,10}){0,2}[-_]?[0-9]{1,5}(?:\.[0-9]{1,3}){0,3})",
        r"[*_`]{0,3}\s*(?::|\||—|–|-\s|\.\s)[*_`]{0,3}\s*(\S.*)$"
    ))
    .ok()
});

const fn rank(provenance: Provenance) -> u8 {
    match provenance {
        Provenance::Validated => 0,
        Provenance::Documented => 1,
        Provenance::Inferred => 2,
    }
}

/// Extrait les exigences. En cas d'identifiant répété, la définition de la meilleure provenance
/// l'emporte (validée, documentée, inférée), puis la première dans l'ordre des chemins.
#[must_use]
pub fn extract(specifications: &[Specification]) -> Extraction {
    let mut docs: Vec<&Specification> = specifications.iter().collect();
    docs.sort_by(|a, b| {
        (rank(a.provenance), a.path.as_str()).cmp(&(rank(b.provenance), b.path.as_str()))
    });
    let mut out = Extraction::default();
    let Some(pattern) = LINE.as_ref() else {
        return out;
    };
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for doc in docs {
        let mut fenced = false;
        for (index, line) in doc.content.lines().enumerate() {
            let start = line.trim_start();
            if start.starts_with("```") || start.starts_with("~~~") {
                fenced = !fenced;
                continue;
            }
            if fenced || line.len() > MAX_LINE {
                continue;
            }
            let Some(found) = pattern.captures(line) else {
                continue;
            };
            let id = found[1].to_owned();
            let text = clean(found[2].trim_end().trim_end_matches('|').trim_end());
            if let Some(known) = seen.get(&id) {
                if *known != text && !out.duplicates.contains(&id) {
                    out.duplicates.push(id);
                }
                continue;
            }
            seen.insert(id.clone(), text.clone());
            if out.requirements.len() >= MAX_REQUIREMENTS {
                out.ignored = out.ignored.saturating_add(1);
                continue;
            }
            out.requirements.push(Requirement {
                id,
                text,
                document: doc.path.clone(),
                document_sha256: doc.sha256.clone(),
                line: u32::try_from(index + 1).unwrap_or(u32::MAX),
                provenance: doc.provenance,
            });
        }
    }
    out
}

/// Découpe un nom en suites de lettres ou de chiffres, en minuscules : `testF01_Login` donne
/// `test`, `f`, `01`, `login`.
fn tokens(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut previous: Option<char> = None;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            previous = None;
            continue;
        }
        let same = previous.is_some_and(|p| {
            p.is_numeric() == c.is_numeric() && !(p.is_lowercase() && c.is_uppercase())
        });
        if !same {
            out.push(String::new());
        }
        if let Some(last) = out.last_mut() {
            last.extend(c.to_lowercase());
        }
        previous = Some(c);
    }
    out
}

/// Index préparé des identifiants d'exigences.
#[derive(Debug)]
pub struct Linker {
    ids: Vec<Vec<String>>,
}

impl Linker {
    #[must_use]
    pub fn new(requirements: &[Requirement]) -> Self {
        Self {
            ids: requirements.iter().map(|r| tokens(&r.id)).collect(),
        }
    }

    /// Rangs des exigences dont le nom de test porte l'identifiant. À la même position,
    /// l'identifiant le plus long l'emporte : `f05_1_x` désigne `F05.1` et non `F05`.
    #[must_use]
    pub fn links(&self, test: &str) -> Vec<usize> {
        let name = tokens(test);
        let mut out = Vec::new();
        for position in 0..name.len() {
            let tail = &name[position..];
            let best = self
                .ids
                .iter()
                .enumerate()
                .filter(|(_, id)| !id.is_empty() && tail.starts_with(id))
                .max_by_key(|(_, id)| id.len());
            if let Some((index, _)) = best
                && !out.contains(&index)
            {
                out.push(index);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(path: &str, provenance: Provenance, content: &str) -> Specification {
        Specification {
            path: RelativeDocPath::try_from(path.to_owned()).unwrap_or_else(|e| panic!("{e}")),
            sha256: ArtifactRef::try_from("a".repeat(64)).unwrap_or_else(|e| panic!("{e}")),
            provenance,
            content: content.to_owned(),
        }
    }

    fn ids(e: &Extraction) -> Vec<(&str, &str, u32)> {
        e.requirements
            .iter()
            .map(|r| (r.id.as_str(), r.text.as_str(), r.line))
            .collect()
    }

    #[test]
    fn identified_lines_are_requirements_and_nothing_else() {
        let e = extract(&[spec(
            "SPEC.md",
            Provenance::Documented,
            "# Titre\n- F01 : connexion\n* **REQ-12** - export\n| F03 | purge |\n### F05.1 — détail\n\
             Voir F09 pour la suite.\nF10 sans séparateur\n```\nF11 : code\n```\nnote : rien\n**F12 :** gras\n",
        )]);
        assert_eq!(
            ids(&e),
            vec![
                ("F01", "connexion", 2),
                ("REQ-12", "export", 3),
                ("F03", "purge", 4),
                ("F05.1", "détail", 5),
                ("F12", "gras", 12),
            ]
        );
        assert!(e.duplicates.is_empty() && e.ignored == 0);
    }

    #[test]
    fn the_strongest_provenance_wins_and_conflicts_are_reported() {
        let e = extract(&[
            spec(
                "a.md",
                Provenance::Inferred,
                "F01 : version inférée\nF02 : seule\n",
            ),
            spec("b.md", Provenance::Validated, "F01 : version validée\n"),
        ]);
        assert_eq!(
            ids(&e),
            vec![("F01", "version validée", 1), ("F02", "seule", 2)]
        );
        assert_eq!(e.requirements[0].provenance, Provenance::Validated);
        assert_eq!(e.duplicates, vec!["F01".to_owned()]);
    }

    #[test]
    fn requirements_are_bounded() {
        use std::fmt::Write as _;
        let mut content = String::new();
        for i in 0..MAX_REQUIREMENTS + 3 {
            let _ = writeln!(content, "R{i} : x");
        }
        let e = extract(&[spec("a.md", Provenance::Documented, &content)]);
        assert_eq!((e.requirements.len(), e.ignored), (MAX_REQUIREMENTS, 3));
    }

    #[test]
    fn tests_are_linked_by_exact_identifier_only() {
        let e = extract(&[spec(
            "a.md",
            Provenance::Documented,
            "F01 : a\nF05 : b\nF05.1 : c\nREQ-12 : d\n",
        )]);
        let linker = Linker::new(&e.requirements);
        for (name, expected) in [
            ("tests.test_api::test_f01_login", vec![0]),
            ("testF01Login", vec![0]),
            ("f05_rejects", vec![1]),
            ("f05_1_rejects", vec![2]),
            ("tests::req12_export", vec![3]),
            ("test_f01_and_req_12", vec![0, 3]),
            ("test_f011", vec![]),
            ("test_f1", vec![]),
            ("test_pdf01", vec![]),
            ("test_req_120", vec![]),
        ] {
            assert_eq!(linker.links(name), expected, "{name}");
        }
    }
}
