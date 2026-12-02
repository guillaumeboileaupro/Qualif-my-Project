#!/usr/bin/env bash
# Garde-fous Git d'une PR (AGENTS.md) : pas de co-auteur ajouté, pas de pied de page d'attribution
# automatique, pas de commit de fusion dans la branche (rebaser plutôt que fusionner main).
# Usage : scripts/check-commits.sh <base_sha> <head_sha>
set -euo pipefail
base="${1:?base_sha manquant}"
head="${2:?head_sha manquant}"

fail=0
while read -r sha; do
  [ -n "$sha" ] || continue
  if [ "$(git rev-list --parents -n 1 "$sha" | wc -w)" -gt 2 ]; then
    echo "FAIL $sha : commit de fusion"; fail=1
  fi
  if git log -1 --format=%B "$sha" | grep -qiE '^(co-authored-by|generated[- ]with)\b|🤖 generated'; then
    echo "FAIL $sha : trailer co-auteur ou attribution automatique"; fail=1
  fi
done < <(git rev-list "$base..$head")

[ "$fail" -eq 0 ] && echo "OK $(git rev-list --count "$base..$head") commit(s) verifie(s)"
exit "$fail"
