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

async function call(method, path, body) {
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
  const value = await response.json().catch(() => null);
  if (!response.ok || value === null) throw new ApiError(response.status, value);
  return value;
}

export const get = (path) => call("GET", path);
export const post = (path, body = {}) => call("POST", path, body);
