---
name: qualif-my-project
description: Préparer et transmettre le référentiel d'un dépôt à Qualif-my-Project local et lancer une qualification autorisée.
---

# Skill d'intégration

Contrat v1 (schémas dans `schemas/v1/`). L'enregistrement, l'ingestion documentaire (T04) et le plan de campagne (T05) sont implémentés. Aucun contrôle ne s'exécute avant le runner (T06). Le port et le jeton viennent de la configuration locale : ne jamais inventer un jeton.

Toutes les requêtes portent `Authorization: Bearer <jeton>` et `Content-Type: application/json`. Les erreurs suivent `api-error.json`. Elles indiquent les champs fautifs sans reprendre leur contenu.

1. **Enregistrer le dépôt et figer le SHA.** `POST /v1/projects` avec `{"source":{"kind":"github","repo":"owner/repo"},"git_ref":"main"}`, ou `{"source":{"kind":"local","path":"/chemin/absolu"},"git_ref":"main"}`.
   - La réponse donne `id` et `commit_sha` : c'est le SHA exact qualifié, et l'instantané du dépôt à ce SHA existe désormais.
   - Rejouer la requête est sans risque : même `id`, SHA mis à jour si la ref a avancé.
   - Signaler à l'utilisateur les changements non commités : ils ne font pas partie de l'instantané.
   - Erreurs possibles :
     - `path_not_allowed` (403) : dossier hors des racines autorisées par la passerelle ;
     - `ref_not_found` ou `repo_unavailable` (422) ;
     - `gateway_unavailable` (503) : temporaire, réessayer plus tard.
2. **Collecter.** README, AGENTS.md, spécifications, architecture, commandes de build et de test, contraintes. Ne jamais collecter `.env`, jetons, clés, données personnelles ni fichiers hors périmètre.
3. **Transmettre les documents.** `POST /v1/projects/{id}/documents` avec le `commit_sha` complet (40 ou 64 caractères), par exemple `{"commit_sha":"460bbbb847ee2fdaa06fdfce7432c12e6a270383","documents":[{"path":"docs/SPEC.md","kind":"specification","provenance":"documented","content":"..."}]}`.
   - `kind` vaut `specification`, `agents`, `architecture`, `readme`, `build_test`, `security` ou `other`.
   - **`documented`** : le fichier tel qu'il est dans le dépôt, au même chemin et au SHA indiqué. Le contenu doit être identique **octet pour octet** à l'instantané. Sinon, toute la soumission est refusée avec `document_mismatch` et la liste des champs fautifs.
   - **`inferred`** : document reconstruit ou résumé, à n'importe quel chemin. Indiquer les hypothèses dans le contenu.
   - **`validated` est refusé** : seul l'utilisateur, dans Qualif-my-Project, valide un document.
   - Un autre SHA du même dépôt est accepté : son instantané est créé à la demande.
   - Rejouer la même soumission est sans effet (`unchanged`). Un document inféré révisé est `replaced`. Un document déjà validé par l'utilisateur ne peut pas être remplacé (`conflict`, 409).
4. **Si la documentation manque** : la réponse liste `missing_kinds` (spécification, architecture, agents, readme absents pour ce SHA). Proposer alors des documents `inferred`. Lorsque `requires_validation` vaut `true`, présenter ce référentiel à l'utilisateur comme une **proposition à valider**, jamais comme des exigences approuvées. Ne pas assimiler le comportement actuel du code au besoin.
5. **Demander un plan de campagne.** `POST /v1/campaigns` avec `project_id`, `commit_sha` et `scope` :
   - `{"mode":"automatic"}` : tous les axes, tous les composants détectés ;
   - `{"mode":"custom","axes":["security"],"components":["api"]}` : axes choisis, composants facultatifs (racines du plan, `.` pour la racine du dépôt).
   - `ai` est facultatif, par exemple `{"providers":["ollama"]}`. Pour `claude_code` ou `codex`, `"cloud_data_consent":true` est obligatoire et ne doit venir que d'un accord explicite de l'utilisateur, jamais d'une déduction du skill. Dans cette version, Claude Code et Codex ne sont jamais appelés (usage automatisé par abonnement non confirmé) : seul Ollama, s'il est configuré, rend des avis. Si Ollama est injoignable ou son quota épuisé, la campagne passe en pause sans résultat : relancer Ollama puis reprendre, ou retirer le fournisseur du plan en pause, réapprouver et reprendre.
   - La réponse (`campaign.json`) contient `planning` : le plan (composants, technologies non vérifiées, contrôles, outils, images, téléchargements, réseau, budget et IA), son empreinte `sha256` et l'état `approval`.
   - **Présenter ce plan à l'utilisateur tel quel.** Les technologies `unverified` et les contrôles `not_verified` ne seront pas vérifiés : le dire.
   - **Ne jamais approuver à la place de l'utilisateur.** L'approbation (`POST /v1/campaigns/{id}/approve` avec `{"plan_sha256":"<planning.sha256>"}`) appartient à l'utilisateur. Elle ne vaut que pour l'empreinte exacte du plan lu (`plan_mismatch` sinon).
   - Une révision (`POST /v1/campaigns/{id}/plan`) qui élargit les permissions (`planning.approval.widened`) exige une nouvelle approbation avant toute reprise (`approval_required`).
   - **Tests complémentaires indépendants (facultatif).** Avant l'approbation (ou pendant une pause), le skill peut proposer des tests écrits **à partir des exigences**, pas du code actuel, et les déposer par `POST /v1/campaigns/{id}/supplements` avec `{"component":".","tool":"pytest","files":[{"path":"tests/test_qmp_f03.py","content":"..."}]}`. Règles :
     - outil : `pytest` seulement (fichiers `.py`) ; `cargo_test` et `npm_test` sont refusés, car leurs tests ne se rattachent pas à un fichier ;
     - fichiers **nouveaux** seulement, dans le composant, 20 au plus et 40 Kio en tout ; un fichier existant n'est jamais remplacé ;
     - nommer chaque test avec l'identifiant de l'exigence qu'il vérifie (`test_f03_...`) ;
     - un nouvel envoi remplace le lot du même composant et du même outil ; une liste vide le retire ;
     - le plan change (`supplements`, permission `supplements`) : **l'utilisateur doit l'approuver**, comme le reste du plan.

     Les tests ne sont jamais écrits dans le dépôt ; ils sont exécutés sur la copie jetable et jugés à part (contrôles `S1`, `S2`...).
6. **Suivre l'état** (`GET /v1/campaigns/{id}`) : l'approbation lance la campagne. Signaler les quotas et les erreurs, et ne reprendre qu'une campagne existante. Ne déclencher ni correction ni publication sans accord.
7. **Restituer** les résultats (`GET /v1/campaigns/{id}/results`, une fois la campagne `completed`) avec leurs preuves et leurs limites. Ne jamais présenter `non_verifie` comme un succès, ni un résultat comme une certification. La section `ai` ne contient que des avis consultatifs : les présenter comme tels, jamais comme des verdicts, et signaler les divergences (`divergent`) et les contrôles non examinés (`unreviewed`). Un test n'est relié à une exigence que si son nom porte l'identifiant de celle-ci (`test_f01_...`). Les contrôles `S1`... jugent les seuls tests ajoutés par un lot ; ces tests ne sont pas dans le dépôt (limite `supplementary_tests_not_integrated`). Proposer l'intégration des tests dans une PR séparée si l'utilisateur le demande.
   - **Correction candidate (facultatif, si l'utilisateur la demande).** Sur une campagne `completed`, déposer les fichiers corrigés complets par `POST /v1/campaigns/{id}/requalifications` avec `{"files":[{"path":"calc.py","content":"..."}]}`. Une nouvelle campagne est créée : présenter son plan et **faire approuver** l'utilisateur. Règles :
     - corriger le code, jamais les tests ni leur configuration ; un patch qui affaiblit les tests est jugé `weakens` et n'est pas exporté ;
     - présenter `comparison` telle quelle (`weakens`, `unverified`, `regresses`, `no_change`, `improves`), régressions comprises ; `improves` ne prouve pas que le patch est correct ;
     - récupérer le patch par `GET /v1/campaigns/{id}/patch` (seulement si `improves`). L'outil n'écrit jamais dans le dépôt : n'appliquer les fichiers, dans une branche dédiée, qu'avec l'accord de l'utilisateur et après avoir vérifié `base_sha256`.

Le skill n'est pas le moteur de qualification. Il ne valide pas ses propres documents, ne décide pas des verdicts et ne transmet pas de code à un fournisseur payant.
