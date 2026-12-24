# Architecture

Monolithe modulaire Rust, workspace Cargo. Backend Axum, Tokio, SQLx (SQLite), Serde/serde_json, Reqwest pour Ollama et HTTP autorisé, Clap, Tracing, Schemars/jsonschema, Thiserror. Versions à épingler après vérification. Frontend : audit Forge avant choix définitif, même identité graphique, bleu clair. Pas de microservices distribués.

```mermaid
flowchart TD
 UI[Dashboard localhost] --> API[API Axum]
 CLI[CLI Linux] --> API
 SK[Skill agent] --> API
 API --> CORE[Moteur de qualification]
 CORE --> DB[(SQLite)]
 CORE --> FS[Artefacts locaux]
 CORE --> DET[Détection et registre]
 CORE --> AI[Orchestrateur IA]
 CORE --> RUN[Exécuteur isolé]
 AI --> C[Claude Code / Codex via passerelle locale]
 AI --> O[Ollama CPU]
 RUN --> D[Conteneurs de campagne]
 CORE --> REP[Rapports et ZIP]
```

## Modules proposés
crates/domain (types et invariants), contracts (DTO API v1, protocole passerelle, JSON Schema), engine (planification, checkpoints, verdicts), adapters (détection et outils), runner (Docker), ai (fournisseurs et budgets), storage (SQLx et fichiers), report (rapports et archive), api, cli, gateway (passerelle hôte, décision D2) ; frontend/, skills/, schemas/, tests/fixtures/, docs/. Une application principale et CLI légère, pas de duplication métier.

## Frontière hôte / conteneurs
Application dans Docker, port lié à 127.0.0.1. Passerelle hôte minimale à étudier pour Git, CLI IA authentifiées et lancement Docker ; pas de socket Docker brut dans les conteneurs de qualification. Une passerelle ne doit accepter que des opérations typées et autorisées, jamais des commandes shell arbitraires. Vérifier faisabilité et modèle de menace avant implémentation. Les identifiants restent côté hôte. Ollama peut être local, sans GPU. Aucun support natif Windows.

## Flux
Enregistrement -> snapshot SHA -> collecte documentaire -> détection -> plan -> confirmation -> préparation des images/dépendances autorisée -> exécution hors réseau -> collecte/normalisation -> tests complémentaires bornés -> verdicts -> export -> purge optionnelle. Les campagnes reprennent aux checkpoints idempotents ; une étape interrompue est rejouée si ses preuves ne sont pas complètes.

```mermaid
stateDiagram-v2
 [*] --> Prepared
 Prepared --> AwaitingApproval
 AwaitingApproval --> Running
 Running --> Paused
 Paused --> Running
 Running --> Completed
 Running --> Failed
 Running --> Cancelled
 Completed --> Exported
 Exported --> Purged
```

## Données
```mermaid
erDiagram
 PROJECT ||--o{ VERSION : contains
 VERSION ||--o{ DOCUMENT : has
 VERSION ||--o{ CAMPAIGN : qualifies
 CAMPAIGN ||--o{ REQUIREMENT : assesses
 CAMPAIGN ||--o{ CONTROL : runs
 REQUIREMENT ||--o{ TRACE : links
 CONTROL ||--o{ TRACE : links
 CONTROL ||--o{ RESULT : produces
 RESULT ||--o{ EVIDENCE : supports
 CAMPAIGN ||--o{ CHECKPOINT : resumes
```
Clés étrangères, transactions, migrations SQLx. Documents et preuves volumineux sur disque, références et hashes en SQLite. Pas de secrets en base. Historique optionnel. Abstraction ciblée pour PostgreSQL futur.

Implémenté en T03 (`crates/storage`) :
- **Dossier de données (0700)** : `qmp.sqlite3` (WAL, clés étrangères, migrations embarquées dans `crates/storage/migrations/`), `artifacts/objects/<2 hex>/<62 hex>` et `artifacts/tmp/`. Un fichier `lock` réserve le dossier à un seul processus.
- **Migrations** : une base qui porte une migration inconnue (créée par une version plus récente) ou modifiée est refusée à l'ouverture.
- **Artefacts** : adressés par SHA-256, écrits de façon atomique (fichier temporaire, `fsync`, `rename`) et revérifiés à chaque lecture. Les liens symboliques sont refusés. À l'ouverture, les écritures interrompues et les objets sans ligne en base sont supprimés ; un fichier inconnu dans le magasin bloque l'ouverture.
- **Checkpoints** : une étape terminée dont les preuves sont intactes n'est pas rejouée ; une étape interrompue, ou dont une preuve manque ou est corrompue, est rejouée (tentative + 1).
- **Propriété des artefacts** : chaque artefact est rattaché à la campagne qui l'a écrit, y compris les preuves remplacées par un rejeu et les artefacts jamais reliés à une étape. Une campagne exportée ou purgée n'accepte plus d'artefact.
- **Purge** : uniquement à l'état `exported`, avec un manifeste d'export revérifié. Elle supprime tout ce que la campagne possède ou référence, sauf les artefacts encore possédés ou référencés par une autre campagne. Un résumé n'est gardé que sur demande. L'écriture d'artefacts et la purge sont sérialisées par un verrou. Les états `exported` et `purged` ne s'atteignent que par ces deux opérations. La confirmation utilisateur relève de l'API et de la CLI.

Implémenté en T04 :
- **Passerelle hôte (`qmp-gateway`)** : socket Unix 0600, dans un dossier 0700, une requête par connexion.
  - Git est lancé par argv fixe, avec un environnement réduit (`PATH`, `HOME`, `SSH_AUTH_SOCK`), un délai borné, `core.fsmonitor` et les hooks désactivés.
  - Dépôts GitHub : miroir nu mis à jour avec les identifiants de l'hôte. Dépôts locaux : chemin canonique sous une racine autorisée, `.git` réel, aucune découverte vers les dossiers parents.
  - Résolution `rev-parse <ref>^{commit}`.
  - L'instantané passe par `ls-tree` + `cat-file --batch`, et non `git archive`, qui appliquerait les filtres d'un dépôt hostile. Les fichiers sont en lecture seule. Liens symboliques, sous-modules et chemins `..` ou `.git` sont exclus et listés. Le manifeste donne le SHA-256 et l'identifiant Git de chaque fichier.
- **Données** : la migration 0002 ajoute la ref et l'identifiant GitHub du projet (source unique), le manifeste d'instantané par version et les documents par version. Les documents et manifestes sont des artefacts que la purge d'une campagne conserve.
- **Ingestion** :
  - Un document `documented` doit correspondre octet pour octet à l'instantané.
  - Une soumission est acceptée en entier ou refusée en entier, et la rejouer est sans effet.
  - Un document validé par l'utilisateur est figé.
  - La réponse signale les natures manquantes et la nécessité de valider un référentiel inféré.

Implémenté en T05 :
- **Détection (`crates/adapters`)** : fonction pure sur les seuls chemins du manifeste d'instantané ; aucun contenu lu, rien d'exécuté.
  - Un composant est le dossier d'un manifeste d'un écosystème pris en charge : `pyproject.toml`, `setup.py`, `setup.cfg`, `requirements.txt` ou `Pipfile` ; `package.json` ; `Cargo.toml`. Un manifeste sous un composant du même écosystème est un membre de celui-ci (espace de travail).
  - JS devient TS avec `tsconfig.json` ou des sources TypeScript. Les dépôts mixtes donnent un composant par écosystème.
  - Les dossiers de dépendances et de sorties (`node_modules`, `target`, `.venv`, `dist`, `build`...) sont ignorés.
  - Langages sans adaptateur (Go, JVM, Ruby, PHP, .NET, C/C++, Swift, Elixir, Dart) et sources hors de tout composant : signalés `unverified`, jamais exécutés.
  - Les frameworks ne sont repérés que par fichier caractéristique (`manage.py`, `vite.config.*`...), à titre informatif.
- **Registre** : table statique ordonnée (Python, Node, Rust). Elle donne les manifestes, les lockfiles, les outils par axe, l'image de base et les sources de téléchargement de chaque outil. Robustesse et performances réutilisent l'outil de test du composant (T10).
- **Plan (`crates/engine`)** : listes triées, sans horodatage. La même entrée donne le même JSON et la même empreinte SHA-256.
  - Il explicite composants, contrôles, outils, images, téléchargements, réseau (préparation seulement, tests coupés), budget borné et IA (désactivée par défaut).
  - Un fournisseur cloud exige un consentement explicite.
  - Versions d'outils et digests d'images : figés par les adaptateurs (T07-T09).
- **Approbation** :
  - Migration 0003 : plan canonique et empreinte, revérifiée à chaque lecture, et dernier plan approuvé complet.
  - L'approbation vise l'empreinte exacte lue par l'utilisateur.
  - Une révision (en attente ou en pause) conserve l'approbation. La reprise est refusée si le plan élargit une permission : périmètre exécuté, outils, images, téléchargements, réseau, ressources, fournisseurs IA, données cloud.
  - Les vérifications et la transition se font dans une même transaction.
  - En pause, approuver n'entraîne pas la reprise.
  - La purge supprime le plan courant et le plan approuvé ; une campagne purgée n'expose plus de plan.
- **Détection** : coût linéaire en nombre de chemins (rattachement de chaque chemin à son composant par ses dossiers ancêtres), pour rester borné sur les instantanés de 100 000 fichiers.

Implémenté en T06 :
- **Exécuteur (`crates/runner`)**, appelé par la passerelle hôte. Le moteur Docker n'est jamais exposé à l'application ni aux conteneurs.
  - Options fixes de `docker run` : `--pull never`, `--read-only`, utilisateur `65534:65534`, `--cap-drop ALL`, `no-new-privileges`, `--ipc private`, `ulimit` core 0 et nofile.
  - Réseau `none`. Seules les étapes de préparation inscrites au registre ont `bridge`.
  - Limites : `--pids-limit`, `--memory` égal à `--memory-swap`, `--cpus`, tmpfs `/work` (taille demandée) et `/tmp` (64 Mio), toutes plafonnées par la passerelle.
  - Source : l'arbre de l'instantané est monté en lecture seule (`--mount ...,readonly`) puis copié dans `/work/repo` par un script d'amorce constant. La commande de l'étape lui est passée en paramètres positionnels, jamais interpolée.
- **Images** : seules les images épinglées par digest et autorisées par la passerelle sont utilisables. `runner_pull` les télécharge et inventorie les noms de leurs variables d'environnement, sans leurs valeurs.
- **Délai** : le conteneur est arrêté par le moteur (`docker kill`). `docker inspect` distingue fin normale, délai, mémoire dépassée (`OOMKilled`) et arrêt demandé. L'amorce reste le processus principal et, si le noyau a tué un processus pour dépassement (cgroup v2), attend une seconde avant de finir : sinon le cgroup peut disparaître avant que `containerd` ne lise l'événement, qui est alors perdu. En cgroup v1, cette perte reste possible : l'étape est alors rendue comme une fin en code 137, jamais comme un succès.
- **Nettoyage** : `docker rm -f` après chaque étape, quelle qu'en soit l'issue, puis vérification qu'aucun conteneur ne subsiste. `runner_kill` vise les étiquettes de la campagne. Au démarrage, la passerelle supprime les conteneurs `qmp.managed` résiduels.
- **Sorties** : 256 Kio par flux, expurgées (formats de jetons connus, clés PEM, affectations `*TOKEN*=`, identifiants dans les URL).
- **Passerelle** :
  - `runner_run` exécute une étape du registre figé sur l'instantané du SHA, validé pour ce dépôt.
  - Les connexions sont servies en parallèle (16 au plus) : un arrêt de campagne interrompt une étape en cours. Les opérations Git restent sérialisées.
  - Sans Docker joignable, seules les opérations Git sont servies.

Implémenté en T07 :
- **Composant** : `runner_run` désigne le dossier du composant (`ComponentRoot`, sans `..`). La passerelle vérifie que c'est un dossier de l'instantané. L'étape s'y exécute ; le chemin est passé par variable d'environnement, jamais interpolé.
- **Dépendances préparées** :
  - Production :
    - Une étape de préparation (réseau) installe les dépendances dans `/work/deps`, dans le tmpfs borné.
    - Elle écrit l'archive tar de ce dossier sur sa sortie standard.
    - La passerelle la range sous `<données>/deps/<campagne>/<sha>/<sha256(composant, image)>.tar` (dossiers 0700). L'image distingue les écosystèmes d'un même dossier (depuis T10). La taille est bornée par l'espace de travail plus 16 Mio.
    - Toute nouvelle préparation supprime d'abord l'archive existante. L'archive n'est conservée que si l'étape réussit. Une préparation refusée, en échec ou trop volumineuse ne laisse donc aucune archive : jamais l'environnement d'une préparation antérieure.
  - Consommation : les étapes suivantes reçoivent l'archive en lecture seule (`/deps.tar`) et le script d'amorce constant la restaure dans leur tmpfs. Une archive n'est jamais extraite sur l'hôte.
  - `runner_release` supprime les archives d'une campagne.
- **Adaptateur Python (`crates/adapters/src/python.rs`)** :
  - Image `python:3.13-slim` épinglée par digest ; la passerelle l'autorise d'office.
  - Outils figés par version et empreinte (`--require-hashes`, roues seulement) : pytest 9.2.0 et coverage 7.18.0 ; Bandit 1.9.4 et pip-audit 2.10.1. Leurs verrous sont dans `crates/adapters/python/`.
  - Le plan porte ces versions et le digest.
  - `python-prepare` (réseau) :
    - Installe `requirements.txt`, puis le projet (`pyproject.toml` ou `setup.py`, en mode éditable si possible).
    - Le code du dépôt pouvant s'exécuter à ce moment, tous ses processus sont ensuite tués (`kill -9 -1`). Les outils sont ensuite réinstallés dans des dossiers neufs, avec l'interpréteur de l'image en mode isolé (`-I`).
    - La liste des dépendances à auditer est lue dans les métadonnées installées. Un paquet installé depuis un dossier, une URL ou un VCS (le projet lui-même) n'est pas audité comme un paquet `PyPI`.
    - pytest et coverage sont ajoutés en fin de `sys.path` du projet : les versions du projet restent prioritaires.
  - `python-test` (hors réseau) : `coverage run --source=. -m pytest`, rapport JUnit et totaux de couverture.
    - Depuis T08, tous les processus restants sont arrêtés avant le résumé.
    - Le code du dépôt peut rouvrir le descripteur réservé (`/proc/1/fd/3`) et y ajouter des lignes : la sortie devient alors invalide (`not_run`). Il ne peut ni remplacer le résumé ni l'interrompre, car un résumé interrompu donne aussi un code non nul.
  - `python-bandit` (hors réseau) : `B101` (`assert`) est ignoré, les dossiers exclus de la détection aussi.
  - `python-audit` (réseau vers la base d'avis `PyPI`) : pip-audit sans résolution (`--no-deps --disable-pip`). Si l'installation du projet a échoué, l'inventaire est incomplet : l'audit est `not_run` (`dependencies_not_installed`), comme les tests.
- **Normalisation** :
  - Chaque étape d'outil écrit une ligne JSON de résumé sur un descripteur fermé pour les outils et le code du dépôt.
  - Ce résumé est produit par un script de la bibliothèque standard (`summarize.py`), exécuté par l'interpréteur de l'image.
  - `python::normalize` le valide strictement : champs inconnus refusés, comptes cohérents avec le code de sortie, textes bornés et neutralisés.
  - Le résultat est une `Observation` : outil, issue (`completed` ou `not_run` et sa raison), comptes de tests, couverture (mesure, sans seuil), constats (échec de test, problème de code, vulnérabilité ; 200 au plus, total conservé).
  - Toute issue anormale (délai, mémoire, arrêt, sortie tronquée ou inattendue, préparation absente, dépendances du projet non installées, aucun test) donne `not_run`, jamais un constat. Le moteur (T10) en déduit les statuts des contrôles.
- **Fixtures de qualification** (`tests/fixtures/qualification`) :
  - un projet aux anomalies connues : test en échec, `B602`, `urllib3` vulnérable ;
  - un projet dont l'installation échoue (tests et audit `not_run`) ;
  - un projet témoin sans constat.
  - Le test les qualifie sur Docker réel, en CI comprise.

Implémenté en T08 :
- **Adaptateur JS/TS (`crates/adapters/src/node.rs`)** :
  - Image `node:24-slim` épinglée par digest (Node 24.23.0, npm 11.21.3) ; la passerelle l'autorise d'office. Le plan porte les versions.
  - Couverture par c8 12.0.0, figé par son verrou (`crates/adapters/node`) : chaque paquet a une empreinte d'intégrité et vient du registre npm.
  - TypeScript : le script de test du projet s'en charge, avec son compilateur ou le retrait des types de Node 24.
  - `node-prepare` (réseau) :
    - `npm ci` si le composant a un `package-lock.json` ou un `npm-shrinkwrap.json`. Sinon `npm install`, statut `unlocked` : les versions ne sont pas figées.
    - Les scripts d'installation s'exécutent. Tous les processus sont ensuite tués, puis c8 est réinstallé dans un dossier neuf : `npm ci --ignore-scripts`, configuration utilisateur neutre, registre explicite, cache neuf.
    - Le verrou à auditer est copié depuis la source en lecture seule (`/src`), donc hors de portée des scripts d'installation. À défaut, c'est celui que `npm install` a produit.
    - Les `node_modules` sont déplacés dans `/work/deps` pour l'archive, puis remis en place par les étapes suivantes.
    - Les fichiers créés ou modifiés dans le composant par l'installation (scripts `prepare`, sorties de build) sont repérés par comparaison avec `/src`, archivés, puis remis en place avant les tests. Python fait de même (fichiers générés, extensions compilées). Les fichiers supprimés et les liens créés par l'installation ne sont pas suivis.
  - `node-test` (hors réseau) : `c8 npm test`, puis arrêt de tous les processus restants avant le résumé. Aucun rapport de test n'est commun aux frameworks : seul le code de sortie est interprété. Un échec donne un constat unique, non localisé, et les comptes de tests restent absents. Le script `test` par défaut de `npm init`, ou son absence, donne `not_run` (`no_tests`).
  - `node-audit` (réseau vers le registre npm) : `npm audit --package-lock-only` dans un dossier neutre, avec configuration neutre et registre explicite. Un avis produit un constat (identifiant GHSA, version installée lue dans le verrou). Une installation échouée donne `not_run` (`dependencies_not_installed`).
  - Résumé : `summarize.js`, avec les seuls modules intégrés, exécuté par le Node de l'image. La validation stricte est la même que pour Python : code de sortie cohérent avec les avis, champs inconnus refusés.
- **Fixtures de qualification** :
  - `node-anomalies` : test `node:test` en échec, `lodash` 4.17.15 vulnérable.
  - `node-hostile` : `postinstall` qui remplace c8 par un faux et vide le verrou ; test qui tente de falsifier le résumé.
  - `node-clean-ts` : témoin TypeScript sans dépendance.
  - `node-broken-deps` : version de dépendance inexistante.
  - `node-build-output` et `python-build-output` : fichier généré par l'installation et utilisé par les tests.

Implémenté en T09 :
- **Adaptateur Rust (`crates/adapters/src/rust.rs`)** :
  - Image `rust:1` épinglée par digest (Rust 1.100.1). La variante complète est retenue pour son compilateur C, `curl` et les en-têtes `OpenSSL` dont dépendent des crates courantes ; elle pèse environ 2,4 Go. La passerelle l'autorise d'office et le plan porte les versions.
  - La chaîne d'outils de l'image est imposée (`RUSTUP_TOOLCHAIN`) : un `rust-toolchain.toml` du dépôt ne déclenche aucun téléchargement et n'est pas respecté.
  - cargo-audit 0.23.0 : binaire publié par `RustSec`, vérifié par son empreinte SHA-256 avant extraction. Le compiler prendrait environ 4 minutes. Nouvelle source de téléchargement du plan : `rustsec_releases`, déclarée aussi pour `cargo test`, car la préparation commune télécharge toujours cargo-audit. Plateforme x86-64 seulement.
  - `rust-prepare` (réseau) :
    - Verrou de l'espace de travail trouvé par `cargo locate-project --workspace`. `cargo fetch --locked` s'il existe ; sinon il est généré, statut `unlocked` (versions non figées).
    - `cargo fetch` n'exécute aucun code du dépôt. Tous les processus sont tout de même tués avant le téléchargement de cargo-audit.
    - Le cache des crates (`CARGO_HOME` dans `/work/deps`) est archivé. Le verrou à auditer est copié depuis `/src` ; à défaut, c'est le verrou généré.
    - Les fichiers créés ou modifiés dans le dépôt (verrou généré, y compris à la racine d'un espace de travail parent) sont remis en place avant les tests.
  - `rust-test` (hors réseau) :
    - L'état de la préparation est lu avant d'exécuter le moindre code du dépôt (`build.rs`, macros procédurales, tests).
    - `cargo test --workspace --frozen --no-run`, puis, si la compilation réussit, `cargo test --workspace --frozen --no-fail-fast`. Tous les paquets de l'espace de travail sont testés, car la détection rattache les manifestes imbriqués au composant. Tous les processus sont ensuite tués avant le résumé.
    - Le résumé reprend les lignes `test result:` (sommées) et `test ... FAILED` (un constat par test). Une compilation en échec donne `not_run` (`build_failed`).
    - Un code de sortie en échec sans test nommé (binaire interrompu, rapport réécrit) reste un constat non localisé ; un succès annoncé avec des échecs est incohérent (`not_run`).
    - Pas de mesure de couverture en V1.
  - `rust-audit` (réseau vers la base `RustSec`) : cargo-audit dans un dossier neutre, avec un `CARGO_HOME` et une base neufs. Une configuration `.cargo/audit.toml` du dépôt (avis ignorés) n'est pas lue. Le rapport JSON de l'outil est validé côté Rust : code de sortie, indicateur et nombre d'avis cohérents.
  - Le conteneur Rust n'a ni Python ni Node. Chaque étape écrit donc une ligne d'en-tête JSON construite par le script, avec des valeurs numériques ou des mots fixes, puis le corps brut. `summary_with_body` lit ce format.
- **Fixtures de qualification** :
  - `rust-anomalies` : test en échec, `smallvec` 1.6.0 vulnérable (RUSTSEC-2021-0003).
  - `rust-hostile` : `build.rs` qui falsifie l'état de la préparation et détache un processus qui réécrit le rapport de libtest ; `.cargo/audit.toml` qui ignore l'avis.
  - `rust-clean` : témoin sans verrou, avec un `rust-toolchain.toml` absent de l'image.
  - `rust-workspace` : paquet racine qui passe, membre dont le test échoue.
  - `rust-broken-deps` : version de dépendance inexistante. `rust-build-error` : code qui ne compile pas.

Ajouté après la V1 :
- **Recherche de secrets (`crates/adapters/src/secrets.rs`)** : gitleaks 8.30.1, image officielle épinglée par le digest de son index (`zricethezav/gitleaks@sha256:c00b6bd0…`), ajoutée aux images autorisées de la passerelle.
  - Prévue avec l'axe sécurité, indépendamment des langages : un contrôle sur `.` (tout le dépôt), ou un par composant choisi si le périmètre en désigne. Son image figure au plan, sans langage.
  - `secrets-gitleaks` (hors réseau, sans préparation) : `gitleaks dir .` dans la copie jetable du composant, puis `gitleaks git` sur l'historique du commit qualifié.
  - Historique : la passerelle prépare un dépôt nu à elle, par `git fetch --stdin` depuis le miroir ou le dépôt local, avec les durcissements des autres commandes Git (`protocol.allow=never` sauf `file`, `GIT_NO_LAZY_FETCH`, sans modèles donc sans crochets). Il reçoit le SHA qualifié (`refs/qmp/qualified`, pointé par `HEAD`) et toutes les branches, branches distantes et étiquettes du dépôt source, listées puis récupérées exactement (`<objet>:<ref>`), sans course entre la liste et la récupération. Son nom de cache (`history/<sha>-<empreinte>.git`) dépend du SHA et de cette liste : une branche qui avance donne un nouvel historique. Un commit qu'aucune ref n'atteint n'y entre pas ; le nombre de refs est borné comme celui des fichiers, sa taille est bornée par celle de l'instantané ; il est scellé en lecture seule (fichiers 0444, dossiers 0555) et monté en lecture seule sur `/history`, pour la seule étape qui le demande (`Step::history`). Le dépôt source n'est que lu.
  - Dans le conteneur, `GIT_DIR=/history` et une arborescence de travail vide hors de la copie : le `.gitattributes` du dépôt (`-diff`) ne peut pas masquer de différences (`--text` en plus). `diff.relative` limite l'historique au composant et rend des chemins relatifs à lui, sans passer son chemin par `--log-opts`, que gitleaks découpe aux espaces.
  - Dépôt source superficiel : l'historique l'est aussi ; l'en-tête l'indique (`history: shallow`) et le résultat porte la limite `secret_history_shallow`.
  - Le dépôt ne règle pas son analyse :
    - les règles par défaut de la version figée sont imposées par `--config` ;
    - le `.gitleaksignore` à la racine analysée, lu par gitleaks quel que soit `--gitleaks-ignore-path`, est retiré de la copie ;
    - les commentaires `gitleaks:allow` sont ignorés.
  - Un gabarit de rapport n'écrit que `[chemin, ligne, règle, commit]` (commit vide pour un fichier du commit qualifié) ; les constats de l'arbre puis ceux de l'historique, chacun trié, sont bornés à 200 après un en-tête portant le total et l'étendue de l'historique. Ni la valeur, ni la ligne qui la porte, ni l'empreinte gitleaks (dérivée du secret) ne sortent du conteneur. Les journaux de l'outil sont expurgés (`--redact`) et réduits aux avertissements.
  - Le constat `secret` du contrat n'a pas de champ pour une valeur : le schéma refuse tout champ en plus. Son `commit`, facultatif, désigne le commit de l'historique qui a ajouté la ligne.
  - Portée : les fichiers du commit qualifié, puis `gitleaks git --all` sur l'historique : tous les commits atteints par une branche, une branche distante, une étiquette ou le commit qualifié. Un objet qu'aucun commit n'atteint (étiquette posée sur un fichier) n'est pas analysé. La limite `secret_history_not_scanned` n'est plus produite que pour une observation sans historique lu.

Implémenté en T10 :
- **Déroulé (`crates/engine/src/execution.rs`)** : le moteur exécute le plan approuvé, par la passerelle.
  - Ordre par risque : tests fonctionnels, audits de dépendances et recherche de secrets, Bandit, puis les autres. Viennent ensuite la seconde exécution des tests en échec (confirmation), puis la répétition pour la robustesse. Un budget épuisé sacrifie donc d'abord les contrôles les moins prioritaires.
  - Chaque étape est un checkpoint, propre au composant, à l'image et au rang d'exécution. Sa preuve est un artefact JSON : le rapport complet de la passerelle, ou le code de son refus.
  - Reprise : une étape terminée dont la preuve est intacte n'est pas rejouée ; l'observation est recalculée depuis la preuve.
  - Budget de temps fini : la durée des étapes déjà enregistrées compte à la reprise. Le délai de chaque étape est borné par le temps restant ; sous 10 s, plus rien n'est lancé.
  - Passerelle ou Docker injoignable, ou passerelle saturée : campagne en pause, à reprendre. Tout autre refus est enregistré et laisse les contrôles non vérifiés.
  - Un plan courant qui élargit l'approbation n'est jamais exécuté.
- **Verdicts (`verdict.rs`)** : chaque statut porte une raison codée, une justification et ses preuves.
  - Fonctionnel : `non_conforme` seulement si un échec est reproduit par une seconde exécution identique. Des résultats différents donnent `non_verifie` (`unstable_results`).
  - Sécurité : un avis publié sur une version installée donne `non_conforme`, sans évaluer son exploitabilité. Un signalement de Bandit seul reste `non_verifie`, à examiner. Un secret potentiel est une anomalie à risque élevé, non confirmée : le contrôle reste `non_verifie` tant qu'une personne ne l'a pas écarté.
  - Robustesse : des résultats différents sur deux exécutions donnent `non_conforme` ; des résultats identiques ne prouvent que la répétabilité (`non_verifie`).
  - Performances : durée, temps processeur et pic mémoire (cgroup du conteneur), sans verdict faute de seuil validé.
  - Un outil sans rapport exploitable ne donne jamais `conforme`.
  - Les anomalies, les contrôles et les exigences sont triés par risque décroissant. Les limites sont publiées avec le résultat.
- **Traçabilité (`requirements.rs`)** : règle déterministe, sans interprétation du texte.
  - Une exigence est une ligne d'un document `specification` qui commence par un identifiant (`F01 : ...`, `| REQ-12 | ...`). 500 au plus ; le surplus et les doublons sont signalés.
  - Un test est lié si son nom porte l'identifiant (`test_f01_...`). Une exigence est `conforme` si tous ses tests liés réussissent et qu'aucun échec n'a pu être masqué.
  - Une exigence inférée et non validée reste `non_verifie`, même si ses tests réussissent.
  - `npm test` ne nomme pas ses tests : aucun lien possible, limite signalée.
- **Résultat** : un artefact JSON (`campaign-result.json`), référencé par la table `campaign_results` (migration 0004) et supprimé par la purge. Il est enregistré dans la transaction qui termine la campagne. Les entités REQUIREMENT, CONTROL, TRACE et RESULT du modèle sont dans cet artefact, pas dans des tables.
- **API** : l'approbation et la reprise lancent la campagne en arrière-plan, une seule exécution à la fois par campagne.
  - `cancel` n'est possible que depuis `running`. Il arrête le conteneur en cours (ordre répété jusqu'à la fin de l'exécution), puis supprime les dépendances préparées.
  - `results` répond 409 (`invalid_state`) tant qu'il n'y a pas de résultat.
  - Au démarrage, le processus serveur devra appeler `Storage::pause_interrupted` : une campagne interrompue repasse en pause. Ce binaire n'existe pas encore.

Implémenté en T11 :
- **Décision D1 non confirmée** (2026-12-18) : l'usage automatisé de Claude Code et Codex par abonnement n'est pas confirmé conforme. La passerelle refuse `ai_invoke` (`unsupported`) et aucune CLI IA n'est lancée. Ces fournisseurs, s'ils figurent au plan, sont signalés `not_supported`.
- **Rôle de l'IA** : avis consultatif sur les contrôles qui portent des anomalies, publié à part (`ai` du résultat) avec la limite `ai_advisory_only`. Il ne modifie jamais un statut, une raison ni une anomalie.
- **Fournisseurs (`crates/ai`)** : seuls ceux du plan approuvé, dans l'ordre Claude Code, Codex, Ollama (cloud d'abord, local en repli).
  - Ollama : client HTTP/1.1 minimal, adresse de boucle locale obligatoire, sortie structurée par schéma, température 0.
  - Le modèle est identifié par son nom et son empreinte (`/api/tags`).
  - Configuration : `ApiConfig::ollama` (adresse et modèle).
- **Prompt** : instructions fixes, puis les anomalies du contrôle en JSON, signalées comme données non fiables. Aucun fichier du dépôt n'est transmis.
- **Réponse** : objet `opinion`, `rationale`, `next_check`, validé strictement (champs inconnus refusés, textes bornés et neutralisés). Une réponse invalide est enregistrée et un autre fournisseur est essayé.
- **Quotas et repli** : un fournisseur épuisé, injoignable, non configuré ou non pris en charge est écarté pour la campagne, et le suivant prend le relais. Les contrôles restés sans avis sont listés `unreviewed`, avec la limite `ai_suspended`.
  - Échec passager (`quota_exhausted`, `unavailable`) : rien n'est publié et la campagne passe en pause. La reprise relit les étapes déterministes et les avis déjà rendus depuis leurs checkpoints ; seuls les avis manquants sont redemandés. Pour conclure sans ce fournisseur : réviser le plan en pause pour le retirer (restriction, sans nouvelle permission), puis approuver et reprendre.
  - Échec durable (`not_configured`, `not_supported`) ou limite atteinte (contrôles au-delà de 12, appels ou temps épuisés) : le résultat déterministe est publié sans ces avis, une reprise n'y changerait rien.
- **Découverte des modèles** : seulement s'il y a des contrôles à examiner et du temps restant, bornée à 10 secondes et au temps restant.
- **Confrontation ciblée** : un contrôle à risque élevé, ou une anomalie jugée fausse, est soumis à un second fournisseur. Une divergence est signalée (`divergent`).
- **Reprise et preuves** : chaque appel est un checkpoint. Sa preuve est l'enregistrement : prompt envoyé, modèle et réponse. Une reprise ne refait pas un appel terminé.
- **Cache** (migration 0005, `ai_cache`) : la clé est le SHA-256 de la version du prompt, du fournisseur, du modèle exact et du prompt, qui porte le SHA du dépôt et le contexte.
  - Le cache est partagé entre campagnes. Un artefact absent ou altéré est un défaut de cache.
  - Une entrée disparaît avec la purge de la campagne qui l'a produite.
- **Budgets** : 12 contrôles examinés et 24 appels par campagne, 3 minutes par appel. Le temps des appels entre dans le budget du plan ; s'il est épuisé, les appels cessent.

Implémenté en T12, partie 1 (tests complémentaires indépendants) :
- **Décisions du propriétaire** (2026-12-18) : les tests complémentaires sont soumis par l'API (skill ou session de l'utilisateur), jamais générés par l'outil ; la correction (partie 2) sera un patch requalifié, sans écriture dans le dépôt. Pas de mutation ciblée.
- **Lot** (`POST /v1/campaigns/{id}/supplements`, `crates/engine/src/supplements.rs`) : fichiers de test nouveaux pour un composant et l'outil `pytest`, en attente d'approbation ou en pause.
  - Validé contre le plan (contrôle fonctionnel prévu) et le manifeste de l'instantané : jamais un fichier existant, ni sous un fichier, ni à la place d'un dossier ; dans le composant ; extension `.py` ; 20 fichiers et 40 Kio au plus.
  - Conservé en artefact de la campagne (JSON canonique) ; le plan porte son empreinte et ses chemins (`supplements`). Tout lot nouveau ou modifié élargit le plan (permission `supplements`) ; un retrait est une restriction. Une révision du plan conserve les lots dont le contrôle fonctionnel reste prévu.
- **Exécution** : après les outils du plan, l'outil de test est relancé avec le lot (`RunnerRun.overlay`), checkpoint distinct ; un échec du lot est confirmé par une seconde exécution.
  - La passerelle revalide le lot contre l'instantané, l'écrit sous `<données>/overlays/<uuid>` (lisible par l'utilisateur du conteneur) et le supprime après l'étape. Le dossier est monté en lecture seule sur `/overlay` et copié sur `/work/repo` après la source : l'instantané et le dépôt ne changent jamais.
- **Verdict** (`verdict/supplement.rs`) : contrôle `S<n>` à part. Seuls les tests des fichiers du lot sont jugés : pytest nomme un test `module::test`, et le module est le chemin du fichier relatif au composant (`tests/test_x.py` donne `tests.test_x`). Les comptes sont des différences avec l'exécution sans le lot. Sans exécution de référence, si l'analyse est partielle, ou si le lot fait échouer un test existant qui réussissait sans lui : `non_verifie` (`partial_analysis`), et cet échec n'est pas imputé au lot. Aucun test ajouté collecté : `no_supplementary_test` ; tests ajoutés tous ignorés : `tool_not_run` (`no_tests`). Les tests ajoutés nommés par un identifiant d'exigence sont tracés vers elle. Limite `supplementary_tests_not_integrated`.
- **Limites** : `cargo test` refusé (sa sortie ne dit pas de quel fichier vient un test) et `npm test` refusé (tests non nommés) ; un test ajouté hors du dossier racine de pytest n'est pas reconnu ; la suite entière est relancée avec le lot.

Implémenté en T12, partie 2 (patch candidat requalifié) :
- **Soumission** (`POST /v1/campaigns/{id}/requalifications`, `crates/engine/src/patches.rs`) : sur une campagne `completed`, des fichiers complets à remplacer ou à ajouter. Une nouvelle campagne est créée au même SHA avec le plan approuvé d'origine, ses lots de tests et le patch ; elle attend l'approbation (permission `patch`). Une requalification ne se requalifie pas : le patch complet est soumis à nouveau sur la campagne d'origine.
  - Refusés (422) : fichier de test ou `conftest.py`, contenu inchangé, doublon, conflit avec l'arborescence ou un lot, plus de 20 fichiers, plus de 40 Kio avec le plus grand lot.
  - Le patch est un artefact de la campagne (JSON canonique) ; le plan porte son empreinte, ses chemins et l'empreinte d'origine de chaque fichier. Une révision du plan conserve le patch.
- **Exécution** : `RunnerRun.patch` est posé avant chaque étape, préparation comprise, par le même mécanisme que les lots. La passerelle le revalide contre l'instantané ; seul un fichier ordinaire peut être remplacé. Ni le dépôt ni l'instantané ne changent : aucune branche, aucun push, aucune PR.
- **Comparaison** (`CampaignResult.comparison`) avec le résultat d'origine, calculée sans IA. Issue, par priorité :
  - `weakens` : moins de tests exécutés ou plus de tests ignorés dans un contrôle ;
  - `unverified` : comptes de tests absents, échecs au-delà de la liste nommée (200), contrôle ou exigence qui n'est plus jugé (plan réduit), analyse devenue absente ou partielle (`not_analysed`), ou non-conformité devenue non vérifiée ;
  - `regresses` : statut dégradé, nouvel échec de test, ou plus d'anomalies dans un contrôle hors tests ;
  - `improves` : amélioration sans rien de ce qui précède ; `no_change` sinon.
- **Export** (`GET /v1/campaigns/{id}/patch`) : seulement si l'issue est `improves` (409 sinon, 404 sans patch). L'utilisateur applique lui-même les fichiers, après avoir vérifié `base_sha256`.
- **Limites** : pas de suppression de fichier, texte UTF-8 seulement ; un affaiblissement qui garde le même nombre de tests (assertion modifiée dans un fichier Rust qui mêle code et tests, configuration qui écarte un test et en collecte un autre) n'est pas détecté ; une non-conformité remplacée par une autre à nombre égal hors tests n'est pas signalée ; `npm test` ne compte pas ses tests, donc une campagne où il s'exécute est toujours `unverified` et son patch n'est jamais exporté. `improves` ne prouve pas que le patch est correct : relecture humaine nécessaire. Si le résultat d'origine a été purgé, pas de comparaison (limite `base_result_unavailable`) ni d'export.

Implémenté en T13, partie 1 (serveur local et CLI) :
- **Serveur** `qmp-server` (`crates/api/src/main.rs`) : sert l'API sur la boucle locale uniquement, toute autre adresse est refusée. Aucun privilège Git ou Docker : il parle à `qmp-gateway` par son socket Unix. Au démarrage, une campagne interrompue passe en pause ; le verrou du dossier de données exclut une seconde instance. La passerelle n'exécute qu'une étape à la fois par campagne : à la reprise, une étape restée active après un arrêt brutal est arrêtée, et sa fin attendue, avant la nouvelle (`crates/gateway/src/runs.rs`).
- **Jeton** : créé au premier démarrage dans `<données>/api-token` (0600, 244 bits aléatoires), conservé ensuite, jamais affiché. Serveur et CLI refusent un fichier lisible par d'autres utilisateurs.
- **Listes** : `GET /v1/projects` et `GET /v1/campaigns`, 200 éléments au plus, du plus récent au plus ancien ; `truncated` signale une liste incomplète.
- **CLI** `qmp` : `register`, `projects`, `start`, `campaigns`, `status [--wait]`, `approve`, `resume`, `cancel`, `results`. Client HTTP de la boucle locale, sans logique métier. `start` affiche le plan complet et rien ne s'exécute avant `approve <campagne> <empreinte>`. `--json` donne la réponse complète.
- **Textes non fiables** : caractères de contrôle et de direction remplacés à l'affichage et échappés en JSON ; un dépôt ne peut pas piloter le terminal.
- **Limites** : documents, lots de tests et patchs passent par l'API (skill), pas par la CLI ; en conteneur (T15), le serveur partage le réseau de l'hôte et garde ainsi l'écoute sur la boucle locale.

Implémenté en T13, partie 2 (dashboard local) :
- **Pages** (`frontend/`, `crates/api/src/dashboard.rs`) : HTML, CSS et modules JS natifs, sans framework ni étape de construction (décision D4 de T01), embarqués dans `qmp-server`. Publiques mais sans donnée : tout vient de l'API, avec le jeton saisi par l'utilisateur et gardé dans `sessionStorage`. Seules origines navigateur admises : l'adresse du serveur et `localhost` sur le même port.
- **Textes non fiables** : DOM construit uniquement avec des nœuds texte, caractères de contrôle et de direction remplacés. La politique de contenu interdit script et style en ligne, ressource distante, encadrement par une autre page et injection de HTML (Trusted Types, là où le navigateur les prend en charge).
- **Parcours** : projets, nouvelle campagne (axes, composants, budget, avis Ollama), plan complet, approbation de l'empreinte affichée, reprise, annulation confirmée, résultats, preuves, comparaison et patch vérifié. Actualisation toutes les 3 s tant que la campagne peut évoluer, sans redessiner une page inchangée.
- **Progression** : un bloc par étape réellement enregistrée ; aucun pourcentage, le total n'est pas connu d'avance.
- **Étapes et preuves** : `GET /v1/campaigns/{id}/steps` et `GET /v1/campaigns/{id}/artifacts/{sha256}`. Une empreinte qui n'appartient pas à la campagne répond 404.
- **Identité** : tokens de Forge-my-Project, accent bleu clair, thèmes clair et sombre selon le système, JetBrains Mono embarquée (OFL, `frontend/fonts/OFL.txt`).
- **Limites** : révision du plan, documents, lots de tests et soumission de patchs passent par l'API ; parcours testé dans Chromium seulement.

Implémenté en T14, partie 1 (export et purge) :
- **Archive** (`crates/report`, fonction pure) : `report.html`, `report.json`, `plan.json` (configuration et versions), `steps.json`, `evidence/`, `tests/` (lots ajoutés), `patch/` (seulement s'il est jugé `improves`), `SHA256SUMS` et `manifest.json`. Le chemin local du dépôt n'y figure pas.
- **ZIP canonique** : sans compression, sans date, ordre fixe. La même campagne donne toujours les mêmes octets, ce qui permet au serveur de reconnaître l'archive par sa seule empreinte. La vérification reconstruit l'archive et compare chaque octet, puis chaque fichier au manifeste : données ajoutées, doublons, chemins dangereux et compression piégée sont refusés. Rien n'est extrait.
- **Expurgation** : tous les textes repassent par l'expurgation des secrets reconnus (`crates/domain/src/redact.rs`), y compris avis IA, documents cités et tests ajoutés ; un fichier dont le chemin porte un secret est renommé par son rang sous `…-chemins-expurges/`. Le manifeste signale chaque fichier modifié (`redacted`).
- **Rapport HTML** : hors ligne, sans script ni ressource externe ; tout texte est échappé.
- **Export** : `GET /v1/campaigns/{id}/export` ne change rien. `POST` sur la même adresse l'enregistre, si l'empreinte présentée est celle que le serveur recalcule (`completed` -> `exported`). `qmp export` relit le fichier écrit avant de l'envoyer ; le dashboard calcule l'empreinte des octets reçus.
- **Purge** : `DELETE /v1/campaigns/{id}` exige l'empreinte de l'archive ; la CLI et le dashboard la calculent sur le fichier que l'utilisateur présente. Suppression définitive des lignes et fichiers que rien d'autre n'utilise ; résumé gardé seulement sur demande.
- **Limites** : 256 Mio au plus ; une nouvelle version de l'application peut produire une archive différente, il faut alors réexporter avant de purger ; l'expurgation ne connaît que les formats de secrets reconnus et peut masquer un texte anodin ; le projet, ses documents et l'instantané du dépôt gardé par la passerelle ne sont pas supprimés par la purge d'une campagne.

Implémenté en T14, partie 2 (formats et signature) :
- **Un seul vocabulaire** : HTML, PDF, JUnit et SARIF tirent leurs textes français de `crates/report/src/text.rs` ; tous passent par l'expurgation.
- **PDF** (`report.pdf`) : écrit sans dépendance, texte paginé, sans script, lien ni pièce jointe. Les polices standard ne couvrent que l'alphabet latin occidental : un autre caractère devient `?`, et le document renvoie alors au rapport HTML. Il n'est pas balisé pour les lecteurs d'écran : le HTML reste la version accessible.
- **JUnit XML** (`junit.xml`) : un cas par contrôle et par exigence. `non_conforme` est un échec ; `non_verifie` et `non_applicable` sont ignorés avec leur raison, jamais réussis. Un outil d'intégration continue qui ne regarde que les échecs ne voit donc pas les contrôles non vérifiés.
- **SARIF 2.1.0** (`report.sarif`) : une exécution par contrôle compatible (Bandit, pip-audit, npm audit, cargo audit). Chemins relatifs au dépôt ; une vulnérabilité est placée sur le fichier de verrou, sinon le manifeste, sans ligne. Un outil qui n'a pas tourné a `executionSuccessful: false` : zéro constat n'y vaut pas succès.
- **Signature** (décision du propriétaire du 2026-12-21) : clé Ed25519 locale, créée au premier usage dans le dossier de données (`signing-key.pem`, PKCS#8, 0600). `manifest.sig` signe les octets de `manifest.json`, qui couvre tous les autres fichiers. `GET /v1/signing-key`, `qmp public-key` et le dashboard donnent la clé publique, à transmettre par un autre canal que l'archive. `qmp verify --public-key` exige cette signature ; `openssl` (3.0 au moins) suffit aussi.
- **Vie de la clé** : jamais remplacée ni réparée par l'application ; une clé illisible ou accessible à d'autres bloque l'export. Pour en changer, déplacer le fichier : la suivante est créée au prochain usage. Les archives déjà remises restent vérifiables avec l'ancienne clé publique ; une campagne non purgée doit être réexportée avant sa purge, car la signature fait partie de l'archive.
- **Limites** : la signature prouve la possession de la clé, pas une identité civile ni une date ; ni révocation, ni horodatage, ni phrase de passe. Quiconque lit le dossier de données peut signer. Une archive produite avant cette partie reste vérifiable, comme archive non signée.

**Diagnostics** : `qmp-server` et `qmp-gateway` écrivent sur leur sortie d'erreur, jamais dans un fichier. L'API répond « erreur interne » sans détail ; la cause et l'endroit du code sont dans ce journal. Chaque message tient sur une ligne, sans caractère de contrôle ni secret reconnu. Une sortie fermée n'arrête aucun des deux.

**Installation (T15)** : `qmp-server` dans un conteneur (`deploy/Dockerfile`, `deploy/compose.yaml`), images de base épinglées par digest. Il tourne avec l'identité de l'utilisateur, racine en lecture seule, sans capacité, sur le réseau de l'hôte et sans port publié. Un seul montage : le dossier de données, qui contient aussi le socket de la passerelle. `SIGTERM` l'arrête proprement. `qmp-gateway` et `qmp` restent sur l'hôte ; la passerelle tourne en service systemd utilisateur (`deploy/qmp-gateway.service`). Voir INSTALL.md.

## Contrats REST proposés
POST et GET /v1/projects ; POST /v1/projects/{id}/documents ; POST et GET /v1/campaigns ; GET /v1/campaigns/{id} ; POST /v1/campaigns/{id}/plan (T05) ; POST /v1/campaigns/{id}/approve ; POST /v1/campaigns/{id}/resume ; POST /v1/campaigns/{id}/cancel ; GET /v1/campaigns/{id}/results (T10) ; POST /v1/campaigns/{id}/supplements, POST /v1/campaigns/{id}/requalifications et GET /v1/campaigns/{id}/patch (T12) ; GET /v1/campaigns/{id}/steps et GET /v1/campaigns/{id}/artifacts/{sha256} (T13) ; GET et POST /v1/campaigns/{id}/export, DELETE /v1/campaigns/{id}, GET /v1/signing-key (T14). JSON Schema versionné, authentification locale, limites de taille, idempotence pour ingestion et lancement. Les contrats exacts sont à valider dans T02.

## Adaptateurs
Interface detect/plan/run/normalize. Python : pytest/coverage, pip-audit, Bandit ; JS/TS : scripts de test existants, couverture native, audit dépendances ; Rust : cargo test, cargo audit, couverture compatible. Outils candidats, pas de versions ni disponibilité garanties. Réutiliser les outils existants, tests de mutation et benchmarks ciblés selon support. Pas de commande issue de l'IA exécutée sans validation structurée.
