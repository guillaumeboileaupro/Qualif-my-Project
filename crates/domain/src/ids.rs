use std::fmt;

use serde::{Deserialize, Serialize};

use crate::InvalidValue;

fn is_lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// SHA de commit Git complet : 40 (SHA-1) ou 64 (SHA-256) caractères hexadécimaux minuscules.
/// Les références abrégées sont refusées : une campagne porte toujours sur un SHA exact.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommitSha(String);

crate::string_schema!(CommitSha, r"^([0-9a-f]{40}|[0-9a-f]{64})$", 40, 64);

impl TryFrom<String> for CommitSha {
    type Error = InvalidValue;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if (value.len() == 40 || value.len() == 64) && is_lower_hex(&value) {
            Ok(Self(value))
        } else {
            Err(InvalidValue::new(
                "commit_sha",
                "40 ou 64 caracteres hexadecimaux minuscules attendus",
            ))
        }
    }
}

impl From<CommitSha> for String {
    fn from(value: CommitSha) -> Self {
        value.0
    }
}

impl CommitSha {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommitSha {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Identifiant GitHub `owner/repo` (F01).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepoSlug(String);

crate::string_schema!(
    RepoSlug,
    r"^[A-Za-z0-9][A-Za-z0-9-]{0,38}/[A-Za-z0-9._-]{1,100}$",
    3,
    140
);

impl TryFrom<String> for RepoSlug {
    type Error = InvalidValue;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        const ERR: InvalidValue = InvalidValue::new("repo", "format owner/repo attendu");
        let (owner, repo) = value.split_once('/').ok_or(ERR)?;
        let owner_ok = (1..=39).contains(&owner.len())
            && owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !owner.starts_with('-');
        let repo_ok = (1..=100).contains(&repo.len())
            && repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            && repo != "."
            && repo != "..";
        if owner_ok && repo_ok {
            Ok(Self(value))
        } else {
            Err(ERR)
        }
    }
}

impl From<RepoSlug> for String {
    fn from(value: RepoSlug) -> Self {
        value.0
    }
}

impl RepoSlug {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Référence d'image Docker épinglée par digest : `nom@sha256:<64 hex>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ImageDigest(String);

crate::string_schema!(
    ImageDigest,
    r"^[a-z0-9]([a-z0-9._/-]*[a-z0-9])?@sha256:[0-9a-f]{64}$",
    73,
    327
);

impl TryFrom<String> for ImageDigest {
    type Error = InvalidValue;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        const ERR: InvalidValue =
            InvalidValue::new("image_digest", "format nom@sha256:<64 hex> attendu");
        let (name, digest) = value.split_once("@sha256:").ok_or(ERR)?;
        let name_ok = !name.is_empty()
            && name.len() <= 255
            && name.bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'.' | b'_' | b'/' | b'-')
            })
            && name
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric())
            && name
                .bytes()
                .last()
                .is_some_and(|b| b.is_ascii_alphanumeric());
        if name_ok && digest.len() == 64 && is_lower_hex(digest) {
            Ok(Self(value))
        } else {
            Err(ERR)
        }
    }
}

impl ImageDigest {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<ImageDigest> for String {
    fn from(value: ImageDigest) -> Self {
        value.0
    }
}

/// Référence Git (branche, tag ou SHA) soumise par l'utilisateur, avant résolution en [`CommitSha`].
/// Sous-ensemble prudent de `git check-ref-format` : pas d'option (`-`), pas de `..`, `@{`,
/// espace, caractère de contrôle ni `~^:?*[\`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GitRef(String);

// Mêmes règles que `TryFrom` : les assertions négatives excluent `..`, `//`, `/.`, une fin en
// `/` ou `.`, l'extension `.lock` (casse ignorée) et `@` seul. `@{` est exclu par le jeu de caractères.
crate::string_schema!(
    GitRef,
    r"^(?!.*\.\.)(?!.*//)(?!.*/\.)(?!.*[/.]$)(?!.*\.[Ll][Oo][Cc][Kk]$)(?!@$)[A-Za-z0-9_+=@,][A-Za-z0-9._/+=@,-]*$",
    1,
    255
);

impl TryFrom<String> for GitRef {
    type Error = InvalidValue;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let charset_ok = value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'.' | b'_' | b'/' | b'+' | b'=' | b'@' | b',' | b'-')
        });
        let shape_ok = (1..=255).contains(&value.len())
            && !value.starts_with(['-', '/', '.'])
            && !value.ends_with(['/', '.'])
            && !std::path::Path::new(&value)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lock"))
            && !value.contains("..")
            && !value.contains("//")
            && !value.contains("@{")
            && !value.contains("/.")
            && value != "@";
        if charset_ok && shape_ok {
            Ok(Self(value))
        } else {
            Err(InvalidValue::new("git_ref", "reference Git invalide"))
        }
    }
}

impl GitRef {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<GitRef> for String {
    fn from(value: GitRef) -> Self {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_sha_accepts_full_sha1_and_sha256() {
        assert!(CommitSha::try_from("460bbbb847ee2fdaa06fdfce7432c12e6a270383".to_owned()).is_ok());
        assert!(CommitSha::try_from("a".repeat(64)).is_ok());
    }

    #[test]
    fn commit_sha_rejects_short_upper_or_non_hex() {
        for bad in [
            "460bbbb",
            "460BBBB847EE2FDAA06FDFCE7432C12E6A270383",
            &"g".repeat(40),
            &"a".repeat(41),
            "",
        ] {
            assert!(CommitSha::try_from(bad.to_owned()).is_err(), "{bad}");
        }
    }

    #[test]
    fn repo_slug_validation() {
        for ok in ["guillaumeboileaupro/Qualif-my-Project", "a/b", "a-b/c.d_e"] {
            assert!(RepoSlug::try_from(ok.to_owned()).is_ok(), "{ok}");
        }
        for bad in [
            "noslash",
            "/repo",
            "owner/",
            "-owner/r",
            "o/..",
            "o/.",
            "o/r/x",
            "o w/r",
            "o/r;rm",
            &format!("{}/r", "a".repeat(40)),
        ] {
            assert!(RepoSlug::try_from(bad.to_owned()).is_err(), "{bad}");
        }
    }

    #[test]
    fn image_digest_validation() {
        let digest = "6d43704baacd1bfbe7c295d7f13079d5d8104ed33568873133f8fc69980419df";
        assert!(ImageDigest::try_from(format!("python@sha256:{digest}")).is_ok());
        assert!(ImageDigest::try_from(format!("ghcr.io/org/img@sha256:{digest}")).is_ok());
        for bad in [
            "python:3.12-alpine".to_owned(),
            format!("Python@sha256:{digest}"),
            "python@sha256:abc".to_owned(),
            format!("@sha256:{digest}"),
        ] {
            assert!(ImageDigest::try_from(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn git_ref_validation() {
        for ok in ["main", "feat/t02-x", "v1.2.3", "refs/heads/main", "460bbbb"] {
            assert!(GitRef::try_from(ok.to_owned()).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "--upload-pack=evil",
            "a..b",
            "a b",
            "a~1",
            "a^",
            "a:b",
            "x.lock",
            "a/",
            "/a",
            "a//b",
            "@",
            "a@{0}",
            "a/.b",
            "a\\b",
        ] {
            assert!(GitRef::try_from(bad.to_owned()).is_err(), "{bad}");
        }
    }

    #[test]
    fn deserialization_enforces_invariants() {
        assert!(serde_json::from_str::<CommitSha>("\"abc\"").is_err());
        assert!(serde_json::from_str::<RepoSlug>("\"a/b\"").is_ok());
    }
}
