// Une campagne : état, plan à approuver, progression en blocs, résultats, preuves et patch.

import { download, get, post, remove, sha256 } from "/ui/api.js";
import { action, clean, date, facts, h, list, raw, report, table } from "/ui/dom.js";

export const STATES = {
  prepared: "préparée", awaiting_approval: "à approuver", running: "en cours", paused: "en pause",
  completed: "terminée", failed: "en échec", cancelled: "annulée", exported: "exportée", purged: "purgée",
};
const AXIS = { functional: "fonctionnel", security: "sécurité", robustness: "robustesse", performance: "performances" };
const STATUS = { conforme: ["✓", "conforme"], non_conforme: ["×", "non conforme"], non_verifie: ["?", "non vérifié"], non_applicable: ["-", "non applicable"] };
const RISK = { low: "risque faible", medium: "risque moyen", high: "risque élevé" };
const CONFIRMATION = { reproduced: "reproduite par deux exécutions", published_advisory: "avis de sécurité publié", unconfirmed: "non confirmée" };
const OUTCOME = {
  weakens: "affaiblit les tests : refusé", unverified: "non vérifié : affaiblissement impossible à exclure",
  regresses: "régression", no_change: "aucun changement", improves: "améliore, sans affaiblir les tests ni régresser",
};
const LIMIT = {
  not_a_certification: "Ce résultat ne vaut pas certification.",
  axes_not_selected: "Axes exclus du périmètre", components_not_selected: "Composants exclus du périmètre",
  existing_tests_only: "Seuls les tests existants du dépôt sont exécutés.",
  no_secret_scan: "Aucune recherche de secrets dans le code.",
  secret_history_not_scanned: "Secrets recherchés dans les fichiers du commit seulement : l'historique Git n'est pas analysé.",
  secret_history_shallow: "Historique Git superficiel : les commits antérieurs à sa limite ne sont pas analysés par la recherche de secrets.",
  robustness_repeat_only: "Robustesse limitée à la répétition des tests existants.",
  budget_exhausted: "Budget de temps épuisé : des étapes n'ont pas été exécutées.",
  dependencies_not_locked: "Dépendances sans verrou, versions non reproductibles",
  technology_not_verified: "Technologie non vérifiée", no_requirement: "Aucune exigence identifiée dans les documents reçus.",
  requirements_truncated: "Exigences non évaluées au-delà de la limite", duplicate_requirement: "Exigence définie plusieurs fois",
  tests_not_named: "Tests non nommés par l'outil : aucun lien avec les exigences",
  ai_advisory_only: "Les avis IA ne modifient aucun statut et peuvent se tromper.",
  ai_suspended: "Analyse IA suspendue avant la fin",
  supplementary_tests_not_integrated: "Les tests ajoutés ne sont pas intégrés au dépôt ; leur pertinence n'est pas validée.",
  patched_copy: "Résultat obtenu sur la copie patchée, pas sur le dépôt.",
  base_result_unavailable: "Résultat d'origine indisponible : aucune comparaison.",
};

const REASON = { no_registered_tool: "aucun outil pris en charge" };
const PERMISSION = {
  scope: "périmètre", tools: "outils", images: "images", downloads: "téléchargements", network: "réseau", resources: "ressources",
  ai_providers: "fournisseurs IA", cloud_data: "envoi de données au cloud", supplements: "tests ajoutés", patch: "patch candidat",
};
const TRACE = { passed: "réussi", failed: "en échec", unconfirmed: "non confirmé" };
const PROVENANCE = { documented: "document du dépôt", inferred: "document reconstruit, non validé", validated: "document validé" };
const OPINION = { likely_real: "anomalie probable", likely_false_positive: "faux positif probable", undetermined: "indéterminé" };
const FAILURE = {
  not_supported: "non pris en charge", not_configured: "non configuré", unavailable: "indisponible",
  quota_exhausted: "quota épuisé", invalid_output: "réponse invalide",
};
const WEAKENING = { tests_removed: "tests supprimés", tests_skipped: "tests ignorés en plus", not_checkable: "comparaison impossible" };

const name = (labels, value) => labels[value] ?? value;
const tag = (status) => {
  const [symbol, text] = STATUS[status] ?? ["?", status];
  return h("span", { class: `tag ${status}` }, `${symbol} ${text}`);
};
const or = (items, empty) => (items.length ? items : empty);

function stages(state) {
  const order = ["awaiting_approval", "running", "completed"];
  const stopped = { paused: 1, failed: 1, cancelled: 1 }[state];
  const at = stopped ?? { prepared: 0, exported: 3, purged: 3, completed: 3 }[state] ?? order.indexOf(state);
  const texts = [at > 0 ? "plan approuvé" : "plan à approuver", stopped ? STATES[state] : "exécution", "résultats"];
  return h("ol", { class: "stages", "aria-label": "Avancement" }, texts.map((text, i) => {
    const kind = i < at ? "done" : i === at ? (state === "failed" || state === "cancelled" ? "stop" : "now") : "";
    const symbol = { done: "■", now: "▣", stop: "×" }[kind] ?? "□";
    return h("li", { class: kind, "aria-current": kind === "now" ? "step" : undefined }, `${symbol} ${text}`);
  }));
}

/** Preuve lue à la demande, dans la page. */
function evidence(id, digests) {
  const zone = h("div");
  return h("div", null, h("div", { class: "row" }, "Preuves :", digests.map((sha) => {
    const button = h("button", { type: "button", class: "hash", title: sha }, sha.slice(0, 12));
    button.addEventListener("click", async () => {
      try {
        zone.replaceChildren(h("pre", { tabindex: "0", "aria-label": `Preuve ${sha}` }, JSON.stringify(await get(`/campaigns/${id}/artifacts/${sha}`), null, 2)));
      } catch (error) {
        report(error.message, true);
      }
    });
    return button;
  })), zone);
}

function steps(id, items) {
  if (!items.length) return null;
  const text = { completed: "enregistrée", started: "commencée, non terminée" };
  return h("section", { id: "steps" }, h("h2", null, "Étapes"),
    h("div", { class: "blocks", "aria-hidden": "true" }, items.map((s) => h("span", { class: s.state }, s.state === "completed" ? "" : "…"))),
    h("details", null,
      h("summary", null, `${items.filter((s) => s.state === "completed").length} étape(s) enregistrée(s), ${items.filter((s) => s.state === "started").length} non terminée(s)`),
      h("div", { class: "body" }, h("p", { class: "help" }, "Le nombre total d'étapes n'est pas connu d'avance. Une étape enregistrée n'est pas un succès : voir les résultats."),
        items.map((s) => h("div", null, h("p", { class: "break" }, h("code", null, s.step), ` : ${text[s.state]}, tentative ${s.attempt}, ${date(s.updated_at)}`), s.evidence.length > 0 && evidence(id, s.evidence))))));
}

function plan(p) {
  const r = p.resources;
  return [
    table(["Composant", "Axe", "Outil", "Contrôle"], p.controls.map((c) => [
      raw(c.component), name(AXIS, c.axis), c.tool ?? "aucun",
      c.status === "planned" ? "prévu" : ["non vérifié", c.reason && ` : ${name(REASON, c.reason)}`],
    ])),
    h("h3", null, "Ce que l'approbation autorise"),
    facts([
      ["Réseau", `préparation : ${p.network.preparation ? "oui" : "non"} ; tests : ${p.network.tests ? "oui" : "non"}`],
      ["Téléchargements", or(p.downloads.join(", "), "aucun")],
      ["Images", or(p.images.map((i) => h("div", null, raw(i.digest ?? `${i.reference} (non épinglée)`))), "aucune")],
      ["Outils", or(p.tools.map((t) => `${t.tool} ${t.version ?? "(version non figée)"}`).join(", "), "aucun")],
      ["Budget", `${r.wall_clock_minutes} min, ${r.cpus} processeur(s), ${r.memory_mib} Mio de mémoire, ${r.disk_mib} Mio de disque`],
      ["IA", p.ai.providers.length ? `${p.ai.providers.join(", ")} ; données envoyées au cloud : ${p.ai.cloud_data ? "oui" : "non"}` : "aucune"],
      ["Non pris en charge", p.unverified.length ? p.unverified.map((u) => h("div", null, `${u.language}, ${u.file_count} fichier(s)`)) : undefined],
      ["Tests ajoutés", p.supplements?.length ? p.supplements.map((s) => s.files.map((f) => h("div", null, raw(f)))) : undefined],
      ["Patch candidat", p.patch && [p.patch.files.map((f) => h("div", null, raw(f.path), f.base_sha256 ? " (remplacé)" : " (ajouté)")),
        h("a", { href: `#/campagne/${p.patch.base_campaign}` }, "campagne d'origine")]],
    ]),
  ];
}

function finding(a) {
  const f = a.finding;
  const title = f.kind === "test_failure" ? [raw(f.test), " : ", raw(f.message)]
    : f.kind === "vulnerability" ? [raw(`${f.package} ${f.version}`), " : ", raw(f.id), f.fix_versions.length ? [", corrigé en ", raw(f.fix_versions.join(", "))] : ", aucun correctif publié"]
      : f.kind === "secret" ? [raw(`${f.path}:${f.line}`), " : secret potentiel (", raw(f.rule), ")", f.commit ? [" ajouté par le commit ", raw(f.commit)] : "", ", valeur non reproduite"]
      : [raw(`${f.path}:${f.line}`), " : ", raw(`${f.rule}, ${f.message}`)];
  return [h("strong", null, name(RISK, a.risk)), `, ${name(CONFIRMATION, a.confirmation)} : `, title];
}

function control(id, c) {
  const t = c.tests;
  return h("details", { open: c.status === "non_conforme" },
    h("summary", null, tag(c.status), h("strong", null, c.id), h("span", null, name(AXIS, c.axis)), h("span", null, c.tool ?? "aucun outil"), raw(c.component)),
    h("div", { class: "body" }, h("p", null, raw(c.justification)),
      facts([
        ["Origine du test", c.supplement && "test ajouté, non intégré au dépôt"],
        ["Version de l'outil", c.tool_version && raw(c.tool_version)],
        ["Tests", t && `${t.total} au total : ${t.passed} réussis, ${t.failed} en échec, ${t.errors} en erreur, ${t.skipped} ignorés`],
        ["Couverture", c.coverage && `${c.coverage.covered_lines} ligne(s) couverte(s) sur ${c.coverage.statements}`],
        ["Dépendances", c.dependencies],
        ["Non analysé", c.not_analysed && `${c.not_analysed} fichier(s) ou dépendance(s)`],
        ["Mesures", c.measures?.map((m) => h("div", null, `${m.duration_ms} ms${m.usage?.cpu_ms === undefined ? "" : `, ${m.usage.cpu_ms} ms de processeur`}${m.usage?.memory_peak_bytes === undefined ? "" : `, ${Math.ceil(m.usage.memory_peak_bytes / 1048576)} Mio au maximum`}`))],
      ]),
      c.anomalies.length > 0 && [h("h3", null, "Anomalies"), list(c.anomalies.map(finding))],
      c.anomalies_total > c.anomalies.length && h("p", null, `${c.anomalies_total - c.anomalies.length} anomalie(s) de plus, non listée(s).`),
      c.evidence.length > 0 && evidence(id, c.evidence)));
}

function comparison(id, c) {
  const changes = (items) => list(items.map((s) => [h("strong", null, s.id), " ", tag(s.before), " → ", tag(s.after)]));
  const tests = (items) => list(items.map((t) => [t.control, " : ", raw(t.test)]));
  const files = h("div");
  return h("section", null, h("h2", null, "Patch candidat"),
    h("p", null, "Comparaison avec la ", h("a", { href: `#/campagne/${c.base_campaign}` }, "campagne d'origine"), " : ", h("strong", { id: "outcome" }, name(OUTCOME, c.outcome))),
    c.weakened.length > 0 && [h("h3", null, "Affaiblissements ou points non vérifiables"), list(c.weakened.map((w) => `${w.control} : ${name(WEAKENING, w.kind)}${w.before === undefined ? "" : `, ${w.before} → ${w.after}`}`))],
    c.regressions.length > 0 && [h("h3", null, "Nouveaux échecs"), tests(c.regressions)],
    c.fixed.length > 0 && [h("h3", null, "Échecs disparus"), tests(c.fixed)],
    c.controls.length > 0 && [h("h3", null, "Contrôles"), changes(c.controls)],
    c.requirements.length > 0 && [h("h3", null, "Exigences"), changes(c.requirements)],
    c.anomalies.length > 0 && [h("h3", null, "Anomalies hors tests"), list(c.anomalies.map((a) => `${a.control} : ${a.before} → ${a.after}`))],
    c.outcome === "improves" && [
      h("p", null, "Une amélioration ne prouve pas que le patch est correct : le relire avant de l'appliquer."),
      action("Afficher le patch vérifié", async () => {
        const patch = await get(`/campaigns/${id}/patch`);
        files.replaceChildren(...patch.files.flatMap((f) => [
          h("h3", null, raw(f.path)),
          h("p", { class: "help break" }, f.base_sha256 ? `Remplace le fichier d'empreinte ${f.base_sha256}` : "Fichier ajouté"),
          h("pre", { tabindex: "0" }, f.content)]));
      }), files]);
}

function aiReview(ai) {
  const verdict = (v) => h("p", null, `${v.provider}, `, raw(v.model), " : ", h("strong", null, name(OPINION, v.answer.opinion)), ". ", raw(v.answer.rationale), " Vérification proposée : ", raw(v.answer.next_check));
  return h("section", null, h("h2", null, "Avis IA consultatifs"), h("p", { class: "muted" }, "Ils ne changent aucun verdict et peuvent se tromper."),
    ai.assessments.map((a) => h("details", null,
      h("summary", null, h("strong", null, a.control), a.divergent ? "avis divergents, à examiner" : "avis rendu"),
      h("div", { class: "body" }, verdict(a.primary), a.confrontation && verdict(a.confrontation)))),
    ai.unreviewed.length > 0 && h("p", { class: "after" }, `Contrôles non examinés : ${ai.unreviewed.join(", ")}`),
    ai.provider_issues.length > 0 && h("p", null, `Fournisseurs en échec : ${ai.provider_issues.map((i) => `${i.provider} (${name(FAILURE, i.failure)})`).join(", ")}`));
}

const summary = (counts) => Object.entries(STATUS).filter(([k]) => counts[k]).map(([k, [, text]]) => `${counts[k]} ${text}`).join(", ");

function results(id, r) {
  return h("div", { id: "results" },
    h("h2", null, "Contrôles"),
    h("div", { class: "blocks", "aria-hidden": "true" }, r.controls.map((c) => h("span", { class: c.status, title: c.id }, STATUS[c.status]?.[0] ?? "?"))),
    h("p", null, or(summary(r.controls_summary), "aucun contrôle")),
    h("div", null, r.controls.map((c) => control(id, c))),
    h("h2", null, "Exigences"),
    r.requirements.length
      ? [h("p", null, summary(r.requirements_summary)), h("div", null, r.requirements.map((q) => h("details", null,
        h("summary", null, tag(q.status), h("strong", null, q.id), raw(q.text)),
        h("div", { class: "body" }, h("p", null, raw(q.justification)),
          facts([["Source", raw(`${q.document}, ligne ${q.line}`)], ["Origine", name(PROVENANCE, q.provenance)]]),
          q.traces.length > 0 && list(q.traces.map((t) => [t.control, " : ", raw(t.test), ` (${name(TRACE, t.outcome)})`]))))))]
      : h("p", { class: "empty" }, "Aucune exigence identifiée dans les documents reçus."),
    r.comparison && comparison(id, r.comparison),
    r.ai && aiReview(r.ai),
    h("h2", null, "Limites de ce résultat"),
    list(r.limits.map(({ code, ...rest }) => [name(LIMIT, code), Object.keys(rest).length > 0 && [" : ", raw(Object.values(rest).map((v) => [v].flat().join(", ")).join(", "))]])),
    h("p", { class: "muted" }, `Temps consommé : ${r.budget.used_seconds} s sur ${r.budget.allowed_seconds} s${r.budget.exhausted ? ", budget épuisé" : ""}.`));
}

function save(blob, filename) {
  const url = URL.createObjectURL(blob);
  h("a", { href: url, download: filename }).click();
  // Laisse au navigateur le temps d'ouvrir le fichier.
  setTimeout(() => URL.revokeObjectURL(url), 60000);
}

/** Archive d'une campagne terminée, puis purge sur présentation du fichier enregistré. */
function archive(c, refresh) {
  const path = `/campaigns/${c.id}`;
  const exporting = action(c.state === "exported" ? "Télécharger à nouveau l'archive" : "Exporter l'archive ZIP", async () => {
    const blob = await download(`${path}/export`);
    const digest = await sha256(blob);
    save(blob, `qmp-${c.id}.zip`);
    await post(`${path}/export`, { archive_sha256: digest });
    report(`Archive exportée, SHA-256 ${digest}`);
    await refresh();
  }, "primary");
  if (c.state !== "exported") return exporting;
  const publicKey = action("Clé publique de signature", async () => {
    const key = await get("/signing-key");
    save(new Blob([key.public_key_pem], { type: "application/x-pem-file" }), "qmp-public-key.pem");
    report(`Clé publique enregistrée, à transmettre séparément de l'archive. Empreinte ${key.sha256}`);
  });
  const file = h("input", { type: "file", id: "archive", accept: ".zip" });
  const keep = h("input", { type: "checkbox", id: "keep" });
  return [h("div", { class: "row" }, exporting, publicKey), h("details", { id: "purge" },
    h("summary", null, "Supprimer définitivement cette campagne"),
    h("div", { class: "body" },
      h("p", null, "Le plan, les résultats et les preuves seront effacés de ce poste, sans retour possible. Seule l'archive que vous avez enregistrée les conservera."),
      h("label", { for: "archive" }, "Archive enregistrée, à présenter pour confirmer"), file,
      h("label", { class: "choice" }, keep, "Garder un résumé (identifiants, commit, périmètre, dates)"),
      action("Supprimer définitivement", async () => {
        if (!file.files.length) throw new Error("choisir l'archive enregistrée");
        await remove(path, { archive_sha256: await sha256(file.files[0]), keep_summary: keep.checked });
        report("Campagne supprimée");
        await refresh();
      }, "danger")))];
}

function actions(c, refresh) {
  const id = c.id;
  const approval = c.planning?.approval;
  const run = (verb, body) => async () => {
    await post(`/campaigns/${id}/${verb}`, body);
    report("");
    await refresh();
  };
  const approve = () => [
    approval.widened.length > 0 && h("p", null, "Permissions élargies depuis la dernière approbation : ", h("strong", null, approval.widened.map((w) => name(PERMISSION, w)).join(", "))),
    // L'empreinte est celle du plan affiché : un plan modifié entre-temps est refusé.
    action("Approuver ce plan et lancer", run("approve", { plan_sha256: c.planning.sha256 }), "primary")];
  if (c.state === "awaiting_approval") return approve();
  if (c.state === "paused") return approval?.required ? approve() : action("Reprendre", run("resume"), "primary");
  if (c.state === "completed" || c.state === "exported") return archive(c, refresh);
  if (c.state !== "running") return null;
  const zone = h("div", { class: "row" });
  const ask = h("button", { type: "button", class: "do danger" }, "Annuler la campagne");
  ask.addEventListener("click", () => {
    const keep = h("button", { type: "button", class: "do" }, "Continuer la campagne");
    keep.addEventListener("click", () => { zone.replaceChildren(ask); ask.focus(); });
    zone.replaceChildren("Une campagne annulée ne peut pas être reprise.", action("Confirmer l'annulation", run("cancel"), "danger"), keep);
    keep.focus();
  });
  zone.append(ask);
  return zone;
}

const POLL = 3000;
/** États qui évoluent sans l'utilisateur ou par une autre commande. */
const LIVE = ["prepared", "awaiting_approval", "running", "paused"];

export async function campaignView(id, alive, show, main) {
  let shown = "";
  let state = "";
  let offline = false;
  const refresh = async () => {
    const campaign = await get(`/campaigns/${id}`);
    const done = ["completed", "exported"].includes(campaign.state);
    const [progress, result] = await Promise.all([get(`/campaigns/${id}/steps`), done ? get(`/campaigns/${id}/results`) : null]);
    if (!alive()) return null;
    // Rien de nouveau : la page garde son défilement, son focus et ses sections ouvertes.
    const key = JSON.stringify([campaign, result]);
    if (key === shown) {
      const old = main.querySelector("#steps");
      const open = old?.querySelector("details")?.open;
      const stepKey = JSON.stringify(progress);
      if (main.dataset.steps !== stepKey) {
        const fresh = steps(id, progress.steps);
        if (fresh && open) fresh.querySelector("details").open = true;
        if (old && fresh) old.replaceWith(fresh);
        else if (fresh) main.querySelector("#after-steps").before(fresh);
        main.dataset.steps = stepKey;
      }
      return campaign.state;
    }
    shown = key;
    main.dataset.steps = JSON.stringify(progress);
    const planning = campaign.planning;
    const planBody = planning && [h("p", { class: "help break" }, `Empreinte du plan : ${planning.sha256}`), plan(planning.plan)];
    show(`Campagne ${id.slice(0, 8)} : ${STATES[campaign.state] ?? clean(campaign.state)}`, `qmp status ${id}`,
      stages(campaign.state),
      h("p", { class: "break" }, "Commit ", h("code", null, campaign.commit_sha)),
      h("div", { id: "actions" }, actions(campaign, refresh)),
      steps(id, progress.steps),
      h("div", { id: "after-steps" }, result && results(id, result)),
      !planning ? [h("p", { class: "empty" }, "Contenu supprimé par la purge."), campaign.summary && facts([
        ["Résumé conservé", `commit ${campaign.summary.commit_sha}`],
        ["Campagne créée", date(campaign.summary.created_at)], ["Exportée", date(campaign.summary.exported_at)],
        ["Supprimée", date(campaign.summary.purged_at)], ["Manifeste exporté", campaign.summary.export_manifest_sha256]])]
        : planning.approval.required ? h("section", null, h("h2", null, "Plan à approuver"), planBody)
          : h("section", null, h("h2", null, "Plan approuvé"), h("details", null, h("summary", null, "Contrôles, outils et permissions"), h("div", { class: "body" }, planBody))));
    return campaign.state;
  };
  const follow = async () => {
    if (!alive()) return;
    const before = state;
    try {
      state = (await refresh()) ?? state;
      // Seul le message de coupure est effacé : une erreur d'action reste lisible.
      if (offline || state !== before) report(state === before ? "" : `Campagne ${STATES[state] ?? state}`);
      offline = false;
    } catch (error) {
      if (!alive()) return;
      // Un jeton refusé ne se résout pas en réessayant.
      if (error.status === 401) { location.reload(); return; }
      offline = true;
      report(error.message, true);
    }
    if (alive() && LIVE.includes(state)) setTimeout(follow, POLL);
  };
  state = (await refresh()) ?? "";
  if (LIVE.includes(state)) setTimeout(follow, POLL);
}
