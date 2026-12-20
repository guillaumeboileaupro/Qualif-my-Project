// Dashboard local (F11) : connexion, projets, campagnes. Le serveur décide de tout ; les pages
// affichent ses réponses et envoient les demandes de l'utilisateur.

import { get, post, session } from "/ui/api.js";
import { action, date, fill, h, raw, report, table } from "/ui/dom.js";
import { campaignView, STATES } from "/ui/campaign.js";

const main = document.getElementById("main");
const nav = document.getElementById("nav");
/** Vue affichée : une réponse tardive d'une vue quittée est ignorée. */
let current = 0;
/** Vue dont le contenu est à l'écran : la réafficher ne déplace ni le défilement ni le focus. */
let rendered = -1;

const sourceText = (s) => raw(s.kind === "github" ? `github:${s.repo}` : s.path);
const short = (sha) => h("code", { title: sha }, sha.slice(0, 12));

function show(title, command, ...children) {
  const heading = h("h1", { tabindex: "-1" }, title);
  const focused = main.contains(document.activeElement);
  fill(main, command && h("p", { class: "prompt" }, command), heading, children);
  document.title = `${heading.textContent} - Qualif-my-Project`;
  const refreshed = rendered === current;
  rendered = current;
  // L'élément actif vient d'être remplacé : sans cela, le focus repartirait en haut du document.
  if (!refreshed || focused) heading.focus({ preventScroll: true });
  if (!refreshed) window.scrollTo(0, 0);
}

function login(message) {
  nav.hidden = true;
  session.clear();
  const token = h("input", { id: "token", type: "password", autocomplete: "off", spellcheck: "false", required: true });
  const form = h("form", null,
    h("div", null, h("label", { for: "token" }, "Jeton d'accès"), token,
      h("p", { class: "help" }, "Contenu du fichier « api-token », dont qmp-server affiche le chemin au démarrage. Il reste dans cet onglet et s'efface à sa fermeture.")),
    h("div", null, h("button", { class: "do primary", type: "submit" }, "Ouvrir la session")));
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    session.set(token.value.trim());
    try {
      await get("/campaigns");
      report("");
      nav.hidden = false;
      await route();
    } catch (error) {
      session.clear();
      report(error.status === 401 ? "jeton refusé" : error.message, true);
      token.focus();
    }
  });
  show("Connexion locale", null, form);
  if (message) report(message, true);
  token.focus();
}

async function campaigns(alive) {
  const { campaigns: items, truncated } = await get("/campaigns");
  if (!alive()) return;
  const rows = items.map((c) => [
    h("a", { href: `#/campagne/${c.id}` }, c.id.slice(0, 8)),
    h("span", { class: "nowrap" }, STATES[c.state] ?? c.state),
    sourceText(c.source), short(c.commit_sha),
    h("span", { class: "nowrap" }, date(c.updated_at)),
  ]);
  show("Campagnes", "qmp campaigns",
    rows.length
      ? table(["Campagne", "État", "Dépôt", "Commit", "Mise à jour"], rows)
      : h("p", { class: "empty" }, "Aucune campagne. ", h("a", { href: "#/projets" }, "Enregistrer un dépôt"), " pour en préparer une."),
    truncated && h("p", { class: "help" }, "Seules les 200 plus récentes sont affichées."));
}

const register = async (source, gitRef) => {
  const project = await post("/projects", { source, git_ref: gitRef });
  location.hash = `#/nouvelle/${project.id}/${project.commit_sha}`;
};

async function projects(alive) {
  const { projects: items, truncated } = await get("/projects");
  if (!alive()) return;
  const place = h("input", { id: "place", required: true, autocomplete: "off", spellcheck: "false", placeholder: "/home/moi/depots/projet" });
  const ref = h("input", { id: "ref", required: true, autocomplete: "off", spellcheck: "false", value: "main" });
  const kind = (value, text, checked) =>
    h("label", { class: "choice" }, h("input", { type: "radio", name: "kind", value, checked }), text);
  const submit = h("button", { class: "do primary", type: "submit" }, "Enregistrer et figer le commit");
  const form = h("form", { id: "register" },
    h("fieldset", null, h("legend", null, "Origine"),
      kind("local", "Dossier local, sous une racine autorisée de la passerelle", true),
      kind("github", "Dépôt GitHub, écrit « propriétaire/nom »", false)),
    h("div", null, h("label", { for: "place" }, "Chemin ou dépôt"), place),
    h("div", null, h("label", { for: "ref" }, "Branche, étiquette ou commit"), ref),
    h("div", null, submit));
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const value = place.value.trim();
    const local = form.querySelector("input[name=kind]:checked").value === "local";
    submit.disabled = true;
    report("Enregistrement et instantané en cours...");
    try {
      await register(local ? { kind: "local", path: value } : { kind: "github", repo: value }, ref.value.trim());
      report("");
    } catch (error) {
      report(error.message, true);
    } finally {
      submit.disabled = false;
    }
  });
  show("Projets", "qmp projects",
    items.length
      ? table(["Dépôt", "Référence", "Enregistré", "Campagne"], items.map((p) => [
        sourceText(p.source), raw(p.git_ref ?? "main (par défaut)"), h("span", { class: "nowrap" }, date(p.created_at)),
        action("Préparer", () => register(p.source, p.git_ref ?? "main")),
      ]))
      : h("p", { class: "empty" }, "Aucun dépôt enregistré."),
    truncated && h("p", { class: "help" }, "Seuls les 200 plus récents sont affichés."),
    h("h2", null, "Enregistrer un dépôt"), form);
}

const AXES = [["functional", "Fonctionnel"], ["security", "Sécurité"], ["robustness", "Robustesse"], ["performance", "Performances"]];
// Bornes du schéma `create-campaign-request` ; le serveur les vérifie.
const BUDGET = [
  ["wall_clock_minutes", "Durée totale (minutes)", 60, 1, 1440], ["cpus", "Processeurs", 2, 1, 16],
  ["memory_mib", "Mémoire (Mio)", 4096, 256, 65536], ["disk_mib", "Disque (Mio)", 10240, 256, 262144],
];

function create(project, sha) {
  const axes = AXES.map(([value, text]) => [value, h("input", { type: "checkbox", id: `axis-${value}`, checked: true }), text]);
  const components = h("textarea", { id: "components", rows: "2", spellcheck: "false", "aria-describedby": "components-help" });
  const ollama = h("input", { type: "checkbox", id: "ollama" });
  const budget = BUDGET.map(([name, text, value, min, max]) => [name, h("input", { id: name, type: "number", required: true, value, min, max }), text]);
  const submit = h("button", { class: "do primary", type: "submit" }, "Préparer le plan");
  const form = h("form", { id: "create" },
    h("fieldset", null, h("legend", null, "Axes"), axes.map(([, input, text]) => h("label", { class: "choice" }, input, text))),
    h("div", null, h("label", { for: "components" }, "Composants (facultatif)"), components,
      h("p", { class: "help", id: "components-help" }, "Un dossier par ligne, « . » pour la racine. Vide : tout le dépôt.")),
    h("fieldset", null, h("legend", null, "Budget"), budget.map(([name, input, text]) => h("div", null, h("label", { for: name }, text), input))),
    h("fieldset", null, h("legend", null, "Avis IA"),
      h("label", { class: "choice" }, ollama, "Demander l'avis consultatif du modèle Ollama local"),
      h("p", { class: "help" }, "Aucune donnée ne quitte la machine. Un avis ne change jamais un verdict.")),
    h("div", null, submit, h("p", { class: "help" }, "Rien ne s'exécute avant votre approbation du plan.")));
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const chosen = axes.filter(([, input]) => input.checked).map(([value]) => value);
    if (!chosen.length) return report("choisir au moins un axe", true);
    const roots = components.value.split("\n").map((line) => line.trim()).filter(Boolean);
    const all = chosen.length === AXES.length && !roots.length;
    submit.disabled = true;
    try {
      const campaign = await post("/campaigns", {
        project_id: project, commit_sha: sha,
        scope: all ? { mode: "automatic" } : { mode: "custom", axes: chosen, ...(roots.length && { components: roots }) },
        ai: { providers: ollama.checked ? ["ollama"] : [] },
        resources: Object.fromEntries(budget.map(([name, input]) => [name, input.valueAsNumber])),
      });
      report("");
      location.hash = `#/campagne/${campaign.id}`;
    } catch (error) {
      report(error.message, true);
    } finally {
      submit.disabled = false;
    }
  });
  show("Nouvelle campagne", `qmp start ${project} ${sha}`, form);
}

const ID = "[0-9a-f-]{36}";
const ROUTES = [
  [/^#\/campagnes$/, campaigns],
  [/^#\/projets$/, projects],
  [new RegExp(`^#/nouvelle/(${ID})/([0-9a-f]{40,64})$`), (_, project, sha) => create(project, sha)],
  [new RegExp(`^#/campagne/(${ID})$`), (alive, id) => campaignView(id, alive, show, main)],
];

async function route() {
  if (!session.get()) return login();
  nav.hidden = false;
  const view = ++current;
  const alive = () => view === current;
  for (const link of nav.querySelectorAll("a")) {
    if (link.hash === location.hash) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
  for (const [pattern, run] of ROUTES) {
    const match = pattern.exec(location.hash);
    if (!match) continue;
    try {
      await run(alive, ...match.slice(1));
    } catch (error) {
      if (!alive()) return;
      if (error.status === 401) return login("session expirée ou jeton refusé");
      report(error.message, true);
      show("Page indisponible", null, h("p", null, h("a", { href: "#/campagnes" }, "Retour aux campagnes")));
    }
    return;
  }
  location.replace("#/campagnes");
}

document.getElementById("logout").addEventListener("click", () => { current++; report(""); login(); });
document.getElementById("skip").addEventListener("click", (event) => { event.preventDefault(); main.focus(); });
window.addEventListener("hashchange", () => { report(""); route(); });
route();
