# Résumé des sorties d'outils Python (T07), exécuté dans le conteneur par l'interpréteur de
# l'image (`python -I`, bibliothèque standard seulement). Écrit une ligne JSON bornée sur la
# sortie standard ; le côté Rust la valide strictement (qmp_adapters::python::normalize).
# Les fichiers lus viennent d'outils qui ont pu exécuter le code du dépôt : données non fiables.
import json
import os
import sys
import xml.etree.ElementTree as ET

MAX_ITEMS = 200
MAX_TEXT = 500
MAX_FILE = 32 << 20


def text(value):
    return str(value)[:MAX_TEXT] if value is not None else ""


def load_json(path):
    try:
        if os.path.getsize(path) > MAX_FILE:
            return None
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def emit(obj):
    sys.stdout.write(json.dumps(obj, sort_keys=True) + "\n")


def freeze(site):
    import importlib.metadata as md

    seen = set()
    for dist in md.distributions(path=[site]):
        name = dist.metadata["Name"]
        if not name or name.lower() == "pip":
            continue
        # Installé depuis un dossier, une URL ou un VCS (le projet lui-même) : pas sur PyPI.
        if dist.read_text("direct_url.json") is not None:
            continue
        seen.add("%s==%s" % (name, dist.version))
    for line in sorted(seen, key=str.lower):
        print(line)


def project_status(status_file):
    try:
        with open(status_file, encoding="utf-8") as f:
            return f.read().strip()[:16]
    except OSError:
        return "unknown"


def test(rc, junit, cov, status_file):
    out = {"tool": "pytest", "exit_code": rc, "tests": None, "failures": [], "coverage": None}
    out["project_deps"] = project_status(status_file)
    try:
        if os.path.getsize(junit) <= MAX_FILE:
            root = ET.parse(junit).getroot()
            suites = [root] if root.tag == "testsuite" else list(root.iter("testsuite"))
            counts = {"total": 0, "failed": 0, "errors": 0, "skipped": 0}
            for s in suites:
                counts["total"] += int(s.get("tests", 0))
                counts["failed"] += int(s.get("failures", 0))
                counts["errors"] += int(s.get("errors", 0))
                counts["skipped"] += int(s.get("skipped", 0))
            out["tests"] = counts
            for case in root.iter("testcase"):
                for kind in ("failure", "error"):
                    node = case.find(kind)
                    if node is not None and len(out["failures"]) < MAX_ITEMS:
                        name = "%s::%s" % (case.get("classname", ""), case.get("name", ""))
                        out["failures"].append(
                            {"test": text(name), "kind": kind, "message": text(node.get("message"))}
                        )
    except (OSError, ValueError, ET.ParseError):
        out["tests"] = None
    data = load_json(cov)
    if isinstance(data, dict) and isinstance(data.get("totals"), dict):
        t = data["totals"]
        out["coverage"] = {
            "covered_lines": int(t.get("covered_lines", 0)),
            "statements": int(t.get("num_statements", 0)),
        }
    emit(out)


def bandit(rc, report):
    data = load_json(report)
    if not isinstance(data, dict):
        emit({"tool": "bandit", "exit_code": rc, "error": "no_report"})
        return
    results = data.get("results") or []
    issues = []
    for r in results[:MAX_ITEMS]:
        path = text(r.get("filename"))
        issues.append(
            {
                "rule": text(r.get("test_id")),
                "severity": text(r.get("issue_severity")).lower(),
                "confidence": text(r.get("issue_confidence")).lower(),
                "path": path[2:] if path.startswith("./") else path,
                "line": int(r.get("line_number") or 0),
                "message": text(r.get("issue_text")),
            }
        )
    emit(
        {
            "tool": "bandit",
            "exit_code": rc,
            "issues": issues,
            "issues_total": len(results),
            "errors": len(data.get("errors") or []),
        }
    )


def audit(rc, report, status_file):
    data = load_json(report)
    if not isinstance(data, dict):
        emit({"tool": "pip_audit", "exit_code": rc, "error": "no_report"})
        return
    deps = data.get("dependencies") or []
    vulns = []
    skipped = 0
    for d in deps:
        if d.get("skip_reason"):
            skipped += 1
        for v in d.get("vulns") or []:
            vulns.append(
                {
                    "package": text(d.get("name")),
                    "version": text(d.get("version")),
                    "id": text(v.get("id")),
                    "aliases": [text(a) for a in (v.get("aliases") or [])[:20]],
                    "fix_versions": [text(f) for f in (v.get("fix_versions") or [])[:20]],
                }
            )
    emit(
        {
            "tool": "pip_audit",
            "exit_code": rc,
            "project_deps": project_status(status_file),
            "dependencies": len(deps),
            "skipped": skipped,
            "vulnerabilities": vulns[:MAX_ITEMS],
            "vulnerabilities_total": len(vulns),
        }
    )


def main(argv):
    mode = argv[1] if len(argv) > 1 else ""
    if mode == "freeze":
        freeze(argv[2])
    elif mode == "test":
        test(int(argv[2]), argv[3], argv[4], argv[5])
    elif mode == "bandit":
        bandit(int(argv[2]), argv[3])
    elif mode == "audit":
        audit(int(argv[2]), argv[3], argv[4])
    else:
        sys.exit(2)


main(sys.argv)
