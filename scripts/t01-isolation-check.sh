#!/usr/bin/env bash
# T01 - Rejoue les controles d'isolation du runner Docker (preuve de faisabilite, pas le runner final).
# Usage : scripts/t01-isolation-check.sh [image@sha256:...]
# L'image doit deja etre presente localement : aucun telechargement (--pull=never).
# Codes de sortie : 0 tous PASS, 1 au moins un FAIL, 2 prerequis absent.
set -u
IMAGE="${1:-python@sha256:6d43704baacd1bfbe7c295d7f13079d5d8104ed33568873133f8fc69980419df}"

if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  echo "PREREQUIS image absente localement : $IMAGE (preparation reseau distincte et approuvee requise)" >&2
  exit 2
fi

SRC="$(mktemp -d)"
trap 'rm -rf "$SRC"' EXIT
echo 'print("hello")' > "$SRC/app.py"
chmod 755 "$SRC" && chmod 644 "$SRC/app.py"

HARDEN=(--pull=never --network none --read-only
  --tmpfs /work:rw,size=64m,uid=65534 --tmpfs /tmp:rw,size=16m,uid=65534
  --user 65534:65534 --cap-drop ALL --security-opt no-new-privileges
  --pids-limit 64 --memory 256m --memory-swap 256m --cpus 1
  -v "$SRC:/src:ro" -w /work)

fail=0
# check NOM CODE_ATTENDU MOTIF_SORTIE COMMANDE
# CODE_ATTENDU : nombre exact ; MOTIF_SORTIE '-' = aucun motif (ex. OOM, sortie vide). Les codes 125/126/127 (Docker ou commande introuvable)
# sont toujours un FAIL : un refus d'isolation doit etre prouve par son message.
check() {
  local name="$1" want_rc="$2" pattern="$3" cmd="$4" out rc
  out="$(timeout 60 docker run --rm "${HARDEN[@]}" "$IMAGE" sh -c "$cmd" 2>&1)"; rc=$?
  local last; last="$(printf '%s' "$out" | tail -1)"
  if [ "$rc" -ge 124 ] && [ "$rc" -le 127 ]; then
    printf 'FAIL %-10s rc=%-3s infrastructure : %s\n' "$name" "$rc" "$last"; fail=1
  elif [ "$rc" -eq "$want_rc" ] && { [ "$pattern" = - ] || printf '%s\n' "$out" | grep -Eq -- "$pattern"; }; then
    printf 'PASS %-10s rc=%-3s %s\n' "$name" "$rc" "$last"
  else
    printf 'FAIL %-10s rc=%-3s attendu rc=%s /%s/ : %s\n' "$name" "$rc" "$want_rc" "$pattern" "$last"; fail=1
  fi
}

check nominal 0   '^hello$'                    'cp /src/app.py . && python app.py'
check reseau  1   'Network unreachable'        'python -c "import socket;socket.create_connection((\"1.1.1.1\",80),3)"'
check src_ro  1   'Read-only file system'      'echo x > /src/app.py'
check rootfs  1   'Read-only file system'      'touch /etc/x'
check uid     0   '^uid=65534$'                'echo "uid=$(id -u)"'
check caps    0   'CapEff:[[:space:]]+0+$'     'grep CapEff /proc/self/status'
check pids    2   "can't fork"                 'for i in $(seq 200); do sleep 5 & done; wait'
check memoire 137 '-'                          'python -c "b=bytearray(512*1024*1024)"'

# Delai : le conteneur doit avoir demarre, etre arrete par le moteur Docker, puis ne plus exister.
NAME="qmp-t01-timeout-$$"
if ! docker run -d --name "$NAME" "${HARDEN[@]}" "$IMAGE" sleep 60 >/dev/null 2>&1; then
  echo "FAIL delai     conteneur non cree"; fail=1
else
  sleep 2
  running="$(docker inspect -f '{{.State.Running}}' "$NAME" 2>/dev/null)"
  if [ "$running" != true ]; then
    echo "FAIL delai     conteneur non demarre (Running=$running)"; fail=1
  elif ! docker kill "$NAME" >/dev/null 2>&1 || ! docker rm -f "$NAME" >/dev/null 2>&1; then
    echo "FAIL delai     arret ou suppression en echec"; fail=1
  elif docker ps -a --filter "name=^${NAME}$" -q | grep -q .; then
    echo "FAIL delai     conteneur restant"; fail=1
  else
    echo "PASS delai     conteneur demarre, tue et supprime"
  fi
  docker rm -f "$NAME" >/dev/null 2>&1 || true
fi

exit "$fail"
