# T01 - Faisabilité

Date : 2026-12-02. Poste de développement Linux (noyau 6.8), Docker 29.9.3 rootful, cgroup v2, AppArmor et seccomp actifs. Toutes les preuves ci-dessous ont été exécutées sur ce poste ; ce qui n'a pas été exécuté est marqué **non vérifié**.

Conclusion : les quatre volets sont faisables sans API facturée à l'usage. Décisions D1-D8 validées par le propriétaire le 2026-12-02 (section 6).

## 1. CLI IA par abonnement

| Élément | Claude Code 2.1.251 | Codex CLI 0.167.0 |
|---|---|---|
| Authentification constatée | `claude auth status` : `authMethod: claude.ai` | `codex login status` : « Logged in using ChatGPT » |
| Mode non interactif | `claude -p` | `codex exec` |
| Sortie structurée | `--output-format json --json-schema '<schéma>'`, champ `structured_output` | `--output-schema fichier.json -o sortie.json` |
| Sans outils / lecture seule | `--tools ""` | `-s read-only` |
| Sans historique persistant | `--no-session-persistence` | `--ephemeral` |
| Démonstration | `{"verdict":"ok","reason":"demo T01"}`, 4,6 s, `is_error: false` | `{"verdict":"ok","reason":"demo T01"}` |

Constats :
- Variables `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `OPENAI_API_KEY`, `CODEX_API_KEY`, `CLAUDE_CODE_USE_BEDROCK` et `CLAUDE_CODE_USE_VERTEX` absentes. Leur présence basculerait vers une facturation à l'usage : la passerelle doit lancer les CLI dans un environnement **expurgé** (allowlist) et refuser de démarrer si l'une d'elles est définie.
- `total_cost_usd` (0,044 dans la démonstration) est une estimation calculée par la CLI, pas une facture : en authentification claude.ai, la consommation est imputée au quota de l'abonnement. Ne pas l'utiliser comme montant facturé ; l'enregistrer comme indicateur de consommation.
- `codex exec` attend l'entrée standard si elle reste ouverte (blocage observé jusqu'au délai de 180 s). Toujours fermer stdin (`</dev/null`) et imposer un délai.
- Quota épuisé, messages d'erreur et codes de sortie associés : **non vérifié** (impossible à provoquer sans consommer le quota). À simuler dans T11 avec un faux fournisseur.
- Conformité de l'usage automatisé des CLI aux conditions d'abonnement : **non vérifié** par l'agent ; à confirmer par le propriétaire (décision D1).
- Ollama : absent du poste. Reste optionnel ; **non vérifié**.

## 2. Runner Docker

Script reproductible : [`scripts/t01-isolation-check.sh`](../scripts/t01-isolation-check.sh), image locale `python@sha256:6d43704baacd1bfbe7c295d7f13079d5d8104ed33568873133f8fc69980419df`. Image par défaut épinglée par digest, `--pull=never` (aucun téléchargement implicite ; image absente = code 2). Chaque refus est prouvé par son code de sortie exact et son message ; les codes 124-127 (erreur Docker, délai, commande introuvable) sont des FAIL. Le délai exige un conteneur réellement démarré (`docker inspect`). Résultat : 9/9 PASS. Contre-épreuve : un faux `docker` renvoyant 125 donne 9/9 FAIL.

Options : `--network none --read-only --tmpfs /work,/tmp (taille bornée) --user 65534:65534 --cap-drop ALL --security-opt no-new-privileges --pids-limit 64 --memory 256m --memory-swap 256m --cpus 1`, source montée `:ro`.

| Contrôle | Résultat observé |
|---|---|
| Exécution nominale depuis une copie | `hello`, rc 0 |
| Accès réseau | `Network unreachable`, rc 1 |
| Écriture dans la source | `Read-only file system` |
| Écriture dans le système de fichiers racine | `Read-only file system` |
| Utilisateur | uid 65534 (non-root) |
| Capabilities effectives | `CapEff: 0000000000000000` |
| Fork bomb bornée (200 processus, limite 64) | `can't fork`, rc 2 |
| Allocation de 512 Mio (limite 256 Mio) | tué, rc 137 (cause OOM non inspectée : le conteneur est supprimé par `--rm`) |
| Délai | `docker kill` puis suppression, aucun conteneur restant |

Contre-épreuve : sans durcissement, les contrôles `root` et `caps` détectent bien un conteneur root avec des capabilities.

Constats et exigences pour T06 :
- Docker est **rootful** et l'utilisateur appartient au groupe `docker` : l'accès au socket équivaut à un accès root sur l'hôte. Le socket ne doit être monté dans aucun conteneur, y compris celui de l'application.
- Tuer le client `docker run` ne suffit pas comme délai : le runner doit nommer chaque conteneur et l'arrêter par le moteur (`kill`, puis `rm -f`), puis vérifier qu'il n'en reste aucun.
- Les variables `ENV` des images sont héritées (ex. `GPG_KEY`, empreinte publique de l'image Python officielle, sans caractère secret). Le runner doit inventorier l'environnement de chaque image autorisée.
- Disque : borné ici par la racine en lecture seule et par la taille des tmpfs. `--storage-opt size` (quota overlay2 sur xfs) : **non vérifié**.
- Pas de runtime renforcé (gVisor, Kata) ni de Docker rootless sur ce poste : conformément à SECURITY.md, le code hostile à haut risque reste hors périmètre.

## 3. Git

| Opération | Commande vérifiée | Résultat |
|---|---|---|
| Identifiant numérique | `gh api repos/{owner}/{repo} --jq .id` | `1478985931` |
| Résolution ref → SHA | `git ls-remote origin refs/heads/main` | `460bbbb8…0383` |
| Clone partiel | `git clone --no-checkout --filter=blob:none` | OK |
| Instantané figé | `git archive <SHA>` | arborescence sans `.git` ni hooks |

Les identifiants restent sur l'hôte : agent SSH, et `gh` (`~/.config/gh/hosts.yml`) comme assistant d'identification Git. Rien n'est lu ni copié. `gh` 2.4.0 est ancien mais suffisant ; à épingler ou remplacer par des appels HTTP authentifiés côté hôte dans T04. Dépôt local : `git archive` s'applique de la même façon.

## 4. Passerelle hôte (proposition)

Problème : Git authentifié, CLI IA et lancement Docker exigent des privilèges hôte. Les placer dans le conteneur de l'application annulerait l'isolation.

Proposition : un binaire Rust minimal `qmp-gateway` (crate du workspace) lancé par l'utilisateur sur l'hôte. Il écoute sur un socket Unix en mode 0600, monté dans le conteneur de l'application. Le protocole est fait de messages JSON versionnés et validés par schéma ; aucun champ ne contient de commande.

| Opération typée | Garde-fous |
|---|---|
| `git.resolve {repo, ref}` | regex owner/repo, ref validée, sortie = SHA 40 hex |
| `git.snapshot {repo, sha}` | SHA exact, destination sous la racine des artefacts, `git archive`, rejet des symlinks et chemins absolus |
| `runner.start {campaign, image_digest, limits, step}` | image dans l'allowlist par digest, limites plafonnées, options de durcissement fixées par la passerelle |
| `runner.kill {campaign}` / `runner.cleanup` | seulement les conteneurs étiquetés par la passerelle |
| `ai.invoke {provider, prompt_ref, schema}` | environnement expurgé, stdin fermé, délai, outils désactivés ou lecture seule, consentement de campagne vérifié |

Argv construit par le code (`Command::new` + arguments, jamais `sh -c`) ; journal d'audit sans contenu sensible ; refus par défaut.

### Modèle de menace

| Menace | Vecteur | Mesure |
|---|---|---|
| Évasion vers l'hôte via la passerelle | application compromise (dépôt ou IA malveillants) | opérations fermées, aucune commande libre, chemins canonicalisés sous une racine |
| Élévation via Docker | socket monté, options laxistes | socket jamais monté, options de durcissement non paramétrables |
| Fuite d'identifiants | env, montages, logs | identifiants restent dans le processus hôte, env expurgé, rien dans SQLite ni dans les logs |
| Facturation à l'usage | clé API présente dans l'environnement | refus de démarrage si une variable de clé est définie |
| Injection de prompt | docs ou code du dépôt | sortie IA validée par schéma, jamais exécutée telle quelle |
| Épuisement des ressources | dépôt testé | limites cgroup, délai, nettoyage vérifié |
| Accès local non autorisé | autre utilisateur du poste | socket 0600, API liée à 127.0.0.1 avec jeton local |

Risque résiduel : la passerelle concentre les privilèges ; c'est le composant à relire en priorité. Alternative plus simple : application native sur l'hôte, sans conteneur applicatif, avec les mêmes opérations typées en interne. Le conteneur applicatif apporte peu si la passerelle porte déjà tous les privilèges, mais la spécification demande un déploiement Docker (décision D3).

## 5. Audit du frontend Forge-my-Project

Forge (commit `6172562`) : HTML, CSS et JavaScript natifs, sans framework ni étape de build, servis par un serveur local. Design system en variables CSS (`docs/design-system/tokens.css`), thèmes clair et sombre, contrastes documentés, statuts PASS/FAIL/NON VÉRIFIÉ combinant libellé, symbole et couleur. Le prototype « terminal » (`prototypes/terminal-retro.css`, non livré) fixe des angles droits, le monospace partout et une invite `$` avec curseur.

Branding de Qualif (PR #2, brouillon) : parchemin `#F5F0E8` et encre `#292726` de Forge, bleu clair `#38A9D6` à la place du cuivre, police mono Liberation.

Teintes dérivées du bleu (même teinte et même saturation, luminosité seule ajustée), contraste minimal sur les cinq surfaces claires de Forge :

| Rôle | Valeur | Contraste |
|---|---|---|
| Remplissage (`--accent-fill`, logo) | `#38A9D6` | texte encre 5,53:1 ; sur parchemin 2,37:1 (donc ni texte ni indicateur fin) |
| Texte et liens (`--accent-default`) | `#1D6D8D` | ≥ 4,76:1 |
| Survol | `#1A627F` | ≥ 5,57:1 |
| Indicateur fin | `#2589B1` | ≥ 3,26:1 |

Recommandation : même pile que Forge, sans framework. Pages statiques servies par Axum, tokens de Forge copiés puis surchargés (accent bleu, `--radius-*: 0`, monospace partout). Le thème sombre est à dériver dans T13. JetBrains Mono (licence OFL) doit être embarquée localement en woff2 si elle est retenue : aucune ressource distante.

## 6. Décisions validées (2026-12-02)

Le propriétaire a validé les propositions D1-D8 telles qu'écrites ci-dessous ; pour D1, il confirme que l'usage automatisé des CLI est compatible avec ses abonnements.

| # | Décision | Retenu |
|---|---|---|
| D1 | Usage automatisé des CLI conforme aux conditions des abonnements Claude et ChatGPT | confirmé par le propriétaire ; repli : mode déterministe seul |
| D2 | Passerelle hôte `qmp-gateway` sur socket Unix, opérations typées | adopter ; ajouter la crate à T02 et l'implémentation à T04, T06 et T11 |
| D3 | Application en conteneur (spécification) ou native sur l'hôte | garder le conteneur pour respecter F12 ; native en repli si le coût est trop élevé |
| D4 | Frontend natif sans framework, tokens Forge surchargés | adopter |
| D5 | JetBrains Mono embarquée (F11) ou Liberation Mono comme le logo | JetBrains Mono embarquée, Liberation en repli |
| D6 | Code hostile à haut risque hors périmètre (pas de gVisor) | confirmer |
| D7 | `gh` 2.4.0 ou appels HTTP directs pour la résolution d'identifiant | appels HTTP côté passerelle avec l'identifiant hôte ; `gh` toléré en V1 |
| D8 | Bornage du disque | tmpfs bornés et racine en lecture seule ; quota overlay en option |

## 7. Recalibrage

Le travail sur la passerelle s'ajoute à T04, T06 et T11 : estimation +4 à 6 h, total indicatif 67-104 heures-agent. Le reste du plan est inchangé.
