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
Un de ses tests tente d'écrire un faux résumé sur le descripteur réservé à l'adaptateur.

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
