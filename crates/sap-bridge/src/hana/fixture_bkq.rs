//! Deterministic **Brenner-Kessler Industrial Systems (`BKQ`)** SAP HANA 2.0 SQLite mirror
//! fixture generator covering all 21 Customer #6 assertions (`H6-01` .. `H6-21`).
//!
//! Creates real SQLite tables with authentic SAP table & column names across Basis, Business
//! Partners, MM/Inventory/Batch/QM, BOM/Routing/Work Centers, Purchasing/Subcontracting,
//! Sales SD/Pricing/Credit/DocFlow/Returns, Production/MATDOC, Finance Dual-Ledger `0L`/`2L`,
//! `MIRO` `RBKP`/`RSEG`, Fixed Assets `ANLA`/`ANLC`, Material Ledger `CKMLHD`/`CKMLCR`,
//! Engineering PLM `AENR`/`AEOI`/`DRAW`/`DRAD`/`CABN`/`AUSP`, custom `ZBK_ECO_REDLINE` (`14` rows),
//! raw basis log `TST03`, all `ZZ_*` append fields, raw `÷100` `JPY` amounts, inverted
//! `TCURR.GDATU = '79739384'`, and decoy clients `MANDT = '000'` and `MANDT = '200'`.

use std::fs::{self, File};
use std::path::Path;

use rusqlite::Connection;

use crate::error::{SapBridgeError, SapBridgeResult};
use crate::hana::source::{HanaSqlSource, SqliteHanaMirrorSource};

/// Populates an open writable SQLite connection with the complete Brenner-Kessler `BKQ`
/// SAP HANA 2.0 mirror dataset.
pub fn populate_bkq_sqlite(conn: &Connection) -> SapBridgeResult<()> {
    conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY;")
        .map_err(|e| SapBridgeError::Validation(format!("BKQ pragma setup failed: {e}")))?;

    exec_ddl(conn)?;
    seed_basis_and_org(conn)?;
    seed_business_partners(conn)?;
    seed_materials_and_stock(conn)?;
    seed_bom_routing_and_sourcing(conn)?;
    seed_sales_sd(conn)?;
    seed_purchasing_and_subcon(conn)?;
    seed_production_and_matdoc(conn)?;
    seed_finance_co_aa_ml(conn)?;
    seed_plm_dms_and_classification(conn)?;
    seed_custom_and_raw_tables(conn)?;
    seed_dd03l_metadata(conn)?;

    Ok(())
}

/// Writes a standalone read-only-ready SQLite file containing the full `BKQ` HANA mirror.
pub fn write_bkq_sqlite_fixture(path: impl AsRef<Path>) -> SapBridgeResult<()> {
    let p = path.as_ref();
    if let Some(parent) = p.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    if p.exists() {
        fs::remove_file(p)?;
    }
    let conn = Connection::open(p)
        .map_err(|e| SapBridgeError::Validation(format!("create BKQ SQLite failed: {e}")))?;
    populate_bkq_sqlite(&conn)?;
    drop(conn);
    Ok(())
}

/// Builds an in-memory `SqliteHanaMirrorSource` populated with the full `BKQ` dataset and locked
/// into `PRAGMA query_only = ON`.
pub fn build_bkq_sqlite_source() -> SapBridgeResult<SqliteHanaMirrorSource> {
    let conn = Connection::open_in_memory()
        .map_err(|e| SapBridgeError::Validation(format!("open in-memory BKQ SQLite failed: {e}")))?;
    populate_bkq_sqlite(&conn)?;
    SqliteHanaMirrorSource::from_connection_readonly(conn, "sqlite://BKQ/SAPHANADB")
}

/// Exports the entire `BKQ` mirror (including all decoy clients & `DD03L.csv`) into a directory
/// compatible with [`crate::hana::HanaCsvExportDirSource`]. Returns the number of exported tables.
pub fn export_bkq_to_csv_dir(dir: impl AsRef<Path>) -> SapBridgeResult<usize> {
    let dir = dir.as_ref();
    fs::create_dir_all(dir)?;
    let src = build_bkq_sqlite_source()?;
    let tables = src.list_tables()?;
    for tbl in &tables {
        let cols = src.describe_table(tbl)?;
        let rows = src.query_rows(tbl, None)?;
        let file_path = dir.join(format!("{tbl}.csv"));
        let file = File::create(&file_path)?;
        let mut wtr = csv::Writer::from_writer(file);
        let headers: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        wtr.write_record(&headers)?;
        for r in &rows {
            let record: Vec<&str> = headers
                .iter()
                .map(|h| r.get(*h).map(String::as_str).unwrap_or(""))
                .collect();
            wtr.write_record(&record)?;
        }
        wtr.flush()?;
    }
    Ok(tables.len())
}

fn run_batch(conn: &Connection, sql: &str) -> SapBridgeResult<()> {
    conn.execute_batch(sql)
        .map_err(|e| SapBridgeError::Validation(format!("BKQ fixture SQL error: {e}")))
}

fn exec_ddl(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        -- Basis & Org
        CREATE TABLE T000 (MANDT TEXT, MTEXT TEXT, ORT01 TEXT, MWAER TEXT, CCCATEGORY TEXT);
        CREATE TABLE T001 (MANDT TEXT, BUKRS TEXT, BUTXT TEXT, ORT01 TEXT, LAND1 TEXT, WAERS TEXT, KTOPL TEXT, PERIV TEXT);
        CREATE TABLE T001K (MANDT TEXT, BWKEY TEXT, BUKRS TEXT);
        CREATE TABLE T001W (MANDT TEXT, WERKS TEXT, NAME1 TEXT, BWKEY TEXT, ORT01 TEXT, LAND1 TEXT);
        CREATE TABLE T001L (MANDT TEXT, WERKS TEXT, LGORT TEXT, LGOBE TEXT);
        CREATE TABLE T141 (MANDT TEXT, MMSTA TEXT, MTSTB TEXT, DEINB TEXT, DFERT TEXT, DSTLK TEXT);
        CREATE TABLE FINSC_LEDGER (MANDT TEXT, RLDNR TEXT, XLEADING TEXT, NAME TEXT, CURTP TEXT);
        CREATE TABLE TCURX (CURRKEY TEXT, CURRDEC TEXT);
        CREATE TABLE TCURR (MANDT TEXT, KURST TEXT, FCURR TEXT, TCURR TEXT, GDATU TEXT, UKURS TEXT);
        CREATE TABLE TCURF (MANDT TEXT, KURST TEXT, FCURR TEXT, TCURR TEXT, GDATU TEXT, FFACT TEXT, TFACT TEXT);
        CREATE TABLE T006 (MANDT TEXT, MSEHI TEXT, ISOCODE TEXT, DIMID TEXT);
        CREATE TABLE T006A (MANDT TEXT, SPRAS TEXT, MSEHI TEXT, MSEH3 TEXT, MSEHT TEXT);
        CREATE TABLE DD03L (TABNAME TEXT, FIELDNAME TEXT, POSITION TEXT, DATATYPE TEXT, LENG TEXT, ROLLNAME TEXT);

        -- Business Partners & PII
        CREATE TABLE BUT000 (MANDT TEXT, PARTNER TEXT, BU_GROUP TEXT, NAME_ORG1 TEXT, ADDRNUMBER TEXT, LAND1 TEXT, ORT01 TEXT);
        CREATE TABLE BUT100 (MANDT TEXT, PARTNER TEXT, RLTYP TEXT);
        CREATE TABLE BUT0BK (MANDT TEXT, PARTNER TEXT, BKVID TEXT, BANKS TEXT, BANKL TEXT, BANKN TEXT, IBAN TEXT);
        CREATE TABLE DFKKBPTAXNUM (MANDT TEXT, PARTNER TEXT, TAXTYPE TEXT, TAXNUM TEXT);
        CREATE TABLE ADR6 (MANDT TEXT, ADDRNUMBER TEXT, CONSNUMBER TEXT, SMTP_ADDR TEXT);
        CREATE TABLE CVI_CUST_LINK (MANDT TEXT, PARTNER TEXT, KUNNR TEXT);
        CREATE TABLE CVI_VEND_LINK (MANDT TEXT, PARTNER TEXT, LIFNR TEXT);
        CREATE TABLE KNA1 (MANDT TEXT, KUNNR TEXT, NAME1 TEXT, LAND1 TEXT, ORT01 TEXT, REGIO TEXT, PSTLZ TEXT, STRAS TEXT, TELF1 TEXT, ADDRNUMBER TEXT);
        CREATE TABLE LFA1 (MANDT TEXT, LIFNR TEXT, NAME1 TEXT, LAND1 TEXT, ORT01 TEXT, REGIO TEXT, PSTLZ TEXT, STRAS TEXT, TELF1 TEXT, STCEG TEXT, ADDRNUMBER TEXT);

        -- Materials, Stock, Batches & QM
        CREATE TABLE MARA (MANDT TEXT, MATNR TEXT, MTART TEXT, MEINS TEXT, BRGEW TEXT, GEWEI TEXT, MSTAE TEXT, ZEINR TEXT, ZZ_EXPORT_ECCN TEXT, ZZ_ROHS_CERT TEXT);
        CREATE TABLE MAKT (MANDT TEXT, MATNR TEXT, SPRAS TEXT, MAKTX TEXT);
        CREATE TABLE MARC (MANDT TEXT, MATNR TEXT, WERKS TEXT, DISMM TEXT, DISPO TEXT, PLIFZ TEXT, EISBE TEXT, BESKZ TEXT, SOBSL TEXT, MMSTA TEXT, MMSTD TEXT, REVLV TEXT, ZZ_CRITICAL_SPARE TEXT);
        CREATE TABLE MARD (MANDT TEXT, MATNR TEXT, WERKS TEXT, LGORT TEXT, LABST TEXT, INSME TEXT, SPEME TEXT, RETME TEXT, UMLME TEXT);
        CREATE TABLE MBEW (MANDT TEXT, MATNR TEXT, BWKEY TEXT, VPRSV TEXT, STPRS TEXT, VERPR TEXT, PEINH TEXT, LBKUM TEXT, SALK3 TEXT, WAERS TEXT);
        CREATE TABLE MARM (MANDT TEXT, MATNR TEXT, MEINH TEXT, UMREZ TEXT, UMREN TEXT);
        CREATE TABLE MSLB (MANDT TEXT, MATNR TEXT, WERKS TEXT, LIFNR TEXT, SOBKZ TEXT, LBLAB TEXT);
        CREATE TABLE MSKA (MANDT TEXT, MATNR TEXT, WERKS TEXT, LGORT TEXT, SOBKZ TEXT, VBELN TEXT, POSNR TEXT, KALAB TEXT);
        CREATE TABLE MKOL (MANDT TEXT, MATNR TEXT, WERKS TEXT, LGORT TEXT, LIFNR TEXT, SOBKZ TEXT, SLABS TEXT);
        CREATE TABLE MCHB (MANDT TEXT, MATNR TEXT, WERKS TEXT, LGORT TEXT, CHARG TEXT, CLABS TEXT, ZZ_MILL_CERT_URL TEXT);
        CREATE TABLE MCHA (MANDT TEXT, MATNR TEXT, WERKS TEXT, CHARG TEXT, VFDAT TEXT, ZZ_HEAT_LOT TEXT);
        CREATE TABLE MCH1 (MANDT TEXT, MATNR TEXT, CHARG TEXT, VFDAT TEXT, ZZ_HEAT_LOT TEXT);
        CREATE TABLE QALS (MANDT TEXT, PRUEFLOS TEXT, WERKS TEXT, MATNR TEXT, LOSMENGE TEXT, MENGENEINH TEXT, STAT TEXT);
        CREATE TABLE QAVE (MANDT TEXT, PRUEFLOS TEXT, VCODE TEXT, VDATUM TEXT);

        -- BOM, Routing, Work Centers
        CREATE TABLE MAST (MANDT TEXT, MATNR TEXT, WERKS TEXT, STLAN TEXT, STLNR TEXT, STLAL TEXT);
        CREATE TABLE STKO (MANDT TEXT, STLTY TEXT, STLNR TEXT, STLAL TEXT, BMENG TEXT, BMEIN TEXT, DATUV TEXT, DATUB TEXT);
        CREATE TABLE STPO (MANDT TEXT, STLTY TEXT, STLNR TEXT, POSNR TEXT, IDNRK TEXT, MENGE TEXT, MEINS TEXT, DUMPS TEXT, DATUV TEXT, DATUB TEXT, ALPGR TEXT, ALPST TEXT, ALPRF TEXT, EWAHR TEXT, AENNR TEXT, AUSCH TEXT);
        CREATE TABLE MAPL (MANDT TEXT, MATNR TEXT, WERKS TEXT, PLNTY TEXT, PLNNR TEXT, PLNAL TEXT);
        CREATE TABLE PLKO (MANDT TEXT, PLNTY TEXT, PLNNR TEXT, PLNAL TEXT, KTEXT TEXT);
        CREATE TABLE PLPO (MANDT TEXT, PLNTY TEXT, PLNNR TEXT, VORNR TEXT, ARBPL TEXT, VGW01 TEXT, VGE01 TEXT, VGW02 TEXT, VGE02 TEXT, LTXA1 TEXT);
        CREATE TABLE CRHD (MANDT TEXT, OBJID TEXT, WERKS TEXT, ARBPL TEXT, KAPID TEXT, KTEXT TEXT);
        CREATE TABLE KAKO (MANDT TEXT, KAPID TEXT, CAP_MIN TEXT, BEGZT TEXT, ENDZT TEXT);

        -- Purchasing & Sourcing
        CREATE TABLE EINA (MANDT TEXT, INFNR TEXT, MATNR TEXT, LIFNR TEXT, MEINS TEXT);
        CREATE TABLE EINE (MANDT TEXT, INFNR TEXT, EKORG TEXT, WERKS TEXT, NETPR TEXT, PEINH TEXT, WAERS TEXT, APLFZ TEXT);
        CREATE TABLE EORD (MANDT TEXT, MATNR TEXT, WERKS TEXT, ZEORD TEXT, LIFNR TEXT, VDATU TEXT, BDATU TEXT, FESKZ TEXT, NOTKZ TEXT);
        CREATE TABLE EQUK (MANDT TEXT, QUNUM TEXT, MATNR TEXT, WERKS TEXT, VDATU TEXT, BDATU TEXT);
        CREATE TABLE EQUP (MANDT TEXT, QUNUM TEXT, QUPOS TEXT, LIFNR TEXT, QUOTE TEXT);
        CREATE TABLE EKKO (MANDT TEXT, EBELN TEXT, BUKRS TEXT, BSART TEXT, LIFNR TEXT, WAERS TEXT, BEDAT TEXT);
        CREATE TABLE EKPO (MANDT TEXT, EBELN TEXT, EBELP TEXT, MATNR TEXT, WERKS TEXT, MENGE TEXT, MEINS TEXT, NETPR TEXT, PEINH TEXT, PSTYP TEXT, WAERS TEXT, ELIKZ TEXT, EREKZ TEXT);
        CREATE TABLE EKET (MANDT TEXT, EBELN TEXT, EBELP TEXT, ETENR TEXT, EINDT TEXT, MENGE TEXT, WEMNG TEXT);
        CREATE TABLE EKBE (MANDT TEXT, EBELN TEXT, EBELP TEXT, VGABE TEXT, GJAHR TEXT, BELNR TEXT, BUZEI TEXT, BWART TEXT, SHKZG TEXT, MENGE TEXT, DMBTR TEXT, WAERS TEXT, BUDAT TEXT);

        -- Sales SD
        CREATE TABLE VBAK (MANDT TEXT, VBELN TEXT, AUART TEXT, VKORG TEXT, KUNNR TEXT, WAERK TEXT, AUDAT TEXT, VDATU TEXT, KNUMV TEXT, VGBEL TEXT, BSTNK TEXT, CMGST TEXT, LIFSK TEXT, FAKSK TEXT, ZZ_END_USE_PROJECT TEXT);
        CREATE TABLE VBAP (MANDT TEXT, VBELN TEXT, POSNR TEXT, MATNR TEXT, WERKS TEXT, KWMENG TEXT, VRKME TEXT, NETWR TEXT, PSTYV TEXT, ABGRU TEXT, LIFSK TEXT, CUOBJ TEXT, ZZ_TAG_NO TEXT);
        CREATE TABLE VBEP (MANDT TEXT, VBELN TEXT, POSNR TEXT, ETENR TEXT, EDATU TEXT, WMENG TEXT, BMENG TEXT);
        CREATE TABLE VBPA (MANDT TEXT, VBELN TEXT, POSNR TEXT, PARVW TEXT, KUNNR TEXT);
        CREATE TABLE VBKD (MANDT TEXT, VBELN TEXT, POSNR TEXT, INCO1 TEXT, INCO2 TEXT, ZTERM TEXT, BSTKD TEXT);
        CREATE TABLE VBFA (MANDT TEXT, VBELV TEXT, POSNV TEXT, VBELN TEXT, POSNN TEXT, VBTYP_V TEXT, VBTYP_N TEXT, RFMNG TEXT, RFWRT TEXT, WAERS TEXT);
        CREATE TABLE PRCD_ELEMENTS (MANDT TEXT, KNUMV TEXT, KPOSN TEXT, STUNR TEXT, KSCHL TEXT, KBETR TEXT, KWERT TEXT, WAERS TEXT, KSTAT TEXT, KINAK TEXT, MWSK1 TEXT, VARCOND TEXT);
        CREATE TABLE UKMBP_CMS_SGM (MANDT TEXT, PARTNER TEXT, CREDIT_SGMNT TEXT, CREDIT_LIMIT TEXT, OPEN_EXPOSURE TEXT, CURRENCY TEXT);
        CREATE TABLE LIKP (MANDT TEXT, VBELN TEXT, LFART TEXT, VSTEL TEXT, KUNNR TEXT, WADAT_IST TEXT);
        CREATE TABLE LIPS (MANDT TEXT, VBELN TEXT, POSNR TEXT, MATNR TEXT, WERKS TEXT, LFIMG TEXT, VRKME TEXT, VGBEL TEXT, VGPOS TEXT);
        CREATE TABLE VBRK (MANDT TEXT, VBELN TEXT, FKART TEXT, VKORG TEXT, KUNRG TEXT, WAERK TEXT, FKDAT TEXT, NETWR TEXT);
        CREATE TABLE VBRP (MANDT TEXT, VBELN TEXT, POSNR TEXT, MATNR TEXT, FKIMG TEXT, NETWR TEXT, VGBEL TEXT, VGPOS TEXT, AUBEL TEXT, AUPOS TEXT);

        -- Production & MATDOC
        CREATE TABLE AUFK (MANDT TEXT, AUFNR TEXT, AUART TEXT, BUKRS TEXT, WERKS TEXT, KTEXT TEXT);
        CREATE TABLE AFKO (MANDT TEXT, AUFNR TEXT, PLNBEZ TEXT, WERKS TEXT, GAMNG TEXT, GMEIN TEXT, GSTRP TEXT, GLTRP TEXT, REVLV TEXT);
        CREATE TABLE AFPO (MANDT TEXT, AUFNR TEXT, POSNR TEXT, MATNR TEXT, PSMNG TEXT, WEMNG TEXT, DWERK TEXT);
        CREATE TABLE AFVC (MANDT TEXT, AUFNR TEXT, VORNR TEXT, ARBPL TEXT, LTXA1 TEXT);
        CREATE TABLE AFRU (MANDT TEXT, RUECK TEXT, AUFNR TEXT, VORNR TEXT, ARBPL TEXT, LMNGA TEXT, XMNGA TEXT, BUDAT TEXT);
        CREATE TABLE RESB (MANDT TEXT, RSNUM TEXT, RSPOS TEXT, AUFNR TEXT, EBELN TEXT, EBELP TEXT, MATNR TEXT, WERKS TEXT, BDMNG TEXT, ENMNG TEXT, MEINS TEXT);
        CREATE TABLE MATDOC (MANDT TEXT, MBLNR TEXT, MJAHR TEXT, ZEILE TEXT, BWART TEXT, SOBKZ TEXT, MATNR TEXT, WERKS TEXT, LGORT TEXT, LIFNR TEXT, EBELN TEXT, EBELP TEXT, KDAUF TEXT, KDPOS TEXT, MENGE TEXT, MEINS TEXT, DMBTR TEXT, WAERS TEXT, SHKZG TEXT, BUDAT TEXT);

        -- Finance, Controlling, Fixed Assets & Material Ledger
        CREATE TABLE SKA1 (MANDT TEXT, KTOPL TEXT, SAKNR TEXT, XBILK TEXT, KTOKS TEXT);
        CREATE TABLE SKAT (MANDT TEXT, SPRAS TEXT, KTOPL TEXT, SAKNR TEXT, TXT20 TEXT, TXT50 TEXT);
        CREATE TABLE SKB1 (MANDT TEXT, BUKRS TEXT, SAKNR TEXT, WAERS TEXT, MITKZ TEXT);
        CREATE TABLE BKPF (MANDT TEXT, BUKRS TEXT, BELNR TEXT, GJAHR TEXT, BLART TEXT, BLDAT TEXT, BUDAT TEXT, WAERS TEXT, XBLNR TEXT);
        CREATE TABLE ACDOCA (RCLNT TEXT, RLDNR TEXT, RBUKRS TEXT, GJAHR TEXT, BELNR TEXT, DOCLN TEXT, RACCT TEXT, BUDAT TEXT, BLART TEXT, KTOSL TEXT, RWCUR TEXT, WSL TEXT, RHCUR TEXT, HSL TEXT, RKCUR TEXT, KSL TEXT, RASSC TEXT, RCNTR TEXT, PRCTR TEXT, SEGMENT TEXT, PS_POSID TEXT, AUGBL TEXT, AUGDT TEXT, REBZG TEXT, EBELN TEXT, EBELP TEXT, LIFNR TEXT, KUNNR TEXT, SGTXT TEXT, ZZ_PRODUCT_LINE TEXT);
        CREATE TABLE RBKP (MANDT TEXT, BELNR TEXT, GJAHR TEXT, BUKRS TEXT, LIFNR TEXT, WAERS TEXT, RBSTAT TEXT, ZLSPR TEXT, RMWWR TEXT, BLDAT TEXT, BUDAT TEXT);
        CREATE TABLE RSEG (MANDT TEXT, BELNR TEXT, GJAHR TEXT, BUZEI TEXT, EBELN TEXT, EBELP TEXT, MATNR TEXT, MENGE TEXT, WRBTR TEXT, SPGRP TEXT, SPGRM TEXT);
        CREATE TABLE ANLA (MANDT TEXT, BUKRS TEXT, ANLN1 TEXT, ANLN2 TEXT, ANLKL TEXT, TXT50 TEXT, AKTIV TEXT);
        CREATE TABLE ANLC (MANDT TEXT, BUKRS TEXT, ANLN1 TEXT, ANLN2 TEXT, GJAHR TEXT, AFABE TEXT, KANSW TEXT, KNAFA TEXT, AFASL_TEXT TEXT);
        CREATE TABLE CKMLHD (MANDT TEXT, KALNR TEXT, MATNR TEXT, BWKEY TEXT);
        CREATE TABLE CKMLCR (MANDT TEXT, KALNR TEXT, BDATJ TEXT, POPER TEXT, CURTP TEXT, WAERS TEXT, VPRSV TEXT, STPRS TEXT, PVPRS TEXT, PEINH TEXT, PRDM TEXT);
        CREATE TABLE CSKS (MANDT TEXT, KOKRS TEXT, KOSTL TEXT, BUKRS TEXT, KTEXT TEXT);
        CREATE TABLE CEPC (MANDT TEXT, KOKRS TEXT, PRCTR TEXT, SEGMENT TEXT, KTEXT TEXT);
        CREATE TABLE PRPS (MANDT TEXT, POSID TEXT, POST1 TEXT, PBUKR TEXT, PRCTR TEXT);

        -- Engineering PLM, ECM, DMS & Classification
        CREATE TABLE AENR (MANDT TEXT, AENNR TEXT, DATUV TEXT, AENST TEXT, RLKEY TEXT, AETXT TEXT, ZZ_ADDED_MM3 TEXT, ZZ_REMOVED_MM3 TEXT);
        CREATE TABLE AEOI (MANDT TEXT, AENNR TEXT, AETYP TEXT, OBJKT TEXT, FROM_REV TEXT, TO_REV TEXT, OITXT TEXT);
        CREATE TABLE DRAW (MANDT TEXT, DOKAR TEXT, DOKNR TEXT, DOKVR TEXT, DOKTL TEXT, DOKST TEXT);
        CREATE TABLE DRAD (MANDT TEXT, DOKAR TEXT, DOKNR TEXT, DOKVR TEXT, DOKTL TEXT, DOKOB TEXT, OBJKY TEXT);
        CREATE TABLE DRAT (MANDT TEXT, DOKAR TEXT, DOKNR TEXT, DOKVR TEXT, DOKTL TEXT, LANGU TEXT, DKTXT TEXT);
        CREATE TABLE KLAH (MANDT TEXT, CLINT TEXT, KLART TEXT, CLASS TEXT);
        CREATE TABLE KSSK (MANDT TEXT, OBJEK TEXT, KLART TEXT, CLINT TEXT, CLASS TEXT);
        CREATE TABLE CABN (MANDT TEXT, ATINN TEXT, ATNAM TEXT, ATFOR TEXT);
        CREATE TABLE CAWN (MANDT TEXT, ATINN TEXT, ATZHL TEXT, ATWRT TEXT);
        CREATE TABLE AUSP (MANDT TEXT, OBJEK TEXT, ATINN TEXT, KLART TEXT, ATNAM TEXT, ATWRT TEXT, ATFLV TEXT);

        -- Custom Z* Table & Raw Basis Log Table
        CREATE TABLE ZBK_ECO_REDLINE (MANDT TEXT, REDLINE_ID TEXT, AENNR TEXT, MATNR TEXT, REV_FROM TEXT, REV_TO TEXT, SHEET_ZONE TEXT, REDLINE_NOTE TEXT, AUTHOR TEXT, STATUS TEXT);
        CREATE TABLE TST03 (MANDT TEXT, DNAME TEXT, DPART TEXT, CREATETIME TEXT, NOTE TEXT);
        "#,
    )
}

fn seed_basis_and_org(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        INSERT INTO T000 VALUES
          ('000', 'SAP Delivery Client', 'Walldorf', 'EUR', 'S'),
          ('100', 'Brenner-Kessler Production Copy (BKQ)', 'Stuttgart', 'USD', 'P'),
          ('200', 'BKQ QA Training Decoy Client', 'Milwaukee', 'USD', 'T');

        INSERT INTO T001 VALUES
          ('100', '1000', 'Brenner-Kessler Drives Inc.', 'Milwaukee', 'US', 'USD', 'BKCA', 'K4'),
          ('100', '2000', 'Brenner-Kessler Antriebstechnik GmbH', 'Stuttgart', 'DE', 'EUR', 'BKCA', 'K4'),
          ('100', '3000', 'Brenner-Kessler Precision K.K.', 'Nagoya', 'JP', 'JPY', 'BKCA', 'K4'),
          ('200', '9999', 'Training Decoy Company', 'Nowhere', 'US', 'USD', 'BKCA', 'K4');

        INSERT INTO T001K VALUES
          ('100', '1010', '1000'),
          ('100', '2010', '2000'),
          ('100', '3010', '3000');

        INSERT INTO T001W VALUES
          ('100', '1010', 'Milwaukee Final Assembly & CNC', '1010', 'Milwaukee', 'US'),
          ('100', '2010', 'Stuttgart Servo, Gearhead & PLM HQ', '2010', 'Stuttgart', 'DE'),
          ('100', '3010', 'Nagoya Ballscrew & Subcontract Hub', '3010', 'Nagoya', 'JP');

        INSERT INTO T001L VALUES
          ('100', '1010', '1001', 'Milwaukee Main Warehouse'),
          ('100', '1010', '1002', 'Milwaukee Finished Goods'),
          ('100', '2010', '2001', 'Stuttgart Main Warehouse'),
          ('100', '2010', '2002', 'Stuttgart Returns & QA'),
          ('100', '3010', '3001', 'Nagoya Main Warehouse'),
          ('100', '3010', '3002', 'Nagoya Subcontract Staging');

        INSERT INTO T141 VALUES
          ('100', '02', 'Spares Only - No New Production', '', 'B', ''),
          ('100', '04', 'Blocked for Procurement & Production', 'B', 'B', 'B');

        INSERT INTO FINSC_LEDGER VALUES
          ('100', '0L', 'X', 'Leading Ledger (IFRS / Group USD)', '30'),
          ('100', '2L', '',  'Non-Leading Ledger (US GAAP / German HGB)', '30');

        INSERT INTO TCURX VALUES
          ('JPY', '0'),
          ('KRW', '0'),
          ('KWD', '3');

        -- Inverted GDATU = 99999999 - YYYYMMDD:
        -- 2026-06-15 -> 79739384 | 2026-06-12 -> 79739387 | 2026-06-01 -> 79739398
        INSERT INTO TCURF VALUES
          ('100', 'M', 'JPY', 'USD', '79739398', '1', '1'),
          ('100', 'M', 'EUR', 'USD', '79739398', '1', '1');

        INSERT INTO TCURR VALUES
          ('100', 'M', 'JPY', 'USD', '79739398', '-154.25000'),
          ('100', 'M', 'JPY', 'USD', '79739387', '-156.00000'),
          ('100', 'M', 'JPY', 'USD', '79739384', '-154.25000'),
          ('100', 'M', 'EUR', 'USD', '79739398', '1.08500'),
          ('100', 'M', 'EUR', 'USD', '79739384', '1.08500');

        INSERT INTO T006 VALUES
          ('100', 'ST', 'PCE', 'AAAADL'),
          ('100', 'PC', 'PCE', 'AAAADL'),
          ('100', 'EA', 'EA',  'AAAADL'),
          ('100', 'KG', 'KGM', 'MASS'),
          ('100', 'MM', 'MMT', 'LENGTH'),
          ('100', 'M',  'MTR', 'LENGTH'),
          ('100', 'L',  'LTR', 'VOLUME'),
          ('100', 'H',  'HUR', 'TIME'),
          ('100', 'HR', 'HUR', 'TIME'),
          ('100', 'MIN','MIN', 'TIME'),
          ('100', 'BOX','BX',  'AAAADL'),
          ('100', 'ROL','RO',  'AAAADL');

        INSERT INTO T006A VALUES
          ('100', 'EN', 'ST', 'PC',  'Piece'),
          ('100', 'EN', 'EA', 'EA',  'Each'),
          ('100', 'EN', 'KG', 'KG',  'Kilogram'),
          ('100', 'EN', 'M',  'M',   'Meter'),
          ('100', 'EN', 'H',  'HR',  'Hour');
        "#,
    )
}

fn seed_business_partners(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        INSERT INTO BUT000 VALUES
          ('100', '0000104200', 'ZEXT', 'Nordic Marine Hydraulics AS', '0000010420', 'NO', 'Bergen'),
          ('100', '0000108100', 'ZEXT', 'Chevron Gulf Offshore Inc.', '0000010810', 'US', 'Houston'),
          ('100', '0000108104', 'ZEXT', 'Stavanger Marine Yard AS', '0000010814', 'NO', 'Stavanger'),
          ('100', '0000108109', 'ZEXT', 'Chevron Europe Shared Services Ltd', '0000010819', 'GB', 'London'),
          ('100', '0000108112', 'ZEXT', 'Chevron Treasury B.V.', '0000010822', 'NL', 'Rotterdam'),
          ('200', '0000999999', 'ZDEC', 'Decoy Training BP Client 200', '0000099999', 'US', 'Testville');

        INSERT INTO BUT100 VALUES
          ('100', '0000104200', 'FLCU01'),
          ('100', '0000104200', 'FLVN01'),
          ('100', '0000108100', 'FLCU01'),
          ('100', '0000108104', 'FLCU01'),
          ('100', '0000108109', 'FLCU01'),
          ('100', '0000108112', 'FLCU01');

        INSERT INTO BUT0BK VALUES
          ('100', '0000104200', '0001', 'NO', '8601', '1117947', 'NO9386011117947');

        INSERT INTO DFKKBPTAXNUM VALUES
          ('100', '0000104200', 'NO1', 'NO987654321MVA');

        INSERT INTO ADR6 VALUES
          ('100', '0000010420', '001', 'ap@nordicmarine.no'),
          ('100', '0000010810', '001', 'orders@chevrongulf.example.com');

        INSERT INTO CVI_CUST_LINK VALUES
          ('100', '0000104200', '0000104200'),
          ('100', '0000108100', '0000108100'),
          ('100', '0000108104', '0000108104'),
          ('100', '0000108109', '0000108109'),
          ('100', '0000108112', '0000108112');

        INSERT INTO CVI_VEND_LINK VALUES
          ('100', '0000104200', '0000204200');

        INSERT INTO KNA1 VALUES
          ('100', '0000104200', 'Nordic Marine Hydraulics AS', 'NO', 'Bergen', '', '5003', 'Strandgaten 18', '+47-55-550100', '0000010420'),
          ('100', '0000108100', 'Chevron Gulf Offshore Inc.', 'US', 'Houston', 'TX', '77002', '1400 Smith St', '+1-713-555-0100', '0000010810'),
          ('100', '0000108104', 'Stavanger Marine Yard AS', 'NO', 'Stavanger', '', '4006', 'Verftsgata 4', '+47-51-550104', '0000010814'),
          ('100', '0000108109', 'Chevron Europe Shared Services Ltd', 'GB', 'London', '', 'E14 5AB', '1 Westferry Circus', '+44-20-7555-0109', '0000010819'),
          ('100', '0000108112', 'Chevron Treasury B.V.', 'NL', 'Rotterdam', '', '3011', 'Weena 290', '+31-10-555-0112', '0000010822');

        INSERT INTO LFA1 VALUES
          ('100', '0000204200', 'Nordic Marine Hydraulics AS (Warranty/Subcon)', 'NO', 'Bergen', '', '5003', 'Strandgaten 18', '+47-55-550100', 'NO987654321MVA', '0000010420'),
          ('100', 'VEND-JP-COAT', 'Nagoya Precision Plating K.K.', 'JP', 'Nagoya', '23', '455-0011', 'Minato-ku 2-8-1', '+81-52-555-0140', 'JP3000123456', ''),
          ('100', 'VEND-PARKER', 'Parker Hannifin Corp.', 'US', 'Cleveland', 'OH', '44124', '6035 Parkland Blvd', '+1-216-555-0190', 'US340451060', ''),
          ('100', 'VEND-DE-FOUNDRY', 'Schwaebische Stahlgiesserei GmbH', 'DE', 'Esslingen', 'BW', '73728', 'Giessereistr 12', '+49-711-555-0110', 'DE112233445', ''),
          ('100', 'VEND-CZ-CAST', 'Bohemia Precision Casting s.r.o.', 'CZ', 'Plzen', '', '30100', 'Prumyslova 44', '+420-377-555-012', 'CZ44556677', ''),
          ('100', 'VEND-JP-THK', 'THK Precision Linear K.K.', 'JP', 'Tokyo', '13', '108-8506', 'Minato-ku Shibaura 2-12', '+81-3-555-0177', 'JP9000887766', ''),
          ('100', 'VEND-DE-REXROTH', 'Bosch Rexroth Linear GmbH', 'DE', 'Lohr am Main', 'BY', '97816', 'Maria-Theresien-Str 23', '+49-9352-555-01', 'DE811115368', ''),
          ('100', 'VEND-US-MOOG', 'Moog Industrial Controls Inc.', 'US', 'East Aurora', 'NY', '14052', '400 Jamison Rd', '+1-716-555-0188', 'US160757636', ''),
          ('100', 'VEND-SEW', 'SEW-Eurodrive GmbH & Co KG', 'DE', 'Bruchsal', 'BW', '76646', 'Ernst-Blickle-Str 42', '+49-7251-555-01', 'DE143080831', '');
        "#,
    )
}

fn seed_materials_and_stock(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        INSERT INTO MARA VALUES
          ('100', 'BK-ACT-4000',       'FERT', 'ST', '68.0', 'KG', '', 'DRW-BK-ACT-4000', '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-ACT-SERVO-KMAT', 'KMAT', 'EA', '74.5', 'KG', '', 'DRW-BK-KMAT-01',  '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-VLV-400',        'FERT', 'ST', '42.0', 'KG', '', 'DRW-BK-VLV-400',  '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-VLV-400-SPARE',  'HAWA', 'ST', '4.2',  'KG', '', 'DRW-BK-VLV-SPR',  'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-ACT-SEAL-KIT',   'HAWA', 'EA', '0.8',  'KG', '', 'DRW-BK-SEAL-KIT', 'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-HSG-400',        'HALB', 'ST', '24.5', 'KG', '', 'DRW-BK-HSG-400',  '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-GEAR-400',       'HALB', 'ST', '18.0', 'KG', '', 'DRW-BK-GEAR-400', '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-VALVE-BODY-316', 'ROH',  'EA', '11.2', 'KG', '', 'DRW-BK-VB-316',   'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-VALVE-BODY-TIN', 'HALB', 'EA', '11.3', 'KG', '', 'DRW-BK-VB-TIN',   'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-SEAL-VITON-80',  'ROH',  'EA', '0.05', 'KG', '', 'DRW-BK-VITON80',  'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-SEAL-VITON-70',  'ROH',  'EA', '0.05', 'KG', '', 'DRW-BK-VITON70',  'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-PHANTOM-HARNESS','HALB', 'EA', '0.0',  'KG', '', '',                '',      ''),
          ('100', 'BK-CONN-M12',       'ROH',  'EA', '0.04', 'KG', '', '',                'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-CABLE-SHLD',     'ROH',  'M',  '0.18', 'KG', '', '',                'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-ENC-HEIDEN',     'ROH',  'EA', '0.65', 'KG', '', '',                '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-ENC-RENISHAW',   'ROH',  'EA', '0.62', 'KG', '', '',                '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-BEARING-OLD',    'ROH',  'EA', '1.1',  'KG', '', '',                'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-BEARING-CERAMIC','ROH',  'EA', '0.95', 'KG', '', '',                '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-CASTING-400',    'ROH',  'EA', '29.0', 'KG', '', '',                'EAR99', 'ROHS3-2015-863-EU'),
          ('100', 'BK-BALLSCREW-32',   'ROH',  'EA', '3.4',  'KG', '', '',                '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-SERVO-MOTOR',    'ROH',  'EA', '9.8',  'KG', '', '',                '2B201', 'ROHS3-2015-863-EU'),
          ('100', 'BK-MOTOR-CABLE',    'ROH',  'EA', '0.9',  'KG', '', '',                'EAR99', 'ROHS3-2015-863-EU'),
          ('200', 'BK-DECOY-CLIENT200','ROH',  'EA', '1.0',  'KG', '', '',                'DECOY', '');

        INSERT INTO MAKT VALUES
          ('100', 'BK-ACT-4000',       'EN', 'ATEX Explosion-Proof Hydraulic Actuator 4000 Nm'),
          ('100', 'BK-ACT-SERVO-KMAT', 'EN', 'Configurable Offshore Servo Actuator (KMAT)'),
          ('100', 'BK-VLV-400',        'EN', '420-Bar Subsea Proportional Valve Drive'),
          ('100', 'BK-VLV-400-SPARE',  'EN', 'Subsea Valve Drive Field Spare Pack'),
          ('100', 'BK-ACT-SEAL-KIT',   'EN', 'Actuator Overhaul Seal Kit'),
          ('100', 'BK-HSG-400',        'EN', 'Flameproof Actuator Housing 316L-VAR'),
          ('100', 'BK-GEAR-400',       'EN', 'Planetary Precision Gearhead 400-Series'),
          ('100', 'BK-VALVE-BODY-316', 'EN', '316L Forged Valve Body Raw Blank'),
          ('100', 'BK-VALVE-BODY-TIN', 'EN', 'TiN-Plated 316L Valve Body (Subcontracted)'),
          ('100', 'BK-SEAL-VITON-80',  'EN', 'Viton-80 High-Pressure Offshore Lip Seal'),
          ('100', 'BK-SEAL-VITON-70',  'EN', 'Legacy Viton-70 Seal (Superseded)'),
          ('100', 'BK-PHANTOM-HARNESS','EN', 'Internal Wiring Harness Phantom Subassembly'),
          ('100', 'BK-CONN-M12',       'EN', 'M12 ATEX Stainless Field Connector'),
          ('100', 'BK-CABLE-SHLD',     'EN', 'Shielded Marine Control Cable'),
          ('100', 'BK-ENC-HEIDEN',     'EN', 'Heidenhain Absolute Rotary Encoder'),
          ('100', 'BK-ENC-RENISHAW',   'EN', 'Renishaw Magnetic Absolute Encoder'),
          ('100', 'BK-BEARING-OLD',    'EN', 'Angular Contact Steel Bearing (Rev 02)'),
          ('100', 'BK-BEARING-CERAMIC','EN', 'Hybrid Silicon-Nitride Ceramic Bearing (Rev 03)'),
          ('100', 'BK-CASTING-400',    'EN', 'Raw 316L-VAR Housing Sand Casting'),
          ('100', 'BK-BALLSCREW-32',   'EN', 'Precision Ground Ballscrew 32mm Lead'),
          ('100', 'BK-SERVO-MOTOR',    'EN', 'SEW Explosion-Proof Servo Motor 4.2kW'),
          ('100', 'BK-MOTOR-CABLE',    'EN', 'Armored Servo Power & Feedback Cable');

        INSERT INTO MARC VALUES
          ('100', 'BK-ACT-4000',       '2010', 'PD', 'M01', '14', '0',  'E', '',   '',   '',         '02', ''),
          ('100', 'BK-ACT-SERVO-KMAT', '1010', 'PD', 'M02', '21', '0',  'E', '',   '',   '',         '01', ''),
          ('100', 'BK-VLV-400',        '2010', 'PD', 'M01', '10', '2',  'E', '',   '',   '',         '02', ''),
          ('100', 'BK-VLV-400-SPARE',  '2010', 'VB', 'M01', '5',  '5',  'F', '',   '',   '',         '01', 'X'),
          ('100', 'BK-HSG-400',        '2010', 'PD', 'M01', '12', '0',  'E', '',   '',   '',         '03', ''),
          ('100', 'BK-GEAR-400',       '2010', 'PD', 'M01', '15', '0',  'E', '',   '',   '',         '02', ''),
          ('100', 'BK-GEAR-400',       '1010', 'PD', 'M02', '10', '0',  'F', '40', '',   '',         '02', ''),
          ('100', 'BK-VALVE-BODY-316', '1010', 'PD', 'M02', '14', '10', 'F', '',   '',   '',         '01', ''),
          ('100', 'BK-VALVE-BODY-316', '3010', 'PD', 'M03', '14', '5',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-VALVE-BODY-TIN', '3010', 'PD', 'M03', '10', '0',  'F', '30', '',   '',         '01', ''),
          ('100', 'BK-SEAL-VITON-80',  '1010', 'PD', 'M02', '7',  '20', 'F', '',   '',   '',         '01', 'X'),
          ('100', 'BK-SEAL-VITON-80',  '3010', 'PD', 'M03', '7',  '10', 'F', '',   '',   '',         '01', 'X'),
          -- H6-20: Cross-plant MMSTA block & REVLV drift (2010: Rev 03 MMSTA=04 vs 1010: Rev 01 unblocked vs 3010: Rev 02 MMSTA=02)
          ('100', 'BK-SEAL-VITON-70',  '2010', 'ND', 'M01', '7',  '0',  'F', '',   '04', '20260501', '03', ''),
          ('100', 'BK-SEAL-VITON-70',  '1010', 'PD', 'M02', '7',  '0',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-SEAL-VITON-70',  '3010', 'VB', 'M03', '7',  '0',  'F', '',   '02', '20260401', '02', ''),
          -- H6-12: Phantom, ALPGR, Bearings, Castings
          ('100', 'BK-PHANTOM-HARNESS','2010', 'PD', 'M01', '0',  '0',  'E', '50', '',   '',         '01', ''),
          ('100', 'BK-CONN-M12',       '2010', 'PD', 'M01', '5',  '0',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-CONN-M12',       '1010', 'PD', 'M02', '5',  '0',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-CABLE-SHLD',     '2010', 'PD', 'M01', '5',  '0',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-ENC-HEIDEN',     '2010', 'PD', 'M01', '14', '0',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-ENC-RENISHAW',   '2010', 'PD', 'M01', '14', '0',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-BEARING-OLD',    '2010', 'PD', 'M01', '10', '0',  'F', '',   '',   '',         '02', ''),
          ('100', 'BK-BEARING-CERAMIC','2010', 'PD', 'M01', '12', '0',  'F', '',   '',   '',         '03', 'X'),
          ('100', 'BK-CASTING-400',    '2010', 'PD', 'M01', '21', '0',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-BALLSCREW-32',   '3010', 'PD', 'M03', '14', '0',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-SERVO-MOTOR',    '2010', 'PD', 'M01', '14', '0',  'F', '',   '',   '',         '01', ''),
          ('100', 'BK-MOTOR-CABLE',    '2010', 'PD', 'M01', '7',  '0',  'F', '',   '',   '',         '01', '');

        -- MBEW valuation (JPY amounts stored raw ÷100 in HANA!)
        INSERT INTO MBEW VALUES
          ('100', 'BK-VALVE-BODY-316', '1010', 'S', '420.00',  '420.00',  '1', '76',  '31920.00', 'USD'),
          ('100', 'BK-VALVE-BODY-316', '3010', 'S', '500.00',  '500.00',  '1', '25',  '12500.00', 'JPY'),
          ('100', 'BK-SEAL-VITON-80',  '1010', 'V', '14.50',   '14.50',   '1', '0',   '0.00',     'USD'),
          ('100', 'BK-SEAL-VITON-80',  '3010', 'V', '22.00',   '22.00',   '1', '80',  '1760.00',  'JPY'),
          ('100', 'BK-VLV-400',        '2010', 'S', '11920.00','11920.00','1', '1',   '11920.00', 'EUR'),
          ('100', 'BK-GEAR-400',       '2010', 'S', '8400.00', '8400.00', '1', '10',  '84000.00', 'EUR'),
          ('100', 'BK-GEAR-400',       '1010', 'V', '13020.00','13020.00','1', '3',   '39060.00', 'USD'),
          ('100', 'BK-ENC-HEIDEN',     '2010', 'V', '920.00',  '920.00',  '1', '4',   '3680.00',  'EUR'),
          ('100', 'BK-ENC-RENISHAW',   '2010', 'V', '880.00',  '880.00',  '1', '10',  '8800.00',  'EUR'),
          ('100', 'BK-HSG-400',        '2010', 'S', '950.00',  '950.00',  '1', '0',   '0.00',     'EUR'),
          ('100', 'BK-BALLSCREW-32',   '3010', 'V', '125.00',  '125.00',  '1', '50',  '6250.00',  'JPY');

        INSERT INTO MARM VALUES
          ('100', 'BK-SEAL-VITON-80', 'BOX', '100', '1'),
          ('100', 'BK-CABLE-SHLD',    'ROL', '100', '1');

        -- MARD (includes MANDT='000' 999 EA decoy!)
        INSERT INTO MARD VALUES
          ('000', 'BK-ACT-4000',       '1010', '1001', '999', '0',  '0', '0', '0'),
          ('100', 'BK-VALVE-BODY-316', '1010', '1001', '40',  '12', '6', '0', '0'),
          ('100', 'BK-SEAL-VITON-80',  '3010', '3001', '80',  '0',  '0', '0', '0'),
          ('100', 'BK-VLV-400',        '2010', '2002', '0',   '0',  '0', '1', '0'),
          ('100', 'BK-GEAR-400',       '1010', '1001', '3',   '0',  '0', '0', '0'),
          ('100', 'BK-ENC-HEIDEN',     '2010', '2001', '4',   '0',  '0', '0', '0'),
          ('100', 'BK-ENC-RENISHAW',   '2010', '2001', '10',  '0',  '0', '0', '0');

        -- Special Stock O (MSLB), E (MSKA), K (MKOL)
        INSERT INTO MSLB VALUES
          ('100', 'BK-VALVE-BODY-316', '3010', 'VEND-JP-COAT', 'O', '25');

        INSERT INTO MSKA VALUES
          ('100', 'BK-VALVE-BODY-316', '1010', '1001', 'E', '0000501887', '000010', '18');

        INSERT INTO MKOL VALUES
          ('100', 'BK-SEAL-VITON-80', '1010', '1001', 'VEND-PARKER', 'K', '100');

        -- Batches (H6-11: B2025-041 EXPIRED 2026-05-31 (30 EA) vs B2026-099 VALID 2028-05-31 (50 EA))
        INSERT INTO MCHB VALUES
          ('100', 'BK-SEAL-VITON-80', '3010', '3001', 'B2025-041', '30', ''),
          ('100', 'BK-SEAL-VITON-80', '3010', '3001', 'B2026-099', '50', 'https://dms.bkq.internal/mtr/MTR-HL-JP-88412.pdf');

        INSERT INTO MCHA VALUES
          ('100', 'BK-SEAL-VITON-80', '3010', 'B2025-041', '20260531', 'HL-JP-77102'),
          ('100', 'BK-SEAL-VITON-80', '3010', 'B2026-099', '20280531', 'HL-JP-88412');

        INSERT INTO MCH1 VALUES
          ('100', 'BK-SEAL-VITON-80', 'B2025-041', '20260531', 'HL-JP-77102'),
          ('100', 'BK-SEAL-VITON-80', 'B2026-099', '20280531', 'HL-JP-88412');

        -- QM Inspection Lot (H6-10: 12 EA INSME linked to QALS 01000049210)
        INSERT INTO QALS VALUES
          ('100', '01000049210', '1010', 'BK-VALVE-BODY-316', '12', 'EA', 'REL');

        INSERT INTO QAVE VALUES
          ('100', '01000049210', '', '');
        "#,
    )
}

fn seed_bom_routing_and_sourcing(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        INSERT INTO MAST VALUES
          ('100', 'BK-ACT-4000',        '2010', '1', '00001001', '01'),
          ('100', 'BK-PHANTOM-HARNESS', '2010', '1', '00001002', '01');

        INSERT INTO STKO VALUES
          ('100', 'M', '00001001', '01', '1', 'ST', '20240101', '99991231'),
          ('100', 'M', '00001002', '01', '1', 'EA', '20240101', '99991231');

        -- H6-12: Phantom (SOBSL=50/DUMPS=X), ALPGR='G1' (70%/30%), Future ECM DATUV=2026-07-01 bearing cutover!
        INSERT INTO STPO VALUES
          ('100', 'M', '00001001', '0010', 'BK-PHANTOM-HARNESS', '1',   'EA', 'X', '20240101', '99991231', '',   '',  '',  '',   '',           '0'),
          ('100', 'M', '00001001', '0020', 'BK-ENC-HEIDEN',      '1',   'EA', '',  '20240101', '99991231', 'G1', '2', '1', '70', '',           '0'),
          ('100', 'M', '00001001', '0030', 'BK-ENC-RENISHAW',    '1',   'EA', '',  '20240101', '99991231', 'G1', '2', '2', '30', '',           '0'),
          ('100', 'M', '00001001', '0040', 'BK-BEARING-OLD',     '1',   'EA', '',  '20240101', '20260630', '',   '',  '',  '',   '5000000412', '0'),
          ('100', 'M', '00001001', '0050', 'BK-BEARING-CERAMIC', '1',   'EA', '',  '20260701', '99991231', '',   '',  '',  '',   '5000000412', '0'),
          ('100', 'M', '00001001', '0060', 'BK-CASTING-400',     '1',   'EA', '',  '20240101', '99991231', '',   '',  '',  '',   '',           '0'),
          ('100', 'M', '00001001', '0070', 'BK-HSG-400',         '1',   'EA', '',  '20240101', '99991231', '',   '',  '',  '',   '',           '0'),
          ('100', 'M', '00001002', '0010', 'BK-CONN-M12',        '2',   'EA', '',  '20240101', '99991231', '',   '',  '',  '',   '',           '0'),
          ('100', 'M', '00001002', '0020', 'BK-CABLE-SHLD',      '1.5', 'M',  '',  '20240101', '99991231', '',   '',  '',  '',   '',           '0');

        INSERT INTO KAKO VALUES
          ('100', 'KAP-2010-CNC5', '960', '060000', '220000'),
          ('100', 'KAP-2010-ASM',  '960', '060000', '220000');

        INSERT INTO CRHD VALUES
          ('100', '10000010', '2010', 'WC-2010-CNC5', 'KAP-2010-CNC5', 'DMG Mori 5-Axis Milling Cell'),
          ('100', '10000020', '2010', 'WC-2010-ASM',  'KAP-2010-ASM',  'Stuttgart ATEX Actuator Final Assembly');

        INSERT INTO MAPL VALUES
          ('100', 'BK-HSG-400',  '2010', 'N', '50000100', '01'),
          ('100', 'BK-ACT-4000', '2010', 'N', '50000200', '01');

        INSERT INTO PLKO VALUES
          ('100', 'N', '50000100', '01', 'Housing 316L-VAR 5-Axis Machining & Test'),
          ('100', 'N', '50000200', '01', 'Actuator 4000 Assembly & Calibration');

        INSERT INTO PLPO VALUES
          ('100', 'N', '50000100', '0010', 'WC-2010-CNC5', '30', 'MIN', '45', 'MIN', 'Rough Face & Casting Datum Prep'),
          ('100', 'N', '50000100', '0020', 'WC-2010-CNC5', '45', 'MIN', '90', 'MIN', '5-Axis Flameproof Boss Finish Milling'),
          ('100', 'N', '50000100', '0030', 'WC-2010-ASM',  '15', 'MIN', '30', 'MIN', 'ATEX 420-Bar Hydrostatic Proof Test'),
          ('100', 'N', '50000200', '0010', 'WC-2010-ASM',  '20', 'MIN', '60', 'MIN', 'Final Actuator Integration & Burn-In');

        -- Purchasing Info Records, EORD Source List (H6-13) & EQUK/EQUP Quotas (H6-12)
        INSERT INTO EINA VALUES
          ('100', '5300001001', 'BK-BALLSCREW-32', 'VEND-DE-REXROTH', 'EA'),
          ('100', '5300001002', 'BK-CASTING-400',  'VEND-DE-FOUNDRY', 'EA'),
          ('100', '5300001003', 'BK-CASTING-400',  'VEND-CZ-CAST',    'EA');

        INSERT INTO EINE VALUES
          ('100', '5300001001', '3000', '3010', '132.00', '1', 'JPY', '14'),
          ('100', '5300001002', '2000', '2010', '410.00', '1', 'EUR', '21'),
          ('100', '5300001003', '2000', '2010', '395.00', '1', 'EUR', '24');

        INSERT INTO EORD VALUES
          ('100', 'BK-BALLSCREW-32', '3010', '00001', 'VEND-JP-THK',     '20260610', '99991231', '',  'X'),
          ('100', 'BK-BALLSCREW-32', '3010', '00002', 'VEND-DE-REXROTH', '20260101', '99991231', 'X', '');

        INSERT INTO EQUK VALUES
          ('100', '0000001001', 'BK-CASTING-400', '2010', '20260101', '20261231');

        INSERT INTO EQUP VALUES
          ('100', '0000001001', '001', 'VEND-DE-FOUNDRY', '60'),
          ('100', '0000001001', '002', 'VEND-CZ-CAST',    '40');
        "#,
    )
}

fn seed_sales_sd(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        -- Credit Management (H6-07: €300,000 limit vs €318,400 exposure = +€18,400 over limit)
        INSERT INTO UKMBP_CMS_SGM VALUES
          ('100', '0000104200', '2000', '300000.00', '318400.00', 'EUR'),
          ('100', '0000108100', '1000', '2000000.00','420000.00', 'USD');

        -- Sales Orders, Value Contract, Return Order, Credit Memo Request (+ client 200 decoy)
        INSERT INTO VBAK VALUES
          ('100', '40000112',   'G',  '1000', '0000108100', 'USD', '20260115', '20261231', '1000840001', '',           'CHEV-FRAME-2026', 'A', '', '', 'GULF-PLATFORM-7'),
          ('100', '0000501422', 'OR', '2000', '0000104200', 'EUR', '20260602', '20260625', '1000842110', '',           'NMH-PO-2026-881', 'B', '', '02', ''),
          ('100', '0000501887', 'OR', '1000', '0000108100', 'USD', '20260604', '20260710', '1000842550', '40000112',   'CHEV-PO-2026-4401','A','', '', 'GULF-PLATFORM-7'),
          ('100', '0000600311', 'RE', '2000', '0000104200', 'EUR', '20260610', '20260612', '1000842800', '9000040991', 'NMH-RMA-311',     'A', '', '', ''),
          ('100', '0000700109', 'CR', '2000', '0000104200', 'EUR', '20260612', '20260615', '1000842900', '0000600311', 'NMH-CM-109',      'A', '', '08', ''),
          -- Two firm BK-ACT-4000 demands driving H6-12 June/July date-effective BOM cutover
          ('100', '0000501901', 'OR', '2000', '0000104200', 'EUR', '20260601', '20260622', '1000843001', '',           'NMH-ACT-JUN',     'A', '', '', ''),
          ('100', '0000501902', 'OR', '2000', '0000104200', 'EUR', '20260601', '20260715', '1000843002', '',           'NMH-ACT-JUL',     'A', '', '', ''),
          ('200', '0000999001', 'OR', '2000', '0000999999', 'EUR', '20260601', '20260630', '1000999999', '',           'DECOY-SO',        'A', '', '', '');

        INSERT INTO VBAP VALUES
          ('100', '0000501422', '000010', 'BK-VLV-400',        '2010', '4',  'EA', '68760.00', 'TAN', '',   '',   '',                   ''),
          ('100', '0000501422', '000020', 'BK-VLV-400-SPARE',  '2010', '2',  'EA', '4200.00',  'TAN', '',   'Z2', '',                   ''),
          ('100', '0000501887', '000010', 'BK-ACT-SERVO-KMAT', '1010', '2',  'EA', '75700.00', 'TAC', '',   '',   '000000000000948120', 'XV-4401A/B'),
          ('100', '0000600311', '000010', 'BK-VLV-400',        '2010', '1',  'EA', '18500.00', 'REN', '',   '',   '',                   ''),
          ('100', '0000600311', '000020', 'BK-ACT-SEAL-KIT',   '2010', '1',  'EA', '3900.00',  'REN', '04', '',   '',                   ''),
          ('100', '0000700109', '000010', 'BK-VLV-400',        '2010', '1',  'EA', '18500.00', 'G2N', '',   '',   '',                   ''),
          ('100', '0000501901', '000010', 'BK-ACT-4000',       '2010', '10', 'EA', '210000.00','TAN', '',   '',   '',                   ''),
          ('100', '0000501902', '000010', 'BK-ACT-4000',       '2010', '10', 'EA', '210000.00','TAN', '',   '',   '',                   '');

        INSERT INTO VBEP VALUES
          ('100', '0000501422', '000010', '0001', '20260610', '2', '2'),
          ('100', '0000501422', '000010', '0002', '20260625', '2', '2'),
          ('100', '0000501422', '000020', '0001', '20260625', '2', '0'),
          ('100', '0000501887', '000010', '0001', '20260611', '1', '1'),
          ('100', '0000501887', '000010', '0002', '20260710', '1', '1'),
          ('100', '0000501901', '000010', '0001', '20260622', '10','10'),
          ('100', '0000501902', '000010', '0001', '20260715', '10','10');

        -- H6-08: 4 distinct VBPA partners on SO 0000501887 (AG/WE/RE/RG)
        INSERT INTO VBPA VALUES
          ('100', '0000501422', '000000', 'AG', '0000104200'),
          ('100', '0000501422', '000000', 'WE', '0000104200'),
          ('100', '0000501887', '000000', 'AG', '0000108100'),
          ('100', '0000501887', '000000', 'WE', '0000108104'),
          ('100', '0000501887', '000000', 'RE', '0000108109'),
          ('100', '0000501887', '000000', 'RG', '0000108112');

        INSERT INTO VBKD VALUES
          ('100', '0000501422', '000000', 'FCA', 'Stuttgart', 'NT30', 'NMH-PO-2026-881'),
          ('100', '0000501887', '000000', 'DAP', 'Stavanger', 'NT30', 'CHEV-PO-2026-4401');

        -- H6-06: PRCD_ELEMENTS 7-step waterfall on SO 0000501422/000010 + VA00 surcharges on 0000501887 + ZRSK on 0000700109
        INSERT INTO PRCD_ELEMENTS VALUES
          ('100', '1000842110', '000010', '010', 'PR00', '18500.00', '74000.00', 'EUR', '',  '', '',   ''),
          ('100', '1000842110', '000010', '020', 'K004', '-6.00',    '-4440.00', '%',   '',  '', '',   ''),
          ('100', '1000842110', '000010', '030', 'ZK07', '-450.00',  '-1800.00', 'EUR', '',  '', '',   ''),
          ('100', '1000842110', '000010', '040', 'ZF00', '320.00',   '320.00',   'EUR', '',  '', '',   ''),
          ('100', '1000842110', '000010', '050', 'HD00', '680.00',   '680.00',   'EUR', '',  '', '',   ''),
          ('100', '1000842110', '000010', '060', 'MWST', '0.00',     '0.00',     '%',   '',  '', 'A0', ''),
          ('100', '1000842110', '000010', '900', 'VPRS', '11920.00', '47680.00', 'EUR', 'X', '', '',   ''),
          -- Variant surcharges on SO 0000501887/000010
          ('100', '1000842550', '000010', '010', 'PR00', '32000.00', '64000.00', 'USD', '',  '', '',   ''),
          ('100', '1000842550', '000010', '020', 'VA00', '4200.00',  '8400.00',  'USD', '',  '', '',   'ATEX_ZONE1'),
          ('100', '1000842550', '000010', '030', 'VA00', '1650.00',  '3300.00',  'USD', '',  '', '',   'NORSOK_M501'),
          -- Credit Memo Request 0000700109 dispute (€22,400 claimed - €3,900 ZRSK = €18,500 net)
          ('100', '1000842900', '000010', '010', 'PR00', '22400.00', '22400.00', 'EUR', '',  '', '',   ''),
          ('100', '1000842900', '000010', '020', 'ZRSK', '-3900.00', '-3900.00', 'EUR', '',  '', '',   'RESTOCK_DISPUTE');

        -- Deliveries & Billing
        INSERT INTO LIKP VALUES
          ('100', '0080019201', 'LF', '2010', '0000104200', '20260610'),
          ('100', '0080019410', 'LF', '1010', '0000108104', '20260611'),
          ('100', '0084001102', 'LR', '2010', '0000104200', '20260611');

        INSERT INTO LIPS VALUES
          ('100', '0080019201', '000010', 'BK-VLV-400',        '2010', '2', 'EA', '0000501422', '000010'),
          ('100', '0080019410', '000010', 'BK-ACT-SERVO-KMAT', '1010', '1', 'EA', '0000501887', '000010'),
          ('100', '0084001102', '000010', 'BK-VLV-400',        '2010', '1', 'EA', '0000600311', '000010');

        INSERT INTO VBRK VALUES
          ('100', '9000041920', 'F2', '1000', '0000108112', 'USD', '20260612', '37850.00'),
          ('100', '9000040991', 'F2', '2000', '0000104200', 'EUR', '20260501', '22400.00'),
          ('100', '9000042105', 'G2', '2000', '0000104200', 'EUR', '20260615', '18500.00');

        INSERT INTO VBRP VALUES
          ('100', '9000041920', '000010', 'BK-ACT-SERVO-KMAT', '1', '37850.00', '0080019410', '000010', '0000501887', '000010'),
          ('100', '9000042105', '000010', 'BK-VLV-400',        '1', '18500.00', '0000700109', '000010', '0000600311', '000010');

        -- H6-08: 6-hop VBFA chain (40000112 -> 0000501887 -> 0080019410 -> 4900081204 -> 9000041920 -> 1400008812)
        INSERT INTO VBFA VALUES
          ('100', '0000501422', '000010', '0080019201', '000010', 'C', 'J', '2', '34380.00', 'EUR'),
          ('100', '0080019201', '000010', '4900080910', '0001',   'J', 'R', '2', '23840.00', 'EUR'),
          ('100', '40000112',   '000010', '0000501887', '000010', 'G', 'C', '2', '75700.00', 'USD'),
          ('100', '0000501887', '000010', '0080019410', '000010', 'C', 'J', '1', '37850.00', 'USD'),
          ('100', '0080019410', '000010', '4900081204', '0001',   'J', 'R', '1', '26400.00', 'USD'),
          ('100', '0080019410', '000010', '9000041920', '000010', 'J', 'M', '1', '37850.00', 'USD'),
          ('100', '9000041920', '000000', '1400008812', '000001', 'M', '+', '1', '37850.00', 'USD'),
          ('100', '0000600311', '000010', '0084001102', '000010', 'H', 'T', '1', '18500.00', 'EUR'),
          ('100', '0000600311', '000010', '0000700109', '000010', 'H', 'K', '1', '18500.00', 'EUR');
        "#,
    )
}

fn seed_purchasing_and_subcon(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        -- H6-03 & H6-13: JPY PO 4500088104 (raw NETPR=125.00 -> ¥12,500 * 100 = ¥1,250,000),
        -- Subcon PO 4500088299 (raw NETPR=85.00 -> ¥8,500), MIRO PO 4500088410, PEINH=1000 PO 4500088500
        INSERT INTO EKKO VALUES
          ('100', '4500088104', '3000', 'NB', 'VEND-JP-THK',  'JPY', '20260520'),
          ('100', '4500088299', '3000', 'NB', 'VEND-JP-COAT', 'JPY', '20260525'),
          ('100', '4500088410', '2000', 'NB', 'VEND-SEW',     'EUR', '20260528'),
          ('100', '4500088500', '1000', 'NB', 'VEND-US-MOOG', 'USD', '20260602'),
          ('200', '4500999999', '1000', 'NB', 'VEND-US-MOOG', 'USD', '20260601');

        INSERT INTO EKPO VALUES
          ('100', '4500088104', '00010', 'BK-BALLSCREW-32',   '3010', '100',  'EA', '125.00',  '1',    '0', 'JPY', '', ''),
          ('100', '4500088299', '00010', 'BK-VALVE-BODY-TIN', '3010', '20',   'EA', '85.00',   '1',    '3', 'JPY', '', ''),
          ('100', '4500088410', '00010', 'BK-SERVO-MOTOR',    '2010', '10',   'EA', '1240.00', '1',    '0', 'EUR', '', ''),
          ('100', '4500088410', '00020', 'BK-MOTOR-CABLE',    '2010', '25',   'EA', '180.00',  '1',    '0', 'EUR', '', ''),
          ('100', '4500088500', '00010', 'BK-CONN-M12',       '1010', '5000', 'EA', '125.00',  '1000', '0', 'USD', '', '');

        INSERT INTO EKET VALUES
          ('100', '4500088104', '00010', '0001', '20260620', '100',  '50'),
          ('100', '4500088299', '00010', '0001', '20260618', '20',   '20'),
          ('100', '4500088410', '00010', '0001', '20260608', '10',   '10'),
          ('100', '4500088410', '00020', '0001', '20260609', '25',   '15'),
          ('100', '4500088500', '00010', '0001', '20260628', '5000', '0');

        -- EKBE history (JPY DMBTR raw ÷100: 7500.00 -> ¥750,000, 1250.00 -> ¥125,000!)
        INSERT INTO EKBE VALUES
          ('100', '4500088104', '00010', '1', '2026', '5000112201', '0001', '101', 'S', '60', '7500.00',  'JPY', '20260601'),
          ('100', '4500088104', '00010', '1', '2026', '5000112244', '0001', '122', 'H', '10', '1250.00',  'JPY', '20260605'),
          ('100', '4500088104', '00010', '2', '2026', '5105609901', '0001', '',    'S', '60', '7500.00',  'JPY', '20260606'),
          ('100', '4500088299', '00010', '1', '2026', '5000112300', '0001', '101', 'S', '20', '1700.00',  'JPY', '20260609'),
          ('100', '4500088410', '00010', '1', '2026', '5000112401', '0001', '101', 'S', '10', '12400.00', 'EUR', '20260608'),
          ('100', '4500088410', '00020', '1', '2026', '5000112402', '0001', '101', 'S', '15', '2700.00',  'EUR', '20260609');
        "#,
    )
}

fn seed_production_and_matdoc(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        -- H6-18: AFKO 0001004421 (10 EA, Rev 02, 3 machined past Op 0020 / 7 unstarted)
        -- & AFKO 0001004498 (15 EA, Rev 02, post-DATUV 2026-07-06 holding stale BK-BEARING-OLD)
        INSERT INTO AUFK VALUES
          ('100', '0001004421', 'PP01', '2000', '2010', 'Housing BK-HSG-400 Batch June'),
          ('100', '0001004498', 'PP01', '2000', '2010', 'Housing BK-HSG-400 Batch July (Stale Rev)');

        INSERT INTO AFKO VALUES
          ('100', '0001004421', 'BK-HSG-400', '2010', '10', 'EA', '20260608', '20260624', '02'),
          ('100', '0001004498', 'BK-HSG-400', '2010', '15', 'EA', '20260706', '20260718', '02');

        INSERT INTO AFPO VALUES
          ('100', '0001004421', '0001', 'BK-HSG-400', '10', '0', '2010'),
          ('100', '0001004498', '0001', 'BK-HSG-400', '15', '0', '2010');

        INSERT INTO AFVC VALUES
          ('100', '0001004421', '0010', 'WC-2010-CNC5', 'Rough Face & Casting Datum Prep'),
          ('100', '0001004421', '0020', 'WC-2010-CNC5', '5-Axis Flameproof Boss Finish Milling'),
          ('100', '0001004421', '0030', 'WC-2010-ASM',  'ATEX 420-Bar Hydrostatic Proof Test'),
          ('100', '0001004498', '0010', 'WC-2010-CNC5', 'Rough Face & Casting Datum Prep'),
          ('100', '0001004498', '0020', 'WC-2010-CNC5', '5-Axis Flameproof Boss Finish Milling');

        INSERT INTO AFRU VALUES
          ('100', '0009001001', '0001004421', '0020', 'WC-2010-CNC5', '3', '0', '20260613');

        INSERT INTO RESB VALUES
          ('100', '0000400001', '0001', '0001004421', '',           '',      'BK-CASTING-400',    '2010', '10', '3',  'EA'),
          ('100', '0000400001', '0002', '0001004421', '',           '',      'BK-BEARING-OLD',    '2010', '10', '0',  'EA'),
          ('100', '0000400002', '0001', '0001004498', '',           '',      'BK-CASTING-400',    '2010', '15', '0',  'EA'),
          ('100', '0000400002', '0002', '0001004498', '',           '',      'BK-BEARING-OLD',    '2010', '15', '0',  'EA'),
          ('100', '0000400003', '0001', '',           '4500088299', '00010', 'BK-VALVE-BODY-316', '3010', '20', '21', 'EA');

        -- MATDOC movements: Subcon 541 (+22), 101 (+20), 543 (-21 = +1 scrap), 601 E PGI, 651 Return
        INSERT INTO MATDOC VALUES
          ('100', '4900080910', '2026', '0001', '601', '',  'BK-VLV-400',        '2010', '2001', '',             '',           '',      '0000501422', '000010', '2',  'EA', '23840.00', 'EUR', 'H', '20260610'),
          ('100', '4900081204', '2026', '0001', '601', 'E', 'BK-ACT-SERVO-KMAT', '1010', '1001', '',             '',           '',      '0000501887', '000010', '1',  'EA', '26400.00', 'USD', 'H', '20260611'),
          ('100', '4900081350', '2026', '0001', '651', '',  'BK-VLV-400',        '2010', '2002', '',             '',           '',      '0000600311', '000010', '1',  'EA', '11920.00', 'EUR', 'S', '20260611'),
          ('100', '5000112290', '2026', '0001', '541', 'O', 'BK-VALVE-BODY-316', '3010', '3002', 'VEND-JP-COAT', '4500088299', '00010', '',           '',       '22', 'EA', '11000.00', 'JPY', 'H', '20260602'),
          ('100', '5000112300', '2026', '0001', '101', '',  'BK-VALVE-BODY-TIN', '3010', '3001', 'VEND-JP-COAT', '4500088299', '00010', '',           '',       '20', 'EA', '1700.00',  'JPY', 'S', '20260609'),
          ('100', '5000112300', '2026', '0002', '543', 'O', 'BK-VALVE-BODY-316', '3010', '3002', 'VEND-JP-COAT', '4500088299', '00010', '',           '',       '21', 'EA', '10500.00', 'JPY', 'H', '20260609');
        "#,
    )
}

fn seed_finance_co_aa_ml(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        -- Chart of Accounts (SKA1 / SKAT / SKB1) including 10-digit ALPHA example 0000113100
        INSERT INTO SKA1 VALUES
          ('100', 'BKCA', '0000001100', 'X', 'CASH'),
          ('100', 'BKCA', '0000113100', 'X', 'CASH'),
          ('100', 'BKCA', '0000001200', 'X', 'AR'),
          ('100', 'BKCA', '0000001250', 'X', 'AR'),
          ('100', 'BKCA', '0000001300', 'X', 'INV'),
          ('100', 'BKCA', '0000001315', 'X', 'INV'),
          ('100', 'BKCA', '0000001320', 'X', 'INV'),
          ('100', 'BKCA', '0000001500', 'X', 'AST'),
          ('100', 'BKCA', '0000001550', 'X', 'AST'),
          ('100', 'BKCA', '0000001590', 'X', 'AST'),
          ('100', 'BKCA', '0000002100', 'X', 'AP'),
          ('100', 'BKCA', '0000002110', 'X', 'GRIR'),
          ('100', 'BKCA', '0000002300', 'X', 'AP'),
          ('100', 'BKCA', '0000003000', 'X', 'EQ'),
          ('100', 'BKCA', '0000004000', '',  'REV'),
          ('100', 'BKCA', '0000004050', '',  'REV'),
          ('100', 'BKCA', '0000005050', '',  'COGS'),
          ('100', 'BKCA', '0000005055', '',  'COGS'),
          ('100', 'BKCA', '0000006100', '',  'EXP'),
          ('100', 'BKCA', '0000006450', '',  'EXP'),
          ('100', 'BKCA', '0000006520', '',  'EXP');

        INSERT INTO SKAT VALUES
          ('100', 'EN', 'BKCA', '0000001100', 'Cash & Bank',        'Cash and Operating Bank Accounts'),
          ('100', 'EN', 'BKCA', '0000113100', 'Main House Bank',    'SAP 10-Digit ALPHA Main House Bank'),
          ('100', 'EN', 'BKCA', '0000001200', 'Accounts Receivable','Trade Accounts Receivable'),
          ('100', 'EN', 'BKCA', '0000001250', 'IC Receivable',      'Intercompany Accounts Receivable'),
          ('100', 'EN', 'BKCA', '0000001300', 'Raw Inventory',      'Raw Material & Component Inventory'),
          ('100', 'EN', 'BKCA', '0000001315', 'Subcon Inventory',   'Inventory Provided to Subcontractor (MSLB O)'),
          ('100', 'EN', 'BKCA', '0000001320', 'FG Inventory',       'Finished Goods Inventory'),
          ('100', 'EN', 'BKCA', '0000001500', 'Machinery & Equip',  'Fixed Assets - CNC Machinery & Equipment'),
          ('100', 'EN', 'BKCA', '0000001550', 'Capitalized R&D',    'IFRS Capitalized Development Costs (0L)'),
          ('100', 'EN', 'BKCA', '0000001590', 'Accum Depreciation', 'Accumulated Depreciation'),
          ('100', 'EN', 'BKCA', '0000002100', 'Accounts Payable',   'Trade Accounts Payable'),
          ('100', 'EN', 'BKCA', '0000002110', 'GR/IR Clearing',     'Goods Receipt / Invoice Receipt Clearing (WRX)'),
          ('100', 'EN', 'BKCA', '0000002300', 'IC Payable',         'Intercompany Accounts Payable'),
          ('100', 'EN', 'BKCA', '0000003000', 'Common Equity',      'Share Capital & Paid-In Equity'),
          ('100', 'EN', 'BKCA', '0000004000', 'Product Revenue',    'External Industrial Product Revenue'),
          ('100', 'EN', 'BKCA', '0000004050', 'IC Revenue',         'Intercompany Product Sales Revenue'),
          ('100', 'EN', 'BKCA', '0000005050', 'IC COGS',            'Intercompany Cost of Goods Sold'),
          ('100', 'EN', 'BKCA', '0000005055', 'IC Seller COGS',     'Intercompany Seller Cost of Sales'),
          ('100', 'EN', 'BKCA', '0000006100', 'Realized FX G/L',    'Realized Foreign Exchange Gain/Loss'),
          ('100', 'EN', 'BKCA', '0000006450', 'R&D Expense (2L)',   'US GAAP Immediate R&D Expense (2L)'),
          ('100', 'EN', 'BKCA', '0000006520', 'Depreciation Exp',   'Depreciation Expense');

        INSERT INTO SKB1 VALUES
          ('100', '1000', '0000001100', 'USD', ''),  ('100', '1000', '0000113100', 'USD', ''),
          ('100', '1000', '0000001200', 'USD', 'D'), ('100', '1000', '0000001300', 'USD', ''),
          ('100', '1000', '0000002300', 'USD', 'K'), ('100', '1000', '0000003000', 'USD', ''),
          ('100', '1000', '0000004000', 'USD', ''),  ('100', '1000', '0000005050', 'USD', ''),
          ('100', '2000', '0000001100', 'EUR', ''),  ('100', '2000', '0000001250', 'EUR', 'D'),
          ('100', '2000', '0000001300', 'EUR', ''),  ('100', '2000', '0000001320', 'EUR', ''),
          ('100', '2000', '0000001500', 'EUR', ''),  ('100', '2000', '0000001550', 'EUR', ''),
          ('100', '2000', '0000001590', 'EUR', ''),  ('100', '2000', '0000002100', 'EUR', 'K'),
          ('100', '2000', '0000002110', 'EUR', ''),  ('100', '2000', '0000003000', 'EUR', ''),
          ('100', '2000', '0000004050', 'EUR', ''),  ('100', '2000', '0000005055', 'EUR', ''),
          ('100', '2000', '0000006450', 'EUR', ''),  ('100', '2000', '0000006520', 'EUR', ''),
          ('100', '3000', '0000001100', 'JPY', ''),  ('100', '3000', '0000001300', 'JPY', ''),
          ('100', '3000', '0000001315', 'JPY', ''),  ('100', '3000', '0000002100', 'JPY', 'K'),
          ('100', '3000', '0000003000', 'JPY', ''),  ('100', '3000', '0000006100', 'JPY', '');

        -- Controlling Master Data
        INSERT INTO CSKS VALUES ('100', 'BK00', 'CC-2010-ASM', '2000', 'Stuttgart Actuator Assembly');
        INSERT INTO CEPC VALUES ('100', 'BK00', 'PC-DRIVES', 'SEG-IND', 'Industrial Hydraulic & Servo Drives');
        INSERT INTO PRPS VALUES ('100', 'P-2026-CHEV-01', 'Chevron Gulf Offshore Platform-7', '1000', 'PC-DRIVES');

        INSERT INTO BKPF VALUES
          ('100', '2000', '1900004410', '2026', 'KR', '20260605', '20260605', 'EUR', 'R&D-ATEX-2026'),
          ('100', '3000', '1900004891', '2026', 'KR', '20260601', '20260601', 'USD', 'MOOG-INV-4891'),
          ('100', '3000', '1500000912', '2026', 'KZ', '20260612', '20260612', 'USD', 'MOOG-PAY-0912'),
          ('100', '2000', '1800002101', '2026', 'RV', '20260608', '20260608', 'EUR', 'IC-GEAR-2000-1000'),
          ('100', '2000', '1800002102', '2026', 'WL', '20260608', '20260608', 'EUR', 'IC-COGS-2000-1000'),
          ('100', '1000', '1900003101', '2026', 'RE', '20260608', '20260608', 'USD', 'IC-GR-1000-2000'),
          ('100', '1000', '1900003102', '2026', 'WL', '20260610', '20260610', 'USD', 'IC-RESALE-5EA'),
          ('100', '1000', '1400008812', '2026', 'RV', '20260612', '20260612', 'USD', '9000041920');

        -- ACDOCA:
        -- 1. Client 200 DECOY (€500,000 training entry — MUST BE ISOLATED!)
        INSERT INTO ACDOCA VALUES
          ('200','0L','2000','2026','9900000001','000001','0000001100','20260601','SA','','EUR','500000.00','EUR','500000.00','USD','542500.00','','','','','','','','','','','','','Client 200 Decoy Debit',''),
          ('200','0L','2000','2026','9900000001','000002','0000003000','20260601','SA','','EUR','-500000.00','EUR','-500000.00','USD','-542500.00','','','','','','','','','','','','','Client 200 Decoy Credit','');

        -- 2. H6-14: Dual-Ledger Doc 1900004410 (0L IFRS: Dr 1550 €48k / Cr 2100 €48k; 2L US GAAP: Dr 6450 €48k / Cr 2100 €48k)
        INSERT INTO ACDOCA VALUES
          ('100','0L','2000','2026','1900004410','000001','0000001550','20260605','KR','','EUR','48000.00','EUR','48000.00','USD','52080.00','','CC-2010-ASM','PC-DRIVES','SEG-IND','P-2026-CHEV-01','','','','','','','','IFRS Capitalized ATEX R&D','ACTUATORS'),
          ('100','0L','2000','2026','1900004410','000002','0000002100','20260605','KR','','EUR','-48000.00','EUR','-48000.00','USD','-52080.00','','','PC-DRIVES','SEG-IND','','','','','','','VEND-SEW','','AP R&D Engineering Services','ACTUATORS'),
          ('100','2L','2000','2026','1900004410','000001','0000006450','20260605','KR','','EUR','48000.00','EUR','48000.00','USD','52080.00','','CC-2010-ASM','PC-DRIVES','SEG-IND','P-2026-CHEV-01','','','','','','','','US GAAP Immediate R&D Expense','ACTUATORS'),
          ('100','2L','2000','2026','1900004410','000002','0000002100','20260605','KR','','EUR','-48000.00','EUR','-48000.00','USD','-52080.00','','','PC-DRIVES','SEG-IND','','','','','','','VEND-SEW','','AP R&D Engineering Services','ACTUATORS');

        -- 3. H6-03 & H6-15: BK-JP (3000) JPY raw ÷100 Multi-Currency Invoice 1900004891 + Partial Clearing 1500000912 + Residual 1500000912/000004
        -- Raw HANA JPY: 15425.00 -> ¥1,542,500 | 105.00 -> ¥10,500 | -9360.00 -> -¥936,000 | -6170.00 -> -¥617,000
        INSERT INTO ACDOCA VALUES
          ('100','0L','3000','2026','1900004891','000001','0000001300','20260601','KR','','USD','10000.00','JPY','15425.00','USD','10000.00','','','PC-DRIVES','SEG-IND','','','','','','','VEND-US-MOOG','','Moog Servo Controls Inventory','ACTUATORS'),
          ('100','0L','3000','2026','1900004891','000002','0000002100','20260601','KR','','USD','-10000.00','JPY','-15425.00','USD','-10000.00','','','PC-DRIVES','SEG-IND','','1500000912','20260612','','','','VEND-US-MOOG','','AP Moog Invoice 1900004891 (Cleared)','ACTUATORS'),
          ('100','0L','3000','2026','1500000912','000001','0000002100','20260612','KZ','','USD','10000.00','JPY','15425.00','USD','10000.00','','','PC-DRIVES','SEG-IND','','1500000912','20260612','','','','VEND-US-MOOG','','Clear Original AP 1900004891','ACTUATORS'),
          ('100','0L','3000','2026','1500000912','000002','0000006100','20260612','KZ','','USD','0.00','JPY','105.00','USD','0.00','','','PC-DRIVES','SEG-IND','','','','','','','VEND-US-MOOG','','Realized FX Loss ($6k @ 156 vs 154.25)','ACTUATORS'),
          ('100','0L','3000','2026','1500000912','000003','0000001100','20260612','KZ','','USD','-6000.00','JPY','-9360.00','USD','-6000.00','','','PC-DRIVES','SEG-IND','','','','','','','','','Wire Payment $6,000 @ 156.00','ACTUATORS'),
          ('100','0L','3000','2026','1500000912','000004','0000002100','20260612','KZ','','USD','-4000.00','JPY','-6170.00','USD','-4000.00','','','PC-DRIVES','SEG-IND','','','','1900004891','','','VEND-US-MOOG','','AP Residual Open Item ($4,000 / ¥617,000)','ACTUATORS'),
          -- BK-JP Opening Cash + Subcon 1315 tie-out (raw 200000.00 -> ¥20,000,000; 12500.00 -> ¥1,250,000)
          ('100','0L','3000','2026','1000000301','000001','0000001100','20260101','SA','','JPY','200000.00','JPY','200000.00','USD','129659.64','','','PC-DRIVES','SEG-IND','','','','','','','','','BK-JP Opening Cash','ACTUATORS'),
          ('100','0L','3000','2026','1000000301','000002','0000001315','20260101','SA','','JPY','12500.00','JPY','12500.00','USD','8103.73','','','PC-DRIVES','SEG-IND','','','','','','','','','BK-JP Subcon MSLB O Inventory (25 EA)','ACTUATORS'),
          ('100','0L','3000','2026','1000000301','000003','0000003000','20260101','SA','','JPY','-212500.00','JPY','-212500.00','USD','-137763.37','','','PC-DRIVES','SEG-IND','','','','','','','','','BK-JP Opening Equity','ACTUATORS');

        -- 4. H6-17: Intercompany Elimination (RASSC) — BK-DE (2000) -> BK-US (1000) 8 EA BK-GEAR-400 @ €12k (cost €8.4k); 3 EA unsold ($11,718 IC profit elim)
        INSERT INTO ACDOCA VALUES
          ('100','0L','2000','2026','1000000201','000001','0000001320','20260101','SA','','EUR','200000.00','EUR','200000.00','USD','217000.00','','','PC-DRIVES','SEG-IND','','','','','','','','','BK-DE Opening FG Inventory','ACTUATORS'),
          ('100','0L','2000','2026','1000000201','000002','0000003000','20260101','SA','','EUR','-200000.00','EUR','-200000.00','USD','-217000.00','','','PC-DRIVES','SEG-IND','','','','','','','','','BK-DE Opening Equity','ACTUATORS'),
          ('100','0L','2000','2026','1800002101','000001','0000001250','20260608','RV','','EUR','96000.00','EUR','96000.00','USD','104160.00','1000','','PC-DRIVES','SEG-IND','','','','','','','','','IC AR BK-US 8x BK-GEAR-400','ACTUATORS'),
          ('100','0L','2000','2026','1800002101','000002','0000004050','20260608','RV','','EUR','-96000.00','EUR','-96000.00','USD','-104160.00','1000','CC-2010-ASM','PC-DRIVES','SEG-IND','P-2026-CHEV-01','','','','','','','','IC Revenue BK-US 8x BK-GEAR-400','ACTUATORS'),
          ('100','0L','2000','2026','1800002102','000001','0000005055','20260608','WL','','EUR','67200.00','EUR','67200.00','USD','72912.00','1000','CC-2010-ASM','PC-DRIVES','SEG-IND','P-2026-CHEV-01','','','','','','','','IC Seller COGS 8x €8,400','ACTUATORS'),
          ('100','0L','2000','2026','1800002102','000002','0000001320','20260608','WL','','EUR','-67200.00','EUR','-67200.00','USD','-72912.00','','','PC-DRIVES','SEG-IND','','','','','','','','','GI FG Inventory 8x BK-GEAR-400','ACTUATORS'),
          -- BK-US (1000) receives 8 EA ($104,160), resells 5 EA ($65,100), retains 3 EA ($39,060 incl $11,718 IC profit)
          ('100','0L','1000','2026','1000000101','000001','0000113100','20260101','SA','','USD','250000.00','USD','250000.00','USD','250000.00','','','PC-DRIVES','SEG-IND','','','','','','','','','BK-US Opening Main Bank (ALPHA 10-digit)','ACTUATORS'),
          ('100','0L','1000','2026','1000000101','000002','0000003000','20260101','SA','','USD','-250000.00','USD','-250000.00','USD','-250000.00','','','PC-DRIVES','SEG-IND','','','','','','','','','BK-US Opening Equity','ACTUATORS'),
          ('100','0L','1000','2026','1900003101','000001','0000001300','20260608','RE','','USD','104160.00','USD','104160.00','USD','104160.00','2000','','PC-DRIVES','SEG-IND','','','','','','','','','IC Inventory Receipt 8x BK-GEAR-400','ACTUATORS'),
          ('100','0L','1000','2026','1900003101','000002','0000002300','20260608','RE','','USD','-104160.00','USD','-104160.00','USD','-104160.00','2000','','PC-DRIVES','SEG-IND','','','','','','','','','IC AP BK-DE 8x BK-GEAR-400','ACTUATORS'),
          ('100','0L','1000','2026','1900003102','000001','0000005050','20260610','WL','','USD','65100.00','USD','65100.00','USD','65100.00','2000','','PC-DRIVES','SEG-IND','P-2026-CHEV-01','','','','','','','','IC COGS 5x BK-GEAR-400 Sold Onward','ACTUATORS'),
          ('100','0L','1000','2026','1900003102','000002','0000001300','20260610','WL','','USD','-65100.00','USD','-65100.00','USD','-65100.00','','','PC-DRIVES','SEG-IND','','','','','','','','','GI 5x BK-GEAR-400 (3 EA Remain)','ACTUATORS'),
          -- External AR Invoice 1400008812 from Chevron VBFA chain
          ('100','0L','1000','2026','1400008812','000001','0000001200','20260612','RV','','USD','37850.00','USD','37850.00','USD','37850.00','','','PC-DRIVES','SEG-IND','P-2026-CHEV-01','','','','','','','0000108112','AR Chevron Treasury B.V. (Payer RG)','ACTUATORS'),
          ('100','0L','1000','2026','1400008812','000002','0000004000','20260612','RV','','USD','-37850.00','USD','-37850.00','USD','-37850.00','','','PC-DRIVES','SEG-IND','P-2026-CHEV-01','','','','','','','0000108112','Revenue SO 0000501887 (1 EA KMAT)','ACTUATORS');

        -- 5. H6-16: 19 WRX GR/IR Clearing lines on GL 2110 in BK-DE (2000) totaling exact €412,850.00
        -- 4 stale >90d = €38,200.00 | 4 (61-90d) = €74,650.00 | 5 (31-60d) = €120,000.00 | 6 (0-30d) = €180,000.00
        INSERT INTO ACDOCA VALUES
          -- >90 days (as_of 2026-06-15 -> <= 2026-03-16): 12400 + 9800 + 8500 + 7500 = 38200.00
          ('100','0L','2000','2026','5000090001','000001','0000001300','20260215','WE','BSX','EUR','12400.00','EUR','12400.00','USD','13454.00','','','PC-DRIVES','SEG-IND','','','','','4500080001','00010','','','GR Stale >90d #1','ACTUATORS'),
          ('100','0L','2000','2026','5000090001','000002','0000002110','20260215','WE','WRX','EUR','-12400.00','EUR','-12400.00','USD','-13454.00','','','PC-DRIVES','SEG-IND','','','','','4500080001','00010','','','WRX GR/IR >90d #1','ACTUATORS'),
          ('100','0L','2000','2026','5000090002','000001','0000001300','20260224','WE','BSX','EUR','9800.00','EUR','9800.00','USD','10633.00','','','PC-DRIVES','SEG-IND','','','','','4500080002','00010','','','GR Stale >90d #2','ACTUATORS'),
          ('100','0L','2000','2026','5000090002','000002','0000002110','20260224','WE','WRX','EUR','-9800.00','EUR','-9800.00','USD','-10633.00','','','PC-DRIVES','SEG-IND','','','','','4500080002','00010','','','WRX GR/IR >90d #2','ACTUATORS'),
          ('100','0L','2000','2026','5000090003','000001','0000001300','20260303','WE','BSX','EUR','8500.00','EUR','8500.00','USD','9222.50','','','PC-DRIVES','SEG-IND','','','','','4500080003','00010','','','GR Stale >90d #3','ACTUATORS'),
          ('100','0L','2000','2026','5000090003','000002','0000002110','20260303','WE','WRX','EUR','-8500.00','EUR','-8500.00','USD','-9222.50','','','PC-DRIVES','SEG-IND','','','','','4500080003','00010','','','WRX GR/IR >90d #3','ACTUATORS'),
          ('100','0L','2000','2026','5000090004','000001','0000001300','20260310','WE','BSX','EUR','7500.00','EUR','7500.00','USD','8137.50','','','PC-DRIVES','SEG-IND','','','','','4500080004','00010','','','GR Stale >90d #4','ACTUATORS'),
          ('100','0L','2000','2026','5000090004','000002','0000002110','20260310','WE','WRX','EUR','-7500.00','EUR','-7500.00','USD','-8137.50','','','PC-DRIVES','SEG-IND','','','','','4500080004','00010','','','WRX GR/IR >90d #4','ACTUATORS'),
          -- 61-90 days (2026-03-18 .. 2026-04-15): 22150 + 18500 + 19000 + 15000 = 74650.00
          ('100','0L','2000','2026','5000090005','000001','0000001300','20260322','WE','BSX','EUR','22150.00','EUR','22150.00','USD','24032.75','','','PC-DRIVES','SEG-IND','','','','','4500080005','00010','','','GR 61-90d #1','ACTUATORS'),
          ('100','0L','2000','2026','5000090005','000002','0000002110','20260322','WE','WRX','EUR','-22150.00','EUR','-22150.00','USD','-24032.75','','','PC-DRIVES','SEG-IND','','','','','4500080005','00010','','','WRX GR/IR 61-90d #1','ACTUATORS'),
          ('100','0L','2000','2026','5000090006','000001','0000001300','20260329','WE','BSX','EUR','18500.00','EUR','18500.00','USD','20072.50','','','PC-DRIVES','SEG-IND','','','','','4500080006','00010','','','GR 61-90d #2','ACTUATORS'),
          ('100','0L','2000','2026','5000090006','000002','0000002110','20260329','WE','WRX','EUR','-18500.00','EUR','-18500.00','USD','-20072.50','','','PC-DRIVES','SEG-IND','','','','','4500080006','00010','','','WRX GR/IR 61-90d #2','ACTUATORS'),
          ('100','0L','2000','2026','5000090007','000001','0000001300','20260405','WE','BSX','EUR','19000.00','EUR','19000.00','USD','20615.00','','','PC-DRIVES','SEG-IND','','','','','4500080007','00010','','','GR 61-90d #3','ACTUATORS'),
          ('100','0L','2000','2026','5000090007','000002','0000002110','20260405','WE','WRX','EUR','-19000.00','EUR','-19000.00','USD','-20615.00','','','PC-DRIVES','SEG-IND','','','','','4500080007','00010','','','WRX GR/IR 61-90d #3','ACTUATORS'),
          ('100','0L','2000','2026','5000090008','000001','0000001300','20260412','WE','BSX','EUR','15000.00','EUR','15000.00','USD','16275.00','','','PC-DRIVES','SEG-IND','','','','','4500080008','00010','','','GR 61-90d #4','ACTUATORS'),
          ('100','0L','2000','2026','5000090008','000002','0000002110','20260412','WE','WRX','EUR','-15000.00','EUR','-15000.00','USD','-16275.00','','','PC-DRIVES','SEG-IND','','','','','4500080008','00010','','','WRX GR/IR 61-90d #4','ACTUATORS'),
          -- 31-60 days (2026-04-17 .. 2026-05-15): 5 x 24000 = 120000.00
          ('100','0L','2000','2026','5000090009','000001','0000001300','20260420','WE','BSX','EUR','24000.00','EUR','24000.00','USD','26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080009','00010','','','GR 31-60d #1','ACTUATORS'),
          ('100','0L','2000','2026','5000090009','000002','0000002110','20260420','WE','WRX','EUR','-24000.00','EUR','-24000.00','USD','-26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080009','00010','','','WRX GR/IR 31-60d #1','ACTUATORS'),
          ('100','0L','2000','2026','5000090010','000001','0000001300','20260425','WE','BSX','EUR','24000.00','EUR','24000.00','USD','26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080010','00010','','','GR 31-60d #2','ACTUATORS'),
          ('100','0L','2000','2026','5000090010','000002','0000002110','20260425','WE','WRX','EUR','-24000.00','EUR','-24000.00','USD','-26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080010','00010','','','WRX GR/IR 31-60d #2','ACTUATORS'),
          ('100','0L','2000','2026','5000090011','000001','0000001300','20260501','WE','BSX','EUR','24000.00','EUR','24000.00','USD','26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080011','00010','','','GR 31-60d #3','ACTUATORS'),
          ('100','0L','2000','2026','5000090011','000002','0000002110','20260501','WE','WRX','EUR','-24000.00','EUR','-24000.00','USD','-26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080011','00010','','','WRX GR/IR 31-60d #3','ACTUATORS'),
          ('100','0L','2000','2026','5000090012','000001','0000001300','20260507','WE','BSX','EUR','24000.00','EUR','24000.00','USD','26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080012','00010','','','GR 31-60d #4','ACTUATORS'),
          ('100','0L','2000','2026','5000090012','000002','0000002110','20260507','WE','WRX','EUR','-24000.00','EUR','-24000.00','USD','-26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080012','00010','','','WRX GR/IR 31-60d #4','ACTUATORS'),
          ('100','0L','2000','2026','5000090013','000001','0000001300','20260512','WE','BSX','EUR','24000.00','EUR','24000.00','USD','26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080013','00010','','','GR 31-60d #5','ACTUATORS'),
          ('100','0L','2000','2026','5000090013','000002','0000002110','20260512','WE','WRX','EUR','-24000.00','EUR','-24000.00','USD','-26040.00','','','PC-DRIVES','SEG-IND','','','','','4500080013','00010','','','WRX GR/IR 31-60d #5','ACTUATORS'),
          -- 0-30 days (2026-05-18 .. 2026-06-14): 6 x 30000 = 180000.00
          ('100','0L','2000','2026','5000090014','000001','0000001300','20260520','WE','BSX','EUR','30000.00','EUR','30000.00','USD','32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080014','00010','','','GR 0-30d #1','ACTUATORS'),
          ('100','0L','2000','2026','5000090014','000002','0000002110','20260520','WE','WRX','EUR','-30000.00','EUR','-30000.00','USD','-32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080014','00010','','','WRX GR/IR 0-30d #1','ACTUATORS'),
          ('100','0L','2000','2026','5000090015','000001','0000001300','20260524','WE','BSX','EUR','30000.00','EUR','30000.00','USD','32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080015','00010','','','GR 0-30d #2','ACTUATORS'),
          ('100','0L','2000','2026','5000090015','000002','0000002110','20260524','WE','WRX','EUR','-30000.00','EUR','-30000.00','USD','-32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080015','00010','','','WRX GR/IR 0-30d #2','ACTUATORS'),
          ('100','0L','2000','2026','5000090016','000001','0000001300','20260529','WE','BSX','EUR','30000.00','EUR','30000.00','USD','32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080016','00010','','','GR 0-30d #3','ACTUATORS'),
          ('100','0L','2000','2026','5000090016','000002','0000002110','20260529','WE','WRX','EUR','-30000.00','EUR','-30000.00','USD','-32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080016','00010','','','WRX GR/IR 0-30d #3','ACTUATORS'),
          ('100','0L','2000','2026','5000090017','000001','0000001300','20260603','WE','BSX','EUR','30000.00','EUR','30000.00','USD','32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080017','00010','','','GR 0-30d #4','ACTUATORS'),
          ('100','0L','2000','2026','5000090017','000002','0000002110','20260603','WE','WRX','EUR','-30000.00','EUR','-30000.00','USD','-32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080017','00010','','','WRX GR/IR 0-30d #4','ACTUATORS'),
          ('100','0L','2000','2026','5000090018','000001','0000001300','20260608','WE','BSX','EUR','30000.00','EUR','30000.00','USD','32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080018','00010','','','GR 0-30d #5','ACTUATORS'),
          ('100','0L','2000','2026','5000090018','000002','0000002110','20260608','WE','WRX','EUR','-30000.00','EUR','-30000.00','USD','-32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080018','00010','','','WRX GR/IR 0-30d #5','ACTUATORS'),
          ('100','0L','2000','2026','5000090019','000001','0000001300','20260612','WE','BSX','EUR','30000.00','EUR','30000.00','USD','32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080019','00010','','','GR 0-30d #6','ACTUATORS'),
          ('100','0L','2000','2026','5000090019','000002','0000002110','20260612','WE','WRX','EUR','-30000.00','EUR','-30000.00','USD','-32550.00','','','PC-DRIVES','SEG-IND','','','','','4500080019','00010','','','WRX GR/IR 0-30d #6','ACTUATORS');

        -- H6-16: MIRO Blocked Invoice 5105610402 (RBKP + RSEG SPGRP + SPGRM)
        INSERT INTO RBKP VALUES
          ('100', '5105610402', '2026', '2000', 'VEND-SEW', 'EUR', '5', 'R', '18350.00', '20260610', '20260611');

        INSERT INTO RSEG VALUES
          ('100', '5105610402', '2026', '0001', '4500088410', '00010', 'BK-SERVO-MOTOR', '10', '13850.00', 'X', ''),
          ('100', '5105610402', '2026', '0002', '4500088410', '00020', 'BK-MOTOR-CABLE', '25', '4500.00',  '',  'X');

        -- H6-17: Dual-Book Fixed Asset 000001000420 (0L Area 01 NBV €420k vs 2L Area 30 NBV €318k)
        INSERT INTO ANLA VALUES
          ('100', '2000', '000001000420', '0000', '2000', 'DMG Mori DMU 75 monoBLOCK 5-Axis', '20230101');

        INSERT INTO ANLC VALUES
          ('100', '2000', '000001000420', '0000', '2026', '01', '600000.00', '-180000.00', '10-yr Straight Line (0L IFRS)'),
          ('100', '2000', '000001000420', '0000', '2026', '30', '600000.00', '-282000.00', '7-yr Declining Balance (2L Tax/HGB)');

        -- H6-17: Material Ledger BK-GEAR-400 (STPRS €8,400.00 + PRD €542.50 = PUP €8,942.50)
        INSERT INTO CKMLHD VALUES
          ('100', '000100420100', 'BK-GEAR-400', '2010');

        INSERT INTO CKMLCR VALUES
          ('100', '000100420100', '2026', '006', '10', 'EUR', 'S', '8400.00', '8942.50', '1', '542.50');
        "#,
    )
}

fn seed_plm_dms_and_classification(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        -- H6-18: ECM 5000000412 (DATUV 2026-07-01, +18,450 mm3 additive flameproof boss)
        INSERT INTO AENR VALUES
          ('100', '5000000412', '20260701', '01', 'X', 'Mandatory ATEX Safety Upgrade: BK-HSG-400 +4.5mm Flameproof Boss & Ceramic Bearing', '18450', '0');

        INSERT INTO AEOI VALUES
          ('100', '5000000412', 'MARA', 'BK-HSG-400',       '02', '03', 'Additive +4.5mm boss (+18,450 mm3); cannot rework machined WIP'),
          ('100', '5000000412', 'STPO', '00001001/0050',    '02', '03', 'Swap BK-BEARING-OLD -> BK-BEARING-CERAMIC effective 2026-07-01'),
          ('100', '5000000412', 'DRAW', 'DRW-BK-HSG-400/03','02', '03', 'Released GD&T drawing Rev 03');

        -- H6-19: DMS DRAW / DRAD / DRAT (RL released vs IA in-work draft + MTR heat lot)
        INSERT INTO DRAW VALUES
          ('100', 'STP', 'CAD-BK-HSG-400',   '03', '000', 'RL'),
          ('100', 'DRW', 'DRW-BK-HSG-400',   '03', '000', 'RL'),
          ('100', 'DRW', 'DRW-BK-HSG-400',   '04', '000', 'IA'),
          ('100', 'MTR', 'MTR-HL-JP-88412',  '00', '000', 'RL');

        INSERT INTO DRAD VALUES
          ('100', 'STP', 'CAD-BK-HSG-400',   '03', '000', 'MARA', 'BK-HSG-400'),
          ('100', 'DRW', 'DRW-BK-HSG-400',   '03', '000', 'MARA', 'BK-HSG-400'),
          ('100', 'DRW', 'DRW-BK-HSG-400',   '04', '000', 'MARA', 'BK-HSG-400'),
          ('100', 'MTR', 'MTR-HL-JP-88412',  '00', '000', 'MCHA', 'BK-SEAL-VITON-80/3010/B2026-099'),
          ('100', 'MTR', 'MTR-HL-JP-88412',  '00', '000', 'MARA', 'BK-HSG-400');

        INSERT INTO DRAT VALUES
          ('100', 'STP', 'CAD-BK-HSG-400',   '03', '000', 'EN', 'BK-HSG-400 Flameproof Housing 3D STEP Assembly Rev 03'),
          ('100', 'DRW', 'DRW-BK-HSG-400',   '03', '000', 'EN', 'BK-HSG-400 2D GD&T Production Drawing Rev 03'),
          ('100', 'DRW', 'DRW-BK-HSG-400',   '04', '000', 'EN', 'BK-HSG-400 Draft Prototype Drawing Rev 04 (DO NOT RELEASE)'),
          ('100', 'MTR', 'MTR-HL-JP-88412',  '00', '000', 'EN', 'EN 10204 3.1 Mill Test Report Heat Lot HL-JP-88412');

        -- Classification (KLAH / KSSK / CABN / CAWN / AUSP)
        INSERT INTO KLAH VALUES
          ('100', '0000000001', '001', 'Z_HYD_METALLURGY'),
          ('100', '0000000002', '300', 'Z_ACT_SERVO_CFG');

        INSERT INTO KSSK VALUES
          ('100', 'BK-HSG-400',         '001', '0000000001', 'Z_HYD_METALLURGY'),
          ('100', '000000000000948120', '300', '0000000002', 'Z_ACT_SERVO_CFG');

        INSERT INTO CABN VALUES
          ('100', '0000000101', 'Z_ALLOY',               'CHAR'),
          ('100', '0000000102', 'Z_SURFACE_FINISH_RA',   'CHAR'),
          ('100', '0000000103', 'Z_PRESSURE_RATING_BAR', 'NUM'),
          ('100', '0000000104', 'Z_ROHS_COMPLIANT',      'CHAR'),
          ('100', '0000000105', 'Z_ATEX_CERT',           'CHAR'),
          ('100', '0000000201', 'TORQUE_NM',             'NUM'),
          ('100', '0000000202', 'ATEX_ZONE',             'CHAR'),
          ('100', '0000000203', 'FLANGE_STD',            'CHAR'),
          ('100', '0000000204', 'COATING',               'CHAR');

        INSERT INTO CAWN VALUES
          ('100', '0000000101', '0001', '316L-VAR'),
          ('100', '0000000202', '0001', 'ZONE1'),
          ('100', '0000000203', '0001', 'ISO5211_F16'),
          ('100', '0000000204', '0001', 'NORSOK_M501');

        INSERT INTO AUSP VALUES
          ('100', 'BK-HSG-400',         '0000000101', '001', 'Z_ALLOY',               '316L-VAR',          ''),
          ('100', 'BK-HSG-400',         '0000000102', '001', 'Z_SURFACE_FINISH_RA',   '0.8 um',            ''),
          ('100', 'BK-HSG-400',         '0000000103', '001', 'Z_PRESSURE_RATING_BAR', '420',               '420'),
          ('100', 'BK-HSG-400',         '0000000104', '001', 'Z_ROHS_COMPLIANT',      'YES',               ''),
          ('100', 'BK-HSG-400',         '0000000105', '001', 'Z_ATEX_CERT',           'II 2G Ex db IIC T4',''),
          ('100', '000000000000948120', '0000000201', '300', 'TORQUE_NM',             '4500',              '4500'),
          ('100', '000000000000948120', '0000000202', '300', 'ATEX_ZONE',             'ZONE1',             ''),
          ('100', '000000000000948120', '0000000203', '300', 'FLANGE_STD',            'ISO5211_F16',       ''),
          ('100', '000000000000948120', '0000000204', '300', 'COATING',               'NORSOK_M501',       '');
        "#,
    )
}

fn seed_custom_and_raw_tables(conn: &Connection) -> SapBridgeResult<()> {
    // Exact 14 rows in ZBK_ECO_REDLINE for MANDT='100' (+ 2 decoy rows in MANDT='200')
    run_batch(
        conn,
        r#"
        INSERT INTO ZBK_ECO_REDLINE VALUES
          ('100', 'RL-001', '5000000412', 'BK-HSG-400', '02', '03', 'A1', 'Increase flameproof boss wall thickness +4.5mm (+18,450 mm3)', 'A.LINDNER', 'APPROVED'),
          ('100', 'RL-002', '5000000412', 'BK-HSG-400', '02', '03', 'A2', 'Update flamepath gap tolerance to 0.15mm per IEC 60079-1', 'A.LINDNER', 'APPROVED'),
          ('100', 'RL-003', '5000000412', 'BK-HSG-400', '02', '03', 'B1', 'Add 4x M10 stainless blind tapped holes on flange perimeter', 'A.LINDNER', 'APPROVED'),
          ('100', 'RL-004', '5000000412', 'BK-HSG-400', '02', '03', 'B3', 'Specify 0.8 um Ra seal gland finish on bearing seat', 'A.LINDNER', 'APPROVED'),
          ('100', 'RL-005', '5000000412', 'BK-HSG-400', '02', '03', 'C2', 'Update casting pattern allowance for additive boss stock', 'M.SCHMIDT', 'APPROVED'),
          ('100', 'RL-006', '5000000412', 'BK-HSG-400', '02', '03', 'C4', 'Mark AFKO 0001004421 machined units (3 EA) non-reworkable SCRAP', 'A.LINDNER', 'APPROVED'),
          ('100', 'RL-007', '5000000412', 'BK-HSG-400', '02', '03', 'D1', 'Approve 7 EA unstarted castings on AFKO 0001004421 for Rev 03 CNC', 'K.TAKAHASHI', 'APPROVED'),
          ('100', 'RL-008', '5000000412', 'BK-ACT-4000','02', '03', 'D2', 'Supersede BK-BEARING-OLD with BK-BEARING-CERAMIC on 2026-07-01', 'A.LINDNER', 'APPROVED'),
          ('100', 'RL-009', '5000000412', 'BK-HSG-400', '02', '03', 'E1', 'Link EN 10204 3.1 MTR-HL-JP-88412 to Rev 03 qualification dossier', 'A.LINDNER', 'APPROVED'),
          ('100', 'RL-010', '5000000412', 'BK-HSG-400', '02', '03', 'E3', 'Revise hydrostatic proof pressure test sheet to 420 bar x 1.5', 'R.WEBER', 'APPROVED'),
          ('100', 'RL-011', '5000000412', 'BK-HSG-400', '02', '03', 'F1', 'Update CNC 5-axis NC program OP0020 to REV03-DMU75.nc', 'M.SCHMIDT', 'APPROVED'),
          ('100', 'RL-012', '5000000412', 'BK-HSG-400', '02', '03', 'F2', 'Flag post-DATUV order AFKO 0001004498 for RESB BOM re-read', 'K.TAKAHASHI', 'OPEN'),
          ('100', 'RL-013', '5000000412', 'BK-HSG-400', '02', '03', 'G1', 'Hold DRW-BK-HSG-400 v04 [IA] from vendor portal release', 'A.LINDNER', 'APPROVED'),
          ('100', 'RL-014', '5000000412', 'BK-HSG-400', '02', '03', 'G4', 'Confirm ECCN 2B201 export control classification unchanged', 'V.LINDHOLM', 'APPROVED'),
          ('200', 'RL-998', '5000000999', 'BK-DECOY',   '01', '02', 'Z1', 'Decoy client 200 redline row 1', 'TRAINER', 'DRAFT'),
          ('200', 'RL-999', '5000000999', 'BK-DECOY',   '01', '02', 'Z2', 'Decoy client 200 redline row 2', 'TRAINER', 'DRAFT');

        INSERT INTO TST03 VALUES
          ('100', 'SPOOL_000142', '0001', '20260615080000', 'ABAP background spool output (preserved raw)');
        "#,
    )
}

fn seed_dd03l_metadata(conn: &Connection) -> SapBridgeResult<()> {
    run_batch(
        conn,
        r#"
        INSERT INTO DD03L VALUES
          ('MARA',   'MATNR',           '0002', 'CHAR', '18', 'MATNR'),
          ('MARA',   'ZZ_EXPORT_ECCN',  '0009', 'CHAR', '12', 'ZZECCN'),
          ('MARA',   'ZZ_ROHS_CERT',    '0010', 'CHAR', '30', 'ZZROHS'),
          ('MARC',   'ZZ_CRITICAL_SPARE','0013','CHAR', '1',  'ZZCRIT'),
          ('MCH1',   'ZZ_HEAT_LOT',     '0005', 'CHAR', '20', 'ZZHEAT'),
          ('MCHB',   'ZZ_MILL_CERT_URL','0007', 'CHAR', '128','ZZMTR'),
          ('VBAK',   'ZZ_END_USE_PROJECT','0015','CHAR','40', 'ZZPROJ'),
          ('VBAP',   'ZZ_TAG_NO',       '0013', 'CHAR', '30', 'ZZTAG'),
          ('ACDOCA', 'HSL',             '0014', 'CURR', '23', 'FINS_VHCUR12'),
          ('ACDOCA', 'ZZ_PRODUCT_LINE', '0030', 'CHAR', '20', 'ZZPLINE'),
          ('EKPO',   'NETPR',           '0008', 'CURR', '11', 'BPREI');
        "#,
    )
}
