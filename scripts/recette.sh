#!/usr/bin/env bash
# Recette de bout en bout (T15) : les vrais binaires `qmp-gateway`, `qmp-server` et `qmp`, sur un
# dépôt synthétique mixte (Python, JS/TS, Rust et une technologie non prise en charge).
#
# Parcours : enregistrement, spécifications documentées, plan, approbation, arrêt brutal du serveur
# pendant la campagne puis reprise, résultats, traçabilité et secret factice localisé, export,
# vérification (qmp, clé publique, OpenSSL, sha256sum), purge ; puis un second commit sans
# spécification, au référentiel inféré non validé.
#
# Prérequis : Linux, Git, Docker, Python 3, OpenSSL 3, curl, les images épinglées des adaptateurs
# et de gitleaks, et l'accès réseau de leurs étapes de préparation (PyPI, npm, crates.io).
# Durée : quelques minutes.
#
# Au démarrage, la passerelle supprime les conteneurs `qmp` de l'hôte : le script refuse donc de
# tourner si une campagne est en cours sur cette machine.
#
# Usage : scripts/recette.sh [dossier des binaires, défaut target/release]
#
# Avec QMP_RECETTE_SERVER=docker, `qmp-server` tourne dans le conteneur de deploy/compose.yaml
# (image `qualif-my-project/qmp-server:local`, construite au préalable) ; la passerelle et la CLI
# restent sur l'hôte, comme dans l'installation décrite par INSTALL.md.

set -Eeuo pipefail
# Toute commande en échec dit où : la sortie d'une recette en CI doit suffire à comprendre.
trap 'echo "ECHEC  ligne $LINENO : $BASH_COMMAND" >&2' ERR

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${1:-$ROOT/target/release}
FIXTURES=$ROOT/tests/fixtures/qualification
MODE=${QMP_RECETTE_SERVER:-binary}
COMPOSE=(docker compose --project-name qmp-recette --file "$ROOT/deploy/compose.yaml")

for tool in git docker python3 curl sha256sum unzip; do
  command -v "$tool" >/dev/null || { echo "recette : $tool absent" >&2; exit 2; }
done
OPENSSL=""
for candidate in openssl /usr/bin/openssl; do
  if "$candidate" version 2>/dev/null | grep -q '^OpenSSL 3'; then OPENSSL=$candidate; break; fi
done
[ -n "$OPENSSL" ] || { echo "recette : OpenSSL 3 absent" >&2; exit 2; }
case $MODE in
  binary) ;;
  docker)
    docker image inspect qualif-my-project/qmp-server:local >/dev/null 2>&1 \
      || { echo "recette : image absente (docker compose -f deploy/compose.yaml build)" >&2; exit 2; } ;;
  *) echo "recette : QMP_RECETTE_SERVER=$MODE inconnu (binary ou docker)" >&2; exit 2 ;;
esac
for bin in qmp qmp-server qmp-gateway; do
  [ -x "$BIN/$bin" ] || { echo "recette : $BIN/$bin absent (cargo build --release)" >&2; exit 2; }
done
if [ -n "$(docker ps --all --quiet --filter label=qmp.managed)" ]; then
  echo "recette : des conteneurs qmp existent deja ; la passerelle les supprimerait. Arret." >&2
  exit 2
fi

W=$(mktemp -d "${TMPDIR:-/tmp}/qmp-recette.XXXXXX")
chmod 700 "$W"
GATEWAY_PID=""
SERVER_PID=""
stop() {
  if [ "$MODE" = docker ] && [ -f "$W/compose.env" ]; then
    "${COMPOSE[@]}" --env-file "$W/compose.env" logs --no-color >>"$W/server.log" 2>&1 || true
    "${COMPOSE[@]}" --env-file "$W/compose.env" down --timeout 30 >/dev/null 2>&1 || true
  fi
  for pid in "$SERVER_PID" "$GATEWAY_PID"; do
    if [ -n "$pid" ]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  done
  return 0
}
finish() {
  status=$?
  stop
  if [ "$status" -ne 0 ]; then
    echo "--- journal de la passerelle" >&2; tail -n 40 "$W/gateway.log" >&2 || true
    echo "--- journal du serveur" >&2; tail -n 40 "$W/server.log" >&2 || true
    echo "recette : ECHEC (dossier conserve : $W)" >&2
  else
    # L'instantané du dépôt est en lecture seule.
    chmod -R u+w -- "$W" && rm -rf -- "$W"
  fi
}
trap finish EXIT

ok() { echo "OK  $*"; }
fail() { echo "ECHEC  $*" >&2; exit 1; }
# Lit une valeur dans un JSON (chemin Python, ex. ['planning']['sha256']).
field() { python3 -I -c "import json,sys; print(json.load(sys.stdin)$1)"; }

# --- Dépôt synthétique mixte --------------------------------------------------------------------
REPO=$W/repos/mixte
mkdir -p "$REPO"
cp -R "$FIXTURES/python-anomalies" "$REPO/py"
cp -R "$FIXTURES/node-anomalies" "$REPO/web"
cp -R "$FIXTURES/rust-anomalies" "$REPO/core"
# Les manifestes vulnérables portent `.fixture` dans le dépôt de l'outil (voir leur README).
find "$REPO" -name '*.fixture' | while read -r f; do mv "$f" "${f%.fixture}"; done
# Technologie non prise en charge : signalée, jamais vérifiée.
mkdir -p "$REPO/tools" && printf 'module example.com/tools\n\ngo 1.22\n' > "$REPO/tools/go.mod"
# Secret factice, assemblé ici (détection de secrets de la CI), dans la partie non prise en
# charge : la recherche de secrets couvre tout le dépôt. Format inconnu de l'expurgation : s'il
# sortait du conteneur, rien ne le masquerait.
SECRET="sk_live_$(printf '%s' 4eC39HqLyjWDarjtT1zdp7dc)"
printf 'STRIPE=%s\n' "$SECRET" > "$REPO/tools/deploy.env"
cat > "$REPO/py/tests/test_exigences.py" <<'EOF'
from calc.ops import add, is_even


def test_f01_addition():
    assert add(2, 3) == 5


def test_f02_parite():
    assert is_even(4)
EOF
cat > "$REPO/SPECIFICATIONS.md" <<'EOF'
# Exigences

- F01 : additionner deux entiers
- F02 : dire si un entier est pair
- F03 : diviser deux entiers
EOF
# Second secret factice, ajouté par un premier commit puis supprimé : seul l'historique le garde.
OLD_SECRET="AKIA$(printf '%s' QWERTYUIOPASDFGH)"
printf 'AWS=%s\n' "$OLD_SECRET" > "$REPO/tools/old.env"
git -C "$REPO" init -q -b main
git -C "$REPO" -c user.name=recette -c user.email=recette@example.invalid add -A
git -C "$REPO" -c user.name=recette -c user.email=recette@example.invalid commit -q -m "ancien"
FIRST=$(git -C "$REPO" rev-parse HEAD)
git -C "$REPO" rm -q tools/old.env
git -C "$REPO" -c user.name=recette -c user.email=recette@example.invalid commit -q -m "mixte"
# Troisième, sur une branche jamais fusionnée : la recherche couvre toutes les branches.
git -C "$REPO" checkout -q -b experimental
printf 'STRIPE=%s\n' "$SECRET" > "$REPO/tools/branch.env"
git -C "$REPO" add tools/branch.env
git -C "$REPO" -c user.name=recette -c user.email=recette@example.invalid commit -q -m "branche"
BRANCH=$(git -C "$REPO" rev-parse HEAD)
git -C "$REPO" checkout -q main

# --- Services ----------------------------------------------------------------------------------
# Même disposition que l'installation : le socket dans le dossier de données du serveur.
mkdir -p "$W/data/run" && chmod 700 "$W/data" "$W/data/run"
"$BIN/qmp-gateway" --socket "$W/data/run/gateway.sock" --data-dir "$W/gateway" \
  --local-root "$W/repos" >"$W/gateway.log" 2>&1 &
GATEWAY_PID=$!
start_binary() {
  "$BIN/qmp-server" --listen 127.0.0.1:0 --data-dir "$W/data" \
    --gateway-socket "$W/data/run/gateway.sock" >"$W/server.out" 2>>"$W/server.log" &
  SERVER_PID=$!
}
start_docker() {
  if [ ! -f "$W/compose.env" ]; then
    port=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
    printf 'QMP_HOME=%s\nQMP_UID=%s\nQMP_GID=%s\nQMP_LISTEN=127.0.0.1:%s\n' \
      "$W/data" "$(id -u)" "$(id -g)" "$port" > "$W/compose.env"
  fi
  "${COMPOSE[@]}" --env-file "$W/compose.env" up --detach --no-build >/dev/null 2>&1 \
    || fail "docker compose up"
}
start_server() {
  : > "$W/server.out"
  "start_$MODE"
  ADDR=""
  for _ in $(seq 300); do
    if [ "$MODE" = docker ]; then
      "${COMPOSE[@]}" --env-file "$W/compose.env" logs --no-color --no-log-prefix --since 30s \
        > "$W/server.out" 2>/dev/null || true
    fi
    ADDR=$(sed -n 's#^ecoute sur http://##p' "$W/server.out" 2>/dev/null | tail -n 1)
    [ -n "$ADDR" ] && curl -fsS "http://$ADDR/v1/health" >/dev/null 2>&1 && break
    ADDR=""
    sleep 0.2
  done
  [ -n "$ADDR" ] || fail "qmp-server ne demarre pas"
  export QMP_SERVER=$ADDR
}
kill_server() {
  if [ "$MODE" = docker ]; then
    "${COMPOSE[@]}" --env-file "$W/compose.env" kill --signal KILL >/dev/null 2>&1
  else
    kill -9 "$SERVER_PID"; wait "$SERVER_PID" 2>/dev/null || true
  fi
}
for _ in $(seq 100); do [ -S "$W/data/run/gateway.sock" ] && break; sleep 0.1; done
export QMP_TOKEN_FILE=$W/data/api-token
start_server
TOKEN=$(cat "$QMP_TOKEN_FILE")
qmp() { "$BIN/qmp" "$@"; }
api() { curl -sS -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' "$@"; }
if [ "$MODE" = docker ]; then
  id=$("${COMPOSE[@]}" --env-file "$W/compose.env" ps --quiet qmp-server)
  docker inspect "$id" --format '{{.HostConfig.ReadonlyRootfs}} {{.HostConfig.CapDrop}} {{.HostConfig.SecurityOpt}} {{.Config.User}} {{.HostConfig.NetworkMode}}' \
    | grep -qx "true \[ALL\] \[no-new-privileges:true\] $(id -u):$(id -g) host" \
    || fail "conteneur du serveur insuffisamment durci"
  [ "$(stat -c %u "$QMP_TOKEN_FILE")" = "$(id -u)" ] || fail "jeton cree par un autre utilisateur"
  ok "serveur en conteneur : racine en lecture seule, aucune capacite, utilisateur de l'hote, ecoute $ADDR"
fi
ok "services demarres (passerelle, serveur $MODE, jeton prive)"

# --- Enregistrement et spécifications documentées ---------------------------------------------
project=$(qmp --json register --path "$REPO" --ref main)
PROJECT=$(field "['id']" <<<"$project")
SHA=$(field "['commit_sha']" <<<"$project")
[ "$SHA" = "$(git -C "$REPO" rev-parse HEAD)" ] || fail "SHA fige different du depot"
ok "depot enregistre, SHA fige $SHA"
docs=$(python3 -I -c '
import json, sys
print(json.dumps({"commit_sha": sys.argv[1], "documents": [{"path": "SPECIFICATIONS.md",
  "kind": "specification", "provenance": "documented", "content": open(sys.argv[2]).read()}]}))
' "$SHA" "$REPO/SPECIFICATIONS.md")
api -X POST --data "$docs" "http://$ADDR/v1/projects/$PROJECT/documents" >/dev/null
ok "specification documentee transmise"

# --- Plan, approbation, arrêt brutal, reprise --------------------------------------------------
campaign=$(qmp --json start "$PROJECT" "$SHA")
CAMPAIGN=$(field "['id']" <<<"$campaign")
python3 -I -c '
import json, sys
p = json.load(sys.stdin)["planning"]["plan"]
roots = sorted(c["root"] for c in p["components"] if c["selected"])
assert roots == ["core", "py", "web"], roots
unverified = json.dumps(p.get("unverified", p))
assert "go" in unverified.lower(), unverified
' <<<"$campaign" || fail "plan inattendu"
ok "plan : composants py, web et core ; Go signale non verifie"
qmp approve "$CAMPAIGN" "$(field "['planning']['sha256']" <<<"$campaign")" >/dev/null
# Arrêt brutal dès qu'une étape est terminée.
for _ in $(seq 600); do
  done_steps=$(api "http://$ADDR/v1/campaigns/$CAMPAIGN/steps" | python3 -I -c '
import json, sys
print(sum(1 for s in json.load(sys.stdin)["steps"] if s["state"] == "completed"))')
  [ "$done_steps" -ge 1 ] && break
  sleep 1
done
[ "$done_steps" -ge 1 ] || fail "aucune etape terminee en 10 minutes"
kill_server
start_server
state=$(qmp --json status "$CAMPAIGN" | field "['state']")
[ "$state" = paused ] || fail "apres l'arret brutal, etat $state au lieu de paused"
qmp resume "$CAMPAIGN" >/dev/null
ok "arret brutal du serveur apres $done_steps etape(s) : campagne en pause, reprise"
state=$(qmp --json status "$CAMPAIGN" --wait | field "['state']")
[ "$state" = completed ] || fail "campagne $state"

# --- Résultats : statuts, traçabilité, limites -------------------------------------------------
qmp --json results "$CAMPAIGN" > "$W/result.json"
python3 -I - "$W/result.json" "$FIRST" "$BRANCH" <<'EOF' || fail "resultats inattendus"
import json, sys
r = json.load(open(sys.argv[1]))
first, branch = sys.argv[2], sys.argv[3]
req = {q["id"]: (q["status"], q["reason"]["code"]) for q in r["requirements"]}
# F01 a un test lié réussi, mais `npm test` ne nomme pas ses échecs : l'un d'eux pourrait porter
# F01. L'exigence reste donc non vérifiée (limite `tests_not_named`).
assert req == {
    "F01": ("non_verifie", "partial_analysis"),
    "F02": ("non_conforme", "linked_test_failed"),
    "F03": ("non_verifie", "no_linked_test"),
}, req
status = {}
for c in r["controls"]:
    status[(c["component"], c["axis"], c.get("tool"))] = c["status"]
def has(component, axis, tool, expected):
    got = status.get((component, axis, tool))
    assert got == expected, (component, axis, tool, got, status)
for component, tool in [("py", "pytest"), ("web", "npm_test"), ("core", "cargo_test")]:
    has(component, "functional", tool, "non_conforme")
has("py", "security", "bandit", "non_verifie")
for component, tool in [("py", "pip_audit"), ("web", "npm_audit"), ("core", "cargo_audit")]:
    has(component, "security", tool, "non_conforme")
for c in r["controls"]:
    assert c["justification"], c
    if c["status"] in ("conforme", "non_conforme"):
        assert c["evidence"], c
has(".", "security", "gitleaks", "non_verifie")
secrets = [c for c in r["controls"] if c.get("tool") == "gitleaks"]
# Le fichier du commit qualifié, puis les ajouts retrouvés dans l'historique, dont le secret
# supprimé depuis et celui de la branche jamais fusionnée.
secret = lambda path, rule, **c: {"kind": "secret", "rule": rule, "path": path, "line": 1, **c}
assert [a["finding"] for a in secrets[0]["anomalies"]] == [
    secret("tools/deploy.env", "stripe-access-token"),
    secret("tools/branch.env", "stripe-access-token", commit=branch),
    secret("tools/deploy.env", "stripe-access-token", commit=first),
    secret("tools/old.env", "aws-access-token", commit=first),
], secrets
assert all(a["risk"] == "high" for a in secrets[0]["anomalies"]), secrets
limits = {l["code"] for l in r["limits"]}
for code in ("not_a_certification", "technology_not_verified", "tests_not_named"):
    assert code in limits, (code, limits)
for code in ("secret_history_not_scanned", "secret_history_shallow"):
    assert code not in limits, (code, limits)
assert [u["language"] for u in r["unverified"]] == ["go"], r["unverified"]
print(f"    {len(r['controls'])} controles, {len(r['requirements'])} exigences")
EOF
ok "statuts, tracabilite et limites attendus, sans IA : anomalies connues des trois composants, secrets factices localises (arbre, historique et autre branche), F02 en echec, F01 et F03 non verifiees, Go signale"

# --- Export, vérification, purge ---------------------------------------------------------------
qmp export "$CAMPAIGN" --output "$W/campagne.zip" >/dev/null
qmp public-key > "$W/cle.pem"
qmp verify "$W/campagne.zip" --public-key "$W/cle.pem" | grep -q "signature valide" \
  || fail "signature refusee"
mkdir "$W/extrait" && unzip -q "$W/campagne.zip" -d "$W/extrait"
(cd "$W/extrait" && sha256sum --quiet -c SHA256SUMS) || fail "sha256sum -c"
"$OPENSSL" pkeyutl -verify -pubin -inkey "$W/cle.pem" -rawin -in "$W/extrait/manifest.json" \
  -sigfile "$W/extrait/manifest.sig" >/dev/null || fail "OpenSSL refuse la signature"
for file in report.html report.json report.pdf junit.xml report.sarif; do
  [ -s "$W/extrait/$file" ] || fail "$file absent de l'archive"
done
if grep -rqF "$TOKEN" "$W/extrait"; then fail "jeton dans l'archive"; fi
for value in "${SECRET#sk_live_}" "${OLD_SECRET#AKIA}"; do
  if grep -rqF "$value" "$W/extrait"; then fail "secret du depot dans l'archive"; fi
done
if grep -rq "PRIVATE KEY" "$W/extrait"; then fail "cle privee dans l'archive"; fi
ok "archive exportee et verifiee : qmp (cle publique), sha256sum, OpenSSL ; cinq rapports"
qmp purge "$CAMPAIGN" "$W/campagne.zip" >/dev/null
qmp --json status "$CAMPAIGN" | python3 -I -c '
import json, sys
c = json.load(sys.stdin)
assert c["state"] == "purged" and "summary" not in c and "planning" not in c, c
' || fail "campagne purgee mal restituee"
if qmp results "$CAMPAIGN" >/dev/null 2>&1; then fail "resultats encore lisibles apres purge"; fi
ok "campagne purgee sur presentation de son archive : etat purged, ni resume ni resultat"

# --- Second commit sans spécification : référentiel inféré, non validé ------------------------
git -C "$REPO" rm -q SPECIFICATIONS.md
git -C "$REPO" -c user.name=recette -c user.email=recette@example.invalid commit -q -m "sans specs"
SHA2=$(qmp --json register --path "$REPO" --ref main | field "['commit_sha']")
inferred=$(python3 -I -c '
import json, sys
print(json.dumps({"commit_sha": sys.argv[1], "documents": [{"path": "qmp/exigences-inferees.md",
  "kind": "specification", "provenance": "inferred",
  "content": "# Exigences inferees\n\n- F01 : additionner deux entiers\n"}]}))' "$SHA2")
answer=$(api -X POST --data "$inferred" "http://$ADDR/v1/projects/$PROJECT/documents")
[ "$(field "['requires_validation']" <<<"$answer")" = True ] || fail "validation non demandee"
campaign=$(qmp --json start "$PROJECT" "$SHA2" --axes functional --component py)
CAMPAIGN=$(field "['id']" <<<"$campaign")
qmp approve "$CAMPAIGN" "$(field "['planning']['sha256']" <<<"$campaign")" >/dev/null
state=$(qmp --json status "$CAMPAIGN" --wait | field "['state']")
[ "$state" = completed ] || fail "campagne sans specs : $state"
qmp --json results "$CAMPAIGN" | python3 -I -c '
import json, sys
r = json.load(sys.stdin)
req = {q["id"]: (q["status"], q["reason"]["code"]) for q in r["requirements"]}
assert req == {"F01": ("non_verifie", "requirement_not_validated")}, req
' || fail "exigence inferee jugee"
ok "specifications absentes : referentiel infere a valider, exigence non verifiee malgre un test reussi"

stop
if [ -n "$(docker ps --all --quiet --filter label=qmp.managed)" ]; then
  fail "conteneurs qmp residuels"
fi
ok "aucun conteneur residuel"
echo "recette : REUSSIE"
