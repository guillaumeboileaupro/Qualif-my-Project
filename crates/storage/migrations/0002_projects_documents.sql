-- T04 : ref et identifiant GitHub des projets, instantanés par version, documents (F01, F02).

ALTER TABLE projects ADD COLUMN git_ref TEXT CHECK (git_ref IS NULL OR length(git_ref) BETWEEN 1 AND 255);
ALTER TABLE projects ADD COLUMN github_id INTEGER CHECK (github_id IS NULL OR github_id >= 0);

-- Un dépôt (GitHub ou dossier local) n'est enregistré qu'une fois : réenregistrer est idempotent.
CREATE UNIQUE INDEX projects_source ON projects (source_json);

-- Manifeste de l'instantané d'une version : preuve de provenance (empreinte de chaque fichier).
CREATE TABLE version_snapshots (
    version_id      INTEGER PRIMARY KEY REFERENCES versions (id) ON DELETE CASCADE,
    manifest_sha256 TEXT NOT NULL REFERENCES artifacts (sha256) ON DELETE RESTRICT,
    created_at      INTEGER NOT NULL
) STRICT;

CREATE INDEX version_snapshots_artifact ON version_snapshots (manifest_sha256);

-- Documents reçus pour une version (skill ou application). Le contenu est un artefact.
CREATE TABLE documents (
    version_id  INTEGER NOT NULL REFERENCES versions (id) ON DELETE CASCADE,
    path        TEXT NOT NULL CHECK (length(path) BETWEEN 1 AND 1024),
    kind        TEXT NOT NULL CHECK (kind IN (
        'specification', 'agents', 'architecture', 'readme', 'build_test', 'security', 'other'
    )),
    provenance  TEXT NOT NULL CHECK (provenance IN ('documented', 'inferred', 'validated')),
    sha256      TEXT NOT NULL REFERENCES artifacts (sha256) ON DELETE RESTRICT,
    received_at INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (version_id, path)
) STRICT;

CREATE INDEX documents_artifact ON documents (sha256);
