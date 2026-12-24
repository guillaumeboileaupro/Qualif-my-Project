//! Archive d'export : contenu, expurgation, déterminisme, refus d'une archive modifiée, lecture par
//! des outils standards.

use std::{
    collections::BTreeMap, fs, os::unix::fs::PermissionsExt, process::Command, sync::LazyLock,
};

use qmp_contracts::{
    api::{Campaign, CampaignSteps},
    gateway::OverlayFile,
    result::CampaignResult,
};
use qmp_report::{
    Archive, Input, VerifyError, build,
    signing::{PublicKey, Signer},
    verify,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tempfile::TempDir;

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

fn temp() -> TempDir {
    TempDir::new().unwrap_or_else(|e| panic!("{e}"))
}

/// Clé factice, la même pour tout le fichier.
static SIGNER: LazyLock<Signer> = LazyLock::new(|| {
    let dir = temp();
    Signer::load_or_create(&dir.path().join("key.pem")).unwrap_or_else(|e| panic!("{e}"))
});

fn archive() -> Archive {
    build(&input(), &SIGNER).unwrap_or_else(|e| panic!("{e}"))
}

/// Extrait par l'outil standard de Python, indépendant de notre lecteur.
fn extracted(archive: &Archive) -> (TempDir, Vec<String>) {
    let dir = temp();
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
        "report.pdf",
        "junit.xml",
        "report.sarif",
        "plan.json",
        "steps.json",
        &evidence[0],
        &evidence[1],
        "tests/1/tests/test_sup.py",
        "patch/calc.py",
        "SHA256SUMS",
        "manifest.json",
        "manifest.sig",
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
    assert_eq!(String::from_utf8_lossy(&sums.stdout).lines().count(), 11);

    let read = |name: &str| fs::read(dir.path().join(name)).unwrap_or_else(|e| panic!("{e}"));
    // Une preuve sans secret garde ses octets, donc l'empreinte de son nom.
    assert_eq!(read(expected[7]), br#"{ "exit_code":0 }"#);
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
            "report.pdf",
            "junit.xml",
            "report.sarif",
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
    let archive = build(&input, &SIGNER).unwrap_or_else(|e| panic!("{e}"));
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
        "reçue séparément",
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
    let other = build(&other, &SIGNER).unwrap_or_else(|e| panic!("{e}"));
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
    let dir = temp();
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

fn run(program: &str, args: &[&str], dir: &TempDir) -> Option<(bool, String)> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir.path())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Some((out.status.success(), text))
}

#[test]
fn the_signature_belongs_to_one_key_and_covers_the_archive() {
    let archive = archive();
    let verified = verify(&archive.bytes).unwrap_or_else(|e| panic!("{e}"));
    let key = SIGNER.public_key();
    assert!(verified.has_signature());
    assert_eq!(verified.check_signature(&key), Ok(()));
    // Clé d'un autre : refusée.
    let dir = temp();
    let path = dir.path().join("other.pem");
    let other = Signer::load_or_create(&path).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        verified.check_signature(&other.public_key()),
        Err(VerifyError::Signature)
    );
    // Archive refaite et signée par un autre : intacte, mais pas de l'auteur attendu.
    let forged = build(&input(), &other).unwrap_or_else(|e| panic!("{e}"));
    let forged = verify(&forged.bytes).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(forged.check_signature(&key), Err(VerifyError::Signature));

    // Clé publique échangée en PEM ; clé privée illisible par d'autres et stable.
    let pem = key.to_pem().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(PublicKey::from_pem(&pem), Ok(key));
    assert!(PublicKey::from_pem("rien").is_err());
    let mode = fs::metadata(&path).map(|m| m.permissions().mode() & 0o777);
    assert_eq!(mode.ok(), Some(0o600));
    let again = Signer::load_or_create(&path).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(again.public_key(), other.public_key());
    let private = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
    assert!(PublicKey::from_pem(&private).is_err());
    assert_eq!(fs::read_dir(dir.path()).map(Iterator::count).ok(), Some(1));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap_or_else(|e| panic!("{e}"));
    assert!(Signer::load_or_create(&path).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap_or_else(|e| panic!("{e}"));
    fs::write(&path, "abimee").unwrap_or_else(|e| panic!("{e}"));
    assert!(Signer::load_or_create(&path).is_err());
    assert_eq!(fs::read(&path).ok(), Some(b"abimee".to_vec()));
}

/// Le destinataire n'a besoin ni de `qmp` ni de confiance dans notre code.
#[test]
fn openssl_accepts_the_signature() {
    let archive = archive();
    let (dir, _) = extracted(&archive);
    let pem = SIGNER
        .public_key()
        .to_pem()
        .unwrap_or_else(|e| panic!("{e}"));
    fs::write(dir.path().join("key.pem"), pem).unwrap_or_else(|e| panic!("{e}"));
    let args = [
        "pkeyutl",
        "-verify",
        "-pubin",
        "-inkey",
        "key.pem",
        "-rawin",
        "-in",
        "manifest.json",
        "-sigfile",
        "manifest.sig",
    ];
    // `-rawin` date d'OpenSSL 3 ; un environnement Python peut en masquer une version antérieure.
    let openssl = ["openssl", "/usr/bin/openssl"].into_iter().find(|program| {
        run(program, &["version"], &dir).is_some_and(|(_, v)| v.starts_with("OpenSSL 3"))
    });
    let openssl = openssl.unwrap_or_else(|| panic!("OpenSSL 3 absent"));
    let check = || run(openssl, &args, &dir).map(|(ok, _)| ok);
    assert_eq!(check(), Some(true));
    fs::write(dir.path().join("manifest.json"), b"{}").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(check(), Some(false));
}

#[test]
fn junit_never_counts_an_unverified_control_as_passed() {
    // Deux contrôles non vérifiés pour un non conforme : les compteurs ne se confondent pas.
    let mut input = input();
    let unverified = input.result.controls[1].clone();
    input.result.controls.push(unverified);
    let archive = build(&input, &SIGNER).unwrap_or_else(|e| panic!("{e}"));
    let (dir, _) = extracted(&archive);
    // Analyse par un lecteur XML indépendant.
    let script = "import json,xml.etree.ElementTree as E\n\
        r=E.parse('junit.xml').getroot()\n\
        print(json.dumps([dict(s.attrib,cases=[[c.attrib['name'],[k.tag for k in c],\
        (c[0].get('message') if len(c) else ''),(c[0].text or '' if len(c) else '')] for c in s]) for s in r]))";
    let (ok, text) =
        run("python3", &["-I", "-c", script], &dir).unwrap_or_else(|| panic!("python3"));
    assert!(ok, "{text}");
    let suites: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    let controls = &suites[0];
    for (name, value) in [
        ("tests", "3"),
        ("failures", "1"),
        ("skipped", "2"),
        ("errors", "0"),
    ] {
        assert_eq!(controls[name], value, "{name}");
    }
    assert_eq!(controls["cases"][0][1], json!(["failure"]));
    let message = controls["cases"][0][2].as_str().unwrap_or_default();
    assert!(message.starts_with("non conforme : <script>"), "{message}");
    let detail = controls["cases"][0][3].as_str().unwrap_or_default();
    assert!(
        detail.contains("test_f02_sub") && detail.contains('\u{fffd}'),
        "{detail}"
    );
    assert_eq!(controls["cases"][1][1], json!(["skipped"]));
    assert_eq!(suites[1]["failures"], "1");
}

#[test]
fn sarif_reports_only_compatible_tools_and_real_positions() {
    let mut input = input();
    let mut result = serde_json::to_value(&input.result).unwrap_or_else(|e| panic!("{e}"));
    let mut plan = serde_json::to_value(&input.plan).unwrap_or_else(|e| panic!("{e}"));
    let issue = json!({"kind": "code_issue", "rule": "B602", "severity": "high",
        "confidence": "high", "path": "./a b/é.py", "line": 7, "message": "shell=True"});
    let advisory = json!({"kind": "vulnerability", "package": "x", "version": "1", "id": "PYSEC-1",
        "aliases": [], "fix_versions": []});
    let anomaly = |finding: Value, risk: &str| json!({"finding": finding, "risk": risk, "confirmation": "unconfirmed"});
    let base = result["controls"][1].clone();
    let mut bandit = base.clone();
    bandit["component"] = json!("back");
    bandit["reason"] = json!({"code": "unconfirmed_anomaly"});
    bandit["anomalies"] = json!([anomaly(issue, "medium")]);
    bandit["anomalies_total"] = json!(3);
    let mut audit = bandit.clone();
    audit["tool"] = json!("pip_audit");
    audit["anomalies"] = json!([anomaly(advisory, "high")]);
    audit["anomalies_total"] = json!(1);
    audit["reason"] = json!({"code": "partial_analysis"});
    let mut secrets = bandit.clone();
    secrets["tool"] = json!("gitleaks");
    let old = "c".repeat(40);
    secrets["anomalies"] = json!([
        anomaly(
            json!({"kind": "secret", "rule": "github-pat", "path": "conf/settings.py", "line": 12}),
            "high"
        ),
        anomaly(
            json!({"kind": "secret", "rule": "aws-access-token", "path": "old.env", "line": 3,
                "commit": old}),
            "high"
        ),
    ]);
    secrets["anomalies_total"] = json!(2);
    // Contrôle C1 (pytest) hors SARIF, C2 (bandit) non exécuté.
    result["controls"] = json!([result["controls"][0], base, bandit, audit, secrets]);
    plan["components"] = json!([{"root": "back", "language": "python",
        "manifests": ["back/pyproject.toml"], "lockfiles": [], "frameworks": [], "selected": true}]);
    input.result = typed(result);
    input.plan = typed(plan);
    let archive = build(&input, &SIGNER).unwrap_or_else(|e| panic!("{e}"));
    let (dir, _) = extracted(&archive);
    let bytes = fs::read(dir.path().join("report.sarif")).unwrap_or_else(|e| panic!("{e}"));
    let sarif: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{e}"));
    let runs = sarif["runs"].as_array().cloned().unwrap_or_default();
    assert_eq!(runs.len(), 4, "{sarif}");
    // Pas exécuté : ce n'est pas une analyse sans constat.
    assert_eq!(runs[0]["invocations"][0]["executionSuccessful"], false);
    assert_eq!(runs[0]["results"], json!([]));
    assert_eq!(runs[1]["invocations"][0]["executionSuccessful"], true);
    let found = &runs[1]["results"][0];
    assert_eq!(found["level"], "warning");
    assert_eq!(
        found["locations"][0]["physicalLocation"],
        json!({"artifactLocation": {"uri": "back/a%20b/%C3%A9.py"}, "region": {"startLine": 7}})
    );
    let notes = runs[1]["invocations"][0]["toolExecutionNotifications"].to_string();
    assert!(notes.contains("2 anomalie(s) de plus"), "{notes}");
    let notes = &runs[2]["invocations"][0]["toolExecutionNotifications"];
    assert_eq!(notes[0]["level"], "warning");
    let found = &runs[2]["results"][0];
    assert_eq!(
        (&found["level"], &found["ruleId"]),
        (&json!("error"), &json!("PYSEC-1"))
    );
    assert_eq!(
        found["locations"][0]["physicalLocation"],
        json!({"artifactLocation": {"uri": "back/pyproject.toml"}})
    );
    // Secret : position exacte, règle, jamais de valeur.
    assert_eq!(runs[3]["tool"]["driver"]["name"], "gitleaks");
    let found = &runs[3]["results"][0];
    assert_eq!(
        (&found["level"], &found["ruleId"]),
        (&json!("error"), &json!("github-pat"))
    );
    assert_eq!(
        found["locations"][0]["physicalLocation"],
        json!({"artifactLocation": {"uri": "back/conf/settings.py"}, "region": {"startLine": 12}})
    );
    assert_eq!(
        found["message"]["text"],
        "conf/settings.py:12 : secret potentiel (github-pat), valeur non reproduite"
    );
    assert!(found["properties"].get("commit").is_none());
    // Secret de l'historique : emplacement dans le commit qui l'a ajouté, commit en propriété.
    let found = &runs[3]["results"][1];
    assert_eq!(found["properties"]["commit"], json!(old));
    assert_eq!(
        found["locations"][0]["physicalLocation"],
        json!({"artifactLocation": {"uri": "back/old.env"}, "region": {"startLine": 3}})
    );
    assert_eq!(
        found["message"]["text"],
        format!(
            "old.env:3 : secret potentiel (aws-access-token) ajouté par le commit {old}, valeur non reproduite"
        )
    );
}

/// Texte sans les retours à la ligne de la mise en page.
fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Texte des pages du PDF : la table des objets est suivie comme le ferait un lecteur.
fn pdf_text(bytes: &[u8]) -> String {
    let file = String::from_utf8(bytes.to_vec()).unwrap_or_else(|e| panic!("{e}"));
    let start = file
        .rsplit("startxref\n")
        .next()
        .and_then(|t| t.lines().next());
    let start: usize = start
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("startxref"));
    let table = &file[start..];
    assert!(table.starts_with("xref\n0 "));
    let offsets = table.lines().skip(3).take_while(|l| l.ends_with(" n "));
    let mut text = String::new();
    for (i, line) in offsets.enumerate() {
        let at: usize = line[..10].parse().unwrap_or_else(|e| panic!("{e}"));
        let object = &file[at..];
        assert!(
            object.starts_with(&format!("{} 0 obj\n", i + 1)),
            "objet {}",
            i + 1
        );
        let object = &object[..object.find("endobj").unwrap_or_default()];
        let Some((head, stream)) = object.split_once("stream\n") else {
            continue;
        };
        let content = stream.split("endstream").next().unwrap_or_default();
        assert!(
            head.contains(&format!("/Length {} ", content.len())),
            "{head}"
        );
        for hex in content
            .split('<')
            .skip(1)
            .filter_map(|p| p.split('>').next())
        {
            assert!(hex.len() / 2 <= 91, "ligne trop longue");
            for pair in hex.as_bytes().chunks(2) {
                let pair = std::str::from_utf8(pair).unwrap_or_default();
                let byte = u8::from_str_radix(pair, 16).unwrap_or_else(|e| panic!("{e}"));
                text.push(char::from(byte));
            }
            text.push('\n');
        }
    }
    text
}

#[test]
fn the_pdf_is_well_formed_and_carries_the_verdicts() {
    let mut input = input();
    input.result.requirements[0].text = format!("漢字 {} fin", "mot ".repeat(2000));
    input.result.controls[1].justification = "ÿ".repeat(400);
    let archive = build(&input, &SIGNER).unwrap_or_else(|e| panic!("{e}"));
    let (dir, _) = extracted(&archive);
    let bytes = fs::read(dir.path().join("report.pdf")).unwrap_or_else(|e| panic!("{e}"));
    let text = pdf_text(&bytes);
    for part in [
        "RAPPORT DE QUALIFICATION",
        "C1 fonctionnel : non conforme",
        "C2 sécurité : non vérifié",
        "Ce résultat ne vaut pas certification.",
        "affaiblit les tests : refusé",
        "tests supprimés, 3 -> 2",
        "AVIS IA CONSULTATIFS",
        "?? mot mot",
        "voir report.html",
    ] {
        assert!(words(&text).contains(part), "{part}");
    }
    assert_eq!(text.matches("mot").count(), 2000);
    assert_eq!(text.matches('ÿ').count(), 400);
    let file = String::from_utf8_lossy(&bytes);
    for active in [
        "/JavaScript",
        "/JS",
        "/URI",
        "/Launch",
        "/OpenAction",
        "/EmbeddedFile",
    ] {
        assert!(!file.contains(active), "{active}");
    }
}
