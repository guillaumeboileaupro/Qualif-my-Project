//! Expurgation des sorties d'étape et des exports (F14, F15) : formats de secrets reconnus et affectations
//! `NOM_SECRET=valeur`. Défense en profondeur : aucun secret n'est fourni aux conteneurs.

use std::sync::LazyLock;

use regex::Regex;

/// Remplacement d'un secret.
pub const REDACTED: &str = "[EXPURGE]";

struct Rule {
    re: Regex,
    /// Remplacement (peut citer des groupes).
    with: &'static str,
}

/// Nom de variable ou de clé sensible.
const SENSITIVE_NAME: &str = "[A-Z0-9_.-]*(?:password|passwd|secret|token|api[_-]?key|private[_-]?key|credential)[A-Z0-9_.-]*";

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |pattern: &str, with: &'static str| Rule {
        // Motifs constants, vérifiés par les tests.
        re: Regex::new(pattern).unwrap_or_else(|e| panic!("motif invalide : {e}")),
        with,
    };
    vec![
        // Clé privée PEM, y compris tronquée.
        rule(
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----(?s:.*?)(?:-----END [A-Z ]*PRIVATE KEY-----|\z)",
            REDACTED,
        ),
        rule(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}", REDACTED),
        rule(r"\bgithub_pat_[A-Za-z0-9_]{20,}", REDACTED),
        rule(r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}", REDACTED),
        rule(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", REDACTED),
        rule(r"\bxox[abprs]-[A-Za-z0-9-]{10,}", REDACTED),
        rule(r"\bglpat-[A-Za-z0-9_-]{20,}", REDACTED),
        rule(
            r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
            REDACTED,
        ),
        // Affectation d'une variable au nom sensible, y compris clé JSON ou YAML entre guillemets :
        // le nom et les guillemets restent, la valeur disparaît.
        rule(
            &format!(r#"(?i)\b({SENSITIVE_NAME})(["']?\s*[:=]\s*)"[^"\n]*""#),
            "${1}${2}\"[EXPURGE]\"",
        ),
        rule(
            &format!(r#"(?i)\b({SENSITIVE_NAME})(["']?\s*[:=]\s*)'[^'\n]*'"#),
            "${1}${2}'[EXPURGE]'",
        ),
        rule(
            // Une valeur déjà expurgée est reprise entière : expurger deux fois ne change rien.
            &format!(r#"(?i)\b({SENSITIVE_NAME})(["']?\s*[:=]\s*)(?:\[EXPURGE\]|[^\s"',;}}\]]+)"#),
            "${1}${2}[EXPURGE]",
        ),
        // Identifiants dans une URL : `scheme://user:motdepasse@hote`.
        rule(
            r"([a-z][a-z0-9+.-]*://[^\s:/@]+:)[^\s@/]+@",
            "${1}[EXPURGE]@",
        ),
    ]
});

/// Texte expurgé.
#[must_use]
pub fn redact(text: &str) -> String {
    RULES.iter().fold(text.to_owned(), |acc, rule| {
        rule.re.replace_all(&acc, rule.with).into_owned()
    })
}

/// Ligne de journal : une seule ligne, sans caractère de contrôle ni secret reconnu. Un message
/// venu d'un dépôt ne peut ni imiter une autre ligne, ni piloter le terminal.
#[must_use]
pub fn log_line(text: &str) -> String {
    redact(text.trim_end()).replace(char::is_control, " ")
}

/// Tronque à `max` octets au plus, sur une frontière de caractère.
#[must_use]
pub fn truncate(text: &str, max: usize) -> (&str, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_secret_formats_are_redacted() {
        // Jetons factices assemblés à l'exécution : le texte source ne ressemble à aucun secret
        // (détection de secrets de la CI).
        let fake: Vec<String> = [
            ("ghp_", "0123456789abcdefghijABCDEFGHIJ"),
            ("github_pat_", "11ABCDEFG0123456789_abcdefghijklmnop"),
            ("sk-ant-", "api03-ABCDEFGHIJKLMNOPQRSTUV"),
            ("AKIA", "ABCDEFGHIJKLMNOP"),
            ("xoxb-", "1234567890-abcdefghij"),
            ("glpat-", "ABCDEFGHIJKLMNOPQRST"),
            (
                "eyJhbGciOiJIUzI1NiJ9.",
                "eyJzdWIiOiJ4In0.c2lnbmF0dXJlLWZhY3RpY2U",
            ),
        ]
        .iter()
        .map(|(prefix, rest)| format!("{prefix}{rest}"))
        .collect();
        for secret in &fake {
            let out = redact(&format!("avant {secret} apres"));
            assert!(!out.contains(secret.as_str()), "{out}");
            assert!(out.contains(REDACTED) && out.contains("avant") && out.contains("apres"));
        }
    }

    #[test]
    fn a_log_message_stays_on_one_clean_line() {
        let token = format!("ghp_{}", "0123456789abcdefghijABCDEFGHIJ");
        let out = log_line(&format!("a\nb\u{1b}[31m {token}\r\n"));
        assert_eq!(out, format!("a b [31m {REDACTED}"));
    }

    #[test]
    fn sensitive_assignments_keep_the_name_and_drop_the_value() {
        let out = redact("DB_PASSWORD=hunter2 API_KEY: \"abc def\" token='t0k' user=alice");
        assert_eq!(
            out,
            "DB_PASSWORD=[EXPURGE] API_KEY: \"[EXPURGE]\" token='[EXPURGE]' user=alice"
        );
        assert_eq!(redact(&out), out);
        assert_eq!(
            redact("https://bob:s3cr3t@example.invalid/x"),
            "https://bob:[EXPURGE]@example.invalid/x"
        );
    }

    #[test]
    fn structured_output_keys_are_redacted() {
        assert_eq!(
            redact(r#"{"DB_PASSWORD":"hunter2","api_key": "opaque-example-value","pin":12}"#),
            r#"{"DB_PASSWORD":"[EXPURGE]","api_key": "[EXPURGE]","pin":12}"#
        );
        assert_eq!(
            redact(r#"{"auth_token":123456}"#),
            r#"{"auth_token":[EXPURGE]}"#
        );
        assert_eq!(
            redact("secret_key: 'abc'\nname: x"),
            "secret_key: '[EXPURGE]'\nname: x"
        );
    }

    #[test]
    fn private_keys_are_removed_even_when_truncated() {
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\nAAAA\n";
        let out = redact(&format!("debut\n{key}"));
        assert_eq!(out, format!("debut\n{REDACTED}"));
    }

    #[test]
    fn ordinary_output_is_untouched() {
        let text = "test result: ok. 12 passed; 0 failed\nskipping tokenizer tests\n";
        assert_eq!(redact(text), text);
    }

    #[test]
    fn truncation_respects_utf8() {
        assert_eq!(truncate("éé", 3), ("é", true));
        assert_eq!(truncate("abc", 3), ("abc", false));
    }
}
