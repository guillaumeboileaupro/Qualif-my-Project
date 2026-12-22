# Image de `qmp-server` (T15). La passerelle `qmp-gateway` reste sur l'hôte (décision D2) : elle
# porte les droits Git et Docker de l'utilisateur, que ce conteneur n'a pas.
# Images de base épinglées par digest.

FROM rust@sha256:1469a27c125cb5a3aebfa4f4e4665d935b02fb72cc093b2c974b3d740e43f157 AS build
# rust:1.98.0-slim-bookworm. La version de rust-toolchain.toml, sans ses composants de développement.
ENV RUSTUP_TOOLCHAIN=1.98.0 CARGO_TERM_COLOR=never
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p qmp-api --bin qmp-server \
 && install -D -m 0755 target/release/qmp-server /out/qmp-server

FROM debian@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
# debian:bookworm-slim. Aucun paquet ajouté : le serveur ne parle qu'en HTTP local et par socket Unix.
COPY --from=build /out/qmp-server /usr/local/bin/qmp-server
# Remplacé par l'utilisateur de l'hôte dans compose.yaml : les fichiers du dossier de données lui
# appartiennent.
USER 65534:65534
ENV QMP_DATA_DIR=/data
ENTRYPOINT ["/usr/local/bin/qmp-server"]
CMD ["--gateway-socket", "/data/run/gateway.sock"]
