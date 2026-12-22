# Installation

Qualif-my-Project tourne sur une seule machine Linux. Trois programmes :

| Programme | Où | Rôle |
|---|---|---|
| `qmp-gateway` | sur l'hôte, service systemd utilisateur | seul à toucher Git et Docker (décision D2) ; lance les étapes dans des conteneurs isolés |
| `qmp-server` | conteneur Docker durci | API locale et dashboard, base SQLite, archives |
| `qmp` | sur l'hôte | CLI, client de l'API |

Le serveur n'écoute que sur la boucle locale (`127.0.0.1:8787`). Il parle à la passerelle par un socket Unix privé et n'a aucun droit sur Git ni sur Docker.

## Prérequis

- Linux x86_64, avec systemd pour le service utilisateur.
- Docker Engine et son extension `compose`. L'utilisateur doit être membre du groupe `docker` : ce groupe donne des droits équivalents à `root` sur la machine.
- Git.
- Pendant la préparation des campagnes : accès réseau à PyPI, au registre npm, à crates.io et aux bases d'avis de sécurité. Les étapes de test, elles, n'ont pas de réseau.
- Pour l'avis IA consultatif, facultatif : Ollama local.

## 1. Programmes de l'hôte

**Depuis une release** : télécharger `qualif-my-project-v<version>-x86_64-linux.tar.gz` et `SHA256SUMS` depuis la page des releases GitHub, puis :

```sh
sha256sum -c SHA256SUMS
tar -xzf qualif-my-project-v*-x86_64-linux.tar.gz
install -D -m 755 -t ~/.local/bin qualif-my-project-v*-x86_64-linux/bin/qmp qualif-my-project-v*-x86_64-linux/bin/qmp-gateway
```

Les binaires demandent la glibc 2.34 ou plus récente. Le serveur, lui, se construit en image à l'étape 4, depuis une copie du dépôt au même tag.

**Depuis les sources**, avec Rust (la version de `rust-toolchain.toml` s'installe d'elle-même) :

```sh
cargo install --locked --root ~/.local --path crates/gateway
cargo install --locked --root ~/.local --path crates/cli
```

Les binaires arrivent dans `~/.local/bin`, qui doit figurer dans le `PATH`.

## 2. Dossiers

```sh
D=~/.local/share/qualif-my-project
install -d -m 700 "$D" "$D/run" ~/.local/share/qmp-gateway
```

`$D` contient le jeton d'accès, la base, les preuves, la clé de signature (`signing-key.pem`) et le socket de la passerelle (`run/gateway.sock`). Seul l'utilisateur doit pouvoir le lire.

## 3. Passerelle

```sh
install -D -m 644 deploy/qmp-gateway.service ~/.config/systemd/user/qmp-gateway.service
```

Dans ce fichier, remplacer `--local-root %h/depots` par le ou les dossiers qui contiennent vos dépôts. Une option `--local-root` par dossier ; aucun dépôt n'est accepté ailleurs. Puis :

```sh
systemctl --user daemon-reload
systemctl --user enable --now qmp-gateway
```

Au démarrage, la passerelle supprime les conteneurs `qmp` laissés par un arrêt brutal. Les images des adaptateurs, épinglées par digest, sont téléchargées à la première campagne qui en a besoin.

## 4. Serveur

```sh
printf 'QMP_HOME=%s\nQMP_UID=%s\nQMP_GID=%s\n' "$D" "$(id -u)" "$(id -g)" > deploy/.env
docker compose -f deploy/compose.yaml up -d --build
```

`deploy/.env` n'est pas versionné. Le conteneur tourne avec l'identité de l'utilisateur, racine en lecture seule, sans capacité ni élévation de privilèges, sur le réseau de l'hôte. Il ne publie aucun port. Autre adresse d'écoute, toujours sur la boucle locale : `QMP_LISTEN=127.0.0.1:<port>` dans `deploy/.env`.

Avis IA par Ollama local, facultatif : ajouter à `command` dans `deploy/compose.yaml` les options `--ollama 127.0.0.1:11434` et `--ollama-model <modèle installé>`.

## 5. Vérifier

```sh
curl -s http://127.0.0.1:8787/v1/health
qmp projects
```

Le dashboard est à l'adresse <http://127.0.0.1:8787>. Il demande le contenu du fichier `$D/api-token`. La CLI le lit elle-même. L'utilisation est décrite dans le [README](README.md#utilisation-locale-en-développement).

## Journaux

```sh
journalctl --user -u qmp-gateway
docker compose -f deploy/compose.yaml logs qmp-server
```

Une erreur « erreur interne » de l'API y est détaillée. Les secrets reconnus sont masqués, mais les chemins locaux restent visibles : relire un journal avant de le partager.

## Arrêt, mise à jour, désinstallation

- **Arrêt** : `docker compose -f deploy/compose.yaml down`, puis `systemctl --user stop qmp-gateway`. Une campagne en cours est mise en pause ; `qmp resume` la reprend au redémarrage.
- **Mise à jour** : mettre à jour la copie du dépôt, refaire l'étape 1, puis `docker compose -f deploy/compose.yaml up -d --build` et `systemctl --user restart qmp-gateway`. Une archive produite par une autre version peut différer : réexporter une campagne avant de la purger.
- **Sauvegarde** : `$D` entier, et surtout `signing-key.pem`. Sans cette clé, les archives futures ne peuvent plus être signées au même nom.
- **Désinstallation** :
  1. arrêter et désactiver les services ;
  2. supprimer `~/.config/systemd/user/qmp-gateway.service`, puis `~/.local/bin/qmp` et `~/.local/bin/qmp-gateway` ;
  3. supprimer l'image `qualif-my-project/qmp-server:local` ;
  4. après sauvegarde éventuelle, supprimer `$D` et `~/.local/share/qmp-gateway`.

## Limites

- Linux x86_64 seulement. Ni Windows, ni macOS, ni installation sans Docker.
- La passerelle reçoit les droits Docker de l'utilisateur : la protection repose sur le durcissement des conteneurs d'étape (voir [SECURITY.md](SECURITY.md)).
- `cgroup v1` : un dépassement de mémoire peut apparaître comme une fin en code 137 (voir [RECETTE.md](RECETTE.md)).
