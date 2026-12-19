#[cfg(verus_only)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(verus_only), derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(not(verus_only), serde(rename_all = "snake_case"))]
#[cfg_attr(verus_only, verus_verify)]
pub enum PeriodStatus {
    Open,
    SoftClosed,
    Closed,
}

impl PeriodStatus {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures
            (result == PeriodStatus::Closed) ==
                (requested == PeriodStatus::Closed || (self == PeriodStatus::Closed && !reopening)),
            self != PeriodStatus::Closed || reopening ==> result == requested,
    ))]
    pub fn transition(self, requested: Self, reopening: bool) -> Self {
        match self {
            Self::Closed if !reopening => Self::Closed,
            _ => requested,
        }
    }

    #[cfg_attr(verus_only, verus_spec(result =>
        ensures
            result == (self == PeriodStatus::Open || (self == PeriodStatus::SoftClosed && can_close)),
            self == PeriodStatus::Closed ==> !result,
    ))]
    pub fn writable(self, can_close: bool) -> bool {
        match self {
            Self::Open => true,
            Self::SoftClosed => can_close,
            Self::Closed => false,
        }
    }
}
