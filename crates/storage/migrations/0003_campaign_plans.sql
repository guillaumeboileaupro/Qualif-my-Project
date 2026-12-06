-- T05 : plan de campagne et dernière approbation (F03, F04).
-- Le plan est stocké sous sa forme canonique (JSON compact) avec son empreinte SHA-256, revérifiée
-- à chaque lecture. L'approbation conserve le plan approuvé complet : une révision n'est couverte
-- que si elle n'élargit aucune permission de ce plan.
CREATE TABLE campaign_plans (
    campaign_id     TEXT PRIMARY KEY NOT NULL REFERENCES campaigns (id) ON DELETE CASCADE,
    plan_json       TEXT NOT NULL CHECK (json_valid(plan_json)),
    plan_sha256     TEXT NOT NULL CHECK (length(plan_sha256) = 64),
    revision        INTEGER NOT NULL CHECK (revision >= 1),
    approved_json   TEXT CHECK (approved_json IS NULL OR json_valid(approved_json)),
    approved_sha256 TEXT CHECK (approved_sha256 IS NULL OR length(approved_sha256) = 64),
    approved_at     INTEGER,
    updated_at      INTEGER NOT NULL,
    CHECK ((approved_json IS NULL) = (approved_sha256 IS NULL)),
    CHECK ((approved_json IS NULL) = (approved_at IS NULL))
) STRICT;
