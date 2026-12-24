# Recette V1

Matrice des critères de recette de [SPECIFICATIONS.md](SPECIFICATIONS.md) et de [SECURITY.md](SECURITY.md) : pour chacun, la preuve automatisée et ses limites. Tous ces tests tournent en CI ; aucun n'est ignoré quand Docker ou le navigateur manque (`QMP_REQUIRE_DOCKER=1`, `QMP_REQUIRE_BROWSER=1`).

## Recette de bout en bout

`scripts/recette.sh` pilote les vrais binaires (`qmp-gateway`, `qmp-server`, `qmp`) sur un dépôt synthétique mixte. Il est construit à partir des fixtures `python-anomalies`, `node-anomalies` et `rust-anomalies`, avec un module Go et une spécification F01 à F03. Il s'exécute en CI dans un job séparé, et en local :

```sh
cargo build --release --locked -p qmp-cli -p qmp-api -p qmp-gateway
scripts/recette.sh
```

Avec `QMP_RECETTE_SERVER=docker`, le même parcours tourne avec `qmp-server` dans le conteneur de `deploy/compose.yaml` ; la recette vérifie alors aussi son durcissement. L'arrêt brutal devient un `docker compose kill`. La CI exécute les deux modes.

Il refuse de démarrer si des conteneurs `qmp` existent : au démarrage, la passerelle les supprime.

| Étape | Vérifié |
|---|---|
| Enregistrement | SHA figé égal au `HEAD` du dépôt |
| Spécification documentée | transmise par l'API, comme le ferait le skill |
| Plan | composants `py`, `web` et `core` ; Go signalé non vérifié |
| Interruption | `qmp-server` tué (`SIGKILL`) après la première étape : campagne en pause au redémarrage, puis `qmp resume` jusqu'au bout |
| Résultats sans IA | échecs reproduits de pytest, `npm test` et `cargo test` ; vulnérabilités de pip-audit, npm audit et cargo audit ; signalement Bandit non confirmé ; justification pour chaque contrôle ; preuves pour chaque verdict |
| Traçabilité | F02 non conforme (test lié en échec) ; F03 non vérifiée (aucun test lié) ; F01 non vérifiée malgré son test réussi, car `npm test` ne nomme pas ses échecs |
| Limites | `not_a_certification`, `technology_not_verified`, `tests_not_named` |
| Export | archive vérifiée par `qmp verify --public-key`, `sha256sum -c` et OpenSSL ; cinq rapports présents ; ni jeton ni clé privée |
| Purge | sur présentation de l'archive ; campagne introuvable ensuite |
| Spécification absente | second commit sans spécification : référentiel inféré à valider ; F01 non vérifiée (`requirement_not_validated`) bien que son test réussisse |
| Nettoyage | aucun conteneur `qmp` résiduel |

## Critères de SPECIFICATIONS.md

| Critère | Preuve |
|---|---|
| Dépôts synthétiques Python, JS/TS, Rust avec anomalies connues | `crates/adapters/tests/{python,node,rust}_qualification.rs` (fixtures décrites dans `tests/fixtures/qualification/README.md`) ; recette de bout en bout |
| Dépôts mixtes | `a_mixed_repository_gets_an_explicit_deterministic_plan_awaiting_approval` (`crates/api/tests/campaigns.rs`) ; recette de bout en bout |
| Spécifications complètes, partielles, absentes | complètes : `an_approved_campaign_yields_justified_verdicts_and_traced_requirements` (`crates/api/tests/execution.rs`) ; partielles : `missing_specifications_yield_a_partial_referential_to_validate` (`crates/api/tests/projects.rs`) ; absentes : recette de bout en bout |
| Quota épuisé | `an_exhausted_quota_falls_back_to_the_next_provider`, `an_unavailable_ai_pauses_and_the_resume_only_asks_again` (`crates/engine`) |
| Interruption et reprise | `interrupted_step_is_replayed_after_restart`, `completed_step_with_intact_evidence_is_not_replayed`, `only_running_campaigns_are_paused_after_a_restart` (`crates/storage`) ; `an_unreachable_gateway_pauses_and_the_resume_keeps_finished_steps` (`crates/engine`) ; recette de bout en bout (processus réel tué) |
| Réseau refusé | `network_is_cut_except_for_preparation_steps` (`crates/runner/tests/docker.rs`) ; dépôts hostiles des trois adaptateurs |
| Dépassement de ressources | `memory_overrun_is_reported_as_out_of_memory`, `fork_bomb_is_bounded_by_the_pid_limit`, `disposable_workspace_is_bounded`, `timeout_kills_the_container_through_the_engine`, `outputs_are_bounded_and_redacted_and_host_env_is_not_inherited` ; `the_time_budget_is_finite_across_resumes` |
| Export vérifié et purge | `crates/report/tests/archive.rs`, `crates/api/tests/exports.rs`, `an_archive_is_exported_verified_and_required_to_purge` (`crates/cli`), `purge_*` (`crates/storage`) ; recette de bout en bout |
| Traçabilité et statuts, sans seuil de couverture | `crates/engine/src/verdict/tests.rs` ; `an_approved_campaign_yields_justified_verdicts_and_traced_requirements` ; recette de bout en bout |
| Rapport exploitable sans IA | recette de bout en bout (aucun fournisseur IA) |
| Exigences inférées non validées restent non vérifiées | recette de bout en bout ; `crates/engine/src/verdict/tests.rs` |

## Recette sécurité (SECURITY.md)

| Cas | Preuve |
|---|---|
| Tentative d'accès réseau | `network_is_cut_except_for_preparation_steps` |
| Secret factice | `secrets_removed_from_the_tree_are_found_in_its_history`, `a_shallow_clone_is_scanned_and_declared_shallow` (`crates/gateway/tests/secrets_history.rs`), `history_holds_only_the_ancestry_read_only_and_leaves_the_source_untouched`, `history_of_a_promisor_repository_never_triggers_a_transport_command` et recette de bout en bout (secrets localisés dans l'arbre et l'historique, absents de l'archive) ; `every_recognised_secret_is_removed_and_reported`, `a_secret_in_a_file_name_is_removed_too`, `outputs_are_bounded_and_redacted_and_host_env_is_not_inherited`, `host_environment_secrets_are_not_passed_to_git`, `internal_errors_are_explained_on_the_error_output` |
| Chemin hors workspace | `local_paths_outside_roots_or_not_repositories_are_refused`, `traversal_in_document_path_is_rejected`, `supplementary_files_never_replace_or_escape_the_snapshot` |
| Fork bomb bornée | `fork_bomb_is_bounded_by_the_pid_limit` |
| Dépassement mémoire et temps | `memory_overrun_is_reported_as_out_of_memory`, `timeout_kills_the_container_through_the_engine` |
| Injection de prompt | `an_approved_campaign_yields_justified_verdicts_and_traced_requirements` (le prompt porte les anomalies marquées non fiables, jamais le code) ; tests de `crates/ai` |
| Requête locale non authentifiée | `missing_or_wrong_token_is_rejected`, `every_documented_route_requires_the_token`, `foreign_browser_origin_is_rejected_allowed_origin_passes` |
| Archive avec chemin dangereux | `a_consistent_zip_with_foreign_content_is_refused`, `a_modified_archive_is_refused`, `hostile_tree_entries_are_excluded_and_listed` |
| Dépôt hostile | `a_hostile_repository_cannot_tamper_with_the_tools` (Python, JS/TS), `a_hostile_repository_cannot_hide_its_anomalies` (Rust), `repository_filters_and_hooks_are_never_executed` |

## Limites connues de la V1

- Claude Code et Codex ne sont jamais appelés (décision D1 non confirmée) ; seul Ollama local rend des avis, consultatifs.
- Une exigence n'est reliée qu'aux tests dont le nom porte son identifiant. `npm test` et `cargo test` ne nomment pas leurs échecs : dans un dépôt qui en contient, une exigence au test réussi reste non vérifiée.
- Robustesse : répétabilité seulement. Performances : mesures sans verdict, faute de seuil validé.
- Secrets recherchés dans les fichiers du commit et dans l'historique de toutes ses branches, branches distantes et étiquettes ; un clone superficiel est déclaré (`secret_history_shallow`). Un secret potentiel reste à confirmer par une personne.
- cgroup v1 : un dépassement de mémoire peut s'afficher comme une fin en code 137, jamais comme un succès.
- Le PDF ne couvre que l'alphabet latin occidental et n'est pas balisé pour les lecteurs d'écran.
- Dépôt GitHub privé réel et `gh` réel non testés (dépôt nu servi en `file://`).
- Le dashboard n'est testé que dans Chromium.
