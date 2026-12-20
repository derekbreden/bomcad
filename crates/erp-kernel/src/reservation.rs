//! Inventory reservation and available-to-promise (ATP) conservation laws.
//!
//! Proves that reserved stock never exceeds on-hand stock, available stock equals
//! `on_hand - reserved`, reserving/releasing preserves `on_hand`, issuing unreserved
//! stock never encroaches on reservations, and fulfilling reserved stock leaves
//! unreserved availability unchanged.

#[cfg(verus_only)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum ReservationError {
    ZeroQuantity,
    CorruptState { on_hand: u128, reserved: u128 },
    InsufficientAvailable { available: u128, requested: u128 },
    InsufficientReserved { reserved: u128, requested: u128 },
}

/// Proof-carrying stock balance where `reserved <= on_hand` and
/// `available == on_hand - reserved`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
#[must_use]
pub struct StockAvailability {
    on_hand: u128,
    reserved: u128,
    available: u128,
}

#[cfg(verus_only)]
verus! {
    impl StockAvailability {
        pub closed spec fn spec_on_hand(&self) -> u128 {
            self.on_hand
        }

        pub closed spec fn spec_reserved(&self) -> u128 {
            self.reserved
        }

        pub closed spec fn spec_available(&self) -> u128 {
            self.available
        }

        pub open spec fn well_formed(&self) -> bool {
            self.spec_reserved() <= self.spec_on_hand()
                && self.spec_available() as int
                    == self.spec_on_hand() as int - self.spec_reserved() as int
        }
    }
}

impl StockAvailability {
    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_on_hand()))]
    pub fn on_hand(&self) -> u128 {
        self.on_hand
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_reserved()))]
    pub fn reserved(&self) -> u128 {
        self.reserved
    }

    #[cfg_attr(verus_only, verus_spec(out => ensures out == self.spec_available()))]
    pub fn available(&self) -> u128 {
        self.available
    }
}

#[cfg_attr(verus_only, verus_spec(out =>
    ensures
        reserved > on_hand ==> matches!(out, Err(ReservationError::CorruptState { .. })),
        reserved <= on_hand ==> match out {
            Ok(s) => s.well_formed()
                && s.spec_on_hand() == on_hand
                && s.spec_reserved() == reserved
                && s.spec_available() as int == on_hand as int - reserved as int,
            Err(_) => false,
        },
))]
pub fn available(on_hand: u128, reserved: u128) -> Result<StockAvailability, ReservationError> {
    if reserved > on_hand {
        return Err(ReservationError::CorruptState { on_hand, reserved });
    }
    Ok(StockAvailability {
        on_hand,
        reserved,
        available: on_hand - reserved,
    })
}

#[cfg_attr(verus_only, verus_spec(out =>
    ensures
        qty == 0 ==> matches!(out, Err(ReservationError::ZeroQuantity)),
        qty > 0 && reserved > on_hand ==> matches!(out, Err(ReservationError::CorruptState { .. })),
        qty > 0 && reserved <= on_hand && qty > on_hand - reserved ==>
            matches!(out, Err(ReservationError::InsufficientAvailable { .. })),
        qty > 0 && reserved <= on_hand && qty <= on_hand - reserved ==> match out {
            Ok(s) => s.well_formed()
                && s.spec_on_hand() == on_hand
                && s.spec_reserved() as int == reserved as int + qty as int
                && s.spec_available() as int == (on_hand as int - reserved as int) - qty as int,
            Err(_) => false,
        },
))]
pub fn reserve(
    on_hand: u128,
    reserved: u128,
    qty: u128,
) -> Result<StockAvailability, ReservationError> {
    if qty == 0 {
        return Err(ReservationError::ZeroQuantity);
    }
    let cur = available(on_hand, reserved)?;
    if qty > cur.available {
        return Err(ReservationError::InsufficientAvailable {
            available: cur.available,
            requested: qty,
        });
    }
    let new_reserved = reserved + qty;
    Ok(StockAvailability {
        on_hand,
        reserved: new_reserved,
        available: on_hand - new_reserved,
    })
}

#[cfg_attr(verus_only, verus_spec(out =>
    ensures
        qty == 0 ==> matches!(out, Err(ReservationError::ZeroQuantity)),
        qty > 0 && reserved > on_hand ==> matches!(out, Err(ReservationError::CorruptState { .. })),
        qty > 0 && reserved <= on_hand && qty > reserved ==>
            matches!(out, Err(ReservationError::InsufficientReserved { .. })),
        qty > 0 && reserved <= on_hand && qty <= reserved ==> match out {
            Ok(s) => s.well_formed()
                && s.spec_on_hand() == on_hand
                && s.spec_reserved() as int == reserved as int - qty as int
                && s.spec_available() as int == (on_hand as int - reserved as int) + qty as int,
            Err(_) => false,
        },
))]
pub fn release(
    on_hand: u128,
    reserved: u128,
    qty: u128,
) -> Result<StockAvailability, ReservationError> {
    if qty == 0 {
        return Err(ReservationError::ZeroQuantity);
    }
    let _cur = available(on_hand, reserved)?;
    if qty > reserved {
        return Err(ReservationError::InsufficientReserved {
            reserved,
            requested: qty,
        });
    }
    let new_reserved = reserved - qty;
    Ok(StockAvailability {
        on_hand,
        reserved: new_reserved,
        available: on_hand - new_reserved,
    })
}

#[cfg_attr(verus_only, verus_spec(out =>
    ensures
        qty == 0 ==> matches!(out, Err(ReservationError::ZeroQuantity)),
        qty > 0 && reserved > on_hand ==> matches!(out, Err(ReservationError::CorruptState { .. })),
        qty > 0 && reserved <= on_hand && qty > on_hand - reserved ==>
            matches!(out, Err(ReservationError::InsufficientAvailable { .. })),
        qty > 0 && reserved <= on_hand && qty <= on_hand - reserved ==> match out {
            Ok(s) => s.well_formed()
                && s.spec_on_hand() as int == on_hand as int - qty as int
                && s.spec_reserved() == reserved
                && s.spec_available() as int == (on_hand as int - reserved as int) - qty as int,
            Err(_) => false,
        },
))]
pub fn issue_unreserved(
    on_hand: u128,
    reserved: u128,
    qty: u128,
) -> Result<StockAvailability, ReservationError> {
    if qty == 0 {
        return Err(ReservationError::ZeroQuantity);
    }
    let cur = available(on_hand, reserved)?;
    if qty > cur.available {
        return Err(ReservationError::InsufficientAvailable {
            available: cur.available,
            requested: qty,
        });
    }
    let new_on_hand = on_hand - qty;
    Ok(StockAvailability {
        on_hand: new_on_hand,
        reserved,
        available: new_on_hand - reserved,
    })
}

#[cfg_attr(verus_only, verus_spec(out =>
    ensures
        qty == 0 ==> matches!(out, Err(ReservationError::ZeroQuantity)),
        qty > 0 && reserved > on_hand ==> matches!(out, Err(ReservationError::CorruptState { .. })),
        qty > 0 && reserved <= on_hand && qty > reserved ==>
            matches!(out, Err(ReservationError::InsufficientReserved { .. })),
        qty > 0 && reserved <= on_hand && qty <= reserved ==> match out {
            Ok(s) => s.well_formed()
                && s.spec_on_hand() as int == on_hand as int - qty as int
                && s.spec_reserved() as int == reserved as int - qty as int
                && s.spec_available() as int == on_hand as int - reserved as int,
            Err(_) => false,
        },
))]
pub fn fulfill_reserved(
    on_hand: u128,
    reserved: u128,
    qty: u128,
) -> Result<StockAvailability, ReservationError> {
    if qty == 0 {
        return Err(ReservationError::ZeroQuantity);
    }
    let _cur = available(on_hand, reserved)?;
    if qty > reserved {
        return Err(ReservationError::InsufficientReserved {
            reserved,
            requested: qty,
        });
    }
    let new_on_hand = on_hand - qty;
    let new_reserved = reserved - qty;
    Ok(StockAvailability {
        on_hand: new_on_hand,
        reserved: new_reserved,
        available: new_on_hand - new_reserved,
    })
}
