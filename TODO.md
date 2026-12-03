# Suivi détaillé V1

Le DEV_PLAN.md reste la référence : mêmes 15 tâches, dépendances, estimations, jalons et périmètre. Ce document décompose leur exécution, sans nouveau sprint ni nouvelle affectation.

## Règles de suivi

- Une case cochée signifie preuve vérifiée, pas simple déclaration. Les lignes des PR ouvertes restent non cochées jusqu'à revue, CI et fusion. Une PR fusionnée est signalée même si une validation externe reste ouverte.
- Pour chaque ligne, renseigner PR/commit, résultat réel, lien vers preuve et durée mesurée si disponible. Ne jamais inventer de résultat. Les cases dans les tableaux se modifient en Markdown (`[ ]` vers `[x]`).
- Actualiser ce fichier dans chaque PR ; réconcilier les statuts après fusion. Si une PR concurrente modifie le TODO, rebaser ou résoudre sans perdre les preuves ni cocher une tâche non validée.
- Une tâche et un agent par PR ; pas de fusion automatique. Respecter AGENTS.md et les décisions ouvertes. Pas de seuil arbitraire de couverture.

## État constaté le 3 décembre 2026

| Tâche | État | PR | Limites |
|---|---|---|---|
| T01 | En revue | #4 ouverte | 9/9 isolation déclarés ; décisions et conformité abonnements à vérifier |
| T02 | Fusionnée | #5 fusionnée | 34 tests locaux déclarés ; CI/revue à vérifier, protection main à activer par propriétaire |
| T03 | En revue | #6 ouverte | 63 tests locaux déclarés ; revue indépendante et CI à vérifier |
| T04-T15 | À faire | - | Selon dépendances |

Aucune preuve de CI ou revue indépendante n'a été contrôlée dans cette mise à jour ; ne pas assimiler fusion et validation complète. Les PR #4 et #6 modifient aussi le TODO : réconcilier avant fusion.


## Arrêt obligatoire de l'agent

L'agent déclare sa tâche terminée uniquement lorsque toutes les sous-tâches applicables sont réalisées, les critères d'acceptation démontrés, les tests pertinents exécutés avec succès, les contrôles requis satisfaits et la documentation et le TODO actualisés. Toute non-applicabilité doit être justifiée. Il ouvre sa PR, fournit les preuves et s'arrête en attente de revue et fusion ; la clôture définitive reste conditionnée à ces validations. Si un blocage, une décision humaine, un échec non résolu ou une limite de budget empêche la fin, il s'arrête avec statut incomplet, preuves et point de reprise. Il ne démarre jamais la tâche suivante sans instruction explicite.

## Ordre des tâches (inchangé)

```mermaid
flowchart TD
 T01 --> T02 --> T03 --> T04 --> T05
 T02 --> T06
 T05 --> T06
 T06 --> T07 & T08 & T09
 T07 & T08 & T09 --> T10
 T01 --> T11
 T10 --> T11 --> T12
 T05 --> T13
 T10 --> T13
 T10 --> T14
 T12 --> T14
 T11 & T12 & T13 & T14 --> T15
```

T07-T09 peuvent avancer indépendamment après T06, sans modifications concurrentes des mêmes fichiers.

```mermaid
flowchart TD
 A[Verifier prerequis et decisions] --> B{Prerequis valides}
 B -->|Non| C[Documenter blocage]
 B -->|Oui| D[Branche dediee et implementation]
 D --> E[Tests et preuves]
 E --> F{Controles satisfaits}
 F -->|Non| D
 F -->|Oui| G[PR avec TODO actualise]
 G --> S[Arret agent - attente revue]
 S --> H{Revue CI et fusion confirmees}
 H -->|Non| K[Reprise sur instruction explicite]
 K --> D
 H -->|Oui| I[Reconciliation du suivi]
 I --> J[Nouvelle instruction requise]
 C --> L[Arret incomplet et point de reprise]
 F -->|Blocage ou budget epuise| L
```

## Checklists par tâche

### T01 - Faisabilité

Prérequis : cadrage. Exigences : F01 F07 F08 F11 F12 F15.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T01.01 Tester Claude Code officiel avec sortie structurée | preuve JSON et authentification sans API facturée | #4 (en revue) |
| [ ] | T01.02 Tester Codex officiel avec stdin fermé et schéma | preuve JSON valide | #4 (en revue) |
| [ ] | T01.03 Vérifier conditions d'abonnement et quotas | décision D1 documentée | #4 (en revue) |
| [ ] | T01.04 Tester Git local et distant sans extraction de secrets | SHA et archive vérifiés | #4 (en revue) |
| [ ] | T01.05 Tester isolation Docker et contre-épreuve | 9 contrôles et refus documentés | #4 (en revue) |
| [ ] | T01.06 Auditer frontend Forge et contraste | rapport et choix visuel | #4 (en revue) |
| [ ] | T01.07 Valider D1-D8 et modèle de menace passerelle | accords explicites et limites | #4 (en revue) |
| [ ] | Clôture T01 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T02 - Socle Rust et CI

Prérequis : T01. Exigences : F01 F02 F04 F09 F12 F15.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T02.01 Créer workspace et verrouiller dépendances | build et Cargo.lock | #5 (fusionnée ; preuve à vérifier) |
| [ ] | T02.02 Implémenter types et invariants domaine | fixtures valides et invalides | #5 (fusionnée ; preuve à vérifier) |
| [ ] | T02.03 Versionner DTO et schémas JSON | export et contrôle des 8 schémas | #5 (fusionnée ; preuve à vérifier) |
| [ ] | T02.04 Implémenter routeur Axum et contrôles locaux | tests auth, origine, taille, erreurs | #5 (fusionnée ; preuve à vérifier) |
| [ ] | T02.05 Définir protocole fermé passerelle | refus commandes libres et champs inconnus | #5 (fusionnée ; preuve à vérifier) |
| [ ] | T02.06 Créer CLI schema export/check | schémas reproductibles | #5 (fusionnée ; preuve à vérifier) |
| [ ] | T02.07 Configurer CI et garde-fous attribution | format, clippy, tests, audit, secrets, schémas | #5 (fusionnée ; preuve à vérifier) |
| [ ] | T02.08 Activer protection main par propriétaire | preuve paramètres ou blocage explicite | #5 (fusionnée ; preuve à vérifier) |
| [ ] | Clôture T02 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T03 - Stockage

Prérequis : T02. Exigences : F13 F15.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T03.01 Créer migrations SQLite et contraintes | migration répétable, inconnue refusée | #6 (en revue) |
| [ ] | T03.02 Verrouiller dossier et permissions | test accès concurrent | #6 (en revue) |
| [ ] | T03.03 Stocker artefacts SHA-256 | déduplication et intégrité indépendante | #6 (en revue) |
| [ ] | T03.04 Protéger chemins et liens symboliques | tests négatifs | #6 (en revue) |
| [ ] | T03.05 Persister checkpoints et preuves | reprise après arrêt et preuve corrompue | #6 (en revue) |
| [ ] | T03.06 Vérifier export avant purge | export altéré refusé | #6 (en revue) |
| [ ] | T03.07 Préserver artefacts partagés et résumé optionnel | tests de références et nettoyage | #6 (en revue) |
| [ ] | T03.08 Documenter limites et concurrence | revue des risques | #6 (en revue) |
| [ ] | Clôture T03 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T04 - Import et documentation

Prérequis : T03. Exigences : F01 F02 F15.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T04.01 Valider identifiant owner/repo, ref et dossier local | fixtures invalides refusées | - |
| [ ] | T04.02 Résoudre ref vers SHA immuable via Git autorisé | ref déplacée sans changer snapshot | - |
| [ ] | T04.03 Créer snapshot lecture seule et provenance | hash et source vérifiables | - |
| [ ] | T04.04 Implémenter opérations Git typées de passerelle | refus chemins et options malveillants | - |
| [ ] | T04.05 Ajouter migration documents et ingestion API | association dépôt/SHA et idempotence | - |
| [ ] | T04.06 Intégrer skill documentaire | specs, AGENTS, architecture, provenance | - |
| [ ] | T04.07 Traiter specs partielles ou absentes | référentiel proposé non validé | - |
| [ ] | T04.08 Tester dépôts locaux et distants synthétiques | absence de secrets et erreurs récupérables | - |
| [ ] | Clôture T04 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T05 - Détection et plan

Prérequis : T04. Exigences : F03 F04.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T05.01 Détecter manifestes, lockfiles et arborescence | fixtures mixtes | - |
| [ ] | T05.02 Construire registre déterministe des adaptateurs | même entrée même plan | - |
| [ ] | T05.03 Identifier technologies inconnues | non vérifié sans exécution | - |
| [ ] | T05.04 Implémenter modes automatique et personnalisé | axes et composants validés | - |
| [ ] | T05.05 Construire plan outils versions images téléchargements budgets réseau IA | plan explicite | - |
| [ ] | T05.06 Implémenter confirmation unique et nouvelle approbation si permissions élargies | tests refus et changement | - |
| [ ] | T05.07 Persister plan et état | reprise sans élargissement implicite | - |
| [ ] | Clôture T05 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T06 - Runner Docker

Prérequis : T02, T05. Exigences : F07 F15.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T06.01 Implémenter passerelle Docker à opérations typées | aucun shell libre ni socket brut | - |
| [ ] | T06.02 Séparer préparation réseau approuvée et exécution | réseau coupé par défaut | - |
| [ ] | T06.03 Figer images par digest et versions outils | preuve de configuration | - |
| [ ] | T06.04 Monter source en lecture seule et copie jetable | écriture originale refusée | - |
| [ ] | T06.05 Appliquer non-root, capabilities, no-new-privileges et confinement | tests inspection et contre-épreuves | - |
| [ ] | T06.06 Appliquer limites CPU RAM PID disque temps | tests bornés et limites documentées | - |
| [ ] | T06.07 Capturer sorties expurgées et états | aucun secret factice exposé | - |
| [ ] | T06.08 Nettoyer après succès, erreur, annulation | aucun conteneur temporaire résiduel | - |
| [ ] | T06.09 Tester traversées, montages, réseau et ressources | recette SECURITY.md | - |
| [ ] | Clôture T06 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T07 - Adaptateur Python

Prérequis : T06. Exigences : F03 F05 F06 F09.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T07.01 Détecter manifestes Python et outils existants | fixtures | - |
| [ ] | T07.02 Construire plan dépendances et tests | versions et réseau approuvés | - |
| [ ] | T07.03 Exécuter tests et couverture disponibles | résultats normalisés | - |
| [ ] | T07.04 Intégrer audits et analyse statique compatibles | preuves et indisponibilités | - |
| [ ] | T07.05 Normaliser erreurs et limites | statuts justifiés | - |
| [ ] | T07.06 Qualifier fixture Python à anomalies connues | détection attendue et absence de modification source | - |
| [ ] | Clôture T07 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T08 - Adaptateur JS/TS

Prérequis : T06. Exigences : F03 F05 F06 F09.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T08.01 Détecter package.json et lockfiles | fixtures JS et TS | - |
| [ ] | T08.02 Identifier gestionnaire et scripts de test | plan sans commande IA libre | - |
| [ ] | T08.03 Exécuter tests et couverture native | résultats normalisés | - |
| [ ] | T08.04 Intégrer audit dépendances et contrôles compatibles | preuves et limites | - |
| [ ] | T08.05 Traiter scripts absents ou échecs de préparation | non vérifié justifié | - |
| [ ] | T08.06 Qualifier fixture JS/TS à anomalies connues | résultats attendus et source intacte | - |
| [ ] | Clôture T08 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T09 - Adaptateur Rust

Prérequis : T06. Exigences : F03 F05 F06 F09.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T09.01 Détecter Cargo.toml, workspace et lockfile | fixtures | - |
| [ ] | T09.02 Planifier outils et dépendances verrouillées | versions vérifiables | - |
| [ ] | T09.03 Exécuter cargo test et couverture compatible | résultats normalisés | - |
| [ ] | T09.04 Intégrer audit et contrôles statiques compatibles | preuves et limites | - |
| [ ] | T09.05 Traiter compilation impossible et outils absents | statuts justifiés | - |
| [ ] | T09.06 Qualifier fixture Rust à anomalies connues | résultats attendus et source intacte | - |
| [ ] | Clôture T09 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T10 - Moteur de qualification

Prérequis : T07, T08, T09. Exigences : F05 F06 F09 F13.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T10.01 Migrer exigences, contrôles, traces et résultats | intégrité référentielle | - |
| [ ] | T10.02 Construire référentiel et liens exigence/test/preuve | provenance conservée | - |
| [ ] | T10.03 Orchestrer contrôles fonctionnels existants | résultats reproductibles | - |
| [ ] | T10.04 Orchestrer robustesse entrées invalides, erreurs et récupération | preuves bornées | - |
| [ ] | T10.05 Orchestrer sécurité secrets, dépendances et statique | preuves expurgées | - |
| [ ] | T10.06 Mesurer CPU RAM latence et charge bornée | pas de verdict sans seuil validé | - |
| [ ] | T10.07 Prioriser par risque et budget | arrêt contrôlé | - |
| [ ] | T10.08 Normaliser quatre statuts et anomalies non confirmées | justifications obligatoires | - |
| [ ] | T10.09 Gérer checkpoints, annulation et reprise | tests interruption | - |
| [ ] | T10.10 Tester dépôt mixte et rapport sans IA | traçabilité et limites | - |
| [ ] | Clôture T10 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T11 - Orchestration IA

Prérequis : T01, T10. Exigences : F08 F15.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T11.01 Implémenter interfaces officielles Claude/Codex via passerelle | sorties structurées validées | - |
| [ ] | T11.02 Intégrer Ollama CPU facultatif | absence tolérée | - |
| [ ] | T11.03 Appliquer consentement cloud et minimisation | refus sans accord | - |
| [ ] | T11.04 Traiter sorties IA comme données non fiables | injection sans changement permissions | - |
| [ ] | T11.05 Mettre en cache par SHA contexte version outil | invalidation testée | - |
| [ ] | T11.06 Appliquer budgets et quotas | simulation épuisement | - |
| [ ] | T11.07 Basculer fournisseur autorisé ou local puis suspendre IA | déterministe continue | - |
| [ ] | T11.08 Confronter indépendamment risques et divergences | preuves objectives prioritaires | - |
| [ ] | T11.09 Tester reprise et absence API payante | rapport de limites | - |
| [ ] | Clôture T11 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T12 - Tests indépendants et corrections

Prérequis : T11. Exigences : F05 F10.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T12.01 Identifier lacunes par exigence et risque | plan borné | - |
| [ ] | T12.02 Générer tests complémentaires indépendants | provenance et revue | - |
| [ ] | T12.03 Exécuter tests en isolation | preuves sans modification originale | - |
| [ ] | T12.04 Appliquer mutation ciblée si pertinente | contre-épreuve ou justification | - |
| [ ] | T12.05 Préparer intégration de tests sur branche distincte après accord | diff et PR séparée | - |
| [ ] | T12.06 Préparer correction optionnelle sur branche dédiée après accord | tests non affaiblis | - |
| [ ] | T12.07 Requalifier indépendamment avant/après | comparaison des preuves | - |
| [ ] | Clôture T12 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T13 - Dashboard et CLI

Prérequis : T05, T10. Exigences : F11 F12 F15.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T13.01 Réutiliser DA Forge auditée bleu clair | monospace, angles droits, progression blocs | - |
| [ ] | T13.02 Implémenter configuration et enregistrement | validation API | - |
| [ ] | T13.03 Afficher plan et confirmation | permissions explicites | - |
| [ ] | T13.04 Afficher campagnes, état et reprise | parcours interruption | - |
| [ ] | T13.05 Afficher résultats, preuves et terminal cliquable | navigation et erreurs | - |
| [ ] | T13.06 Implémenter CLI enregistrer lancer état reprendre exporter | même API/moteur | - |
| [ ] | T13.07 Lier serveur localhost et jeton de démarrage | tests accès non autorisé | - |
| [ ] | T13.08 Tester parcours local et accessibilité | recette documentée | - |
| [ ] | Clôture T13 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T14 - Exports et purge

Prérequis : T10, T12. Exigences : F13 F14 F15.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T14.01 Définir modèle rapport déterministe | ordre stable et limites | - |
| [ ] | T14.02 Produire HTML hors ligne et JSON prioritaires | validation et comparaison | - |
| [ ] | T14.03 Créer ZIP autonome avec preuves expurgées, tests, configuration et versions | manifest SHA-256 | - |
| [ ] | T14.04 Vérifier intégrité et chemins archive | altération et traversée refusées | - |
| [ ] | T14.05 Produire PDF, JUnit XML et SARIF compatibles | validation formats | - |
| [ ] | T14.06 Faire valider décision signature et clés | hash distingué de signature | - |
| [ ] | T14.07 Implémenter confirmation purge et résumé optionnel | export vérifié obligatoire | - |
| [ ] | T14.08 Tester export, purge et absence de secrets | preuves et nettoyage | - |
| [ ] | Clôture T14 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

### T15 - Recette et release

Prérequis : T11, T12, T13, T14. Exigences : F01-F15.

| Case | Sous-tâche | Critère / preuve attendue | PR / résultat / durée |
|---|---|---|---|
| [ ] | T15.01 Préparer install/start Docker Linux | installation reproductible | - |
| [ ] | T15.02 Recetter Python JS/TS Rust et mixte | matrice anomalies connues | - |
| [ ] | T15.03 Recetter specs complètes partielles absentes | provenance et statuts | - |
| [ ] | T15.04 Recetter quota, interruption, reprise et mode sans IA | rapport exploitable | - |
| [ ] | T15.05 Recetter isolation et limites SECURITY.md | preuves négatives | - |
| [ ] | T15.06 Recetter UI CLI exports et purge | parcours complet | - |
| [ ] | T15.07 Vérifier documentation, versions et limites | aucune certification revendiquée | - |
| [ ] | T15.08 Préparer release selon jalons existants | CI revue et validation humaine | - |
| [ ] | Clôture T15 | Tests pertinents, CI, revue, fusion, limites et TODO réconcilié | - |

## Jalons

```mermaid
flowchart LR
 A[v0.1 qualification deterministe multi-tech] --> B[v0.2 IA optionnelle et tests complementaires] --> C[v1.0 UI CLI exports et recette]
```

Les critères et estimations restent ceux du DEV_PLAN.md. Les choix non validés restent ouverts.
