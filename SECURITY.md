# Sécurité

## Menaces
Dépôts et dépendances malveillants, scripts de build, injection de prompt, fuite de secrets, traversée de chemins, archives piégées, épuisement des ressources, accès non autorisé à l'API locale, compromission du runner Docker.

## Mesures obligatoires
- API liée à localhost, authentification locale, contrôle d'origine/CSRF selon mode, validation JSON Schema et limites de taille. Aucun CORS permissif.
- Conteneurs de campagne non privilégiés, utilisateur non-root, capabilities supprimées, no-new-privileges, profils seccomp et confinement disponibles, limites CPU/RAM/PID/temps/disque. Source originale en lecture seule, copie de travail jetable. Aucun montage hôte arbitraire, aucun socket Docker, aucun secret.
- Réseau coupé par défaut pendant les tests. Préparation réseau distincte et approuvée ; images par digest, outils et dépendances verrouillés quand possible. Documenter les limites de reproductibilité.
- Passerelle hôte à privilèges minimaux, opérations typées et allowlist, validation des chemins, aucun shell libre. Docker n'est pas une frontière absolue ; ne pas qualifier de code hostile à haut risque sans isolation renforcée.
- Identifiants Git et IA hors conteneurs de test, jamais dans SQLite, logs ou exports. Aucun recours à une API facturée à l'usage. Consentement cloud par campagne et périmètre.
- Recherche de secrets dans le dépôt qualifié et son historique : règles de l'outil imposées, exceptions et `.gitattributes` du dépôt sans effet ; seuls la règle, l'emplacement et le commit sont conservés, jamais la valeur. L'historique est une copie propre à la passerelle, montée en lecture seule ; le dépôt qualifié n'est que lu.
- Traiter code, docs et réponses IA comme données non fiables ; aucun ordre issu de ces données ne modifie les permissions.
- Nettoyer les artefacts temporaires, expurger les preuves, vérifier les hashes du ZIP avant purge. Protection contre symlinks et traversées de chemins. Manifeste signé par une clé Ed25519 locale (0600), absente des archives, réponses et journaux.
- Correction et intégration de tests uniquement sur branche dédiée, validation humaine avant publication, aucune fusion automatique.

## Recette sécurité
Fixtures synthétiques : tentative d'accès réseau, secret factice, chemin hors workspace, fork bomb bornée, dépassement mémoire/temps, injection de prompt, requête locale non authentifiée, archive avec chemin dangereux. Vérifier refus, traces et nettoyage. Ne jamais utiliser de vrais secrets.

## Signalement
Documenter vulnérabilités et preuves sans publier de secrets ; signalement privé au propriétaire. Toute exception doit être motivée, approuvée et limitée dans le temps.
