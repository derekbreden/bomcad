//! Production-realistic S/4HANA 2023 test fixture: **Nordhavn Marine Propulsion GmbH & Co. KG (`NHP`)**,
//! Client `300` (`DE10` EUR / `US10` USD / `NO10` NOK, Non-Calendar Fiscal Year Variant `V3` Apr–Mar,
//! Group Currency `EUR`, `SAPHANADB.*` schema-qualified tables, strict `DD03L` column names,
//! all 14 formerly-phantom tables, 30+ real S/4HANA tables, and fail-closed GDPR HR/Security tables).

use std::fs;
use std::path::Path;

use rusqlite::Connection;

use crate::error::{SapBridgeError, SapBridgeResult};
use crate::hana::source::SqliteHanaMirrorSource;

fn exec_schema_sql(conn: &Connection, schema_prefix: Option<&str>, sql: &str) -> SapBridgeResult<()> {
    let rewritten = if let Some(prefix) = schema_prefix {
        // Prefix every `CREATE TABLE "X"` and `INSERT INTO "X"` with `"<PREFIX>.X"`.
        let p = prefix.trim().to_ascii_uppercase();
        sql.replace("CREATE TABLE \"", &format!("CREATE TABLE \"{p}."))
            .replace("INSERT INTO \"", &format!("INSERT INTO \"{p}."))
    } else {
        sql.to_string()
    };
    conn.execute_batch(&rewritten)
        .map_err(|e| SapBridgeError::Validation(format!("NHP fixture SQL failed: {e}")))
}

/// Populates a SQLite HANA mirror with the complete Nordhavn Marine Propulsion (`NHP`) Client `300`
/// S/4HANA 2023 dataset. Pass `schema_prefix = Some("SAPHANADB")` to create schema-qualified table
/// names (`SAPHANADB.ACDOCA`, etc.) or `None` for bare table names.
pub fn populate_nhp_sqlite_with_prefix(
    conn: &Connection,
    schema_prefix: Option<&str>,
) -> SapBridgeResult<()> {
    // 1. Basis, Organization, Multi-CoA, Fiscal Variant V3 (Apr-Mar), OB52, VAT, T093, FX
    exec_schema_sql(
        conn,
        schema_prefix,
        r#"
        CREATE TABLE "T000" ("MANDT" TEXT, "MTEXT" TEXT, "ORT01" TEXT, "MWAER" TEXT, "CCCATEGORY" TEXT);
        INSERT INTO "T000" VALUES
          ('000', 'SAP Reference Client', 'Walldorf', 'EUR', 'S'),
          ('200', 'NHP QA Sandbox', 'Hamburg', 'EUR', 'T'),
          ('300', 'Nordhavn Marine Propulsion PROD', 'Hamburg', 'EUR', 'P');

        CREATE TABLE "FINSC_LEDGER" ("MANDT" TEXT, "RLDNR" TEXT, "XLEADING" TEXT, "LTEXT" TEXT, "APPL" TEXT);
        INSERT INTO "FINSC_LEDGER" VALUES
          ('300', '0L', 'X', 'IFRS Leading Ledger', 'FI'),
          ('300', '2L', '', 'Local Statutory GAAP (HGB/NGAAP)', 'FI');

        CREATE TABLE "T001" ("MANDT" TEXT, "BUKRS" TEXT, "BUTXT" TEXT, "ORT01" TEXT, "LAND1" TEXT, "WAERS" TEXT, "KTOPL" TEXT, "PERIV" TEXT);
        INSERT INTO "T001" VALUES
          ('300', 'DE10', 'Nordhavn Marine Propulsion GmbH', 'Hamburg', 'DE', 'EUR', 'SKR04', 'V3'),
          ('300', 'US10', 'Nordhavn Propulsion Americas Inc.', 'Houston', 'US', 'USD', 'YCOA', 'V3'),
          ('300', 'NO10', 'Nordhavn Marine AS', 'Bergen', 'NO', 'NOK', 'NS4102', 'V3'),
          ('200', 'ZZ99', 'Decoy QA Company', 'Nowhere', 'DE', 'EUR', 'SKR04', 'K4');

        CREATE TABLE "T001K" ("MANDT" TEXT, "BWKEY" TEXT, "BUKRS" TEXT);
        INSERT INTO "T001K" VALUES
          ('300', 'DE11', 'DE10'),
          ('300', 'DE12', 'DE10'),
          ('300', 'US11', 'US10'),
          ('300', 'NO11', 'NO10');

        CREATE TABLE "T001W" ("MANDT" TEXT, "WERKS" TEXT, "NAME1" TEXT, "BWKEY" TEXT, "ORT01" TEXT, "LAND1" TEXT);
        INSERT INTO "T001W" VALUES
          ('300', 'DE11', 'Hamburg Thruster Works', 'DE11', 'Hamburg', 'DE'),
          ('300', 'DE12', 'Kiel Gearbox Foundry', 'DE12', 'Kiel', 'DE'),
          ('300', 'US11', 'Houston Service Center', 'US11', 'Houston', 'US'),
          ('300', 'NO11', 'Bergen Offshore Yard', 'NO11', 'Bergen', 'NO');

        CREATE TABLE "T001L" ("MANDT" TEXT, "WERKS" TEXT, "LGORT" TEXT, "LGOBE" TEXT);
        INSERT INTO "T001L" VALUES
          ('300', 'DE11', '0001', 'Main Component Warehouse'),
          ('300', 'DE12', '0001', 'Foundry Raw Castings'),
          ('300', 'US11', '0001', 'Houston Spares Hub'),
          ('300', 'NO11', '0001', 'Bergen Yard Quayside');

        CREATE TABLE "TVKO" ("MANDT" TEXT, "VKORG" TEXT, "BUKRS" TEXT, "WAERS" TEXT);
        INSERT INTO "TVKO" VALUES
          ('300', '1000', 'DE10', 'EUR'),
          ('300', '2000', 'US10', 'USD'),
          ('300', '3000', 'NO10', 'NOK');

        CREATE TABLE "T009" ("MANDT" TEXT, "PERIV" TEXT, "XJABH" TEXT, "ANZBP" INTEGER, "ANZSP" INTEGER);
        INSERT INTO "T009" VALUES
          ('300', 'V3', '', 12, 4);

        CREATE TABLE "T009B" ("MANDT" TEXT, "PERIV" TEXT, "BDATJ" TEXT, "BUMON" INTEGER, "BUTAG" INTEGER, "POPER" INTEGER, "RELJR" INTEGER);
        INSERT INTO "T009B" VALUES
          ('300', 'V3', '0000', 1, 31, 10, 0),
          ('300', 'V3', '0000', 2, 28, 11, 0),
          ('300', 'V3', '0000', 3, 31, 12, 0),
          ('300', 'V3', '0000', 4, 30, 1, 1),
          ('300', 'V3', '0000', 5, 31, 2, 1),
          ('300', 'V3', '0000', 6, 30, 3, 1),
          ('300', 'V3', '0000', 7, 31, 4, 1),
          ('300', 'V3', '0000', 8, 31, 5, 1),
          ('300', 'V3', '0000', 9, 30, 6, 1),
          ('300', 'V3', '0000', 10, 31, 7, 1),
          ('300', 'V3', '0000', 11, 30, 8, 1),
          ('300', 'V3', '0000', 12, 31, 9, 1);

        CREATE TABLE "T001B" ("MANDT" TEXT, "RRCTY" TEXT, "BUKRS" TEXT, "MKOAR" TEXT, "BKONT" TEXT, "VKONT" TEXT, "FRYE1" INTEGER, "FRPE1" INTEGER, "TOYE1" INTEGER, "TOPE1" INTEGER);
        INSERT INTO "T001B" VALUES
          ('300', '0', 'DE10', '+', '', 'ZZZZZZZZZZ', 2027, 1, 2027, 4),
          ('300', '0', 'NO10', '+', '', 'ZZZZZZZZZZ', 2027, 1, 2027, 4);

        CREATE TABLE "T007A" ("MANDT" TEXT, "KALSM" TEXT, "MWSKZ" TEXT, "MWART" TEXT, "KBETR" TEXT);
        INSERT INTO "T007A" VALUES
          ('300', 'TAXDE', 'V1', 'V', '19.00'),
          ('300', 'TAXDE', 'A0', 'A', '0.00'),
          ('300', 'TAXNO', 'N1', 'V', '25.00');

        CREATE TABLE "T007S" ("MANDT" TEXT, "SPRAS" TEXT, "KALSM" TEXT, "MWSKZ" TEXT, "TEXT1" TEXT);
        INSERT INTO "T007S" VALUES
          ('300', 'E', 'TAXDE', 'V1', 'German Input VAT 19%'),
          ('300', 'E', 'TAXDE', 'A0', 'Zero-Rated Maritime Export'),
          ('300', 'E', 'TAXNO', 'N1', 'Norwegian MVA 25%');

        CREATE TABLE "T093" ("MANDT" TEXT, "AFAPL" TEXT, "AFABE" TEXT, "ACC_PRINCIPLE" TEXT, "RLDNR" TEXT, "AFABTXT" TEXT);
        INSERT INTO "T093" VALUES
          ('300', 'DE10', '01', 'HGB', '2L', 'HGB Statutory Local Book'),
          ('300', 'DE10', '32', 'IFRS', '0L', 'IFRS Group Leading Ledger');

        CREATE TABLE "T141" ("MANDT" TEXT, "MMSTA" TEXT, "DEINK" TEXT, "DFERT" TEXT);
        INSERT INTO "T141" VALUES
          ('300', '01', '', ''),
          ('300', '04', 'B', 'B');

        CREATE TABLE "T141T" ("MANDT" TEXT, "SPRAS" TEXT, "MMSTA" TEXT, "MTSTB" TEXT);
        INSERT INTO "T141T" VALUES
          ('300', 'D', '04', 'Gesperrt fuer Einkauf und Fertigung'),
          ('300', 'E', '04', 'Blocked for Procurement and Production');

        CREATE TABLE "TCURX" ("CURRKEY" TEXT, "CURRDEC" INTEGER);
        INSERT INTO "TCURX" VALUES ('JPY', 0), ('NOK', 2);

        CREATE TABLE "TCURR" ("MANDT" TEXT, "KURST" TEXT, "FCURR" TEXT, "TCURR" TEXT, "GDATU" TEXT, "UKURS" TEXT);
        INSERT INTO "TCURR" VALUES
          ('300', 'M', 'EUR', 'USD', '79739384', '1.10000'),
          ('300', 'M', 'EUR', 'NOK', '79739384', '11.50000'),
          ('300', 'M', 'USD', 'NOK', '79739384', '10.50000'),
          ('300', 'M', 'JPY', 'EUR', '79739384', '-165.00000');

        CREATE TABLE "TCURF" ("MANDT" TEXT, "KURST" TEXT, "FCURR" TEXT, "TCURR" TEXT, "GDATU" TEXT, "FFACT" TEXT, "TFACT" TEXT);
        INSERT INTO "TCURF" VALUES
          ('300', 'M', 'JPY', 'EUR', '79739384', '1', '1');

        CREATE TABLE "T006A" ("MANDT" TEXT, "SPRAS" TEXT, "MSEHI" TEXT, "MSEH3" TEXT, "MSEHT" TEXT);
        INSERT INTO "T006A" VALUES
          ('300', 'D', 'ST', 'ST', 'Stueck'),
          ('300', 'E', 'ST', 'PC', 'Piece'),
          ('300', 'E', 'H', 'HR', 'Hour');
        "#,
    )?;

    // 2. Standard S/4HANA Business Partners + CVI (PARTNER_GUID + CUSTOMER/VENDOR) + TIBAN + ADRC/ADR2/ADR6
    exec_schema_sql(
        conn,
        schema_prefix,
        r#"
        CREATE TABLE "BUT000" ("CLIENT" TEXT, "PARTNER" TEXT, "PARTNER_GUID" TEXT, "TYPE" TEXT, "NAME_ORG1" TEXT, "NAME_FIRST" TEXT, "NAME_LAST" TEXT, "BIRTHDT" TEXT);
        INSERT INTO "BUT000" VALUES
          ('300', '0010000100', 'GUID-CUST-MAERSK-01', '2', 'Nordic Offshore Shipping ASA', '', '', ''),
          ('300', '0020000200', 'GUID-VEND-KOBELCO-01', '2', 'Kobe Marine Castings KK', '', '', ''),
          ('300', '0030000300', 'GUID-PERSON-CAPT-01', '1', '', 'Henrik', 'Lindqvist', '19740812');

        CREATE TABLE "BUT100" ("CLIENT" TEXT, "PARTNER" TEXT, "RLTYP" TEXT);
        INSERT INTO "BUT100" VALUES
          ('300', '0010000100', 'FLCU01'),
          ('300', '0020000200', 'FLVN01'),
          ('300', '0030000300', 'BUP001');

        CREATE TABLE "CVI_CUST_LINK" ("CLIENT" TEXT, "PARTNER_GUID" TEXT, "CUSTOMER" TEXT);
        INSERT INTO "CVI_CUST_LINK" VALUES ('300', 'GUID-CUST-MAERSK-01', '0001000100');

        CREATE TABLE "CVI_VEND_LINK" ("CLIENT" TEXT, "PARTNER_GUID" TEXT, "VENDOR" TEXT);
        INSERT INTO "CVI_VEND_LINK" VALUES ('300', 'GUID-VEND-KOBELCO-01', '0002000200');

        CREATE TABLE "BUT020" ("CLIENT" TEXT, "PARTNER" TEXT, "ADDRNUMBER" TEXT);
        INSERT INTO "BUT020" VALUES
          ('300', '0010000100', 'ADDR-100'),
          ('300', '0020000200', 'ADDR-200');

        CREATE TABLE "ADRC" ("CLIENT" TEXT, "ADDRNUMBER" TEXT, "NAME1" TEXT, "CITY1" TEXT, "POST_CODE1" TEXT, "STREET" TEXT, "COUNTRY" TEXT);
        INSERT INTO "ADRC" VALUES
          ('300', 'ADDR-100', 'Nordic Offshore Shipping ASA', 'Oslo', '0150', 'Aker Brygge 14', 'NO'),
          ('300', 'ADDR-200', 'Kobe Marine Castings KK', 'Kobe', '650-0001', 'Chuo-ku 2-8', 'JP');

        CREATE TABLE "ADR2" ("CLIENT" TEXT, "ADDRNUMBER" TEXT, "TEL_NUMBER" TEXT, "FLGDEFAULT" TEXT);
        INSERT INTO "ADR2" VALUES
          ('300', 'ADDR-100', '+47-22-555-0199', 'X');

        CREATE TABLE "ADR6" ("CLIENT" TEXT, "ADDRNUMBER" TEXT, "SMTP_ADDR" TEXT, "FLGDEFAULT" TEXT);
        INSERT INTO "ADR6" VALUES
          ('300', 'ADDR-100', 'treasury@nordicoffshore.no', 'X'),
          ('300', 'ADDR-200', 'billing@kobemarine.jp', 'X');

        CREATE TABLE "BUT0BK" ("CLIENT" TEXT, "PARTNER" TEXT, "BKVID" TEXT, "BANKS" TEXT, "BANKL" TEXT, "BANKN" TEXT, "BKONT" TEXT, "KOINH" TEXT);
        INSERT INTO "BUT0BK" VALUES
          ('300', '0020000200', '0001', 'DE', '37040044', '0532013000', '00', 'Kobe Marine Europe Clearing');

        CREATE TABLE "TIBAN" ("MANDT" TEXT, "BANKS" TEXT, "BANKL" TEXT, "BANKN" TEXT, "BKONT" TEXT, "IBAN" TEXT);
        INSERT INTO "TIBAN" VALUES
          ('300', 'DE', '37040044', '0532013000', '00', 'DE89370400440532013000');

        CREATE TABLE "DFKKBPTAXNUM" ("CLIENT" TEXT, "PARTNER" TEXT, "TAXTYPE" TEXT, "TAXNUM" TEXT);
        INSERT INTO "DFKKBPTAXNUM" VALUES
          ('300', '0010000100', 'NO1', 'NO912345678MVA');

        CREATE TABLE "KNA1" ("MANDT" TEXT, "KUNNR" TEXT, "NAME1" TEXT, "ORT01" TEXT, "LAND1" TEXT);
        INSERT INTO "KNA1" VALUES ('300', '0001000100', 'Nordic Offshore Shipping ASA', 'Oslo', 'NO');

        CREATE TABLE "LFA1" ("MANDT" TEXT, "LIFNR" TEXT, "NAME1" TEXT, "ORT01" TEXT, "LAND1" TEXT);
        INSERT INTO "LFA1" VALUES ('300', '0002000200', 'Kobe Marine Castings KK', 'Kobe', 'JP');

        CREATE TABLE "KNB1" ("MANDT" TEXT, "KUNNR" TEXT, "BUKRS" TEXT, "AKONT" TEXT, "ZTERM" TEXT);
        INSERT INTO "KNB1" VALUES
          ('300', '0001000100', 'DE10', '0000140000', 'NT30'),
          ('300', '0001000100', 'NO10', '0000150000', 'NT30');

        CREATE TABLE "LFB1" ("MANDT" TEXT, "LIFNR" TEXT, "BUKRS" TEXT, "AKONT" TEXT, "ZTERM" TEXT);
        INSERT INTO "LFB1" VALUES
          ('300', '0002000200', 'DE10', '0000160000', 'NT45'),
          ('300', '0002000200', 'NO10', '0000240000', 'NT45');

        CREATE TABLE "LFM1" ("MANDT" TEXT, "LIFNR" TEXT, "EKORG" TEXT, "WAERS" TEXT, "ZTERM" TEXT);
        INSERT INTO "LFM1" VALUES ('300', '0002000200', 'DE10', 'USD', 'NT45');

        CREATE TABLE "KNVV" ("MANDT" TEXT, "KUNNR" TEXT, "VKORG" TEXT, "VTWEG" TEXT, "SPART" TEXT, "WAERS" TEXT, "INCO1" TEXT, "ZTERM" TEXT, "LIFSD" TEXT, "FAKSD" TEXT);
        INSERT INTO "KNVV" VALUES ('300', '0001000100', '1000', '10', '00', 'EUR', 'CIF', 'NT30', '', '');

        CREATE TABLE "KNVP" ("MANDT" TEXT, "KUNNR" TEXT, "VKORG" TEXT, "VTWEG" TEXT, "SPART" TEXT, "PARVW" TEXT, "KUNN2" TEXT);
        INSERT INTO "KNVP" VALUES
          ('300', '0001000100', '1000', '10', '00', 'WE', '0001000100'),
          ('300', '0001000100', '1000', '10', '00', 'RE', '0001000100');
        "#,
    )?;

    // 3. Materials, BOM (with STAS deleted line!), Routing (PLAS/PLPO ARBID + KAKO BEGZT/ENDZT/PAUSE/NGRAD/ANZHL),
    //    Inventory (with MARC.TRAME + MBEW/MARD tie-out + WM LQUA/LAGP)
    exec_schema_sql(
        conn,
        schema_prefix,
        r#"
        CREATE TABLE "MARA" ("MANDT" TEXT, "MATNR" TEXT, "MTART" TEXT, "MEINS" TEXT, "MSTAE" TEXT, "ZZ_DNV_CLASS" TEXT);
        INSERT INTO "MARA" VALUES
          ('300', 'NHP-AZI-3500', 'FERT', 'ST', '', 'DNV-1A1-ICE'),
          ('300', 'NHP-GEAR-BEVEL', 'HALB', 'ST', '', 'DNV-GEAR-A'),
          ('300', 'NHP-SEAL-VITON', 'ROH', 'ST', '', 'DNV-SEAL-01'),
          ('300', 'NHP-OBS-BRG', 'ROH', 'ST', '04', 'OBSOLETE'),
          ('000', 'NHP-DECOY-000', 'ROH', 'ST', '', 'DECOY'),
          ('200', 'NHP-DECOY-200', 'ROH', 'ST', '', 'DECOY');

        CREATE TABLE "MAKT" ("MANDT" TEXT, "MATNR" TEXT, "SPRAS" TEXT, "MAKTX" TEXT);
        INSERT INTO "MAKT" VALUES
          ('300', 'NHP-AZI-3500', 'D', 'Azimut-Strahlruder 3.5 MW'),
          ('300', 'NHP-AZI-3500', 'E', 'Azimuth Thruster 3.5 MW'),
          ('300', 'NHP-GEAR-BEVEL', 'E', 'Spiral Bevel Gear Set'),
          ('300', 'NHP-SEAL-VITON', 'E', 'North Sea Lip Shaft Seal'),
          ('300', 'NHP-OBS-BRG', 'E', 'Obsolete Bronze Bearing');

        CREATE TABLE "MARC" (
          "MANDT" TEXT, "MATNR" TEXT, "WERKS" TEXT, "DISMM" TEXT, "PLIFZ" INTEGER, "EISBE" TEXT,
          "BESKZ" TEXT, "SOBSL" TEXT, "MMSTA" TEXT, "REVLV" TEXT, "TRAME" TEXT,
          "DISLS" TEXT, "BSTMI" TEXT, "BSTMA" TEXT, "BSTRF" TEXT, "MINBE" TEXT, "MABST" TEXT, "DZEIT" INTEGER, "WEBAZ" INTEGER, "LVORM" TEXT
        );
        INSERT INTO "MARC" VALUES
          ('300', 'NHP-AZI-3500', 'DE11', 'PD', 45, '1', 'E', '', '', 'C', '0', 'EX', '1', '5', '1', '1', '6', 30, 2, ''),
          ('300', 'NHP-GEAR-BEVEL', 'DE11', 'PD', 21, '2', 'E', '', '', 'B', '4', 'MB', '2', '20', '2', '4', '25', 14, 1, ''),
          ('300', 'NHP-SEAL-VITON', 'DE11', 'VB', 10, '10', 'F', '', '', 'A', '0', 'HB', '10', '100', '5', '20', '120', 0, 1, ''),
          ('300', 'NHP-OBS-BRG', 'DE11', 'ND', 30, '0', 'F', '', '04', 'A', '0', 'EX', '0', '0', '0', '0', '0', 0, 0, '');

        CREATE TABLE "MBEW" ("MANDT" TEXT, "MATNR" TEXT, "BWKEY" TEXT, "BWTAR" TEXT, "VPRSV" TEXT, "STPRS" TEXT, "VERPR" TEXT, "PEINH" TEXT, "LBKUM" TEXT, "SALK3" TEXT, "WAERS" TEXT);
        INSERT INTO "MBEW" VALUES
          ('300', 'NHP-AZI-3500', 'DE11', '', 'S', '420000.00', '420000.00', '1', '2', '840000.00', 'EUR'),
          ('300', 'NHP-GEAR-BEVEL', 'DE11', '', 'S', '38000.00', '38000.00', '1', '10', '380000.00', 'EUR'),
          ('300', 'NHP-SEAL-VITON', 'DE11', '', 'V', '1200.00', '1250.00', '1', '40', '50000.00', 'EUR');

        CREATE TABLE "MARD" ("MANDT" TEXT, "MATNR" TEXT, "WERKS" TEXT, "LGORT" TEXT, "LABST" TEXT, "INSME" TEXT, "SPEME" TEXT, "RETME" TEXT, "UMLME" TEXT);
        INSERT INTO "MARD" VALUES
          ('300', 'NHP-AZI-3500', 'DE11', '0001', '2', '0', '0', '0', '0'),
          ('300', 'NHP-GEAR-BEVEL', 'DE11', '0001', '6', '0', '0', '0', '0'),
          ('300', 'NHP-SEAL-VITON', 'DE11', '0001', '35', '5', '0', '0', '0');

        CREATE TABLE "LQUA" ("MANDT" TEXT, "LGNUM" TEXT, "LGTYP" TEXT, "LGPLA" TEXT, "MATNR" TEXT, "WERKS" TEXT, "LGORT" TEXT, "CHARG" TEXT, "GESME" TEXT, "VERME" TEXT, "BESTQ" TEXT, "MEINS" TEXT);
        INSERT INTO "LQUA" VALUES
          ('300', 'DE1', '001', 'A-04-02', 'NHP-GEAR-BEVEL', 'DE11', '0001', '', '6', '6', '', 'ST'),
          ('300', 'DE1', '002', 'B-01-01', 'NHP-SEAL-VITON', 'DE11', '0001', 'LOT-NS-01', '35', '35', '', 'ST');

        CREATE TABLE "LAGP" ("MANDT" TEXT, "LGNUM" TEXT, "LGTYP" TEXT, "LGPLA" TEXT, "LGBER" TEXT, "SKZUA" TEXT);
        INSERT INTO "LAGP" VALUES
          ('300', 'DE1', '001', 'A-04-02', 'HEAVY', ''),
          ('300', 'DE1', '002', 'B-01-01', 'SPARES', '');

        CREATE TABLE "MAST" ("MANDT" TEXT, "MATNR" TEXT, "WERKS" TEXT, "STLAN" TEXT, "STLNR" TEXT, "STLAL" TEXT);
        INSERT INTO "MAST" VALUES ('300', 'NHP-AZI-3500', 'DE11', '1', '00009001', '01');

        CREATE TABLE "STKO" ("MANDT" TEXT, "STLTY" TEXT, "STLNR" TEXT, "STLAL" TEXT, "BMENG" TEXT, "BMEIN" TEXT, "STLST" TEXT);
        INSERT INTO "STKO" VALUES ('300', 'M', '00009001', '01', '1', 'ST', '1');

        CREATE TABLE "STPO" ("MANDT" TEXT, "STLTY" TEXT, "STLNR" TEXT, "STLKN" TEXT, "STPOZ" TEXT, "POSNR" TEXT, "IDNRK" TEXT, "MENGE" TEXT, "MEINS" TEXT, "DATUV" TEXT, "AENNR" TEXT);
        INSERT INTO "STPO" VALUES
          ('300', 'M', '00009001', '00000001', '00000001', '0010', 'NHP-GEAR-BEVEL', '2', 'ST', '20250101', ''),
          ('300', 'M', '00009001', '00000002', '00000001', '0020', 'NHP-SEAL-VITON', '4', 'ST', '20250101', ''),
          ('300', 'M', '00009001', '00000003', '00000001', '0030', 'NHP-OBS-BRG', '2', 'ST', '20240101', 'ECO-NHP-01');

        CREATE TABLE "STAS" ("MANDT" TEXT, "STLTY" TEXT, "STLNR" TEXT, "STLAL" TEXT, "STLKN" TEXT, "LKENZ" TEXT);
        INSERT INTO "STAS" VALUES
          ('300', 'M', '00009001', '01', '00000001', ''),
          ('300', 'M', '00009001', '01', '00000002', ''),
          ('300', 'M', '00009001', '01', '00000003', 'X');

        CREATE TABLE "CRHD" ("MANDT" TEXT, "OBJTY" TEXT, "OBJID" TEXT, "WERKS" TEXT, "ARBPL" TEXT, "KAPID" TEXT, "LVORM" TEXT);
        INSERT INTO "CRHD" VALUES ('300', 'A', '10000042', 'DE11', 'NILES-G1', 'KAP-0042', '');

        CREATE TABLE "CRTX" ("MANDT" TEXT, "OBJTY" TEXT, "OBJID" TEXT, "SPRAS" TEXT, "KTEXT" TEXT);
        INSERT INTO "CRTX" VALUES
          ('300', 'A', '10000042', 'D', 'Niles Zahnflankenschleifmaschine'),
          ('300', 'A', '10000042', 'E', 'Niles ZP24 Gear Grinder');

        CREATE TABLE "KAKO" ("MANDT" TEXT, "KAPID" TEXT, "BEGZT" TEXT, "ENDZT" TEXT, "PAUSE" TEXT, "NGRAD" TEXT, "ANZHL" INTEGER);
        INSERT INTO "KAKO" VALUES ('300', 'KAP-0042', '060000', '220000', '010000', '90', 2);

        CREATE TABLE "PLKO" ("MANDT" TEXT, "PLNTY" TEXT, "PLNNR" TEXT, "PLNAL" TEXT, "WERKS" TEXT, "KTEXT" TEXT, "MATNR" TEXT);
        INSERT INTO "PLKO" VALUES ('300', 'N', '50000100', '01', 'DE11', 'Azimuth Thruster Gear Machining', 'NHP-AZI-3500');

        CREATE TABLE "PLAS" ("MANDT" TEXT, "PLNTY" TEXT, "PLNNR" TEXT, "PLNAL" TEXT, "PLNKN" TEXT, "LOEKZ" TEXT);
        INSERT INTO "PLAS" VALUES ('300', 'N', '50000100', '01', '00000001', '');

        CREATE TABLE "PLPO" ("MANDT" TEXT, "PLNTY" TEXT, "PLNNR" TEXT, "PLNKN" TEXT, "VORNR" TEXT, "ARBID" TEXT, "STEUS" TEXT, "LTXA1" TEXT, "BMSCH" TEXT, "VGW01" TEXT, "VGE01" TEXT, "VGW02" TEXT, "VGE02" TEXT);
        INSERT INTO "PLPO" VALUES
          ('300', 'N', '50000100', '00000001', '0010', '10000042', 'PP02', 'Finish grind bevel teeth', '1', '1.500', 'H', '4.000', 'H');
        "#,
    )?;

    // 4. SD (TVKO VKORG!=BUKRS, PRCD_ELEMENTS KRECH='A' JPY, UKM_ITEM, LIKP WBSTK, VBRK/VBRP, FPLA/FPLT)
    exec_schema_sql(
        conn,
        schema_prefix,
        r#"
        CREATE TABLE "VBAK" ("MANDT" TEXT, "VBELN" TEXT, "AUART" TEXT, "VKORG" TEXT, "BUKRS_VF" TEXT, "KUNNR" TEXT, "WAERK" TEXT, "NETWR" TEXT, "AUDAT" TEXT, "KNUMV" TEXT, "BSTNK" TEXT, "FAKSK" TEXT, "LIFSK" TEXT);
        INSERT INTO "VBAK" VALUES
          ('300', '0007000101', 'OR', '1000', '', '0001000100', 'EUR', '1200000.00', '20260601', 'KNUMV-101', 'PO-VESSEL-901', '', ''),
          ('300', '0007000102', 'OR', '1000', 'NO10', '0001000100', 'JPY', '11400.00', '20260605', 'KNUMV-102', 'PO-SPARES-JP', '', '');

        CREATE TABLE "VBAP" ("MANDT" TEXT, "VBELN" TEXT, "POSNR" TEXT, "MATNR" TEXT, "WERKS" TEXT, "KWMENG" TEXT, "VRKME" TEXT, "NETWR" TEXT, "ABGRU" TEXT, "ZZ_VESSEL_IMO" TEXT);
        INSERT INTO "VBAP" VALUES
          ('300', '0007000101', '000010', 'NHP-AZI-3500', 'DE11', '2', 'ST', '1200000.00', '', 'IMO9876543'),
          ('300', '0007000102', '000010', 'NHP-SEAL-VITON', 'DE11', '10', 'ST', '11400.00', '', 'IMO9876543');

        CREATE TABLE "VBEP" ("MANDT" TEXT, "VBELN" TEXT, "POSNR" TEXT, "ETENR" TEXT, "EDATU" TEXT, "WMENG" TEXT, "BMENG" TEXT);
        INSERT INTO "VBEP" VALUES
          ('300', '0007000101', '000010', '0001', '20260915', '2', '2'),
          ('300', '0007000102', '000010', '0001', '20260701', '10', '10');

        CREATE TABLE "VBPA" ("MANDT" TEXT, "VBELN" TEXT, "POSNR" TEXT, "PARVW" TEXT, "KUNNR" TEXT);
        INSERT INTO "VBPA" VALUES
          ('300', '0007000101', '000000', 'AG', '0001000100'),
          ('300', '0007000101', '000000', 'WE', '0001000100');

        CREATE TABLE "VBKD" ("MANDT" TEXT, "VBELN" TEXT, "POSNR" TEXT, "INCO1" TEXT, "ZTERM" TEXT, "FPLNR" TEXT);
        INSERT INTO "VBKD" VALUES
          ('300', '0007000101', '000000', 'CIF', 'NT30', 'FPL-000101');

        CREATE TABLE "PRCD_ELEMENTS" ("CLIENT" TEXT, "KNUMV" TEXT, "VBELN" TEXT, "KPOSN" TEXT, "KSCHL" TEXT, "KRECH" TEXT, "KBETR" TEXT, "WAERS" TEXT, "KWERT" TEXT);
        INSERT INTO "PRCD_ELEMENTS" VALUES
          ('300', 'KNUMV-102', '0007000102', '000010', 'PR00', 'C', '1200.00', 'JPY', '12000.00'),
          ('300', 'KNUMV-102', '0007000102', '000010', 'K007', 'A', '-5.00', '', '-600.00');

        CREATE TABLE "UKMBP_CMS_SGM" ("CLIENT" TEXT, "PARTNER" TEXT, "CREDIT_SGMNT" TEXT, "CREDIT_LIMIT" TEXT, "CURRENCY" TEXT, "XBLOCKED" TEXT);
        INSERT INTO "UKMBP_CMS_SGM" VALUES ('300', '0010000100', 'DE10', '1000000.00', 'EUR', '');

        CREATE TABLE "UKM_ITEM" ("CLIENT" TEXT, "PARTNER" TEXT, "CREDIT_SGMNT" TEXT, "AMOUNT" TEXT, "CURRENCY" TEXT);
        INSERT INTO "UKM_ITEM" VALUES
          ('300', '0010000100', 'DE10', '750000.00', 'EUR'),
          ('300', '0010000100', 'DE10', '450000.00', 'EUR');

        CREATE TABLE "LIKP" ("MANDT" TEXT, "VBELN" TEXT, "KUNNR" TEXT, "WADAT_IST" TEXT, "WBSTK" TEXT);
        INSERT INTO "LIKP" VALUES
          ('300', '0080001001', '0001000100', '20260610', 'C'),
          ('300', '0080001002', '0001000100', '', 'A');

        CREATE TABLE "LIPS" ("MANDT" TEXT, "VBELN" TEXT, "POSNR" TEXT, "VGBEL" TEXT, "VGPOS" TEXT, "MATNR" TEXT, "LFIMG" TEXT, "VRKME" TEXT);
        INSERT INTO "LIPS" VALUES
          ('300', '0080001001', '000010', '0007000101', '000010', 'NHP-AZI-3500', '1', 'ST'),
          ('300', '0080001002', '000010', '0007000101', '000010', 'NHP-AZI-3500', '1', 'ST');

        CREATE TABLE "VBFA" ("MANDT" TEXT, "VBELV" TEXT, "POSNV" TEXT, "VBTYP_V" TEXT, "VBELN" TEXT, "POSNN" TEXT, "VBTYP_N" TEXT, "RFMNG" TEXT);
        INSERT INTO "VBFA" VALUES
          ('300', '0007000101', '000010', 'C', '0080001001', '000010', 'J', '1'),
          ('300', '0080001001', '000010', 'J', '0090005001', '000010', 'M', '1');

        CREATE TABLE "VBRK" ("MANDT" TEXT, "VBELN" TEXT, "FKART" TEXT, "VKORG" TEXT, "BUKRS" TEXT, "KUNRG" TEXT, "WAERK" TEXT, "NETWR" TEXT, "MWSBK" TEXT, "FKDAT" TEXT, "FKSTO" TEXT, "XBLNR" TEXT);
        INSERT INTO "VBRK" VALUES
          ('300', '0090005001', 'F2', '1000', 'DE10', '0001000100', 'EUR', '600000.00', '0.00', '20260611', '', 'INV-NHP-5001'),
          ('300', '0090005002', 'F2', '1000', 'DE10', '0001000100', 'EUR', '600000.00', '0.00', '20260612', 'X', 'INV-NHP-CANC');

        CREATE TABLE "VBRP" ("MANDT" TEXT, "VBELN" TEXT, "POSNR" TEXT, "AUBEL" TEXT, "AUPOS" TEXT, "VGBEL" TEXT, "MATNR" TEXT, "FKIMG" TEXT, "VRKME" TEXT, "NETWR" TEXT, "MWSBP" TEXT);
        INSERT INTO "VBRP" VALUES
          ('300', '0090005001', '000010', '0007000101', '000010', '0080001001', 'NHP-AZI-3500', '1', 'ST', '600000.00', '0.00');

        CREATE TABLE "FPLA" ("MANDT" TEXT, "FPLNR" TEXT, "FPLART" TEXT, "VBELN" TEXT, "POSNR" TEXT);
        INSERT INTO "FPLA" VALUES ('300', 'FPL-000101', '01', '0007000101', '000010');

        CREATE TABLE "FPLT" ("MANDT" TEXT, "FPLNR" TEXT, "FPLTR" TEXT, "AFDAT" TEXT, "FPROZ" TEXT, "FAKWR" TEXT, "WAERS" TEXT, "FKSAF" TEXT, "FAKSP" TEXT, "MLSTN" TEXT);
        INSERT INTO "FPLT" VALUES
          ('300', 'FPL-000101', '000001', '20260615', '30.00', '360000.00', 'EUR', 'C', '', 'DEPOSIT'),
          ('300', 'FPL-000101', '000002', '20260801', '40.00', '480000.00', 'EUR', 'A', '', 'FAT-TEST'),
          ('300', 'FPL-000101', '000003', '20260930', '30.00', '360000.00', 'EUR', 'A', '02', 'SEA-TRIAL');
        "#,
    )?;

    // 5. MM / MRP (EINA/EINE, EBAN, PLAF, PBIM/PBED, EKKO/EKPO with LOEKZ/ELIKZ, EKET, EKBE WRBTR vs DMBTR!)
    exec_schema_sql(
        conn,
        schema_prefix,
        r#"
        CREATE TABLE "EINA" ("MANDT" TEXT, "INFNR" TEXT, "MATNR" TEXT, "LIFNR" TEXT, "LOEKZ" TEXT);
        INSERT INTO "EINA" VALUES ('300', '5300001001', 'NHP-GEAR-BEVEL', '0002000200', '');

        CREATE TABLE "EINE" ("MANDT" TEXT, "INFNR" TEXT, "EKORG" TEXT, "WERKS" TEXT, "APLFZ" INTEGER, "NETPR" TEXT, "PEINH" TEXT, "WAERS" TEXT, "MINBM" TEXT, "LOEKZ" TEXT);
        INSERT INTO "EINE" VALUES ('300', '5300001001', 'DE10', 'DE11', 28, '36500.00', '1', 'USD', '2', '');

        CREATE TABLE "EBAN" ("MANDT" TEXT, "BANFN" TEXT, "BNFPO" TEXT, "MATNR" TEXT, "WERKS" TEXT, "MENGE" TEXT, "BSMNG" TEXT, "MEINS" TEXT, "LFDAT" TEXT, "PREIS" TEXT, "PEINH" TEXT, "WAERS" TEXT, "FLIEF" TEXT, "EBELN" TEXT, "LOEKZ" TEXT, "EBAKZ" TEXT, "FRGKZ" TEXT);
        INSERT INTO "EBAN" VALUES
          ('300', '0010050001', '00010', 'NHP-SEAL-VITON', 'DE11', '25', '0', 'ST', '20260710', '1200.00', '1', 'EUR', '0002000200', '', '', '', '2'),
          ('300', '0010050002', '00010', 'NHP-SEAL-VITON', 'DE11', '10', '10', 'ST', '20260601', '1200.00', '1', 'EUR', '0002000200', '4500900001', '', 'X', '2');

        CREATE TABLE "PLAF" ("MANDT" TEXT, "PLNUM" TEXT, "MATNR" TEXT, "PLWRK" TEXT, "GSMNG" TEXT, "MEINS" TEXT, "PSTTR" TEXT, "PEDTR" TEXT, "PAART" TEXT, "AUFFX" TEXT, "KDAUF" TEXT);
        INSERT INTO "PLAF" VALUES
          ('300', '0000400001', 'NHP-GEAR-BEVEL', 'DE11', '4', 'ST', '20260620', '20260705', 'LA', 'X', '0007000101');

        CREATE TABLE "PBIM" ("MANDT" TEXT, "MATNR" TEXT, "WERKS" TEXT, "BEDAE" TEXT, "VERSB" TEXT, "PBDNR" TEXT, "BDZEI" TEXT);
        INSERT INTO "PBIM" VALUES ('300', 'NHP-AZI-3500', 'DE11', 'VSF', '00', 'Q3-FCST', 'BDZEI-001');

        CREATE TABLE "PBED" ("MANDT" TEXT, "BDZEI" TEXT, "PDATU" TEXT, "PLNMG" TEXT, "ENTMG" TEXT, "MEINS" TEXT);
        INSERT INTO "PBED" VALUES
          ('300', 'BDZEI-001', '20260801', '3', '1', 'ST');

        CREATE TABLE "EKKO" ("MANDT" TEXT, "EBELN" TEXT, "BUKRS" TEXT, "LIFNR" TEXT, "WAERS" TEXT, "BEDAT" TEXT, "ZTERM" TEXT, "LOEKZ" TEXT);
        INSERT INTO "EKKO" VALUES
          ('300', '4500900001', 'NO10', '0002000200', 'USD', '20260520', 'NT45', '');

        CREATE TABLE "EKPO" ("MANDT" TEXT, "EBELN" TEXT, "EBELP" TEXT, "MATNR" TEXT, "WERKS" TEXT, "MENGE" TEXT, "MEINS" TEXT, "NETPR" TEXT, "PEINH" TEXT, "PSTYP" TEXT, "LOEKZ" TEXT, "ELIKZ" TEXT, "EREKZ" TEXT);
        INSERT INTO "EKPO" VALUES
          ('300', '4500900001', '00010', 'NHP-GEAR-BEVEL', 'NO11', '4', 'ST', '50000.00', '1', '0', '', '', ''),
          ('300', '4500900001', '00020', 'NHP-SEAL-VITON', 'NO11', '10', 'ST', '1000.00', '1', '0', 'L', '', ''),
          ('300', '4500900001', '00030', 'NHP-SEAL-VITON', 'NO11', '5', 'ST', '1000.00', '1', '0', '', 'X', '');

        CREATE TABLE "EKET" ("MANDT" TEXT, "EBELN" TEXT, "EBELP" TEXT, "ETENR" TEXT, "EINDT" TEXT, "MENGE" TEXT, "WEMNG" TEXT, "BANFN" TEXT);
        INSERT INTO "EKET" VALUES
          ('300', '4500900001', '00010', '0001', '20260605', '2', '2', ''),
          ('300', '4500900001', '00010', '0002', '20260720', '2', '0', '');

        CREATE TABLE "EKBE" ("MANDT" TEXT, "EBELN" TEXT, "EBELP" TEXT, "VGABE" TEXT, "BELNR" TEXT, "BUDAT" TEXT, "BWART" TEXT, "SHKZG" TEXT, "MENGE" TEXT, "WRBTR" TEXT, "DMBTR" TEXT, "WAERS" TEXT);
        INSERT INTO "EKBE" VALUES
          ('300', '4500900001', '00010', '1', '5000800001', '20260605', '101', 'S', '2', '100000.00', '1050000.00', 'USD'),
          ('300', '4500900001', '00010', '2', '5105800001', '20260608', '', 'S', '2', '100000.00', '1050000.00', 'USD');
        "#,
    )?;

    // 6. PP / PLM / PM / QM (AFPO/AFVC/JEST TECO filtering, AEOI AETYP='41' REVLV, CAWN, EQUI/IFLOT/AFIH, QMEL/QMFE)
    exec_schema_sql(
        conn,
        schema_prefix,
        r#"
        CREATE TABLE "AUFK" ("MANDT" TEXT, "AUFNR" TEXT, "AUART" TEXT, "WERKS" TEXT, "BUKRS" TEXT, "OBJNR" TEXT, "KTEXT" TEXT, "AENNR" TEXT);
        INSERT INTO "AUFK" VALUES
          ('300', '00006001001', 'PP01', 'DE11', 'DE10', 'OR00006001001', 'Build Thruster Unit 1', 'ECO-NHP-02'),
          ('300', '00006001002', 'PP01', 'DE11', 'DE10', 'OR00006001002', 'Closed Historical Thruster', ''),
          ('300', '00008005001', 'PM02', 'DE11', 'DE10', 'OR00008005001', 'Niles Grinder Spindle Breakdown', '');

        CREATE TABLE "AFKO" ("MANDT" TEXT, "AUFNR" TEXT, "AUFPL" TEXT, "PLNBEZ" TEXT, "GAMNG" TEXT, "GSTRP" TEXT, "GLTRP" TEXT);
        INSERT INTO "AFKO" VALUES
          ('300', '00006001001', '0000010001', 'NHP-AZI-3500', '2', '20260601', '20260715'),
          ('300', '00006001002', '0000010002', 'NHP-AZI-3500', '1', '20260110', '20260220');

        CREATE TABLE "AFPO" ("MANDT" TEXT, "AUFNR" TEXT, "POSNR" TEXT, "DWERK" TEXT, "MATNR" TEXT, "PSMNG" TEXT, "WEMNG" TEXT, "ELIKZ" TEXT, "REVLV" TEXT, "KDAUF" TEXT, "KDPOS" TEXT, "PROJN" TEXT);
        INSERT INTO "AFPO" VALUES
          ('300', '00006001001', '0001', 'DE11', 'NHP-AZI-3500', '2', '1', '', 'C', '0007000101', '000010', '00000901'),
          ('300', '00006001002', '0001', 'DE11', 'NHP-AZI-3500', '1', '1', 'X', 'B', '', '', '');

        CREATE TABLE "AFVC" ("MANDT" TEXT, "AUFPL" TEXT, "APLZL" TEXT, "VORNR" TEXT, "ARBID" TEXT, "STEUS" TEXT, "LTXA1" TEXT, "WERKS" TEXT);
        INSERT INTO "AFVC" VALUES
          ('300', '0000010001', '00000001', '0010', '10000042', 'PP02', 'Bevel Gear Finish Grinding', 'DE11');

        CREATE TABLE "AFRU" ("MANDT" TEXT, "RUECK" TEXT, "RMZHL" TEXT, "AUFNR" TEXT, "VORNR" TEXT, "ARBID" TEXT, "LMNGA" TEXT, "XMNGA" TEXT, "BUDAT" TEXT, "STOKZ" TEXT);
        INSERT INTO "AFRU" VALUES
          ('300', '000100', '000001', '00006001001', '0010', '10000042', '1', '0', '20260612', '');

        CREATE TABLE "RESB" ("MANDT" TEXT, "RSNUM" TEXT, "RSPOS" TEXT, "AUFNR" TEXT, "MATNR" TEXT, "WERKS" TEXT, "BDMNG" TEXT, "ENMNG" TEXT, "MEINS" TEXT, "XLOEK" TEXT, "KZEAR" TEXT);
        INSERT INTO "RESB" VALUES
          ('300', '000120001', '0001', '00006001001', 'NHP-GEAR-BEVEL', 'DE11', '4', '2', 'ST', '', '');

        CREATE TABLE "JEST" ("MANDT" TEXT, "OBJNR" TEXT, "STAT" TEXT, "INACT" TEXT);
        INSERT INTO "JEST" VALUES
          ('300', 'OR00006001001', 'I0002', ''),
          ('300', 'OR00006001002', 'I0045', ''),
          ('300', 'OR00008005001', 'I0002', '');

        CREATE TABLE "AENR" ("MANDT" TEXT, "AENNR" TEXT, "DATUV" TEXT, "AENST" TEXT, "RLKEY" TEXT, "AETXT" TEXT, "ZZ_ADDED_MM3" TEXT, "ZZ_REMOVED_MM3" TEXT);
        INSERT INTO "AENR" VALUES
          ('300', 'ECO-NHP-02', '20260701', '01', '01', 'Upgrade North Sea shaft seal lip geometry', '0', '42.5');

        CREATE TABLE "AEOI" ("MANDT" TEXT, "AENNR" TEXT, "AETYP" TEXT, "OBJKT" TEXT, "REVLV" TEXT, "OITXT" TEXT);
        INSERT INTO "AEOI" VALUES
          ('300', 'ECO-NHP-02', '41', 'NHP-SEAL-VITON', 'B', 'Fluoroelastomer double-lip upgrade');

        CREATE TABLE "DRAW" ("MANDT" TEXT, "DOKAR" TEXT, "DOKNR" TEXT, "DOKVR" TEXT, "DOKTL" TEXT, "DOKST" TEXT);
        INSERT INTO "DRAW" VALUES ('300', 'DRW', 'DWG-AZI-3500', '03', '001', 'RL');

        CREATE TABLE "DRAD" ("MANDT" TEXT, "DOKAR" TEXT, "DOKNR" TEXT, "DOKVR" TEXT, "DOKTL" TEXT, "DOKOB" TEXT, "OBJKY" TEXT);
        INSERT INTO "DRAD" VALUES ('300', 'DRW', 'DWG-AZI-3500', '03', '001', 'MARA', 'NHP-AZI-3500');

        CREATE TABLE "DRAT" ("MANDT" TEXT, "DOKAR" TEXT, "DOKNR" TEXT, "DOKVR" TEXT, "DOKTL" TEXT, "LANGU" TEXT, "DKTXT" TEXT);
        INSERT INTO "DRAT" VALUES ('300', 'DRW', 'DWG-AZI-3500', '03', '001', 'E', '3.5 MW Azimuth Thruster General Arrangement');

        CREATE TABLE "KLAH" ("MANDT" TEXT, "CLINT" TEXT, "KLART" TEXT, "CLASS" TEXT);
        INSERT INTO "KLAH" VALUES ('300', '0000000100', '001', 'MARITIME_PROPULSION');

        CREATE TABLE "KSSK" ("MANDT" TEXT, "OBJEK" TEXT, "KLART" TEXT, "CLINT" TEXT);
        INSERT INTO "KSSK" VALUES ('300', 'NHP-AZI-3500', '001', '0000000100');

        CREATE TABLE "CABN" ("MANDT" TEXT, "ATINN" TEXT, "ATNAM" TEXT);
        INSERT INTO "CABN" VALUES ('300', '0000000001', 'ICE_CLASS');

        CREATE TABLE "CAWN" ("MANDT" TEXT, "ATINN" TEXT, "ATZHL" TEXT, "ATWRT" TEXT);
        INSERT INTO "CAWN" VALUES
          ('300', '0000000001', '0001', '1A_SUPER'),
          ('300', '0000000001', '0002', '1A'),
          ('300', '0000000001', '0003', 'OPEN_WATER');

        CREATE TABLE "AUSP" ("MANDT" TEXT, "OBJEK" TEXT, "ATINN" TEXT, "ATWRT" TEXT, "LKENZ" TEXT);
        INSERT INTO "AUSP" VALUES ('300', 'NHP-AZI-3500', '0000000001', '1A_SUPER', '');

        CREATE TABLE "IFLOT" ("MANDT" TEXT, "TPLNR" TEXT, "PLTXT" TEXT, "SWERK" TEXT);
        INSERT INTO "IFLOT" VALUES ('300', 'DE11-BAY3-GRIND', 'Hamburg Bay 3 Precision Gear Grinding', 'DE11');

        CREATE TABLE "EQUI" ("MANDT" TEXT, "EQUNR" TEXT, "EQKTX" TEXT, "EQTYP" TEXT, "SWERK" TEXT, "TPLNR" TEXT, "GEWRK" TEXT, "MATNR" TEXT, "SERNR" TEXT);
        INSERT INTO "EQUI" VALUES
          ('300', '000000000010004200', 'Niles ZP24 CNC Gear Grinder #1', 'M', 'DE11', 'DE11-BAY3-GRIND', '10000042', '', 'NILES-2021-884');

        CREATE TABLE "AFIH" ("MANDT" TEXT, "AUFNR" TEXT, "EQUNR" TEXT, "TPLNR" TEXT, "IWERK" TEXT, "PRIOK" TEXT, "ILART" TEXT, "MSAUS" TEXT, "GSTRP" TEXT, "GLTRP" TEXT);
        INSERT INTO "AFIH" VALUES
          ('300', '00008005001', '000000000010004200', 'DE11-BAY3-GRIND', 'DE11', '1', 'BDW', 'X', '20260614', '20260618');

        CREATE TABLE "QMEL" ("MANDT" TEXT, "QMNUM" TEXT, "QMART" TEXT, "QMTXT" TEXT, "MATNR" TEXT, "MAWERK" TEXT, "KUNUM" TEXT, "LIFNUM" TEXT, "EQUNR" TEXT, "AENNR" TEXT, "PRIOK" TEXT, "ERDAT" TEXT, "QMDAB" TEXT);
        INSERT INTO "QMEL" VALUES
          ('300', '000200009911', 'Q1', 'North Sea vessel shaft-seal oil weep at 1800 RPM', 'NHP-SEAL-VITON', 'DE11', '0001000100', '0002000200', '', 'ECO-NHP-02', '1', '20260610', '');

        CREATE TABLE "QMFE" ("MANDT" TEXT, "QMNUM" TEXT, "FENUM" TEXT, "FEGRP" TEXT, "FECOD" TEXT, "FETXT" TEXT, "OTGRP" TEXT, "OTEIL" TEXT);
        INSERT INTO "QMFE" VALUES
          ('300', '000200009911', '0001', 'SEAL-DEF', 'LIP-WEAR', 'Premature Viton lip abrasion under ice load', 'PROP-SHF', 'AFT-SEAL');
        "#,
    )?;

    // 7. Finance (Multi-CoA SKA1/SKAT + SKB1.MITKZ, CSKS/CEPC/PRPS, BKPF, ACDOCA with BSTAT='C' + JPY KSL FX fallback,
    //    ANLA/ANLB/ANLC multi-year + ANSWL/NAFAP + ANLZ, CKMLHD/CKMLCR CURTP 10/30, Treasury FEBKO/FEBEP/FEBRE/REGUH/REGUP/FQM_FLOW,
    //    CDHDR/CDPOS with PII masking!)
    exec_schema_sql(
        conn,
        schema_prefix,
        r#"
        CREATE TABLE "SKA1" ("MANDT" TEXT, "KTOPL" TEXT, "SAKNR" TEXT, "XBILK" TEXT, "GVTYP" TEXT);
        INSERT INTO "SKA1" VALUES
          ('300', 'SKR04', '0000120000', 'X', ''),
          ('300', 'SKR04', '0000140000', 'X', ''),
          ('300', 'SKR04', '0000160000', 'X', ''),
          ('300', 'SKR04', '0000400000', '', 'X'),
          ('300', 'SKR04', '0000600000', '', 'X'),
          ('300', 'NS4102', '0000150000', 'X', ''),
          ('300', 'NS4102', '0000240000', 'X', '');

        CREATE TABLE "SKAT" ("MANDT" TEXT, "SPRAS" TEXT, "KTOPL" TEXT, "SAKNR" TEXT, "TXT50" TEXT);
        INSERT INTO "SKAT" VALUES
          ('300', 'D', 'SKR04', '0000120000', 'Bank Guthaben EUR'),
          ('300', 'E', 'SKR04', '0000120000', 'Cash at Bank EUR'),
          ('300', 'E', 'SKR04', '0000140000', 'Trade Accounts Receivable (SKR04)'),
          ('300', 'E', 'SKR04', '0000160000', 'Trade Accounts Payable (SKR04)'),
          ('300', 'E', 'SKR04', '0000400000', 'Marine Propulsion Revenue'),
          ('300', 'E', 'SKR04', '0000600000', 'Material & Subcontracting Expense'),
          ('300', 'E', 'NS4102', '0000150000', 'Kundefordringer (NS4102)'),
          ('300', 'E', 'NS4102', '0000240000', 'Leverandorgjeld (NS4102)');

        CREATE TABLE "SKB1" ("MANDT" TEXT, "BUKRS" TEXT, "SAKNR" TEXT, "MITKZ" TEXT, "WAERS" TEXT);
        INSERT INTO "SKB1" VALUES
          ('300', 'DE10', '0000120000', '', 'EUR'),
          ('300', 'DE10', '0000140000', 'D', 'EUR'),
          ('300', 'DE10', '0000160000', 'K', 'EUR'),
          ('300', 'DE10', '0000400000', '', 'EUR'),
          ('300', 'DE10', '0000600000', '', 'EUR'),
          ('300', 'NO10', '0000150000', 'D', 'NOK'),
          ('300', 'NO10', '0000240000', 'K', 'NOK');

        CREATE TABLE "CSKS" ("MANDT" TEXT, "KOKRS" TEXT, "KOSTL" TEXT, "BUKRS" TEXT, "PRCTR" TEXT, "KTEXT" TEXT);
        INSERT INTO "CSKS" VALUES ('300', 'NHP0', 'DE11-GRIND', 'DE10', 'PC-THRUST', 'Hamburg Gear Grinding Shop');

        CREATE TABLE "CEPC" ("MANDT" TEXT, "KOKRS" TEXT, "PRCTR" TEXT, "SEGMENT" TEXT, "KTEXT" TEXT);
        INSERT INTO "CEPC" VALUES ('300', 'NHP0', 'PC-THRUST', 'SEG-MARINE', 'Azimuth Thruster Division');

        CREATE TABLE "PRPS" ("MANDT" TEXT, "PSPNR" TEXT, "POSID" TEXT, "POST1" TEXT, "PBUKR" TEXT, "WERKS" TEXT, "PRCTR" TEXT);
        INSERT INTO "PRPS" VALUES ('300', '00000901', 'WBS-VESSEL-901', 'Icebreaker Hull 901 Propulsion Package', 'DE10', 'DE11', 'PC-THRUST');

        CREATE TABLE "BKPF" ("MANDT" TEXT, "BUKRS" TEXT, "BELNR" TEXT, "GJAHR" INTEGER, "BLART" TEXT, "BLDAT" TEXT, "BUDAT" TEXT, "MONAT" INTEGER, "XBLNR" TEXT, "STBLG" TEXT, "BSTAT" TEXT, "USNAM" TEXT);
        INSERT INTO "BKPF" VALUES
          ('300', 'DE10', '0090005001', 2027, 'RV', '20260611', '20260615', 3, 'INV-NHP-5001', '', '', 'FI_AUTO'),
          ('300', 'DE10', '0019000101', 2027, 'KR', '20260614', '20260615', 3, 'KOBE-JPY-88', '', '', 'AP_CLERK'),
          ('300', 'DE10', '0000000001', 2027, 'CF', '20260401', '20260401', 0, 'FY27-OPEN', '', 'C', 'SAP_BATCH');

        CREATE TABLE "ACDOCA" (
          "RCLNT" TEXT, "RLDNR" TEXT, "RBUKRS" TEXT, "GJAHR" INTEGER, "POPER" TEXT, "BELNR" TEXT, "DOCLN" TEXT,
          "RACCT" TEXT, "BUDAT" TEXT, "BLART" TEXT, "BSTAT" TEXT, "KTOSL" TEXT, "RCNTR" TEXT, "PRCTR" TEXT, "SEGMENT" TEXT, "PS_POSID" TEXT,
          "RWCUR" TEXT, "WSL" TEXT, "RHCUR" TEXT, "HSL" TEXT, "RKCUR" TEXT, "KSL" TEXT, "KUNNR" TEXT, "LIFNR" TEXT, "MWSKZ" TEXT, "SGTXT" TEXT
        );
        INSERT INTO "ACDOCA" VALUES
          -- Balanced 0L revenue posting on 2026-06-15 (FY2027 Period 003 under V3!)
          ('300', '0L', 'DE10', 2027, '003', '0090005001', '000001', '0000140000', '20260615', 'RV', '', '', '', 'PC-THRUST', 'SEG-MARINE', '00000901', 'EUR', '600000.00', 'EUR', '600000.00', 'EUR', '600000.00', '0001000100', '', 'A0', 'Customer Billing Vessel 901'),
          ('300', '0L', 'DE10', 2027, '003', '0090005001', '000002', '0000400000', '20260615', 'RV', '', '', '', 'PC-THRUST', 'SEG-MARINE', '00000901', 'EUR', '-600000.00', 'EUR', '-600000.00', 'EUR', '-600000.00', '', '', 'A0', 'Revenue Vessel 901'),
          -- Parallel 2L local HGB posting
          ('300', '2L', 'DE10', 2027, '003', '0090005001', '000001', '0000140000', '20260615', 'RV', '', '', '', 'PC-THRUST', 'SEG-MARINE', '00000901', 'EUR', '600000.00', 'EUR', '600000.00', 'EUR', '600000.00', '0001000100', '', 'A0', 'HGB Customer Billing'),
          ('300', '2L', 'DE10', 2027, '003', '0090005001', '000002', '0000400000', '20260615', 'RV', '', '', '', 'PC-THRUST', 'SEG-MARINE', '00000901', 'EUR', '-600000.00', 'EUR', '-600000.00', 'EUR', '-600000.00', '', '', 'A0', 'HGB Revenue'),
          -- JPY vendor invoice with BLANK KSL so FX fallback executes (verifies ZERO double-TCURX scaling!)
          ('300', '0L', 'DE10', 2027, '003', '0019000101', '000001', '0000600000', '20260615', 'KR', '', '', 'DE11-GRIND', 'PC-THRUST', 'SEG-MARINE', '', 'JPY', '1650.00', 'EUR', '1000.00', 'EUR', '', '', '0002000200', 'V1', 'Kobe Castings JPY Invoice'),
          ('300', '0L', 'DE10', 2027, '003', '0019000101', '000002', '0000160000', '20260615', 'KR', '', '', '', 'PC-THRUST', 'SEG-MARINE', '', 'JPY', '-1650.00', 'EUR', '-1000.00', 'EUR', '', '', '0002000200', 'V1', 'AP Kobe Castings'),
          -- Single-sided Balance Carryforward (BSTAT='C', POPER='000') — must NOT crash validate_balanced()!
          ('300', '0L', 'DE10', 2027, '000', '0000000001', '000001', '0000120000', '20260401', 'CF', 'C', '', '', 'PC-THRUST', 'SEG-MARINE', '', 'EUR', '500000.00', 'EUR', '500000.00', 'EUR', '500000.00', '', '', '', 'Opening Cash Carryforward FY2027'),
          -- Client 200 decoy ACDOCA rows (must NEVER enter RAM or EventStore!)
          ('200', '0L', 'ZZ99', 2027, '003', '9999999999', '000001', '0000120000', '20260615', 'SA', '', '', '', '', '', '', 'EUR', '999999.00', 'EUR', '999999.00', 'EUR', '999999.00', '', '', '', 'Decoy'),
          ('200', '0L', 'ZZ99', 2027, '003', '9999999999', '000002', '0000400000', '20260615', 'SA', '', '', '', '', '', '', 'EUR', '-999999.00', 'EUR', '-999999.00', 'EUR', '-999999.00', '', '', '', 'Decoy');

        CREATE TABLE "ANLA" ("MANDT" TEXT, "BUKRS" TEXT, "ANLN1" TEXT, "ANLN2" TEXT, "ANLKL" TEXT, "TXT50" TEXT, "AKTIV" TEXT, "DEAKT" TEXT);
        INSERT INTO "ANLA" VALUES
          ('300', 'DE10', '000000300001', '0000', '2000', 'Niles ZP24 CNC Gear Grinder', '20220401', '');

        CREATE TABLE "ANLB" ("MANDT" TEXT, "BUKRS" TEXT, "ANLN1" TEXT, "ANLN2" TEXT, "AFABE" TEXT, "AFASL" TEXT, "NDJAR" TEXT);
        INSERT INTO "ANLB" VALUES
          ('300', 'DE10', '000000300001', '0000', '01', 'LINR', '010'),
          ('300', 'DE10', '000000300001', '0000', '32', 'LINR', '015');

        CREATE TABLE "ANLC" ("MANDT" TEXT, "BUKRS" TEXT, "ANLN1" TEXT, "ANLN2" TEXT, "GJAHR" INTEGER, "AFABE" TEXT, "KANSW" TEXT, "ANSWL" TEXT, "KNAFA" TEXT, "NAFAP" TEXT);
        INSERT INTO "ANLC" VALUES
          ('300', 'DE10', '000000300001', '0000', 2026, '01', '1500000.00', '0.00', '-450000.00', '-150000.00'),
          ('300', 'DE10', '000000300001', '0000', 2027, '01', '1500000.00', '50000.00', '-600000.00', '-37500.00'),
          ('300', 'DE10', '000000300001', '0000', 2027, '32', '1500000.00', '50000.00', '-400000.00', '-25000.00');

        CREATE TABLE "ANLZ" ("MANDT" TEXT, "BUKRS" TEXT, "ANLN1" TEXT, "ANLN2" TEXT, "BDATU" TEXT, "KOSTL" TEXT);
        INSERT INTO "ANLZ" VALUES ('300', 'DE10', '000000300001', '0000', '99991231', 'DE11-GRIND');

        CREATE TABLE "CKMLHD" ("MANDT" TEXT, "KALNR" TEXT, "MATNR" TEXT, "BWKEY" TEXT);
        INSERT INTO "CKMLHD" VALUES ('300', '000100005501', 'NHP-AZI-3500', 'DE11');

        CREATE TABLE "CKMLCR" ("MANDT" TEXT, "KALNR" TEXT, "BDATJ" INTEGER, "POPER" TEXT, "CURTP" TEXT, "WAERS" TEXT, "VPRSV" TEXT, "STPRS" TEXT, "PVPRS" TEXT, "PEINH" TEXT);
        INSERT INTO "CKMLCR" VALUES
          ('300', '000100005501', 2027, '003', '10', 'EUR', 'S', '420000.00', '431500.00', '1'),
          ('300', '000100005501', 2027, '003', '30', 'EUR', 'S', '420000.00', '431500.00', '1');

        -- Treasury: FEBKO / FEBEP / FEBRE / REGUH / REGUP / FQM_FLOW
        CREATE TABLE "FEBKO" ("MANDT" TEXT, "KUKEY" TEXT, "BUKRS" TEXT, "HBKID" TEXT, "HKTID" TEXT, "AZNUM" TEXT, "AZDAT" TEXT, "WAERS" TEXT, "SSBTR" TEXT, "ESBTR" TEXT);
        INSERT INTO "FEBKO" VALUES
          ('300', '0000009001', 'DE10', 'DEUT', 'EUR1', '2026-114', '20260615', 'EUR', '1250000.00', '1850000.00');

        CREATE TABLE "FEBEP" ("MANDT" TEXT, "KUKEY" TEXT, "ESNUM" TEXT, "VALUT" TEXT, "BUDAT" TEXT, "KWBTR" TEXT, "KWBAER" TEXT, "VGINT" TEXT, "PARTN" TEXT, "KTONR" TEXT, "BELNR" TEXT);
        INSERT INTO "FEBEP" VALUES
          ('300', '0000009001', '00001', '20260615', '20260615', '600000.00', 'EUR', 'Z01', 'Nordic Offshore Treasury Desk', 'NO9912345678901', '0090005001');

        CREATE TABLE "FEBRE" ("MANDT" TEXT, "KUKEY" TEXT, "ESNUM" TEXT, "RSNUM" TEXT, "VWEZW" TEXT);
        INSERT INTO "FEBRE" VALUES
          ('300', '0000009001', '00001', '001', 'Payment ref INV-NHP-5001 IBAN NO9912345678901');

        CREATE TABLE "REGUH" ("MANDT" TEXT, "LAUFD" TEXT, "LAUFI" TEXT, "XVORL" TEXT, "ZBUKR" TEXT, "LIFNR" TEXT, "KUNNR" TEXT, "VBLNR" TEXT, "RZAWE" TEXT, "WAERS" TEXT, "RWBTR" TEXT, "ZIBAN" TEXT, "ZBNKN" TEXT, "ZNME1" TEXT);
        INSERT INTO "REGUH" VALUES
          ('300', '20260615', 'F110A', '', 'DE10', '0002000200', '', '2000004411', 'T', 'EUR', '-85000.00', 'DE89370400440532013000', '0532013000', 'Kobe Marine Castings Beneficiary');

        CREATE TABLE "REGUP" ("MANDT" TEXT, "LAUFD" TEXT, "LAUFI" TEXT, "ZBUKR" TEXT, "LIFNR" TEXT, "BELNR" TEXT, "WRBTR" TEXT);
        INSERT INTO "REGUP" VALUES ('300', '20260615', 'F110A', 'DE10', '0002000200', '0019000101', '-85000.00');

        CREATE TABLE "FQM_FLOW" ("MANDT" TEXT, "FLOW_ID" TEXT, "COMPANY_CODE" TEXT, "HOUSE_BANK" TEXT, "HOUSE_BANK_ACCOUNT" TEXT, "TRANSACTION_DATE" TEXT, "CERTAINTY_LEVEL" TEXT, "PLANNING_LEVEL" TEXT, "CURRENCY" TEXT, "AMOUNT" TEXT);
        INSERT INTO "FQM_FLOW" VALUES
          ('300', 'FLOW-0001', 'DE10', 'DEUT', 'EUR1', '20260620', 'ACTUAL', 'F0', 'EUR', '1850000.00'),
          ('300', 'FLOW-0002', 'DE10', 'DEUT', 'EUR1', '20260801', 'TRM_O', 'F2', 'EUR', '480000.00');

        -- Change Audit (CDHDR / CDPOS): IBAN change MUST be PII-masked while ZTERM stays readable!
        CREATE TABLE "CDHDR" ("MANDANT" TEXT, "OBJECTCLAS" TEXT, "OBJECTID" TEXT, "CHANGENR" TEXT, "USERNAME" TEXT, "UDATE" TEXT, "UTIME" TEXT, "TCODE" TEXT);
        INSERT INTO "CDHDR" VALUES
          ('300', 'KRED', '0002000200', '0000881001', 'AP_MGR', '20260614', '142210', 'BP');

        CREATE TABLE "CDPOS" ("MANDANT" TEXT, "OBJECTCLAS" TEXT, "OBJECTID" TEXT, "CHANGENR" TEXT, "TABNAME" TEXT, "FNAME" TEXT, "CHNGIND" TEXT, "VALUE_OLD" TEXT, "VALUE_NEW" TEXT);
        INSERT INTO "CDPOS" VALUES
          ('300', 'KRED', '0002000200', '0000881001', 'TIBAN', 'IBAN', 'U', 'DE89370400440532013000', 'DE12500105170648489890'),
          ('300', 'KRED', '0002000200', '0000881001', 'LFB1', 'ZTERM', 'U', 'NT30', 'NT45');
        "#,
    )?;

    // 8. Fail-closed GDPR HR / Payroll / Security Tables (MUST be skipped by default!)
    exec_schema_sql(
        conn,
        schema_prefix,
        r#"
        CREATE TABLE "PA0002" ("MANDT" TEXT, "PERNR" TEXT, "VORNA" TEXT, "NACHN" TEXT, "GBDAT" TEXT);
        INSERT INTO "PA0002" VALUES ('300', '00004201', 'Astrid', 'Sorensen', 'SECRET-EMP-DOB-19800101');

        CREATE TABLE "PA0009" ("MANDT" TEXT, "PERNR" TEXT, "IBAN" TEXT, "BANKN" TEXT);
        INSERT INTO "PA0009" VALUES ('300', '00004201', 'DE99999999999999999999', '9999999999');

        CREATE TABLE "PCL2" ("MANDT" TEXT, "RELID" TEXT, "SRTFD" TEXT, "CLUSTD" TEXT);
        INSERT INTO "PCL2" VALUES ('300', 'RX', '00004201', 'SECRET-PAYROLL-CLUSTER-NHP');

        CREATE TABLE "USR02" ("MANDT" TEXT, "BNAME" TEXT, "BCODE" TEXT, "PWDSALTEDHASH" TEXT);
        INSERT INTO "USR02" VALUES ('300', 'DDIC', 'SECRET-BCODE', 'SECRET-BCRYPT-HASH-ADMIN');

        CREATE TABLE "USH02" ("MANDT" TEXT, "BNAME" TEXT, "MODDA" TEXT, "PWDSALTEDHASH" TEXT);
        INSERT INTO "USH02" VALUES ('300', 'DDIC', '20260101', 'SECRET-OLD-HASH-ADMIN');
        "#,
    )?;

    // 9. Custom Z* table with 120 Client 300 rows + 3 Client 200 decoys (tests <=100 inline cap T3 & pagination!)
    exec_schema_sql(
        conn,
        schema_prefix,
        r#"
        CREATE TABLE "ZNH_THRUSTER_SPEC" ("MANDT" TEXT, "SPEC_ID" TEXT, "MATNR" TEXT, "BOLLARD_PULL_KN" TEXT, "NOTES" TEXT);
        "#,
    )?;
    let z_tbl = if let Some(prefix) = schema_prefix {
        format!("{}.ZNH_THRUSTER_SPEC", prefix.trim().to_ascii_uppercase())
    } else {
        "ZNH_THRUSTER_SPEC".to_string()
    };
    let mut insert_sql = String::new();
    for i in 1..=120 {
        insert_sql.push_str(&format!(
            "INSERT INTO \"{z_tbl}\" VALUES ('300', 'SPEC-{i:04}', 'NHP-AZI-3500', '{bp}', 'DNV Ice Class Load Case #{i}');\n",
            bp = 450 + i
        ));
    }
    for i in 1..=3 {
        insert_sql.push_str(&format!(
            "INSERT INTO \"{z_tbl}\" VALUES ('200', 'DECOY-{i:04}', 'NHP-DECOY-200', '0', 'QA Decoy Row');\n"
        ));
    }
    conn.execute_batch(&insert_sql)
        .map_err(|e| SapBridgeError::Validation(format!("NHP Z-table seed failed: {e}")))?;

    Ok(())
}

/// Populates a bare-name SQLite HANA mirror with the Nordhavn (`NHP`) Client `300` dataset.
pub fn populate_nhp_sqlite(conn: &Connection) -> SapBridgeResult<()> {
    populate_nhp_sqlite_with_prefix(conn, None)
}

fn map_sql_err(e: rusqlite::Error) -> SapBridgeError {
    SapBridgeError::Validation(format!("NHP SQLite mirror error: {e}"))
}

/// Builds an in-memory read-only [`SqliteHanaMirrorSource`] containing the `NHP` dataset
/// with `SAPHANADB.*` schema-qualified table names (`SAPHANADB.ACDOCA`, `SAPHANADB.T001`, ...).
pub fn build_nhp_schema_prefixed_sqlite_source() -> SapBridgeResult<SqliteHanaMirrorSource> {
    let conn = Connection::open_in_memory().map_err(map_sql_err)?;
    populate_nhp_sqlite_with_prefix(&conn, Some("SAPHANADB"))?;
    SqliteHanaMirrorSource::from_connection_readonly(
        conn,
        "Nordhavn Marine Propulsion (NHP, SAPHANADB.* Client 300)",
    )
}

/// Builds an in-memory read-only [`SqliteHanaMirrorSource`] with bare `NHP` table names.
pub fn build_nhp_sqlite_source() -> SapBridgeResult<SqliteHanaMirrorSource> {
    let conn = Connection::open_in_memory().map_err(map_sql_err)?;
    populate_nhp_sqlite_with_prefix(&conn, None)?;
    SqliteHanaMirrorSource::from_connection_readonly(
        conn,
        "Nordhavn Marine Propulsion (NHP, Client 300)",
    )
}

/// Writes the `NHP` Client `300` mirror to a standalone SQLite file on disk.
pub fn write_nhp_sqlite_fixture(path: &Path, schema_prefix: Option<&str>) -> SapBridgeResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.exists() {
        fs::remove_file(path)?;
    }
    let conn = Connection::open(path).map_err(map_sql_err)?;
    populate_nhp_sqlite_with_prefix(&conn, schema_prefix)?;
    Ok(())
}

/// Exports the `NHP` fixture in native SAP HANA `EXPORT ... AS CSV` directory layout:
/// `<dir>/index/SAPHANADB/<TABLE>/create.sql` + `<dir>/index/SAPHANADB/<TABLE>/data`
/// (extensionless headerless CSV data file paired with HANA `CREATE COLUMN TABLE` DDL!).
pub fn export_nhp_native_hana_csv_dir(dir: &Path) -> SapBridgeResult<usize> {
    let conn = Connection::open_in_memory().map_err(map_sql_err)?;
    populate_nhp_sqlite(&conn)?;

    let mut tbl_stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name ASC",
        )
        .map_err(map_sql_err)?;
    let tables: Vec<String> = tbl_stmt
        .query_map([], |r| r.get(0))
        .map_err(map_sql_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sql_err)?;

    let mut exported = 0usize;
    for tbl in tables {
        let tbl_dir = dir.join("index").join("SAPHANADB").join(&tbl);
        fs::create_dir_all(&tbl_dir)?;

        let mut pragma = conn
            .prepare(&format!("PRAGMA table_info(\"{tbl}\")"))
            .map_err(map_sql_err)?;
        let col_defs: Vec<(String, String, bool)> = pragma
            .query_map([], |r| {
                let name: String = r.get(1)?;
                let dtype: String = r.get(2)?;
                let notnull: i64 = r.get(3)?;
                Ok((name, dtype, notnull != 0))
            })
            .map_err(map_sql_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sql_err)?;

        let mut create_sql = format!("CREATE COLUMN TABLE \"SAPHANADB\".\"{tbl}\" (\n");
        for (idx, (cname, dtype, notnull)) in col_defs.iter().enumerate() {
            let hana_ty = if dtype.eq_ignore_ascii_case("INTEGER") {
                "INTEGER"
            } else {
                "NVARCHAR(255)"
            };
            let nn = if *notnull { " NOT NULL" } else { "" };
            let comma = if idx + 1 < col_defs.len() { "," } else { "" };
            create_sql.push_str(&format!("\t\"{cname}\" {hana_ty}{nn}{comma}\n"));
        }
        create_sql.push_str(") UNLOAD PRIORITY 5 AUTO MERGE;\n");
        fs::write(tbl_dir.join("create.sql"), create_sql)?;

        // Write extensionless headerless `data` file (exact native HANA EXPORT format)
        let mut wtr = csv::WriterBuilder::new()
            .has_headers(false)
            .from_path(tbl_dir.join("data"))
            .map_err(|e| SapBridgeError::Validation(format!("CSV write failed for {tbl}: {e}")))?;

        let mut stmt = conn
            .prepare(&format!("SELECT * FROM \"{tbl}\""))
            .map_err(map_sql_err)?;
        let col_count = stmt.column_count();
        let mut rows = stmt.query([]).map_err(map_sql_err)?;
        while let Some(row) = rows.next().map_err(map_sql_err)? {
            let mut rec = Vec::with_capacity(col_count);
            for i in 0..col_count {
                let v = match row.get_ref(i).map_err(map_sql_err)? {
                    rusqlite::types::ValueRef::Null => String::new(),
                    rusqlite::types::ValueRef::Integer(n) => n.to_string(),
                    rusqlite::types::ValueRef::Real(f) => f.to_string(),
                    rusqlite::types::ValueRef::Text(t) => String::from_utf8_lossy(t).to_string(),
                    rusqlite::types::ValueRef::Blob(b) => String::from_utf8_lossy(b).to_string(),
                };
                rec.push(v);
            }
            wtr.write_record(&rec)
                .map_err(|e| SapBridgeError::Validation(format!("CSV row write failed: {e}")))?;
        }
        wtr.flush()?;
        exported += 1;
    }

    Ok(exported)
}
