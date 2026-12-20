//! Accounting period close finality and write permission transitions.

#[cfg(verus_only)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum PeriodState {
    Open,
    SoftClosed,
    Closed,
}

impl PeriodState {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures
            (result == PeriodState::Closed) ==
                (requested == PeriodState::Closed || (self == PeriodState::Closed && !reopening)),
            self != PeriodState::Closed || reopening ==> result == requested,
    ))]
    pub fn transition(self, requested: Self, reopening: bool) -> Self {
        match self {
            Self::Closed if !reopening => Self::Closed,
            _ => requested,
        }
    }

    #[cfg_attr(verus_only, verus_spec(result =>
        ensures
            result == (self == PeriodState::Open || (self == PeriodState::SoftClosed && can_close)),
            self == PeriodState::Closed ==> !result,
    ))]
    pub fn writable(self, can_close: bool) -> bool {
        match self {
            Self::Open => true,
            Self::SoftClosed => can_close,
            Self::Closed => false,
        }
    }
}
