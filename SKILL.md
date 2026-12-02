---
name: qualif-my-project
description: Préparer et transmettre le référentiel d'un dépôt à Qualif-my-Project local et lancer une qualification autorisée.
---

# Skill d'intégration

Ce document est un contrat initial ; les endpoints et commandes ne sont pas encore implémentés. Installer le skill dans les agents des projets cibles après validation du contrat T02.

1. Identifier le dépôt (owner/repo ou identifiant enregistré), la ref et le SHA exact. Signaler les changements non commités ; ne pas les inclure silencieusement.
2. Collecter README, AGENTS.md, spécifications, architecture, commandes de build/test et contraintes. Ne pas collecter .env, tokens, clés, données personnelles ni fichiers hors périmètre.
3. Si la documentation manque, proposer des documents reconstruits avec provenance, hypothèses et statut inféré. Ne pas les présenter comme exigences approuvées.
4. Transmettre uniquement les documents autorisés à l'API locale authentifiée. Utiliser un identifiant de projet retourné par l'enregistrement et le SHA. Exemple de corps JSON proposé : {"commit_sha":"SHA","documents":[{"path":"ARCHITECTURE.md","kind":"architecture","provenance":"inferred","content":"..."}]}. POST /v1/projects/{id}/documents. Le port et le mécanisme d'authentification seront fournis par la configuration locale. Ne jamais inventer un token.
5. Demander un plan de campagne via POST /v1/campaigns avec project_id, commit_sha, mode et axes. Présenter le plan à l'utilisateur ; ne pas contourner l'approbation.
6. Suivre l'état, signaler les quotas et erreurs, reprendre uniquement une campagne existante. Ne pas déclencher de correction ni de publication sans accord.
7. Restituer les résultats avec leurs preuves et limites. Proposer l'intégration des tests dans une PR séparée si demandée.

Le skill n'est pas le moteur de qualification. Il ne valide pas ses propres documents, ne décide pas des verdicts et ne transmet pas de code à un fournisseur payant.
