//! Adaptateur Rust (T09) : étapes conteneurisées et normalisation de leurs sorties.
//!
//! - Image `rust:1` épinglée par digest (Rust 1.100.1 ; compilateur C et en-têtes `OpenSSL`
//!   pour les crates qui en dépendent). La chaîne d'outils est imposée (`RUSTUP_TOOLCHAIN`) : un
//!   `rust-toolchain.toml` du dépôt ne déclenche aucun téléchargement.
//! - cargo-audit 0.23.0 : binaire publié par `RustSec` (x86-64 seulement), vérifié par son
//!   empreinte SHA-256 avant d'être extrait ; la compiler prendrait plusieurs minutes. La
//!   préparation commune le télécharge toujours : sa source est déclarée pour les deux outils.
//! - `rust-prepare` (réseau) : `cargo fetch --locked` sur le `Cargo.lock` de l'espace de travail,
//!   ou génération du verrou s'il manque (versions alors non figées). `cargo fetch` n'exécute pas
//!   de code du dépôt ; tous les processus sont tout de même tués avant le téléchargement de
//!   cargo-audit. Le cache des crates (`CARGO_HOME`) est archivé avec les fichiers que la
//!   préparation a créés ou modifiés dans le dépôt (verrou généré), remis en place avant les tests.
//! - `rust-test` (hors réseau) : compilation (`cargo test --workspace --no-run`), puis `cargo
//!   test --workspace --no-fail-fast` : tous les paquets de l'espace de travail, car la détection
//!   rattache les manifestes imbriqués au composant. Tous les processus sont tués avant le
//!   résumé. L'état de la préparation est lu avant d'exécuter le moindre code du dépôt (scripts
//!   `build.rs`, tests). Pas de mesure de couverture en V1.
//! - `rust-audit` (réseau vers la base d'avis) : cargo-audit dans un dossier neutre, sur le verrou
//!   d'origine lu dans la source en lecture seule (`/src`) ; une configuration `.cargo/audit.toml`
//!   du dépôt (avis ignorés) n'est donc pas lue. Sans verrou d'origine, c'est le verrou généré.
//!
//! Chaque étape d'outil écrit sur un descripteur réservé une ligne d'en-tête JSON, que le script
//! construit lui-même, puis le corps : lignes `test ...` de libtest ou rapport JSON de
//! cargo-audit. [`normalize`] valide strictement l'ensemble et sa cohérence avec les codes de
//! sortie. Les lignes de libtest sont celles des tests du dépôt, qui s'exécutent dans le même
//! conteneur : comme pour tout outil de test, leur contenu n'est fiable que pour un dépôt honnête.

use qmp_contracts::{
    gateway::{RunReport, StepId},
    plan::Tool,
};
use qmp_runner::{Deps, Step};
use serde::Deserialize;

use crate::{
    observation::{
        FailureKind, Finding, MAX_FINDINGS, MAX_PASSED_TESTS, NotRunReason, Observation,
        TestCounts, ToolOutcome, Usage, clean,
    },
    summary::{step, summary_with_body},
};

/// Image d'exécution, épinglée par digest (`rust:1`).
pub const IMAGE: &str =
    "rust@sha256:81a87d0b3d296888fc77f27fa8cd09a17b211a77f029254cbd6e67d148ec4539";
pub const RUST_VERSION: &str = "1.100.1";
/// Chaîne d'outils installée dans l'image, imposée à cargo.
pub const TOOLCHAIN: &str = "1.100.1-x86_64-unknown-linux-gnu";
pub const CARGO_AUDIT_VERSION: &str = "0.23.0";
/// Archive publiée de cargo-audit, son empreinte et le binaire qu'elle contient.
pub const CARGO_AUDIT_URL: &str = "https://github.com/rustsec/rustsec/releases/download/cargo-audit/v0.23.0/cargo-audit-x86_64-unknown-linux-gnu-v0.23.0.tgz";
pub const CARGO_AUDIT_SHA256: &str =
    "b77993532b253fcbf550996d7716465ec3d734d4e74e7f87bfb65a19add0fb59";
pub const CARGO_AUDIT_MEMBER: &str = "cargo-audit-x86_64-unknown-linux-gnu-v0.23.0/cargo-audit";

pub const PREPARE: &str = "rust-prepare";
pub const TEST: &str = "rust-test";
pub const AUDIT: &str = "rust-audit";

/// Lignes de libtest conservées par le résumé.
const MAX_TEST_LINES: usize = 1000 + MAX_PASSED_TESTS;

/// Préparation. `$1` : chaîne d'outils, `$2` : adresse de cargo-audit, `$3` : son empreinte,
/// `$4` : le binaire dans l'archive. La sortie standard (descripteur 3) ne reçoit que l'archive
/// de `/work/deps`.
const PREPARE_SCRIPT: &str = r#"set -u
exec 3>&1 1>&2
D=/work/deps
export CARGO_HOME="$D/cargo" CARGO_TERM_COLOR=never RUSTUP_TOOLCHAIN="$1"
st=failed
ws=
if manifest=$(cargo locate-project --workspace --message-format plain 3>&-); then
  ws=$(dirname "$manifest")
  if [ -f "$ws/Cargo.lock" ]; then
    st=ok
    cargo fetch --locked 3>&- || st=failed
  else
    st=unlocked
    { cargo generate-lockfile 3>&- && cargo fetch --locked 3>&-; } || st=failed
  fi
fi
kill -9 -1 2>/dev/null
rm -rf "$D/tools" "$D/qmp" || exit 21
mkdir -p "$D/tools" "$D/qmp/audit" && echo "$st" > "$D/qmp/project-status" || exit 21
rm -rf /tmp/qmp-dl && mkdir /tmp/qmp-dl || exit 22
(cd /tmp/qmp-dl && curl -q -fsSL --proto =https --tlsv1.2 --retry 3 -o audit.tgz "$2" && echo "$3  audit.tgz" | sha256sum -c --quiet - && tar -xzf audit.tgz -O "$4" > "$D/tools/cargo-audit") 3>&- || exit 22
chmod 0555 "$D/tools/cargo-audit" && rm -rf /tmp/qmp-dl || exit 22
if [ "$st" != failed ]; then
  case "$ws" in /work/repo|/work/repo/*) ;; *) exit 23 ;; esac
  if [ "$st" = ok ]; then lock="/src${ws#/work/repo}/Cargo.lock"; else lock="$ws/Cargo.lock"; fi
  cp "$lock" "$D/qmp/audit/Cargo.lock" || exit 23
fi
# Fichiers créés ou modifiés par la préparation dans la copie de travail (verrou généré, y
# compris à la racine d'un espace de travail parent) : remis en place avant les tests.
rm -rf "$D/overlay" && mkdir "$D/overlay" || exit 26
(cd /work/repo && find . -type f -print) > /tmp/qmp-files.txt || exit 26
while IFS= read -r f; do
  if [ ! -f "/src/$f" ] || ! cmp -s "/work/repo/$f" "/src/$f"; then
    mkdir -p "$D/overlay/$(dirname "$f")" && cp -p "/work/repo/$f" "$D/overlay/$f" || exit 26
  fi
done < /tmp/qmp-files.txt
tar -C "$D" -cf - . >&3
"#;

/// Compilation puis tests. `$1` : chaîne d'outils.
const TEST_SCRIPT: &str = r#"set -u
D=/work/deps
[ -f "$D/qmp/project-status" ] || { echo '{"tool":"cargo_test","error":"not_prepared"}'; exit 0; }
st=$(head -c 16 "$D/qmp/project-status")
case "$st" in ok|unlocked|failed) ;; *) st=unknown ;; esac
exec 3>&1 1>&2
export CARGO_HOME="$D/cargo" CARGO_TERM_COLOR=never RUSTUP_TOOLCHAIN="$1"
[ ! -d "$D/overlay" ] || cp -pR "$D/overlay/." /work/repo/ || exit 27
brc=-1
rc=-1
: > /work/qmp-test.out || exit 28
if [ "$st" = ok ] || [ "$st" = unlocked ]; then
  cargo test --workspace --frozen --no-run 3>&-
  brc=$?
  if [ "$brc" -eq 0 ]; then
    cargo test --workspace --frozen --no-fail-fast > /work/qmp-test.out 3>&-
    rc=$?
  fi
fi
kill -9 -1 2>/dev/null
cpu=$(awk '/^usage_usec [0-9]+$/ { printf "%d", $2 / 1000 }' /sys/fs/cgroup/cpu.stat 2>/dev/null)
peak=$(grep -xE '[0-9]{1,18}' /sys/fs/cgroup/memory.peak 2>/dev/null)
printf '{"tool":"cargo_test","project_deps":"%s","build_exit_code":%d,"exit_code":%d,"usage":{"cpu_ms":%s,"memory_peak_bytes":%s}}\n' "$st" "$brc" "$rc" "${cpu:-null}" "${peak:-null}" >&3
grep -aE '^test result: |^test .+ \.\.\. FAILED$' /work/qmp-test.out | head -n 1000 | cut -c 1-600 >&3
# Tests réussis dont le nom porte un identifiant (traçabilité), bornés.
grep -aE '^test .{1,250} \.\.\. ok$' /work/qmp-test.out | grep -aE '^test .*[A-Za-z][-_]?[0-9].* \.\.\. ok$' | head -n 400 >&3
exit 0
"#;

/// Audit des dépendances, sans paramètre.
const AUDIT_SCRIPT: &str = r#"set -u
D=/work/deps
{ [ -x "$D/tools/cargo-audit" ] && [ -f "$D/qmp/project-status" ]; } || { echo '{"tool":"cargo_audit","error":"not_prepared"}'; exit 0; }
st=$(head -c 16 "$D/qmp/project-status")
case "$st" in ok|unlocked|failed) ;; *) st=unknown ;; esac
exec 3>&1 1>&2
rc=-1
: > /work/qmp-audit.json || exit 28
if [ -f "$D/qmp/audit/Cargo.lock" ]; then
  (cd "$D/qmp/audit" && CARGO_HOME=/work/qmp-audit-home "$D/tools/cargo-audit" audit --json --db /work/qmp-advisory-db) > /work/qmp-audit.json 3>&-
  rc=$?
fi
printf '{"tool":"cargo_audit","project_deps":"%s","exit_code":%d}\n' "$st" "$rc" >&3
tr -d '\n' < /work/qmp-audit.json >&3
printf '\n' >&3
"#;

fn id(name: &str) -> StepId {
    // Identifiants constants, conformes au motif (vérifié par les tests).
    StepId::try_from(name.to_owned()).unwrap_or_else(|e| panic!("{e}"))
}

/// Étapes de l'adaptateur, pour le registre figé de la passerelle.
#[must_use]
pub fn steps() -> Vec<(StepId, Step)> {
    vec![
        (
            id(PREPARE),
            step(
                PREPARE_SCRIPT,
                &[
                    TOOLCHAIN,
                    CARGO_AUDIT_URL,
                    CARGO_AUDIT_SHA256,
                    CARGO_AUDIT_MEMBER,
                ],
                true,
                Deps::Produce,
            ),
        ),
        (
            id(TEST),
            step(TEST_SCRIPT, &[TOOLCHAIN], false, Deps::Consume),
        ),
        (id(AUDIT), step(AUDIT_SCRIPT, &[], true, Deps::Consume)),
    ]
}

pub use crate::summary::prepared;

/// Étape qui produit les observations d'un outil.
#[must_use]
pub const fn step_for(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::CargoTest => Some(TEST),
        Tool::CargoAudit => Some(AUDIT),
        _ => None,
    }
}

/// Version figée d'un outil Rust.
#[must_use]
pub const fn version(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::CargoTest => Some("cargo 1.100.1"),
        Tool::CargoAudit => Some("cargo-audit 0.23.0"),
        _ => None,
    }
}

/// Dépendances téléchargées, avec (`ok`) ou sans (`unlocked`) verrou d'origine.
fn installed(status: &str) -> bool {
    matches!(status, "ok" | "unlocked")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestHeader {
    tool: String,
    project_deps: String,
    build_exit_code: i32,
    exit_code: i32,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditHeader {
    tool: String,
    project_deps: String,
    exit_code: i32,
}

/// Rapport `cargo audit --json` : format d'un outil tiers, seuls les champs utiles sont lus.
#[derive(Deserialize)]
struct AuditReport {
    lockfile: Lockfile,
    vulnerabilities: Vulnerabilities,
}

#[derive(Deserialize)]
struct Lockfile {
    #[serde(rename = "dependency-count")]
    dependency_count: u32,
}

#[derive(Deserialize)]
struct Vulnerabilities {
    found: bool,
    count: u32,
    list: Vec<Vulnerability>,
}

#[derive(Deserialize)]
struct Vulnerability {
    advisory: Advisory,
    versions: Versions,
    package: Package,
}

#[derive(Deserialize)]
struct Advisory {
    id: String,
    #[serde(default)]
    aliases: Vec<String>,
}

#[derive(Deserialize)]
struct Versions {
    #[serde(default)]
    patched: Vec<String>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
}

/// Normalise la sortie de l'étape d'un outil Rust.
#[must_use]
pub fn normalize(tool: Tool, report: &RunReport) -> Observation {
    let parsed = summary_with_body(report).and_then(|(header, body)| match tool {
        Tool::CargoTest => cargo_test(header, body),
        Tool::CargoAudit => audit(header, body),
        _ => Err(NotRunReason::ToolError),
    });
    parsed.unwrap_or_else(|reason| Observation::not_run(tool, reason))
}

/// Ligne `test result: ok. 2 passed; 1 failed; 0 ignored; ...` d'un binaire de test.
fn result_line(rest: &str) -> Option<(u32, u32, u32)> {
    let (status, counts) = rest.split_once(". ")?;
    let mut fields = counts.split("; ");
    let mut next = |unit: &str| -> Option<u32> {
        fields
            .next()?
            .strip_suffix(unit)?
            .strip_suffix(' ')?
            .parse()
            .ok()
    };
    let (passed, failed, ignored) = (next("passed")?, next("failed")?, next("ignored")?);
    // Statut et nombre d'échecs doivent concorder.
    match (status, failed) {
        ("ok", 0) => Some((passed, failed, ignored)),
        ("FAILED", f) if f > 0 => Some((passed, failed, ignored)),
        _ => None,
    }
}

fn cargo_test(header: &str, body: &str) -> Result<Observation, NotRunReason> {
    let h: TestHeader = serde_json::from_str(header).map_err(|_| NotRunReason::InvalidOutput)?;
    if h.tool != "cargo_test" {
        return Err(NotRunReason::InvalidOutput);
    }
    if !installed(&h.project_deps) {
        return Err(NotRunReason::DependenciesNotInstalled);
    }
    if h.build_exit_code != 0 {
        return Err(NotRunReason::BuildFailed);
    }
    let (mut passed, mut failed, mut ignored) = (0u32, 0u32, 0u32);
    let mut results = 0usize;
    let mut names = Vec::new();
    let mut passed_tests = Vec::new();
    for (i, line) in body.lines().enumerate() {
        if i >= MAX_TEST_LINES {
            return Err(NotRunReason::InvalidOutput);
        }
        if let Some(rest) = line.strip_prefix("test result: ") {
            let (p, f, ig) = result_line(rest).ok_or(NotRunReason::InvalidOutput)?;
            passed = passed.saturating_add(p);
            failed = failed.saturating_add(f);
            ignored = ignored.saturating_add(ig);
            results += 1;
        } else if let Some(name) = line
            .strip_prefix("test ")
            .and_then(|l| l.strip_suffix(" ... FAILED"))
        {
            names.push(name);
        } else if let Some(name) = line
            .strip_prefix("test ")
            .and_then(|l| l.strip_suffix(" ... ok"))
        {
            passed_tests.push(clean(name));
        } else {
            return Err(NotRunReason::InvalidOutput);
        }
    }
    let tests = (results > 0).then_some(TestCounts {
        total: passed.saturating_add(failed).saturating_add(ignored),
        passed,
        failed,
        errors: 0,
        skipped: ignored,
    });
    let findings: Vec<Finding> = if h.exit_code == 0 {
        // Succès annoncé par cargo : aucun échec ne doit apparaître.
        if failed > 0 || !names.is_empty() {
            return Err(NotRunReason::ToolError);
        }
        if passed.saturating_add(failed) == 0 {
            return Err(NotRunReason::NoTests);
        }
        Vec::new()
    } else if names.is_empty() {
        // Échec sans test nommé (binaire de test interrompu, sortie falsifiée) : l'anomalie
        // reste rapportée, sans être localisée.
        vec![Finding::TestFailure {
            test: "cargo test".to_owned(),
            failure: FailureKind::Error,
            message: clean(&format!(
                "code de sortie {} ; {failed} échec(s) rapporté(s) sans test nommé",
                h.exit_code
            )),
        }]
    } else {
        names
            .iter()
            .take(MAX_FINDINGS)
            .map(|name| Finding::TestFailure {
                test: clean(name),
                failure: FailureKind::Failure,
                message: "test en échec".to_owned(),
            })
            .collect()
    };
    let listed = u32::try_from(names.len()).unwrap_or(u32::MAX);
    Ok(Observation {
        tool: Tool::CargoTest,
        outcome: ToolOutcome::Completed,
        tests,
        coverage: None,
        passed_tests,
        usage: h.usage,
        dependencies: None,
        findings_total: if findings.is_empty() {
            0
        } else {
            failed
                .max(listed)
                .max(u32::try_from(findings.len()).unwrap_or(u32::MAX))
        },
        findings,
        skipped: 0,
        history: None,
    })
}

fn audit(header: &str, body: &str) -> Result<Observation, NotRunReason> {
    let h: AuditHeader = serde_json::from_str(header).map_err(|_| NotRunReason::InvalidOutput)?;
    if h.tool != "cargo_audit" {
        return Err(NotRunReason::InvalidOutput);
    }
    // Téléchargement échoué : l'inventaire n'est pas fiable, un audit vide ne prouverait rien.
    if !installed(&h.project_deps) {
        return Err(NotRunReason::DependenciesNotInstalled);
    }
    // 0 : aucune vulnérabilité ; 1 : vulnérabilités, ou erreur (alors sans rapport).
    if !matches!(h.exit_code, 0 | 1) {
        return Err(NotRunReason::ToolError);
    }
    let body = body.strip_suffix('\n').ok_or(NotRunReason::InvalidOutput)?;
    if body.is_empty() {
        return Err(NotRunReason::ToolError);
    }
    if body.contains('\n') {
        return Err(NotRunReason::InvalidOutput);
    }
    let r: AuditReport = serde_json::from_str(body).map_err(|_| NotRunReason::InvalidOutput)?;
    let v = &r.vulnerabilities;
    let consistent = v.found == (v.count > 0)
        && usize::try_from(v.count).is_ok_and(|c| c == v.list.len())
        && (h.exit_code == 1) == v.found;
    if !consistent {
        return Err(NotRunReason::ToolError);
    }
    let findings: Vec<Finding> = v
        .list
        .iter()
        .take(MAX_FINDINGS)
        .map(|x| Finding::Vulnerability {
            package: clean(&x.package.name),
            version: clean(&x.package.version),
            id: clean(&x.advisory.id),
            aliases: x
                .advisory
                .aliases
                .iter()
                .take(20)
                .map(|a| clean(a))
                .collect(),
            fix_versions: x
                .versions
                .patched
                .iter()
                .take(20)
                .map(|f| clean(f))
                .collect(),
        })
        .collect();
    Ok(Observation {
        tool: Tool::CargoAudit,
        outcome: ToolOutcome::Completed,
        tests: None,
        coverage: None,
        passed_tests: Vec::new(),
        usage: None,
        dependencies: Some(r.lockfile.dependency_count),
        findings_total: v.count,
        findings,
        skipped: 0,
        history: None,
    })
}

#[cfg(test)]
mod tests;
