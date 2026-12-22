#!/usr/bin/env bash
# Archive de release Linux x86_64 (T15) : `qmp`, `qmp-gateway` et `qmp-server`, construits dans le
# conteneur Rust Debian bookworm épinglé : les binaires demandent la glibc 2.34, et tournent donc
# sur des systèmes plus anciens que la machine de construction. Licence, documentation et fichiers
# `deploy/` joints.
#
# Usage : scripts/build-release.sh [dossier de sortie, défaut dist]
# Produit qualif-my-project-v<version>-x86_64-linux.tar.gz et SHA256SUMS.

set -Eeuo pipefail
trap 'echo "ECHEC  ligne $LINENO : $BASH_COMMAND" >&2' ERR

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=${1:-$ROOT/dist}
# rust:1.98.0-slim-bookworm, comme deploy/Dockerfile.
BUILDER=rust@sha256:1469a27c125cb5a3aebfa4f4e4665d935b02fb72cc093b2c974b3d740e43f157

VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$ROOT/Cargo.toml")
[ -n "$VERSION" ] || { echo "version introuvable dans Cargo.toml" >&2; exit 2; }
NAME=qualif-my-project-v$VERSION-x86_64-linux

# Construction sous l'identité de l'utilisateur : aucun fichier de `target` n'appartient à root.
docker run --rm --network bridge \
  --user "$(id -u):$(id -g)" \
  --env RUSTUP_TOOLCHAIN=1.98.0 \
  --env CARGO_HOME=/src/target/release-linux/cargo-home \
  --env CARGO_TARGET_DIR=/src/target/release-linux \
  --env CARGO_TERM_COLOR=never \
  --volume "$ROOT:/src" --workdir /src \
  "$BUILDER" \
  cargo build --release --locked -p qmp-cli -p qmp-gateway -p qmp-api --bin qmp --bin qmp-gateway --bin qmp-server

STAGE=$(mktemp -d)
trap 'rm -rf -- "$STAGE"' EXIT
mkdir -p "$STAGE/$NAME/bin" "$STAGE/$NAME/deploy"
for bin in qmp qmp-gateway qmp-server; do
  install -m 0755 "$ROOT/target/release-linux/release/$bin" "$STAGE/$NAME/bin/$bin"
done
install -m 0644 "$ROOT"/{LICENSE,README.md,INSTALL.md,SECURITY.md,RECETTE.md,CHANGELOG.md} "$STAGE/$NAME/"
install -m 0644 "$ROOT"/deploy/{Dockerfile,compose.yaml,qmp-gateway.service} "$STAGE/$NAME/deploy/"

mkdir -p "$OUT"
ARCHIVE=$OUT/$NAME.tar.gz
# Ordre, dates et propriétaires fixes : seuls les binaires peuvent varier d'une construction à l'autre.
tar --create --sort=name --mtime='2000-01-01 00:00Z' --owner=0 --group=0 --numeric-owner \
  --directory "$STAGE" "$NAME" | gzip -n -9 > "$ARCHIVE"
(cd "$OUT" && sha256sum "$NAME.tar.gz" > SHA256SUMS)

# Contrôle : les binaires démarrent dans une Debian bookworm vierge.
docker run --rm --network none --volume "$STAGE/$NAME/bin:/b:ro" \
  debian@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c \
  sh -c "/b/qmp --version && /b/qmp-gateway --version && /b/qmp-server --version"
echo "archive : $ARCHIVE"
cat "$OUT/SHA256SUMS"
