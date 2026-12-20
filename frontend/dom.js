// Construction du DOM. Aucun HTML n'est interprété : tout texte passe par des nœuds texte, car il
// peut venir d'un dépôt non fiable.

// Contrôles et marques de direction : invisibles, ils peuvent déguiser un texte.
const HIDDEN = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u061c\u200b\u200e\u200f\u202a-\u202e\u2060\u2066-\u2069\ufeff]/g;

export const clean = (value) => String(value).replace(HIDDEN, "\ufffd");

/** Élément `tag` ; `props` : classe, attributs, `onclick`... ; enfants : nœuds, textes, listes. */
export function h(tag, props, ...children) {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(props ?? {})) {
    if (value === undefined || value === null || value === false) continue;
    if (name.startsWith("on")) node.addEventListener(name.slice(2), value);
    else node.setAttribute(name, value === true ? "" : clean(value));
  }
  node.append(...nodes(children));
  return node;
}

const nodes = (children) =>
  children
    .flat(Infinity)
    .filter((c) => c !== undefined && c !== null && c !== false)
    .map((c) => (c instanceof Node ? c : document.createTextNode(clean(c))));

/** Remplace le contenu de `node`. */
export const fill = (node, ...children) => node.replaceChildren(...nodes(children));

/** Texte non fiable isolé de son contexte pour le sens d'écriture. */
export const raw = (value) => h("bdi", { class: "break" }, value);

export const table = (heads, rows) =>
  h("div", { class: "scroll", tabindex: "0", role: "group", "aria-label": "Tableau" },
    h("table", null,
      h("thead", null, h("tr", null, heads.map((t) => h("th", { scope: "col" }, t)))),
      h("tbody", null, rows.map((cells) => h("tr", null, cells.map((c) => h("td", null, c)))))));

export function facts(pairs) {
  const known = pairs.filter(([, v]) => v !== undefined);
  return known.length > 0 && h("dl", null, known.map(([k, v]) => [h("dt", null, k), h("dd", null, v)]));
}

export const list = (items) => h("ul", { class: "plain" }, items.map((i) => h("li", null, i)));

export const date = (seconds) => new Date(seconds * 1000).toLocaleString("fr-FR", { dateStyle: "short", timeStyle: "medium" });

/** Bouton d'action : désactivé pendant l'appel, erreur remontée par `report`. */
export function action(label, run, kind = "") {
  const button = h("button", { type: "button", class: `do ${kind}` }, label);
  button.addEventListener("click", async () => {
    button.disabled = true;
    try {
      await run();
    } catch (error) {
      report(error.message, true);
    } finally {
      button.disabled = false;
    }
  });
  return button;
}

/** Message de l'application, annoncé aux lecteurs d'écran. */
export function report(text, error = false) {
  const line = document.getElementById("message");
  line.className = error ? "error" : "";
  line.textContent = text ? clean(error ? `Erreur : ${text}` : text) : "";
}
