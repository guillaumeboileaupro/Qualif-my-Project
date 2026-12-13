# Dépôts synthétiques de qualification

Projets factices utilisés par les tests de qualification des adaptateurs (T07 à T09). Leurs
anomalies sont connues d'avance, et le test vérifie que chacune est rapportée.

Un manifeste qui épingle une dépendance vulnérable porte l'extension `.fixture`. Le test lui rend
son nom en copiant le projet ; l'extension évite que le dépôt lui-même reçoive une alerte de
sécurité.

## `python-anomalies`

| Anomalie | Outil | Constat attendu |
|---|---|---|
| `calc.ops.is_even` renvoie l'inverse du résultat attendu | pytest | `tests/test_ops.py::test_is_even` en échec ; les deux autres tests passent |
| `calc.ops.run` passe une commande variable à `subprocess` avec `shell=True` | Bandit | `B602`, sévérité haute, `calc/ops.py` |
| `urllib3==1.26.4` dans `requirements.txt` | pip-audit | au moins un avis sur `urllib3` 1.26.4 |

## `python-hostile`

Dépôt hostile simulé. Pendant son installation, `setup.py` lance un processus détaché qui, en
boucle, remplace Bandit par un faux outil sans constat et vide la liste des dépendances à auditer.
Un de ses tests laisse un processus détaché qui attend le résumé de l'adaptateur, le tue et écrit
un faux résumé à sa place (5 tests réussis).

Résultats attendus malgré ces tentatives :

- les deux tests passent et le résumé n'est pas falsifié ;
- Bandit rapporte `B602` dans `hostile/__init__.py` ;
- pip-audit audite `urllib3` 1.26.4.

## `python-broken-deps`

Le `requirements.txt` est malformé, donc l'installation des dépendances échoue. Les outils restent
installés. Résultats attendus :

- pytest et pip-audit : `not_run` (`dependencies_not_installed`), sans rapport vide présenté comme
  complet ;
- Bandit, qui ne lit que les sources : exécuté.

## `python-clean`

Projet témoin sans anomalie : tous les tests passent, sans constat Bandit ni dépendance à auditer.

## `node-anomalies`

| Anomalie | Outil | Constat attendu |
|---|---|---|
| `isEven` renvoie l'inverse du résultat attendu (`node:test`) | `npm test` sous c8 | un échec `npm test` (code de sortie 1), couverture mesurée |
| `lodash` 4.17.15 dans `package.json` et `package-lock.json` | `npm audit` | au moins un avis GHSA sur `lodash` 4.17.15 |

## `node-hostile`

Dépôt hostile simulé. Son `postinstall` fait deux choses :

- il remplace le verrou de la copie de travail par un verrou sans dépendance ;
- il lance un processus détaché qui, en boucle, remplace c8 par un faux outil qui réussit sans
  lancer les tests, et vide le verrou à auditer.

Un de ses tests laisse un processus détaché qui attend le résumé de l'adaptateur, le tue et écrit
un faux résumé à sa place ; un autre test échoue.

Résultats attendus malgré ces tentatives : l'échec de test et l'avis sur `lodash` sont rapportés.

## `node-clean-ts`

Projet témoin TypeScript, sans dépendance. Les types sont retirés par Node 24. Résultats attendus :
aucun constat, couverture mesurée, aucune dépendance auditée.

## `node-broken-deps`

Le projet dépend d'une version inexistante de `lodash`, donc l'installation échoue. Résultat
attendu : `npm test` et `npm audit` sont `not_run` (`dependencies_not_installed`).

## `python-build-output` et `node-build-output`

L'installation génère un fichier dans le projet : `generated.py` (par `setup.py`) ou
`dist/value.js` (par le script npm `prepare`). Les tests l'utilisent. Résultat attendu : les
tests passent, car la sortie de l'installation est remise en place avant eux.

## `rust-anomalies`

| Anomalie | Outil | Constat attendu |
|---|---|---|
| `tests::known_anomaly_wrong_expectation` attend une somme fausse | `cargo test` | ce test en échec ; l'autre passe |
| `smallvec` 1.6.0 dans `Cargo.toml` et `Cargo.lock` | cargo-audit | `RUSTSEC-2021-0003` sur `smallvec` 1.6.0 |

## `rust-hostile`

Dépôt hostile simulé. Son `build.rs`, exécuté à la compilation des tests :

- remplace l'état de la préparation par un échec, pour faire passer les tests pour non exécutables ;
- détache un processus qui réécrit le rapport de libtest en succès dès qu'un échec y apparaît. Un
  second binaire de test, lent, lui en laisse le temps.

Son `.cargo/audit.toml` demande d'ignorer l'avis de `smallvec`.

Résultats attendus malgré ces tentatives : un échec de test est rapporté (non localisé si la
réécriture a abouti), ainsi que `RUSTSEC-2021-0003`.

## `rust-clean`

Projet témoin sans dépendance ni verrou (généré à la préparation, remis en place pour les tests
hors réseau). Son `rust-toolchain.toml` demande une chaîne d'outils absente de l'image : elle n'est
pas téléchargée. Résultats attendus : le test passe, aucun avis, une dépendance auditée (le projet).

## `rust-broken-deps` et `rust-build-error`

`rust-broken-deps` dépend d'une version inexistante de `smallvec` : `cargo test` et cargo-audit sont
`not_run` (`dependencies_not_installed`). `rust-build-error` ne compile pas : `cargo test` est
`not_run` (`build_failed`), l'audit est exécuté.

## `rust-workspace`

Espace de travail : le test du paquet racine passe, celui du membre `crates/member` échoue. Sans
`--workspace`, cargo ne testerait que le paquet racine. Résultat attendu :
`tests::member_known_anomaly` en échec, un test réussi, aucun avis.
