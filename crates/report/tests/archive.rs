//! Archive d'export : contenu, expurgation, déterminisme, refus d'une archive modifiée, lecture par
//! des outils standards.

use std::{collections::BTreeMap, fs, process::Command};

use qmp_contracts::{
    api::{Campaign, CampaignSteps},
    gateway::OverlayFile,
    result::CampaignResult,
};
use qmp_report::{Archive, Input, VerifyError, build, verify};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn fixture(name: &str) -> Value {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/contracts/valid"
    );
    let text = fs::read_to_string(format!("{dir}/{name}")).unwrap_or_else(|e| panic!("{e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"))
}

fn typed<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap_or_else(|e| panic!("{e}"))
}

/// Jeton factice assemblé à l'exécution (détection de secrets de la CI).
fn token(tail: &str) -> String {
    format!("ghp_{}{tail}", "0123456789abcdefghij")
}

fn input() -> Input {
    let mut result = fixture("campaign-result.comparison.json");
    result["ai"] = fixture("campaign-result.ai-advice.json")["ai"].clone();
    let control = &mut result["controls"][0];
    control["justification"] = json!(format!("<script>alert(1)</script> {}", token("AAA")));
    control["anomalies"][0]["finding"]["message"] = json!("avant\u{202e}après & \"cité\"");
    result["requirements"][0]["text"] = json!(format!("<img src=x> {}", token("BBB")));
    let campaign: Campaign = typed(fixture("campaign.awaiting.json"));
    let planning = campaign.planning.unwrap_or_else(|| panic!("plan attendu"));
    let secret = json!({"out": [token("CCC"), "ok", token("DDD")], "n": 1}).to_string();
    let test =
        json!({"path": "tests/test_sup.py", "content": format!("KEY = '{}'\n", token("EEE"))});
    let patch = json!({"path": "calc.py", "content": "def sub(a, b):\n    return a - b\n"});
    Input {
        result: typed::<CampaignResult>(result),
        plan: planning.plan,
        steps: typed::<CampaignSteps>(fixture("campaign-steps.two.json")),
        evidence: BTreeMap::from([
            (SHA.to_owned(), br#"{ "exit_code":0 }"#.to_vec()),
            ("c".repeat(64), secret.into_bytes()),
        ]),
        tests: vec![vec![typed::<OverlayFile>(test)]],
        patch: vec![typed::<OverlayFile>(patch)],
    }
}

fn archive() -> Archive {
    build(&input()).unwrap_or_else(|e| panic!("{e}"))
}

/// Extrait par l'outil standard de Python, indépendant de notre lecteur.
fn extracted(archive: &Archive) -> (tempdir::Dir, Vec<String>) {
    let dir = tempdir::Dir::new();
    let zip = dir.path().join("a.zip");
    fs::write(&zip, &archive.bytes).unwrap_or_else(|e| panic!("{e}"));
    let script = "import sys,zipfile\nz=zipfile.ZipFile(sys.argv[1])\nassert z.testzip() is None\n\
                  z.extractall(sys.argv[2])\nprint('\\n'.join(z.namelist()))";
    let out = Command::new("python3")
        .args(["-I", "-c", script])
        .arg(&zip)
        .arg(dir.path())
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let names = String::from_utf8_lossy(&out.stdout);
    let names = names.lines().map(str::to_owned).collect();
    (dir, names)
}

/// Dossier temporaire supprimé à la fin du test.
mod tempdir {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU32, Ordering},
    };

    pub struct Dir(PathBuf);
    static NEXT: AtomicU32 = AtomicU32::new(0);

    impl Dir {
        pub fn new() -> Self {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("qmp-report-{}-{n}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap_or_else(|e| panic!("{e}"));
            Self(path)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[test]
fn the_archive_is_complete_and_readable_by_standard_tools() {
    let archive = archive();
    let (dir, names) = extracted(&archive);
    let evidence = [
        format!("evidence/{SHA}.json"),
        format!("evidence/{}.json", "c".repeat(64)),
    ];
    let expected = [
        "report.html",
        "report.json",
        "plan.json",
        "steps.json",
        &evidence[0],
        &evidence[1],
        "tests/1/tests/test_sup.py",
        "patch/calc.py",
        "SHA256SUMS",
        "manifest.json",
    ];
    assert_eq!(names, expected);
    let sums = Command::new("sha256sum")
        .args(["-c", "--strict", "SHA256SUMS"])
        .current_dir(dir.path())
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        sums.status.success(),
        "{}",
        String::from_utf8_lossy(&sums.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&sums.stdout).lines().count(), 8);

    let read = |name: &str| fs::read(dir.path().join(name)).unwrap_or_else(|e| panic!("{e}"));
    // Une preuve sans secret garde ses octets, donc l'empreinte de son nom.
    assert_eq!(read(expected[4]), br#"{ "exit_code":0 }"#);
    assert_eq!(read("manifest.json"), archive.manifest);
    let report: CampaignResult =
        serde_json::from_slice(&read("report.json")).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(report.controls.len(), 2);
    let manifest: Value =
        serde_json::from_slice(&archive.manifest).unwrap_or_else(|e| panic!("{e}"));
    let schema = qmp_contracts::validator("export-manifest").unwrap_or_else(|e| panic!("{e}"));
    assert!(schema.is_valid(&manifest));
}

#[test]
fn every_recognised_secret_is_removed_and_reported() {
    let archive = archive();
    let text = String::from_utf8_lossy(&archive.bytes);
    assert!(!text.contains("ghp_"), "secret dans l'archive");
    let verified = verify(&archive.bytes).unwrap_or_else(|e| panic!("{e}"));
    let redacted: Vec<String> = verified
        .manifest
        .files
        .iter()
        .filter(|f| f.redacted)
        .map(|f| f.path.clone().into())
        .collect();
    let evidence = format!("evidence/{}.json", "c".repeat(64));
    assert_eq!(
        redacted,
        [
            "report.html",
            "report.json",
            evidence.as_str(),
            "tests/1/tests/test_sup.py"
        ]
    );
}

#[test]
fn a_secret_in_a_file_name_is_removed_too() {
    let named = |name: String| -> OverlayFile {
        typed(json!({"path": format!("tests/{name}/test_x.py"), "content": "x = 1\n"}))
    };
    let mut input = input();
    // Deux chemins distincts, identiques une fois expurgés, et un chemin ordinaire.
    input.tests = vec![vec![
        named(token("AAA")),
        named("ordinaire".to_owned()),
        named(token("BBB")),
    ]];
    input.patch = vec![named(token("CCC"))];
    let archive = build(&input).unwrap_or_else(|e| panic!("{e}"));
    assert!(!String::from_utf8_lossy(&archive.bytes).contains("ghp_"));
    let verified = verify(&archive.bytes).unwrap_or_else(|e| panic!("{e}"));
    let files: Vec<(String, bool)> = verified
        .manifest
        .files
        .into_iter()
        .map(|f| (f.path.into(), f.redacted))
        .collect();
    for (path, redacted) in [
        ("tests/1-chemins-expurges/1", true),
        ("tests/1/tests/ordinaire/test_x.py", false),
        ("tests/1-chemins-expurges/3", true),
        ("patch-chemins-expurges/1", true),
    ] {
        assert!(
            files.contains(&(path.to_owned(), redacted)),
            "{path} : {files:?}"
        );
    }
}

#[test]
fn untrusted_text_stays_text_in_the_offline_report() {
    let archive = archive();
    let (dir, _) = extracted(&archive);
    let page = fs::read_to_string(dir.path().join("report.html")).unwrap_or_else(|e| panic!("{e}"));
    for banned in [
        "<script",
        "<img",
        "http://",
        "https://",
        "\u{202e}",
        "javascript:",
    ] {
        assert!(!page.contains(banned), "{banned}");
    }
    for text in [
        "default-src 'none'",
        "&lt;script&gt;alert(1)&lt;/script&gt;",
        "avant\u{fffd}après &amp; &quot;cité&quot;",
        "× non conforme",
        "? non vérifié",
        "Ce résultat ne vaut pas certification.",
        "affaiblit les tests : refusé",
        "tests supprimés, 3 → 2",
        "Avis IA consultatifs",
        "SPECIFICATIONS.md, ligne 4",
        "Configuration et versions",
        "pas signée",
    ] {
        assert!(page.contains(text), "{text}");
    }
    // Les liens du rapport mènent à des fichiers présents.
    assert!(page.contains(&format!("evidence/{SHA}.json")));
}

#[test]
fn the_same_campaign_always_gives_the_same_archive() {
    let (a, b) = (archive(), archive());
    assert_eq!(a.sha256, b.sha256);
    let verified = verify(&a.bytes).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(verified.sha256, a.sha256);
    let mut other = input();
    other.patch.clear();
    let other = build(&other).unwrap_or_else(|e| panic!("{e}"));
    assert_ne!(other.sha256, a.sha256);
}

#[test]
fn a_modified_archive_is_refused() {
    let archive = archive();
    // Chaque région de l'archive : en-têtes, contenus, manifeste, répertoire final.
    let step = (archive.bytes.len() / 400).max(1);
    for i in (0..archive.bytes.len()).step_by(step) {
        let mut bytes = archive.bytes.clone();
        bytes[i] ^= 1;
        assert!(verify(&bytes).is_err(), "octet {i}");
    }
    let end = archive.bytes.len();
    assert!(verify(&archive.bytes[..end - 1]).is_err());
    assert!(matches!(verify(b""), Err(VerifyError::NotCanonical)));
    let longer = [archive.bytes.as_slice(), b"\0"].concat();
    assert!(matches!(verify(&longer), Err(VerifyError::NotCanonical)));
}

/// Archives bien formées mais mensongères, écrites par l'outil standard puis par le nôtre : ici le
/// contenu est changé avec un CRC juste, comme le ferait une falsification.
#[test]
fn a_consistent_zip_with_foreign_content_is_refused() {
    let archive = archive();
    let dir = tempdir::Dir::new();
    let (from, to) = (dir.path().join("a.zip"), dir.path().join("b.zip"));
    fs::write(&from, &archive.bytes).unwrap_or_else(|e| panic!("{e}"));
    let script = "import sys,zipfile\na=zipfile.ZipFile(sys.argv[1]);b=zipfile.ZipFile(sys.argv[2],'w')\n\
                  for i in a.infolist(): b.writestr(i,a.read(i)+(b' ' if i.filename=='report.json' else b''))\nb.close()";
    let out = Command::new("python3")
        .args(["-I", "-c", script])
        .args([&from, &to])
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let forged = fs::read(&to).unwrap_or_else(|e| panic!("{e}"));
    match verify(&forged) {
        Err(VerifyError::Mismatch(name)) => assert_eq!(name, "report.json"),
        // Selon la version de Python, les champs annexes diffèrent : refusée avant même le contenu.
        Err(VerifyError::NotCanonical) => {}
        other => panic!("{other:?}"),
    }
}
