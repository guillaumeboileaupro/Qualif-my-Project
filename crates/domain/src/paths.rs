use serde::{Deserialize, Serialize};

use crate::InvalidValue;

/// Chemin relatif d'un document dans le dépôt, séparateur `/`.
/// Refuse chemins absolus, composants `.`/`..`, segments vides, antislash et caractères de contrôle :
/// le chemin ne peut jamais sortir de la racine du dépôt (protection contre la traversée).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RelativeDocPath(String);

// Les segments `.` et `..` sont exclus par l'assertion négative de chaque segment ; les caractères
// de contrôle exclus sont ceux de `char::is_control` (U+0000-U+001F, U+007F-U+009F).
crate::string_schema!(
    RelativeDocPath,
    r"^(?!\.{1,2}(/|$))[^/\\\x00-\x1f\x7f-\x9f]+(/(?!\.{1,2}(/|$))[^/\\\x00-\x1f\x7f-\x9f]+)*$",
    1,
    1024
);

impl RelativeDocPath {
    pub const MAX_LEN: usize = 1024;

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RelativeDocPath {
    type Error = InvalidValue;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() || value.len() > Self::MAX_LEN {
            return Err(InvalidValue::new("path", "longueur 1 a 1024 attendue"));
        }
        if value.chars().any(|c| c == '\\' || c.is_control()) {
            return Err(InvalidValue::new(
                "path",
                "antislash ou caractere de controle interdit",
            ));
        }
        if value
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        {
            return Err(InvalidValue::new(
                "path",
                "chemin relatif normalise attendu",
            ));
        }
        Ok(Self(value))
    }
}

impl From<RelativeDocPath> for String {
    fn from(value: RelativeDocPath) -> Self {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal_relative_paths() {
        for ok in [
            "README.md",
            "docs/ARCHITECTURE.md",
            ".github/workflows/ci.yml",
            "a b/c.md",
        ] {
            assert!(RelativeDocPath::try_from(ok.to_owned()).is_ok(), "{ok}");
        }
    }

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        let long = "a".repeat(1025);
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            "a/./b",
            "a//b",
            "a/",
            "a\\b",
            "a\0b",
            "a\nb",
            "..",
            long.as_str(),
        ] {
            assert!(
                RelativeDocPath::try_from(bad.to_owned()).is_err(),
                "{bad:?}"
            );
        }
    }
}
