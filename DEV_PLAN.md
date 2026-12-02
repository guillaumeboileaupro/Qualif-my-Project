# Plan de développement V1

Estimations indicatives en heures de travail effectif d'agent avec validation humaine, hors attente de quota/CI. Pas de sprint. Une PR par tâche et un agent par PR. Les affectations sont proposées, non imposées. Aucun développement avant validation de ce cadrage.

| Tâche | Travail | Dépendances | Agent proposé | Heures | Validation |
|---|---|---|---|---:|---|
| T01 | Faisabilité CLI IA abonnements, passerelle Docker/Git, audit frontend Forge | cadrage | Codex | 3-5 | démonstrations sans facturation, menace documentée |
| T02 | Workspace Rust, contrats JSON/API, CI sécurité | T01 | Claude Code | 4-6 | build, lint, tests schémas, CI |
| T03 | SQLite, artefacts, migrations, checkpoints | T02 | Codex | 4-6 | reprise, intégrité, purge |
| T04 | Import Git SHA, ingestion skill et provenance | T03 | Claude Code | 4-6 | fixtures local/Git, docs absentes |
| T05 | Détection et plan de confirmation | T04 | Codex | 3-5 | dépôts mixtes, refus techno inconnue |
| T06 | Runner Docker et limites | T02,T05 | Claude Code | 6-10 | tests isolation et nettoyage |
| T07 | Adaptateur Python | T06 | Codex | 3-5 | fixture anomalies connues |
| T08 | Adaptateur JS/TS | T06 | Claude Code | 3-5 | fixture anomalies connues |
| T09 | Adaptateur Rust | T06 | Codex | 3-5 | fixture anomalies connues |
| T10 | Moteur fonctionnel, robustesse, sécurité, performances et traçabilité | T07-T09 | Claude Code | 5-8 | verdicts justifiés, budgets bornés |
| T11 | Orchestration IA, cache, quotas, confrontation ciblée | T01,T10 | Codex | 5-8 | simulation quota et reprise, zéro API payante |
| T12 | Tests complémentaires indépendants et correction optionnelle | T11 | Claude Code | 5-8 | patch/PR séparés, requalification |
| T13 | Dashboard et CLI légère | T05,T10 | Codex | 5-8 | parcours local, DA Forge bleu clair |
| T14 | Exports HTML/JSON/PDF/JUnit/SARIF, ZIP et purge | T10,T12 | Claude Code | 5-8 | exports valides, manifeste et vérification |
| T15 | Recette bout en bout, installation Docker, release | T11-T14 | Codex | 5-8 | matrice de recette et limites publiées |

Total indicatif : 63-98 heures-agent. Recalibrage T01 : passerelle hôte +4-6 h (T04, T06, T11), soit 67-104 heures-agent si D2 est adoptée ; ne pas confondre avec délai calendaire. T07-T09 peuvent avancer indépendamment après T06, sans modifications concurrentes des mêmes fichiers.

## Jalons
- v0.1 : qualification déterministe multi-tech, isolation, preuves.
- v0.2 : IA optionnelle, reprise et tests complémentaires.
- v1.0 : UI/CLI, exports, correction optionnelle et recette complète.

Si la faisabilité des CLI IA échoue, livrer le mode déterministe et local ; aucune API payante de substitution. PostgreSQL, collaboration, autres langages et CI avancée hors V1. Prioriser HTML/JSON et ZIP avant formats secondaires. Signature cryptographique du manifeste : décision de gestion des clés à valider avant livraison.
