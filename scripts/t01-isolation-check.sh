#!/usr/bin/env bash
# T01 - Rejoue les controles d'isolation du runner Docker (preuve de faisabilite, pas le runner final).
# Usage : scripts/t01-isolation-check.sh [image]   (image locale, aucun telechargement force)
set -u
IMAGE="${1:-python:3.12-alpine}"
SRC="$(mktemp -d)"
trap 'rm -rf "$SRC"' EXIT
echo 'print("hello")' > "$SRC/app.py"
chmod 755 "$SRC" && chmod 644 "$SRC/app.py"

HARDEN=(--rm --network none --read-only
  --tmpfs /work:rw,size=64m,uid=65534 --tmpfs /tmp:rw,size=16m,uid=65534
  --user 65534:65534 --cap-drop ALL --security-opt no-new-privileges
  --pids-limit 64 --memory 256m --memory-swap 256m --cpus 1
  -v "$SRC:/src:ro" -w /work)

fail=0
check() { # nom attendu(ok|refus) commande
  local name="$1" expect="$2" cmd="$3" out rc
  out="$(timeout 60 docker run "${HARDEN[@]}" "$IMAGE" sh -c "$cmd" 2>&1)"; rc=$?
  out="$(printf '%s' "$out" | tail -1)"
  if { [ "$expect" = ok ] && [ "$rc" -eq 0 ]; } || { [ "$expect" = refus ] && [ "$rc" -ne 0 ]; }; then
    printf 'PASS %-10s rc=%-3s %s\n' "$name" "$rc" "$out"
  else
    printf 'FAIL %-10s rc=%-3s %s\n' "$name" "$rc" "$out"; fail=1
  fi
}

check nominal ok    'cp /src/app.py . && python app.py'
check reseau  refus 'python -c "import socket;socket.create_connection((\"1.1.1.1\",80),3)"'
check src_ro  refus 'echo x > /src/app.py'
check rootfs  refus 'touch /etc/x'
check root    refus 'test "$(id -u)" = 0'
check caps    refus 'grep -q "CapEff:.*[1-9a-f]" /proc/self/status'
check pids    refus 'for i in $(seq 200); do sleep 5 & done; wait'
check memoire refus 'python -c "b=bytearray(512*1024*1024)"'

# Delai : arret par le moteur Docker (pas seulement par le client), puis verification qu'il ne reste rien.
NAME="qmp-t01-timeout-$$"
docker run -d --name "$NAME" "${HARDEN[@]}" "$IMAGE" sleep 60 >/dev/null
sleep 3; docker kill "$NAME" >/dev/null 2>&1; sleep 1
if docker ps -a --filter "name=$NAME" -q | grep -q .; then echo "FAIL nettoyage conteneur restant"; fail=1
else echo "PASS delai     conteneur tue et supprime"; fi

exit "$fail"
