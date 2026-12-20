//! Une seule étape à la fois par campagne.
//!
//! L'application exécute les étapes d'une campagne l'une après l'autre. Si une étape est demandée
//! alors qu'une autre tourne encore, celle-ci est orpheline : l'application s'est arrêtée ou a
//! cessé de l'attendre. Elle est arrêtée, et sa fin attendue, avant de lancer la nouvelle : deux
//! étapes ne peuvent pas écrire la même archive de dépendances.

use std::{
    collections::HashMap,
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use qmp_contracts::{api::CampaignId, gateway::GatewayErrorCode};

use crate::Failure;

/// Attente entre deux ordres d'arrêt : le conteneur peut être en cours de création au premier.
const RETRY: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
struct Slot {
    active: bool,
    /// Dernière demande reçue : elle seule peut prendre la place.
    latest: u64,
}

#[derive(Debug, Default)]
struct Slots {
    next: u64,
    by_campaign: HashMap<CampaignId, Slot>,
}

#[derive(Debug, Default)]
pub(crate) struct Runs {
    slots: Mutex<Slots>,
    freed: Condvar,
}

/// Place d'une campagne, rendue à la fin de l'étape quelle qu'en soit l'issue.
pub(crate) struct Claim<'a> {
    runs: &'a Runs,
    campaign: CampaignId,
    ticket: u64,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut slots = self.runs.lock();
        if let Some(slot) = slots.by_campaign.get_mut(&self.campaign) {
            slot.active = false;
            if slot.latest == self.ticket {
                slots.by_campaign.remove(&self.campaign);
            }
        }
        drop(slots);
        self.runs.freed.notify_all();
    }
}

impl Runs {
    fn lock(&self) -> MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Prend la place de la campagne. Occupée : `stop` arrête l'étape en cours, `wait` au plus.
    ///
    /// Échoue avec `busy` si l'étape ne s'arrête pas à temps, ou si une demande plus récente
    /// remplace celle-ci.
    pub(crate) fn claim(
        &self,
        campaign: CampaignId,
        wait: Duration,
        stop: impl Fn() -> Result<(), Failure>,
    ) -> Result<Claim<'_>, Failure> {
        let deadline = Instant::now() + wait;
        let mut slots = self.lock();
        slots.next += 1;
        let ticket = slots.next;
        slots.by_campaign.entry(campaign).or_default().latest = ticket;
        loop {
            let slot = slots.by_campaign.entry(campaign).or_default();
            if slot.latest == ticket && !slot.active {
                slot.active = true;
                return Ok(Claim {
                    runs: self,
                    campaign,
                    ticket,
                });
            }
            if slot.latest != ticket || Instant::now() >= deadline {
                return Err(Failure {
                    code: GatewayErrorCode::Busy,
                    message: "une autre etape de la campagne est en cours".to_owned(),
                    detail: None,
                });
            }
            drop(slots);
            stop()?;
            slots = self.lock();
            let active = |s: &mut Slots| s.by_campaign.get(&campaign).is_some_and(|s| s.active);
            slots = self
                .freed
                .wait_timeout_while(slots, RETRY, active)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        },
        thread,
    };

    use uuid::Uuid;

    use super::*;

    const LONG: Duration = Duration::from_secs(20);

    fn id() -> CampaignId {
        CampaignId(Uuid::new_v4())
    }

    #[test]
    fn a_new_step_waits_for_the_end_of_the_one_it_stops() {
        let (runs, campaign) = (Runs::default(), id());
        let stopped = AtomicBool::new(false);
        let ended = AtomicBool::new(false);
        let first = runs.claim(campaign, LONG, || Ok(())).ok();
        assert!(first.is_some());
        thread::scope(|scope| {
            scope.spawn(|| {
                while !stopped.load(Ordering::SeqCst) {
                    thread::yield_now();
                }
                thread::sleep(Duration::from_millis(100));
                ended.store(true, Ordering::SeqCst);
                drop(first);
            });
            let second = runs.claim(campaign, LONG, || {
                stopped.store(true, Ordering::SeqCst);
                Ok(())
            });
            assert!(second.is_ok() && ended.load(Ordering::SeqCst));
        });
        assert!(runs.lock().by_campaign.is_empty());
    }

    #[test]
    fn other_campaigns_are_never_stopped() {
        let runs = Runs::default();
        let _first = runs.claim(id(), LONG, || Ok(()));
        let stops = AtomicUsize::new(0);
        let other = runs.claim(id(), LONG, || {
            stops.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        assert!(other.is_ok());
        assert_eq!(stops.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_step_that_never_stops_or_a_replaced_request_is_refused() {
        let (runs, campaign) = (Runs::default(), id());
        let first = runs.claim(campaign, LONG, || Ok(())).ok();
        let late = runs.claim(campaign, Duration::ZERO, || Ok(()));
        assert!(late.is_err_and(|e| e.code == GatewayErrorCode::Busy));
        // Une demande en attente cède à une demande plus récente, sans jamais l'arrêter ensuite.
        let (waiting, seen) = mpsc::channel();
        thread::scope(|scope| {
            let runs = &runs;
            let old = scope.spawn(move || {
                runs.claim(campaign, LONG, || {
                    let _ = waiting.send(());
                    Ok(())
                })
                .err()
                .map(|e| e.code)
            });
            assert!(seen.recv_timeout(LONG).is_ok());
            let new = scope.spawn(move || runs.claim(campaign, LONG, || Ok(())).is_ok());
            assert_eq!(old.join().ok().flatten(), Some(GatewayErrorCode::Busy));
            drop(first);
            assert_eq!(new.join().ok(), Some(true));
        });
    }
}
