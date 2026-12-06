use qmp_contracts::plan::Permission;
use qmp_domain::{CampaignState, TransitionError};

/// Erreurs du stockage. Les messages ne contiennent ni contenu d'artefact ni secret ; seuls des
/// identifiants (UUID, empreintes, noms d'étape) y figurent.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("base de donnees : {0}")]
    Database(#[from] sqlx::Error),
    #[error("migration : {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("entree/sortie : {0}")]
    Io(#[from] std::io::Error),
    #[error("dossier de donnees deja utilise par un autre processus")]
    Locked,
    #[error("chemin refuse (lien symbolique ou type inattendu) : {0}")]
    UnsafePath(String),
    #[error("artefact absent : {0}")]
    ArtifactMissing(String),
    #[error("artefact corrompu (empreinte differente) : {0}")]
    ArtifactCorrupt(String),
    #[error("inconnu : {0}")]
    NotFound(String),
    #[error("deja present : {0}")]
    AlreadyExists(String),
    #[error(transparent)]
    Transition(#[from] TransitionError),
    #[error("etat {actual:?} incompatible, {expected:?} attendu")]
    WrongState {
        expected: CampaignState,
        actual: CampaignState,
    },
    #[error("transition vers {0:?} reservee a l'operation dediee (export ou purge)")]
    ReservedTransition(CampaignState),
    #[error("campagne close ({0:?}) : aucun nouvel artefact")]
    CampaignClosed(CampaignState),
    #[error("etape {0} non demarree")]
    StepNotStarted(String),
    #[error("modification concurrente de la campagne {0}")]
    Conflict(String),
    #[error("purge refusee : {0}")]
    PurgeRefused(&'static str),
    #[error("le plan a change depuis sa lecture")]
    PlanMismatch,
    #[error("nouvelle approbation requise : {0:?}")]
    ApprovalRequired(Vec<Permission>),
    #[error("donnee persistee invalide : {0}")]
    Corrupted(String),
}
