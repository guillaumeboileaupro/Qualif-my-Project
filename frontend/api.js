// Client de l'API locale. Le jeton reste dans cet onglet (`sessionStorage`) et n'est envoyé qu'à
// l'origine de la page.

const KEY = "qmp-token";

export const session = {
  get: () => sessionStorage.getItem(KEY),
  set: (token) => sessionStorage.setItem(KEY, token),
  clear: () => sessionStorage.removeItem(KEY),
};

export class ApiError extends Error {
  constructor(status, body) {
    const fields = body?.fields?.length ? ` (${body.fields.join(", ")})` : "";
    super(`${body?.message ?? "réponse illisible"}${fields}`);
    this.status = status;
  }
}

async function request(method, path, body) {
  let response;
  try {
    response = await fetch(`/v1${path}`, {
      method,
      headers: { Authorization: `Bearer ${session.get()}`, "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
      cache: "no-store",
      credentials: "omit",
      redirect: "error",
    });
  } catch {
    throw new ApiError(0, { message: "serveur injoignable" });
  }
  if (!response.ok) throw new ApiError(response.status, await response.json().catch(() => null));
  return response;
}

async function call(method, path, body) {
  const response = await request(method, path, body);
  const value = await response.json().catch(() => null);
  if (value === null) throw new ApiError(response.status, null);
  return value;
}

/** Corps brut d'une réponse. */
export const download = async (path) => (await request("GET", path)).blob();
export const remove = (path, body) => call("DELETE", path, body);

/** Empreinte SHA-256 d'un fichier, calculée dans la page. */
export async function sha256(blob) {
  const hash = await crypto.subtle.digest("SHA-256", await blob.arrayBuffer());
  return [...new Uint8Array(hash)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

export const get = (path) => call("GET", path);
export const post = (path, body = {}) => call("POST", path, body);
