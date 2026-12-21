// Parcours du dashboard dans un vrai navigateur, piloté par le protocole DevTools sur des tubes
// (aucun port ouvert, aucune dépendance). Lancé par `crates/api/tests/dashboard.rs`.
//
// Environnement : QMP_E2E (JSON), QMP_BROWSER, QMP_E2E_SHOTS (dossier de captures, facultatif).

import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

const cfg = JSON.parse(process.env.QMP_E2E);
const shots = process.env.QMP_E2E_SHOTS;
const profile = mkdtempSync(join(tmpdir(), "qmp-e2e-"));
const browser = spawn(process.env.QMP_BROWSER, [
  "--headless=new", "--remote-debugging-pipe", `--user-data-dir=${profile}`, "--no-first-run", "--disable-gpu",
  "--disable-background-networking", "--disable-component-update", "--no-default-browser-check",
  // Le bac à sable de Chromium n'est pas disponible partout ; les pages chargées sont les nôtres.
  "--no-sandbox", "about:blank",
], { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
const exited = new Promise((done) => browser.once("exit", done));

const pending = new Map();
const problems = [];
const requests = new Set();
let followed = 0, sequence = 0, sessionId, buffer = Buffer.alloc(0);

browser.stdio[4].on("data", (chunk) => {
  buffer = Buffer.concat([buffer, chunk]);
  for (let end; (end = buffer.indexOf(0)) >= 0; buffer = buffer.subarray(end + 1)) {
    const message = JSON.parse(buffer.subarray(0, end).toString());
    if (message.id) {
      const { resolve, reject } = pending.get(message.id);
      pending.delete(message.id);
      if (message.error) reject(new Error(message.error.message));
      else resolve(message.result);
    } else if (message.method === "Runtime.exceptionThrown") {
      problems.push(message.params.exceptionDetails.exception?.description ?? message.params.exceptionDetails.text);
    } else if (message.method === "Log.entryAdded" && message.params.entry.source !== "network") {
      // Violations de la politique de contenu comprises ; les refus HTTP attendus sont « network ».
      problems.push(message.params.entry.text);
    } else if (message.method === "Network.requestWillBeSent") {
      requests.add(message.params.request.url);
      if (message.params.request.url.endsWith("/steps")) followed += 1;
    }
  }
});

const send = (method, params = {}) => new Promise((resolve, reject) => {
  pending.set(++sequence, { resolve, reject });
  browser.stdio[3].write(`${JSON.stringify({ id: sequence, method, params, sessionId })}\0`);
});

async function js(expression) {
  const out = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (out.exceptionDetails) throw new Error(`${expression} : ${out.exceptionDetails.exception?.description}`);
  return out.result.value;
}

async function until(expression, seconds = 20) {
  const end = Date.now() + seconds * 1000;
  while (Date.now() < end) {
    if (await js(expression).catch(() => false)) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`attendu : ${expression}\npage : ${await js("document.body.innerText")}`);
}

const text = JSON.stringify;
const sees = (value) => until(`document.body.innerText.includes(${text(value)})`);
const title = (value) => until(`document.querySelector("h1")?.innerText.includes(${text(value)})`);
const click = async (label) => {
  const find = `[...document.querySelectorAll("button, a, summary")].find((n) => n.innerText.trim() === ${text(label)} && !n.disabled)`;
  await until(`!!(${find})`);
  await js(`${find}.click()`);
};
const type = (selector, value) => js(`document.querySelector(${text(selector)}).value = ${text(value)}`);
const submit = (selector = "main form") => js(`document.querySelector(${text(selector)}).requestSubmit()`);
const open = async (url) => { await send("Page.navigate", { url }); };

/** Aucun défilement horizontal de la page, à 400 px et en grand ; captures sur demande. */
async function layout(name) {
  for (const [width, scheme] of [[400, "light"], [1280, "dark"], [1280, "light"]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 900, deviceScaleFactor: 1, mobile: false });
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
    const wide = await js("document.documentElement.scrollWidth");
    assert.ok(wide <= width, `${name} déborde à ${width} px : ${wide}`);
    if (shots) {
      const shot = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: true });
      writeFileSync(join(shots, `${name}-${width}-${scheme}.png`), Buffer.from(shot.data, "base64"));
    }
  }
}

async function login(url) {
  await open(url);
  await title("Connexion locale");
  await type("#token", cfg.token);
  await submit();
  await title("Campagnes");
}

async function journey() {
  // Jeton refusé, puis accepté ; il ne figure ni dans l'adresse ni dans un stockage durable.
  await open(cfg.url);
  await title("Connexion locale");
  await layout("connexion");
  await type("#token", "x".repeat(40));
  await submit();
  await sees("jeton refusé");
  assert.equal(await js("sessionStorage.length"), 0);
  await type("#token", cfg.token);
  await submit();
  await title("Campagnes");
  assert.equal(await js("localStorage.length + document.cookie.length"), 0);
  assert.equal(await js(`location.href.includes(${text(cfg.token)})`), false);
  assert.equal(await js(`document.fonts.load("1rem 'JetBrains Mono'").then((f) => f.length)`), 1);
  await layout("campagnes");

  // Projet : refus affiché, puis enregistrement et passage à la nouvelle campagne.
  await click("qmp projects");
  await title("Projets");
  await type("#place", cfg.outside);
  await submit("#register");
  await sees("hors des racines autorisees");
  await type("#place", cfg.repo);
  await submit("#register");
  await title("Nouvelle campagne");
  await layout("nouvelle");
  for (const axis of ["security", "robustness", "performance"]) await js(`document.querySelector("#axis-${axis}").click()`);
  await type("#components", ".");
  await type("#wall_clock_minutes", "7");
  await submit("#create");

  // Plan complet avant approbation ; la campagne se met en pause, puis reprend et échoue pareil.
  await title("à approuver");
  for (const part of ["pytest", "python@sha256:", "7 min, 2 processeur(s)", "prévu"]) await sees(part);
  assert.equal(await js(`document.querySelector("#main").innerText.includes("bandit")`), false);
  // Le choix de composants est transmis tel quel.
  const scope = await js(`import("/ui/api.js").then((api) => api.get("/campaigns/" + location.hash.split("/").pop())).then((c) => c.scope)`);
  assert.deepEqual(scope, { mode: "custom", axes: ["functional"], components: ["."] });
  await layout("plan");
  await click("Approuver ce plan et lancer");
  await title("en pause");
  await sees("plan approuvé");
  await js(`document.querySelector("#steps summary").click()`);
  await sees("tentative 1");
  await click("Reprendre");
  await until(`document.querySelector("#steps")?.textContent.includes("tentative 2")`);
  await until(`document.querySelector("h1").innerText.includes("en pause")`);
  // Le suivi périodique n'efface pas une erreur d'action.
  await js(`import("/ui/dom.js").then((dom) => dom.report("refus d'essai", true))`);
  const polls = followed;
  while (followed < polls + 2) await new Promise((r) => setTimeout(r, 100));
  await sees("refus d'essai");
  await layout("pause");
  await click("qmp campaigns");
  await title("Campagnes");
  await sees("en pause");
  await click("exit");
  await title("Connexion locale");
  assert.equal(await js("sessionStorage.length"), 0);
}

async function cancellation() {
  await login(cfg.silent_url);
  // Un changement venu d'ailleurs s'affiche sans prendre le focus.
  await js(`location.hash = "#/campagne/${cfg.watched}"`);
  await title("en cours");
  await js(`document.querySelector("#logout").focus()`);
  await js(`import("/ui/api.js").then((api) => api.post("/campaigns/${cfg.watched}/cancel"))`);
  await title("annulée");
  assert.equal(await js("document.activeElement.id"), "logout");

  await js(`location.hash = "#/campagne/${cfg.running}"`);
  await title("en cours");
  await click("Annuler la campagne");
  await sees("ne peut pas être reprise");
  await click("Continuer la campagne");
  await title("en cours");
  await click("Annuler la campagne");
  await click("Confirmer l'annulation");
  await title("annulée");
}

async function results() {
  await js(`location.hash = "#/campagne/${cfg.completed}"`);
  await title("terminée");
  await js(`document.querySelectorAll("details").forEach((d) => { d.open = true; })`);
  for (const part of ["× non conforme", "? non vérifié", "reproduite par deux exécutions", "Exigences", "Ce résultat ne vaut pas certification", "1 non conforme, 1 non vérifié", "tests supprimés", "faux positif probable", "affaiblit les tests"]) await sees(part);
  // Texte hostile : affiché tel quel, jamais interprété ; caractères de direction neutralisés.
  await sees("<img src=x onerror=window.pwned=1>");
  assert.equal(await js(`document.querySelectorAll("#main img, #main script").length`), 0);
  assert.equal(await js("window.pwned === undefined"), true);
  assert.equal(await js(`/[\\u202a-\\u202e]/.test(document.body.textContent)`), false);
  await sees("avant\ufffdapr");
  await layout("resultats");
  // Preuve lue à la demande.
  await js(`document.querySelector("#results button.hash").click()`);
  await sees("preuve de test");
  // Un patch qui affaiblit les tests n'est jamais proposé.
  assert.equal(await js(`document.body.innerText.includes("Afficher le patch")`), false);
  // La politique de contenu refuse l'injection de HTML.
  assert.equal(await js(`(() => { try { document.createElement("p").innerHTML = "<b>x</b>"; return "accepté"; } catch { return "refusé"; } })()`), "refusé");
  problems.splice(0, problems.length, ...problems.filter((p) => !p.includes("TrustedHTML")));
}

async function purge() {
  // Le fichier téléchargé est intercepté : c'est lui, et non une copie du serveur, qui est présenté.
  await js(`{ const create = URL.createObjectURL; URL.createObjectURL = (blob) => { window.saved = blob; return create.call(URL, blob); }; }`);
  await click("Exporter l'archive ZIP");
  await title("exportée");
  assert.equal(await js("window.saved.type"), "application/zip");
  await js("window.archive = window.saved");
  await click("Clé publique de signature");
  await sees("à transmettre séparément");
  assert.match(await js("window.saved.text()"), /^-----BEGIN PUBLIC KEY-----\n/);
  await js(`document.querySelector("#purge summary").click()`);
  await layout("purge");
  await click("Supprimer définitivement");
  await sees("choisir l'archive enregistrée");
  const present = (content) => js(`{ const t = new DataTransfer(); t.items.add(new File([${content}], "a.zip")); document.querySelector("#archive").files = t.files; }`);
  await present(`"autre"`);
  await click("Supprimer définitivement");
  await sees("n'est pas l'export actuel");
  await title("exportée");
  await present("window.archive");
  await js(`document.querySelector("#keep").click()`);
  await click("Supprimer définitivement");
  await title("purgée");
  await sees("Résumé conservé");
  assert.equal(await js(`document.querySelector("#results") === null`), true);
}

let code = 0;
try {
  const { targetInfos } = await send("Target.getTargets");
  const page = targetInfos.find((t) => t.type === "page");
  ({ sessionId } = await send("Target.attachToTarget", { targetId: page.targetId, flatten: true }));
  for (const domain of ["Page", "Runtime", "Log", "Network"]) await send(`${domain}.enable`);
  await journey();
  await cancellation();
  await results();
  await purge();
  assert.deepEqual(problems, []);
  const origins = new Set([...requests].filter((u) => u.startsWith("http")).map((u) => new URL(u).origin));
  assert.deepEqual([...origins].sort(), [cfg.url, cfg.silent_url].sort());
  console.log("e2e : ok");
} catch (error) {
  console.error(error, problems);
  code = 1;
} finally {
  // Fermeture demandée au navigateur, pour qu'il arrête aussi ses processus auxiliaires ; ceux-ci
  // peuvent écrire encore un instant dans le profil, d'où les nouvelles tentatives.
  sessionId = undefined;
  send("Browser.close").catch(() => {});
  const forced = setTimeout(() => browser.kill("SIGKILL"), 10_000);
  await exited;
  clearTimeout(forced);
  rmSync(profile, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
}
process.exit(code);
