// Résumé des sorties d'outils JS/TS (T08), exécuté dans le conteneur par le Node de l'image
// (modules intégrés seulement). Écrit une ligne JSON bornée sur la sortie standard ; le côté
// Rust la valide strictement (qmp_adapters::node::normalize).
// Les fichiers lus viennent d'outils qui ont pu exécuter le code du dépôt : données non fiables.
"use strict";
const fs = require("node:fs");

const MAX_ITEMS = 200;
const MAX_TEXT = 500;
const MAX_FILE = 32 << 20;

const text = (v) => (v === undefined || v === null ? "" : String(v).slice(0, MAX_TEXT));

function loadJson(path) {
  try {
    if (fs.statSync(path).size > MAX_FILE) return null;
    return JSON.parse(fs.readFileSync(path, "utf8"));
  } catch {
    return null;
  }
}

function projectStatus(path) {
  try {
    return fs.readFileSync(path, "utf8").trim().slice(0, 16);
  } catch {
    return "unknown";
  }
}

const emit = (obj) => process.stdout.write(JSON.stringify(obj) + "\n");

// Ressources du conteneur, lues dans son cgroup.
function usage() {
  const read = (name) => {
    try {
      return fs.readFileSync("/sys/fs/cgroup/" + name, "ascii");
    } catch {
      return "";
    }
  };
  const cpu = read("cpu.stat").match(/^usage_usec (\d+)$/m);
  const peak = read("memory.peak").match(/^(\d+)\s*$/);
  return {
    cpu_ms: cpu ? Math.floor(Number(cpu[1]) / 1000) : null,
    memory_peak_bytes: peak ? Number(peak[1]) : null,
  };
}

// Script `test` présent et différent de celui que `npm init` génère.
function hasTest(packageJson) {
  const pkg = loadJson(packageJson);
  const script = pkg && pkg.scripts && pkg.scripts.test;
  return typeof script === "string" && script.trim() !== "" && !script.includes("no test specified");
}

function count(v) {
  const n = Number(v);
  return Number.isInteger(n) && n >= 0 ? n : 0;
}

function test(rc, packageJson, coverage, statusFile) {
  const out = {
    tool: "npm_test",
    exit_code: rc,
    has_test_script: hasTest(packageJson),
    project_deps: projectStatus(statusFile),
    usage: usage(),
    coverage: null,
  };
  const data = loadJson(coverage);
  const lines = data && data.total && data.total.lines;
  if (lines && typeof lines === "object") {
    out.coverage = { covered_lines: count(lines.covered), statements: count(lines.total) };
  }
  emit(out);
}

// Avis rapportés par `npm audit --json` (format npm 7 et suivants). Seules les entrées `via`
// qui sont des avis produisent un constat ; une dépendance seulement vulnérable par une autre
// est déjà couverte par l'avis de celle-ci.
function audit(rc, report, lock, statusFile) {
  const status = projectStatus(statusFile);
  if (!["ok", "unlocked", "none"].includes(status)) {
    // Installation échouée : l'inventaire n'est pas fiable, aucun audit n'est présenté.
    emit({ tool: "npm_audit", exit_code: rc, project_deps: status, dependencies: 0,
      vulnerabilities: [], vulnerabilities_total: 0 });
    return;
  }
  const data = loadJson(report);
  if (!data || typeof data !== "object" || data.error || !data.metadata) {
    emit({ tool: "npm_audit", exit_code: rc, error: "no_report" });
    return;
  }
  const packages = (loadJson(lock) || {}).packages || {};
  const vulns = [];
  for (const [name, v] of Object.entries(data.vulnerabilities || {})) {
    const node = (v.nodes || [])[0];
    const version = node && packages[node] ? packages[node].version : "";
    for (const via of v.via || []) {
      if (!via || typeof via !== "object") continue;
      const url = text(via.url);
      const ghsa = url.match(/GHSA-[0-9a-z]{4}-[0-9a-z]{4}-[0-9a-z]{4}/i);
      vulns.push({
        package: text(name),
        version: text(version),
        id: ghsa ? ghsa[0] : text(via.source),
        aliases: url ? [url] : [],
        fix_versions: [],
      });
    }
  }
  const deps = data.metadata.dependencies;
  emit({
    tool: "npm_audit",
    exit_code: rc,
    project_deps: status,
    dependencies: count(deps && typeof deps === "object" ? deps.total : deps),
    vulnerabilities: vulns.slice(0, MAX_ITEMS),
    vulnerabilities_total: vulns.length,
  });
}

const [mode, ...args] = process.argv.slice(1);
if (mode === "test") test(Number.parseInt(args[0], 10), args[1], args[2], args[3]);
else if (mode === "audit") audit(Number.parseInt(args[0], 10), args[1], args[2], args[3]);
else process.exit(2);
