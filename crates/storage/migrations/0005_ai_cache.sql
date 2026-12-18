-- T11 : cache des avis IA (F08). Clé : SHA-256 de la version du prompt, du fournisseur, du modèle
-- exact et du prompt (qui porte le SHA du dépôt et le contexte). La valeur est l'enregistrement
-- d'un appel réussi (artefact JSON : prompt envoyé et réponse validée). Une entrée appartient à la
-- campagne qui l'a produite et disparaît avec sa purge.
CREATE TABLE ai_cache (
    cache_key     TEXT PRIMARY KEY NOT NULL CHECK (length(cache_key) = 64),
    campaign_id   TEXT NOT NULL REFERENCES campaigns (id) ON DELETE CASCADE,
    record_sha256 TEXT NOT NULL REFERENCES artifacts (sha256) ON DELETE RESTRICT,
    created_at    INTEGER NOT NULL
) STRICT;

CREATE INDEX ai_cache_campaign ON ai_cache (campaign_id);
CREATE INDEX ai_cache_artifact ON ai_cache (record_sha256);
