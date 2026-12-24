# Changements

## v1.1.0

Recherche de secrets dans le dépôt qualifié, son historique Git et toutes ses branches et étiquettes.

### Ajouts

- **Recherche de secrets** (F06) dans le dépôt qualifié, avec l'axe sécurité : gitleaks 8.30.1, image épinglée par digest, sans réseau ni préparation. Elle couvre tout le dépôt, langages non pris en charge compris, ou les seuls composants choisis.
  - Le dépôt ne règle pas son analyse : `.gitleaks.toml`, `.gitleaksignore` et commentaires `gitleaks:allow` sont ignorés.
  - Seuls la règle, le fichier et la ligne sont conservés : jamais la valeur, ni la ligne qui la porte.
  - Un secret potentiel est une anomalie à risque élevé, à confirmer : le contrôle reste « non vérifié » tant qu'une personne ne l'a pas écartée.
  - Constats repris dans tous les rapports, SARIF compris.
- **Historique Git** dans la recherche de secrets : les commits accessibles depuis le commit qualifié sont analysés, et un secret supprimé depuis est retrouvé, avec le commit qui l'a ajouté (champ `commit` du constat, propriété `commit` en SARIF).
  - L'historique est préparé par la passerelle dans un dépôt nu à elle, en lecture seule ; le dépôt qualifié n'est que lu.
  - Le `.gitattributes` du dépôt ne peut pas masquer un ajout ; un composant choisi ne voit que son dossier, chemin avec espaces compris.
  - Toutes les branches, branches distantes et étiquettes du dépôt sont analysées, à leur état au moment de la campagne : un secret resté sur une branche jamais fusionnée est retrouvé.

### Limites

- Historique : un objet qu'aucun commit n'atteint (étiquette posée sur un fichier) n'est pas analysé, ni un commit qu'aucune ref n'atteint. Un dépôt superficiel (clone `--depth`) donne un historique superficiel, déclaré par la limite `secret_history_shallow`.
- Un secret encore présent dans le commit qualifié apparaît deux fois : dans le fichier, puis dans le commit qui l'a ajouté.

### Binaires

Archive `qualif-my-project-v1.1.0-x86_64-linux.tar.gz` : `qmp`, `qmp-gateway` et `qmp-server` pour Linux x86_64 (glibc 2.34 ou plus récente), avec la licence, la documentation et les fichiers `deploy/`. Vérifier l'archive avec `sha256sum -c SHA256SUMS`. L'image Docker du serveur se construit depuis les sources : elle n'est pas publiée.

## v1.0.0

Première version complète, pour un usage individuel et local. La V1 qualifie un dépôt Python, JS/TS ou Rust, mixte compris. Elle applique la méthode, les limites et les décisions de [SPECIFICATIONS.md](SPECIFICATIONS.md) et de [SECURITY.md](SECURITY.md).

### Contenu

- **Dépôts** : enregistrement d'un dépôt local ou GitHub et gel du commit qualifié ; instantané en lecture seule ; documents transmis par un skill, avec leur provenance (documentée, inférée, validée).
- **Plan** : détection déterministe des technologies, plan de campagne explicite (outils, images épinglées, téléchargements, réseau, ressources, IA) et approbation unique de ce plan exact.
- **Exécution isolée** : conteneurs Docker sans réseau (sauf la préparation des dépendances), sans privilège, racine en lecture seule, copie de travail jetable, limites de processeur, mémoire, processus, disque et temps.
- **Adaptateurs** :
  - Python : pytest et couverture, Bandit, pip-audit ;
  - JS/TS : `npm test` sous c8, npm audit ;
  - Rust : `cargo test`, cargo-audit.
- **Verdicts** : fonctionnel, sécurité, robustesse et performances ; `conforme`, `non conforme`, `non vérifié` ou `non applicable`, toujours justifiés et prouvés ; traçabilité des exigences par le nom des tests ; limites explicites ; jamais de certification.
- **Reprise** : checkpoints, reprise sans rejouer les étapes terminées, budget de temps fini.
- **IA consultative** (facultatif) : Ollama local, cache, repli et reprise. Ses avis ne changent aucun verdict.
- **Tests complémentaires** : tests indépendants soumis par l'API, exécutés sur la copie jetable et jugés à part. Patch candidat requalifié et comparé ; jamais d'écriture dans le dépôt.
- **Interfaces** : dashboard local et CLI `qmp`, sur le même moteur.
- **Exports** : archive ZIP déterministe, avec rapports HTML, PDF, JSON, JUnit XML et SARIF, preuves expurgées, tests ajoutés et manifeste SHA-256 signé par une clé Ed25519 locale. Vérification hors ligne, puis purge sur présentation de l'archive.
- **Installation** : `qmp-server` en conteneur durci, passerelle en service systemd utilisateur ([INSTALL.md](INSTALL.md)).
- **Recette** : de bout en bout, sur les vrais binaires, binaire et conteneur ([RECETTE.md](RECETTE.md)).

### Binaires

Archive `qualif-my-project-v1.0.0-x86_64-linux.tar.gz` : `qmp`, `qmp-gateway` et `qmp-server` pour Linux x86_64 (glibc 2.34 ou plus récente), avec la licence, la documentation et les fichiers `deploy/`. Vérifier l'archive avec `sha256sum -c SHA256SUMS`. L'image Docker du serveur se construit depuis les sources : elle n'est pas publiée.

### Limites

- Claude Code et Codex ne sont jamais appelés : leur usage automatisé par abonnement n'est pas confirmé (décision D1).
- Une exigence n'est reliée qu'aux tests dont le nom porte son identifiant. Si `npm test` ou `cargo test` échouent, ils ne nomment pas leurs échecs : une exigence au test réussi reste alors non vérifiée.
- Robustesse : répétabilité seulement. Performances : mesures sans verdict.
- Pas de recherche de secrets dans le dépôt qualifié.
- Linux x86_64 seulement ; dashboard testé dans Chromium seulement.
- Aucune revue humaine indépendante du code : chaque PR a reçu une auto-revue et la revue automatique de Codex.

Licence : Apache-2.0.
