# Qualif-my-Project

![Qualif-my-Project](assets/banner.svg)

Outil individuel de qualification logicielle, complémentaire de Forge-my-Project et Codex Review. Qualification fonctionnelle, sécurité, robustesse et performances, fondée sur les risques et les preuves, sans objectif arbitraire de couverture.

## V1
Rust, Docker, SQLite, interface web locale style terminal bleu clair, CLI Linux légère. Python, JS/TS et Rust. Claude Code et Codex via abonnements existants uniquement, Ollama CPU facultatif. Déterministe en priorité, correction facultative, export ZIP et purge.

## Documentation
- [Spécifications](SPECIFICATIONS.md)
- [Architecture](ARCHITECTURE.md)
- [Règles agents](AGENTS.md)
- [Skill](SKILL.md)
- [Sécurité](SECURITY.md)
- [Plan de développement](DEV_PLAN.md)
- [Suivi](TODO.md)

## Développement
Workspace Cargo (Rust 1.98.0 épinglé dans `rust-toolchain.toml`), crates dans `crates/`, contrats JSON Schema versionnés dans `schemas/v1/` (générés depuis `crates/contracts`).

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p qmp-cli -- schema check   # ou `schema export` après modification des contrats
cargo deny check                       # vulnérabilités, licences, sources
```

La CI (`.github/workflows/ci.yml`) exécute ces contrôles, la détection de secrets et les garde-fous Git (`scripts/check-commits.sh`). Protection de `main` à activer par le propriétaire dans GitHub : PR obligatoire, CI requise, pas de push forcé.

## Statut
T02 fusionnée : workspace, contrats v1, garde-fous de l'API et CI. T03 en revue : stockage SQLite, artefacts, checkpoints et purge (voir [Architecture](ARCHITECTURE.md#données)). Aucun moteur de qualification implémenté. Suivre le plan ; aucun commit direct sur main ni push forcé.
