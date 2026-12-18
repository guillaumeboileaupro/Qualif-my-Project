-- T10 : résultat d'une campagne (contrôles, exigences, traces, limites ; F05, F09).
-- Le résultat complet est un artefact JSON, vérifié par empreinte à chaque lecture : une seule
-- source de vérité. Il est enregistré dans la même transaction que le passage à `completed`.
CREATE TABLE campaign_results (
    campaign_id   TEXT PRIMARY KEY NOT NULL REFERENCES campaigns (id) ON DELETE CASCADE,
    result_sha256 TEXT NOT NULL REFERENCES artifacts (sha256) ON DELETE RESTRICT,
    completed_at  INTEGER NOT NULL
) STRICT;

CREATE INDEX campaign_results_artifact ON campaign_results (result_sha256);
