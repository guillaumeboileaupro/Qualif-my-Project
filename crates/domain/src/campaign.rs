use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Mode de campagne (F04).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CampaignMode {
    /// Tous les contrôles applicables.
    Automatic,
    /// Axes choisis par l'utilisateur.
    Custom,
}

/// Axe de qualification (F05, F06).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Functional,
    Security,
    Robustness,
    Performance,
}

/// Statut d'un contrôle (F09). Aucun statut « certifié » n'existe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ControlStatus {
    Conforme,
    NonConforme,
    NonVerifie,
    NonApplicable,
}

/// État d'une campagne, conforme au diagramme d'états d'ARCHITECTURE.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CampaignState {
    Prepared,
    AwaitingApproval,
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
    Exported,
    Purged,
}

/// Transition refusée par la machine d'états.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("transition interdite : {from:?} -> {to:?}")]
pub struct TransitionError {
    pub from: CampaignState,
    pub to: CampaignState,
}

impl CampaignState {
    /// Transitions autorisées, strictement celles du diagramme d'ARCHITECTURE.md.
    #[must_use]
    pub const fn can_transition_to(self, to: Self) -> bool {
        use CampaignState::{
            AwaitingApproval, Cancelled, Completed, Exported, Failed, Paused, Prepared, Purged,
            Running,
        };
        matches!(
            (self, to),
            (Prepared, AwaitingApproval)
                | (AwaitingApproval | Paused, Running)
                | (Running, Paused | Completed | Failed | Cancelled)
                | (Completed, Exported)
                | (Exported, Purged)
        )
    }

    /// # Errors
    /// Renvoie [`TransitionError`] si la transition n'est pas dans le diagramme.
    pub const fn transition_to(self, to: Self) -> Result<Self, TransitionError> {
        if self.can_transition_to(to) {
            Ok(to)
        } else {
            Err(TransitionError { from: self, to })
        }
    }

    /// Nom stable, identique à la sérialisation JSON (persistance, journaux).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Exported => "exported",
            Self::Purged => "purged",
        }
    }

    /// Inverse de [`Self::as_str`].
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        use CampaignState::{
            AwaitingApproval, Cancelled, Completed, Exported, Failed, Paused, Prepared, Purged,
            Running,
        };
        [
            Prepared,
            AwaitingApproval,
            Running,
            Paused,
            Completed,
            Failed,
            Cancelled,
            Exported,
            Purged,
        ]
        .into_iter()
        .find(|s| s.as_str() == value)
    }

    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Failed | Self::Cancelled | Self::Purged)
    }
}

#[cfg(test)]
mod tests {
    use super::CampaignState::{self, *};

    const ALL: [CampaignState; 9] = [
        Prepared,
        AwaitingApproval,
        Running,
        Paused,
        Completed,
        Failed,
        Cancelled,
        Exported,
        Purged,
    ];

    #[test]
    fn exactly_the_documented_transitions_are_allowed() {
        let allowed = [
            (Prepared, AwaitingApproval),
            (AwaitingApproval, Running),
            (Running, Paused),
            (Paused, Running),
            (Running, Completed),
            (Running, Failed),
            (Running, Cancelled),
            (Completed, Exported),
            (Exported, Purged),
        ];
        for from in ALL {
            for to in ALL {
                assert_eq!(
                    from.can_transition_to(to),
                    allowed.contains(&(from, to)),
                    "{from:?} -> {to:?}"
                );
            }
        }
    }

    #[test]
    fn as_str_matches_serde_and_round_trips() {
        for state in ALL {
            assert_eq!(
                serde_json::to_value(state).ok(),
                Some(serde_json::Value::from(state.as_str()))
            );
            assert_eq!(CampaignState::parse(state.as_str()), Some(state));
        }
        assert_eq!(CampaignState::parse("certified"), None);
    }

    #[test]
    fn running_requires_approval() {
        assert!(Prepared.transition_to(Running).is_err());
    }

    #[test]
    fn terminal_states_have_no_exit() {
        for from in ALL.into_iter().filter(|s| s.is_terminal()) {
            assert!(
                ALL.iter().all(|&to| !from.can_transition_to(to)),
                "{from:?}"
            );
        }
    }
}
