use std::fmt;

use serde::{Deserialize, Serialize};

use crate::money::Currency;

macro_rules! id_newtype {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new(s: impl Into<String>) -> Self {
                Self(s.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.to_string())
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                Self(s)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_newtype!(CompanyCode, "Legal entity / SAP Company Code (e.g. US01, DE01, MX01).");
id_newtype!(PlantId, "Manufacturing or distribution plant identifier (e.g. US-01, DE-01, MX-01).");
id_newtype!(StorageLocation, "Warehouse or storage location inside a plant (e.g. RAW, WIP, FG, Q-PROJ).");
id_newtype!(BinId, "Physical warehouse bin or drawer location.");
id_newtype!(CostCenter, "Managerial accounting cost center.");
id_newtype!(WbsId, "Engineer-to-Order project or Work Breakdown Structure element ID.");
id_newtype!(PartId, "Permanent part / material master identifier.");
id_newtype!(Revision, "Engineering revision identifier (e.g. A, B, C or 01, 02).");
id_newtype!(LotId, "Inventory batch / lot identifier.");
id_newtype!(SerialNo, "Unique serialized unit identifier.");
id_newtype!(VendorId, "Supplier / vendor master identifier.");
id_newtype!(CustomerId, "Customer master identifier.");

/// Indicates whether an entity operates natively on BOMCAD or is federated from legacy SAP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErpOrigin {
    Native,
    SapR3,
    SapS4Hana,
    SapBusinessOne,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyProfile {
    pub code: CompanyCode,
    pub legal_name: String,
    pub country_iso2: String,
    pub functional_currency: Currency,
    pub tax_id: String,
    pub fiscal_year_start_month: u8,
    pub erp_origin: ErpOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlantProfile {
    pub id: PlantId,
    pub company: CompanyCode,
    pub name: String,
    pub city: String,
    pub country_iso2: String,
    pub calendar_id: String,
    pub default_storage_location: StorageLocation,
}
