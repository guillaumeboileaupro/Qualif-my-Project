# Spécifications V1

## Objectif et périmètre
Qualifier une version complète d'un dépôt personnel, sans refaire Codex Review. Application individuelle locale, multi-langage extensible. V1 : Python, JS/TS, Rust, y compris dépôts mixtes. Les autres technologies sont signalées non vérifiées. Pas de service distant, de gestion collaborative, de qualification par PR ni de certification réglementaire.

## Exigences
- F01 : enregistrer un dépôt GitHub par identifiant owner/repo (résolution de l'identifiant numérique si disponible), sélectionner une ref et figer son SHA. Réutiliser les mécanismes Git autorisés sans extraire les secrets de VS Code. Accepter les dépôts locaux.
- F02 : recevoir via API locale les spécifications, AGENTS.md, architecture et documentation transmises par un skill, associés au dépôt et SHA. Distinguer provenance documentée, inférée et validée. En absence de specs, proposer un référentiel à valider ; ne pas assimiler le comportement actuel au besoin.
- F03 : détecter langages et frameworks par manifestes, lockfiles et arborescence. Registre d'adaptateurs déterministe ; IA seulement en recours, avec validation.
- F04 : modes automatique (tous contrôles applicables) et personnalisé (axes et composants). Confirmation unique du plan : outils/versions, images, téléchargements, ressources, réseau, modèles et données cloud. Nouvelle confirmation si permissions élargies.
- F05 : qualification fonctionnelle par exigences et tests existants puis complémentaires indépendants ; traçabilité exigence/test/preuve. Priorisation par risque, aucune couverture minimale arbitraire. Budget de temps et ressources fini. Mutation ciblée si applicable.
- F06 : sécurité (secrets, dépendances, analyse statique et tests applicatifs autorisés), robustesse (entrées invalides, limites, erreurs, récupération), performances (CPU, RAM, latence, charge bornée). Sans seuil validé, fournir mesures sans verdict arbitraire.
- F07 : exécution isolée Docker, source originale en lecture seule, espace de travail jetable, limites CPU/RAM/disque/temps, versions figées, réseau coupé par défaut. Voir SECURITY.md.
- F08 : IA facultative pour analyse et génération de tests. Claude Code et Codex via interfaces officielles compatibles abonnements, Ollama CPU optionnel. Aucun appel API facturé à l'usage. Confrontation indépendante ciblée sur risques et divergences, preuves objectives prioritaires. Si quota épuisé, poursuivre avec autre fournisseur ; sinon local si adapté, ou suspendre les étapes IA. Contrôles déterministes continuent. Cache par SHA/contexte/version outil, budgets, reprise.
- F09 : états de contrôle conforme, non conforme, non vérifié, non applicable, avec justification et preuves. Anomalies non confirmées identifiées comme telles. Rapport de limites ; jamais déclarer une certification ni déduire la conformité de la seule CI verte.
- F10 : qualification sans modification du dépôt par défaut. Option de correction et intégration des nouveaux tests via branches/PR distinctes après accord. Ne jamais affaiblir les tests pour masquer une anomalie. Requalification indépendante et comparaison avant/après.
- F11 : dashboard local, suivi des campagnes, résultats et preuves, configuration et reprise. DA Forge-my-Project, accent bleu clair, terminal cliquable, monospace JetBrains Mono, angles droits et progression en blocs. Réutilisation visuelle après audit du frontend Forge ; pas de framework imposé avant audit.
- F12 : CLI Linux légère : enregistrer, lancer, état, reprendre, exporter. Même moteur que le web. Déploiement Docker unique ; aucune variante Windows.
- F13 : SQLite pour métadonnées et checkpoints ; fichiers pour artefacts lourds. Historique facultatif désactivé par défaut. Purge après export vérifié et confirmation ; conserver résumé uniquement sur choix utilisateur. PostgreSQL futur, pas de MongoDB/Redis.
- F14 : rapports déterministes HTML hors ligne et JSON prioritaires, puis PDF, JUnit XML et SARIF (contrôles compatibles). ZIP autonome : rapports, preuves expurgées, tests générés, manifeste SHA-256, configuration et versions. Signature du manifeste à définir avec gestion de clé locale ; ne pas confondre hash et signature.
- F15 : aucune donnée sensible envoyée au cloud sans consentement explicite ; aucun secret dans les rapports ou logs.

## Critères de recette
Tester des dépôts synthétiques Python, JS/TS, Rust et mixtes avec anomalies connues, specs complètes/partielles/absentes, quota épuisé, interruption/reprise, réseau refusé, dépassement de ressources, export vérifié et purge. Vérifier la traçabilité et les statuts, sans seuil de couverture imposé. La V1 doit produire un rapport exploitable même sans IA. Les exigences inférées non validées restent non vérifiées.
