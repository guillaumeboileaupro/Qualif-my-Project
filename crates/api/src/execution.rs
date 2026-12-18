//! Exécution des campagnes en arrière-plan (T10) : une seule à la fois par campagne.
//!
//! Les requêtes n'attendent jamais la fin d'une campagne : approbation et reprise la lancent,
//! l'état se lit par `GET /v1/campaigns/{id}`. Une annulation arrête aussi le conteneur en cours.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use qmp_contracts::{
    api::CampaignId,
    gateway::{
        GATEWAY_PROTOCOL_VERSION, GatewayOperation, GatewayOutcome, GatewayRequest, GatewayResult,
    },
};
use qmp_domain::CampaignState;
use qmp_engine::execution::{Host, HostError, execute};
use qmp_gateway::client::{self, ClientError};

use crate::AppState;

/// Intervalle entre deux ordres d'arrêt, tant que l'exécution annulée n'est pas terminée.
const KILL_INTERVAL: Duration = Duration::from_secs(1);
/// Délai d'un ordre d'arrêt ou de nettoyage.
const CONTROL_TIMEOUT: Duration = Duration::from_mins(1);

/// Envoie une opération à la passerelle, hors du fil asynchrone.
pub(crate) async fn exchange(
    socket: PathBuf,
    operation: GatewayOperation,
    timeout: Duration,
) -> Result<GatewayOutcome, ClientError> {
    let request = GatewayRequest {
        protocol_version: GATEWAY_PROTOCOL_VERSION,
        operation,
    };
    tokio::task::spawn_blocking(move || client::call(&socket, &request, timeout))
        .await
        .map_err(|_| ClientError::Protocol)?
        .map(|response| response.outcome)
}

/// Passerelle hôte, vue du moteur.
struct Gateway<'a> {
    socket: &'a Path,
}

impl Host for Gateway<'_> {
    async fn call(
        &self,
        operation: GatewayOperation,
        timeout: Duration,
    ) -> Result<GatewayResult, HostError> {
        match exchange(self.socket.to_owned(), operation, timeout).await {
            Ok(GatewayOutcome::Ok { result }) => Ok(result),
            Ok(GatewayOutcome::Error { code, .. }) => Err(HostError::Refused(code)),
            Err(error) => {
                tracing::warn!(%error, "passerelle");
                Err(HostError::Unreachable)
            }
        }
    }
}

/// Campagnes en cours d'exécution dans ce processus.
#[derive(Debug, Default)]
pub(crate) struct Executions(Mutex<HashSet<CampaignId>>);

impl Executions {
    fn ids(&self) -> MutexGuard<'_, HashSet<CampaignId>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_active(&self, id: CampaignId) -> bool {
        self.ids().contains(&id)
    }

    /// Réserve la campagne ; `None` si elle est déjà en cours d'exécution.
    fn claim(&self, id: CampaignId) -> Option<Claim<'_>> {
        // Verrou relâché avant toute réservation : celle-ci le reprend en se libérant.
        let inserted = self.ids().insert(id);
        inserted.then(|| Claim {
            executions: self,
            id,
        })
    }
}

/// Réservation d'une campagne, rendue à la fin de l'exécution, même en cas de panique.
struct Claim<'a> {
    executions: &'a Executions,
    id: CampaignId,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.executions.ids().remove(&self.id);
    }
}

/// Lance l'exécution d'une campagne `running` en arrière-plan. Sans effet si elle l'est déjà.
pub(crate) fn launch(state: &Arc<AppState>, id: CampaignId) {
    let state = Arc::clone(state);
    tokio::spawn(async move {
        let host = Gateway {
            socket: &state.config.gateway_socket,
        };
        loop {
            let Some(claim) = state.executions.claim(id) else {
                return;
            };
            let advisors = qmp_ai::LocalAdvisors {
                ollama: state.config.ollama.clone(),
            };
            match execute(&state.storage, &host, &advisors, id).await {
                Ok(end) => tracing::info!(campaign = %id.0, ?end, "execution terminee"),
                Err(error) => {
                    tracing::error!(campaign = %id.0, %error, "execution en echec");
                    return;
                }
            }
            drop(claim);
            // Reprise demandée avant la fin de cette exécution : elle n'a pas pu être lancée.
            let resumed = state
                .storage
                .campaign(id)
                .await
                .is_ok_and(|c| c.state == CampaignState::Running);
            if !resumed {
                return;
            }
        }
    });
}

/// Arrête en arrière-plan les conteneurs d'une campagne annulée, puis supprime ses dépendances.
/// L'ordre est répété : un conteneur peut être en cours de création au premier envoi.
pub(crate) fn stop(state: &Arc<AppState>, id: CampaignId) {
    let state = Arc::clone(state);
    tokio::spawn(async move {
        let host = Gateway {
            socket: &state.config.gateway_socket,
        };
        while state.executions.is_active(id) {
            let kill = GatewayOperation::RunnerKill { campaign_id: id };
            if let Err(error) = host.call(kill, CONTROL_TIMEOUT).await {
                tracing::warn!(campaign = %id.0, %error, "arret");
            }
            tokio::time::sleep(KILL_INTERVAL).await;
        }
        let release = GatewayOperation::RunnerRelease { campaign_id: id };
        if let Err(error) = host.call(release, CONTROL_TIMEOUT).await {
            tracing::warn!(campaign = %id.0, %error, "nettoyage");
        }
    });
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, thread};

    use uuid::Uuid;

    use super::*;

    /// Une seconde réservation de la même campagne est refusée sans bloquer le registre.
    #[test]
    fn a_second_claim_is_refused_without_deadlock() {
        let (done, wait) = mpsc::channel();
        thread::spawn(move || {
            let executions = Executions::default();
            let id = CampaignId(Uuid::new_v4());
            let first = executions.claim(id);
            let second = executions.claim(id);
            let refused = first.is_some() && second.is_none() && executions.is_active(id);
            drop(first);
            let released = !executions.is_active(id) && executions.claim(id).is_some();
            let _ = done.send(refused && released);
        });
        assert_eq!(wait.recv_timeout(Duration::from_secs(10)), Ok(true));
    }
}
