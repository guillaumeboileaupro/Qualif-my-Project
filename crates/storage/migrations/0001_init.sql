-- T03 : métadonnées, artefacts, checkpoints et exports (F13).
-- Les tables d'exigences, contrôles, traces et résultats arrivent avec T10, les documents avec T04,
-- chacun par une migration suivante. Aucun secret n'est stocké en base (SECURITY.md).
-- Horodatages : secondes Unix (UTC).

CREATE TABLE projects (
    id          TEXT PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    -- `ProjectSource` sérialisé (contrats v1) : `owner/repo` ou chemin local, jamais d'identifiant.
    source_json TEXT NOT NULL CHECK (json_valid(source_json)),
    created_at  INTEGER NOT NULL
) STRICT;

CREATE TABLE versions (
    id         INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects (id) ON DELETE RESTRICT,
    commit_sha TEXT NOT NULL CHECK (length(commit_sha) IN (40, 64)),
    created_at INTEGER NOT NULL,
    UNIQUE (project_id, commit_sha)
) STRICT;

CREATE TABLE campaigns (
    id         TEXT PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    version_id INTEGER NOT NULL REFERENCES versions (id) ON DELETE RESTRICT,
    scope_json TEXT NOT NULL CHECK (json_valid(scope_json)),
    state      TEXT NOT NULL CHECK (state IN (
        'prepared', 'awaiting_approval', 'running', 'paused', 'completed',
        'failed', 'cancelled', 'exported', 'purged'
    )),
    -- Résumé conservé après purge, uniquement sur choix de l'utilisateur (F13).
    summary_json TEXT CHECK (summary_json IS NULL OR json_valid(summary_json)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX campaigns_version ON campaigns (version_id);

-- Artefacts lourds : contenu sur disque, adressé par son SHA-256 ; ici la référence et la taille.
CREATE TABLE artifacts (
    sha256     TEXT PRIMARY KEY NOT NULL CHECK (length(sha256) = 64),
    size       INTEGER NOT NULL CHECK (size >= 0),
    created_at INTEGER NOT NULL
) STRICT;

-- Campagne qui a écrit un artefact. Le rattachement survit au rejeu d'une étape, et à un artefact
-- jamais relié à une étape : la purge de la campagne retrouve ainsi tout ce qu'elle a produit.
-- Un contenu identique écrit par deux campagnes a deux propriétaires et survit à la purge de l'une.
CREATE TABLE artifact_owners (
    campaign_id TEXT NOT NULL REFERENCES campaigns (id) ON DELETE CASCADE,
    sha256      TEXT NOT NULL REFERENCES artifacts (sha256) ON DELETE RESTRICT,
    PRIMARY KEY (campaign_id, sha256)
) STRICT;

CREATE INDEX artifact_owners_artifact ON artifact_owners (sha256);

-- Une ligne par étape d'une campagne. `started` sans `completed` = étape interrompue, à rejouer.
CREATE TABLE checkpoints (
    campaign_id TEXT NOT NULL REFERENCES campaigns (id) ON DELETE CASCADE,
    step        TEXT NOT NULL CHECK (length(step) BETWEEN 1 AND 64),
    status      TEXT NOT NULL CHECK (status IN ('started', 'completed')),
    attempt     INTEGER NOT NULL CHECK (attempt >= 1),
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (campaign_id, step)
) STRICT;

-- Preuves d'une étape terminée ; l'étape n'est considérée faite que si toutes sont intactes.
CREATE TABLE checkpoint_evidence (
    campaign_id TEXT NOT NULL,
    step        TEXT NOT NULL,
    sha256      TEXT NOT NULL REFERENCES artifacts (sha256) ON DELETE RESTRICT,
    PRIMARY KEY (campaign_id, step, sha256),
    FOREIGN KEY (campaign_id, step) REFERENCES checkpoints (campaign_id, step) ON DELETE CASCADE
) STRICT;

CREATE INDEX checkpoint_evidence_artifact ON checkpoint_evidence (sha256);

-- Export vérifié : condition préalable à la purge (F13).
CREATE TABLE exports (
    campaign_id     TEXT PRIMARY KEY NOT NULL REFERENCES campaigns (id) ON DELETE CASCADE,
    manifest_sha256 TEXT NOT NULL REFERENCES artifacts (sha256) ON DELETE RESTRICT,
    verified_at     INTEGER NOT NULL
) STRICT;

CREATE INDEX exports_manifest ON exports (manifest_sha256);
