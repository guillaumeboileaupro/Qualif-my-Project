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
- [Installation](INSTALL.md)
- [Recette](RECETTE.md)
- [Changements](CHANGELOG.md)

## Développement
Workspace Cargo (Rust 1.98.0 épinglé dans `rust-toolchain.toml`), crates dans `crates/`, contrats JSON Schema versionnés dans `schemas/v1/` (générés depuis `crates/contracts`).

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p qmp-cli -- schema check   # ou `schema export` après modification des contrats
cargo deny check                       # vulnérabilités, licences, sources
scripts/recette.sh                     # après cargo build --release : recette de bout en bout (RECETTE.md)
```

Passerelle hôte (lancée par l'utilisateur, hors conteneur) :

```sh
install -d -m 700 ~/.local/state/qmp
cargo run -p qmp-gateway -- --socket ~/.local/state/qmp/gateway.sock \
  --data-dir ~/.local/share/qmp-gateway --local-root ~/src [--gh /usr/bin/gh] \
  [--allow-image 'nom@sha256:<digest>' ...]
```

Les étapes conteneurisées n'utilisent que les images épinglées par digest : celles des adaptateurs (Python : `python@sha256:168d3a5d…`, JS/TS : `node@sha256:f3690d9d…`, Rust : `rust@sha256:81a87d0b…`), celle de la recherche de secrets (`zricethezav/gitleaks@sha256:c00b6bd0…`) et celles ajoutées par `--allow-image`. Sans Docker joignable, la passerelle ne sert que les opérations Git. Au démarrage, elle supprime les conteneurs `qmp` laissés par un arrêt brutal. Les tests d'isolation utilisent `busybox@sha256:b9598f8c…` (`docker pull` préalable). La qualification des adaptateurs (`crates/adapters/tests/python_qualification.rs`, `node_qualification.rs`) et celle de la recherche de secrets, historique compris (`crates/gateway/tests/secrets_history.rs`), utilisent leurs images épinglées et un accès à `PyPI` et au registre npm. `QMP_REQUIRE_DOCKER=1` transforme l'absence de ces images en échec, comme en CI.

La CI (`.github/workflows/ci.yml`) exécute ces contrôles, la détection de secrets et les garde-fous Git (`scripts/check-commits.sh`). `main` est protégée depuis le 2026-12-23 : PR obligatoire, six contrôles de CI requis sur une branche à jour, ni push forcé ni suppression, administrateurs compris.

## Utilisation locale (en développement)
Installation durable, serveur en conteneur : voir [INSTALL.md](INSTALL.md). Pour développer, Linux, Git et Docker. Trois terminaux, ou les deux premiers en arrière-plan :

```sh
D=~/.local/share/qualif-my-project
mkdir -p "$D/run" && chmod 700 "$D" "$D/run"
cargo run --release -p qmp-gateway -- --socket "$D/run/gateway.sock" --data-dir "$D/gateway" --local-root ~/depots
cargo run --release -p qmp-api --bin qmp-server -- --gateway-socket "$D/run/gateway.sock"

qmp() { cargo run -q --release -p qmp-cli -- "$@"; }
qmp register --path ~/depots/mon-projet --ref main   # affiche la commande `start`
qmp start <projet> <sha>                             # affiche le plan, n'exécute rien
qmp approve <campagne> <empreinte-du-plan>
qmp status <campagne> --wait
qmp results <campagne>
qmp export <campagne> --output campagne.zip          # archive relue et vérifiée
qmp verify campagne.zip                              # hors ligne, sans serveur ni jeton
qmp public-key > ma-cle.pem                          # à transmettre séparément de l'archive
qmp verify campagne.zip --public-key ma-cle.pem      # intégrité et auteur
qmp purge <campagne> campagne.zip [--keep-summary]   # suppression définitive
```

Les mêmes opérations se font dans le dashboard, servi par `qmp-server` : ouvrir `http://127.0.0.1:8787`, puis coller le contenu du fichier `api-token` dont le serveur affiche le chemin. Le jeton reste dans l'onglet et s'efface à sa fermeture. Le dashboard montre aussi les étapes, les preuves et le patch vérifié d'une requalification.

L'archive contient un rapport HTML lisible hors ligne, le même en PDF, JUnit XML et SARIF (analyse statique, audits de dépendances et secrets potentiels), le résultat et la configuration en JSON, les preuves expurgées des secrets reconnus, les tests ajoutés et un manifeste SHA-256. Sans `qmp`, elle se vérifie après extraction par `sha256sum -c SHA256SUMS`. Les empreintes prouvent l'intégrité ; l'auteur est prouvé par la signature Ed25519 `manifest.sig`, vérifiée avec sa clé publique par `qmp` ou par OpenSSL 3 :

```sh
openssl pkeyutl -verify -pubin -inkey ma-cle.pem -rawin -in manifest.json -sigfile manifest.sig
```

La clé privée, `signing-key.pem`, est créée au premier usage dans le dossier de données et n'en sort jamais. Dans le JUnit XML, un contrôle « non vérifié » est un test ignoré, pas un succès.

Le parcours du dashboard est testé dans un navigateur (`crates/api/tests/dashboard.rs`, `tests/dashboard/e2e.mjs`) : Chrome ou Chromium (`QMP_BROWSER` pour en choisir un) et Node. `QMP_REQUIRE_BROWSER=1` transforme leur absence en échec, comme en CI.

## Statut
T02 à T11 fusionnées : contrats v1, garde-fous de l'API et CI, stockage SQLite, artefacts, checkpoints et purge, passerelle Git, enregistrement des dépôts, ingestion documentaire, détection des technologies, plan de campagne et approbation unique, exécuteur Docker durci, adaptateurs Python, JS/TS et Rust, moteur de qualification (verdicts justifiés, traçabilité, reprise), avis IA consultatif par Ollama local (cache, repli, reprise). T12 fusionnée : tests complémentaires indépendants soumis par l'API, exécutés sur la copie jetable et jugés à part. Patch candidat requalifié sur la copie jetable, comparé au résultat d'origine et exporté seulement s'il améliore sans affaiblir les tests. Claude Code et Codex restent refusés tant que l'usage automatisé par abonnement (décision D1) n'est pas confirmé. T13 partie 1 fusionnée : serveur local `qmp-server` et CLI `qmp`. Partie 2 fusionnée : dashboard local. T14 fusionnée : rapports HTML, PDF et JSON, JUnit XML, SARIF, archive ZIP vérifiable et signée, purge. T15 fusionnée : recette de bout en bout (RECETTE.md), installation Docker (INSTALL.md) et release. **v1.0.0 publiée** : binaires Linux x86_64 sur la page des releases GitHub. Après la V1, fusionnée (#31) : recherche de secrets dans le dépôt qualifié (gitleaks, fichiers du commit). Fusionnée (#33) : la même recherche dans l'historique Git du commit qualifié. Fusionnée (#35) : la même recherche sur toutes les branches, branches distantes et étiquettes. **v1.1.0** : ces trois ajouts, binaires Linux x86_64 sur la page des releases. Développement clos le 2026-12-24 : aucun travail en cours. Suivre le plan ; aucun commit direct sur main ni push forcé.

## Licence
[Apache-2.0](LICENSE).
