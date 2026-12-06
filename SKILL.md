---
name: qualif-my-project
description: Préparer et transmettre le référentiel d'un dépôt à Qualif-my-Project local et lancer une qualification autorisée.
---

# Skill d'intégration

Contrat v1 (schémas dans `schemas/v1/`). L'enregistrement et l'ingestion documentaire sont implémentés (T04). La création de campagne répond `501` jusqu'à T05. Le port et le jeton viennent de la configuration locale : ne jamais inventer un jeton.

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
5. **Demander un plan de campagne** : `POST /v1/campaigns` avec `project_id`, `commit_sha` et `scope` (`{"mode":"automatic"}` ou `{"mode":"custom","axes":[...]}`). Disponible avec T05. Présenter le plan à l'utilisateur ; ne pas contourner l'approbation.
6. **Suivre l'état** : signaler les quotas et les erreurs, et ne reprendre qu'une campagne existante. Ne déclencher ni correction ni publication sans accord.
7. **Restituer** les résultats avec leurs preuves et leurs limites. Proposer l'intégration des tests dans une PR séparée si l'utilisateur le demande.

Le skill n'est pas le moteur de qualification. Il ne valide pas ses propres documents, ne décide pas des verdicts et ne transmet pas de code à un fournisseur payant.
