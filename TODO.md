# Suivi V1

- [X] T01 - Vérifier interfaces officielles Claude Code/Codex et abonnements, Git et runner Docker, frontend Forge ; valider choix ouverts.
- [X] T02 - Initialiser workspace Cargo, contrats API/JSON Schema, CI et garde-fous Git. Fusionnée (#5, CI verte, auto-revue Claude sans revue indépendante). Reste au propriétaire : protection de branche `main`, non activée au 2026-12-02.
- [X] T03 - SQLite, migrations, stockage artefacts, checkpoints et purge. Fusionnée (#6, CI verte, constats de la revue Codex corrigés ; aucune revue humaine indépendante).
- [X] T04 - Import par identifiant ou dossier, SHA, ingestion documentaire et skill. Fusionnée (#8, CI verte, constats de la revue Codex corrigés : isolation Git renforcée, soumission documentaire atomique ; aucune revue humaine indépendante). Non vérifié : un vrai dépôt GitHub privé (testé avec un dépôt nu servi en `file://`) et `gh` réel pour l'identifiant numérique.
- [X] T05 - Détection déterministe multi-langage, plan et approbation unique. Fusionnée (#9, CI verte, constats de la revue Codex corrigés : purge des plans, détection en temps linéaire ; aucune revue humaine indépendante). Non fait : versions d'outils et digests d'images des adaptateurs (T07-T09), frameworks détectés par contenu.
- [ ] T06 - Isolation Docker, réseau, ressources, versions, nettoyage et tests négatifs. En revue (`feat/t06-docker-runner`). Fait : `qmp-runner` (options de durcissement fixes, source en lecture seule copiée dans un tmpfs borné, limites plafonnées, délai par `docker kill`, diagnostic mémoire et délai, nettoyage vérifié, sorties bornées et expurgées) ; opérations typées `runner_run`, `runner_kill` et `runner_pull` (images par digest sur liste autorisée, registre d'étapes figé, réseau seulement pour les étapes de préparation) ; service concurrent de la passerelle ; recette d'isolation sur Docker réel, aussi en CI. Non fait : étapes des adaptateurs et persistance des dépendances préparées (T07-T09), filtrage des hôtes pendant la préparation, quota disque overlay (D8, option).
- [ ] T07 - Adaptateur Python et fixture de qualification.
- [ ] T08 - Adaptateur JS/TS et fixture de qualification.
- [ ] T09 - Adaptateur Rust et fixture de qualification.
- [ ] T10 - Quatre axes, traçabilité, statuts, priorisation par risque et limites.
- [ ] T11 - Claude/Codex/Ollama optionnels, cache, quotas, fallback et reprise.
- [ ] T12 - Tests indépendants, mutation ciblée, PR de tests/corrections facultatives.
- [ ] T13 - Dashboard local style Forge bleu clair, CLI Linux légère.
- [ ] T14 - Exports, ZIP autonome, vérification et purge.
- [ ] T15 - Recette multi-tech, documentation install/start Docker, release.

Chaque tâche exige les critères du DEV_PLAN.md, preuves de tests, CI verte, PR revue et fusionnée. Aucun item coché sur simple déclaration. Aucun seuil arbitraire de couverture. Les choix non validés restent ouverts.
