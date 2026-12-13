//! Live async HTTP statutory e-invoice transport adapters for all 5 statutory rails:
//! 1. **Peppol AS4** (EN 16931 / XRechnung / Factur-X)
//! 2. **Mexico SAT PAC** (CFDI 4.0 timbrado + `CancelaCFD` cancellation)
//! 3. **Italy SDI** (FatturaPA XML transmission)
//! 4. **Brazil SEFAZ** (NF-e 4.00 authorization protocol)
//! 5. **India NIC IRP** (GST e-Invoice v1.1 IRN generation)

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use bomcad_compliance_global::{validate_cnpj, validate_gstin};
use bomcad_erp_core::ComplianceArtifact;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapters::{
    AdapterError, AdapterResult, BoxFuture, DEFAULT_HTTP_TIMEOUT_SECS, build_http_client,
    ensure_success_json, normalize_base_url, require_secret,
};

/// Statutory e-invoicing transport rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatutoryJurisdiction {
    PeppolEu,
    MexicoSatPac,
    ItalySdi,
    BrazilSefaz,
    IndiaNicIrp,
}

/// Canonical submission request sent across any statutory transport adapter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatutorySubmissionRequest {
    pub document_id: String,
    pub artifact: ComplianceArtifact,
    /// Sender statutory identifier (Peppol participant ID, RFC, Partita IVA, CNPJ, or GSTIN).
    pub sender_id: String,
    /// Optional recipient statutory identifier (Peppol receiver ID, CodiceDestinatario, buyer RFC/GSTIN).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_id: Option<String>,
    pub idempotency_key: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

/// Canonical statutory transmission receipt returned by an authorized gateway/PAC/IRP/SDI/SEFAZ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatutoryTransmissionReceipt {
    pub transport: String,
    pub jurisdiction: StatutoryJurisdiction,
    pub document_id: String,
    pub transmission_id: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fiscal_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_or_ack_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamped_payload: Option<Vec<u8>>,
    pub submitted_at: DateTime<Utc>,
}

/// Cancellation request for stamped statutory documents (e.g., Mexico SAT CFDI 4.0 Motivos `01`..`04`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatutoryCancellationRequest {
    pub fiscal_uuid: String,
    pub issuer_tax_id: String,
    /// SAT Motivo (`"01"`, `"02"`, `"03"`, `"04"`).
    pub motivo: String,
    /// Required by SAT Annex 20 when `motivo == "01"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_uuid: Option<String>,
    pub idempotency_key: String,
}

/// Statutory cancellation acknowledgment receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatutoryCancellationReceipt {
    pub transport: String,
    pub fiscal_uuid: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acuse_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acuse_xml: Option<String>,
}

/// Async trait implemented by all live statutory e-invoice HTTP transports.
pub trait StatutoryTransportAdapter: Send + Sync {
    fn transport_name(&self) -> &'static str;

    fn jurisdiction(&self) -> StatutoryJurisdiction;

    fn submit_document<'a>(
        &'a self,
        req: &'a StatutorySubmissionRequest,
    ) -> BoxFuture<'a, AdapterResult<StatutoryTransmissionReceipt>>;
}

fn require_non_empty_artifact(req: &StatutorySubmissionRequest, transport: &str) -> AdapterResult<()> {
    if req.artifact.content.is_empty() {
        return Err(AdapterError::InvalidInput(format!(
            "{transport} submission requires non-empty artifact payload"
        )));
    }
    if req.sender_id.trim().is_empty() {
        return Err(AdapterError::InvalidInput(format!(
            "{transport} submission requires non-empty sender_id"
        )));
    }
    Ok(())
}

// ============================================================================
// 1. Peppol AS4 Transport (EN 16931 / XRechnung / Factur-X)
// ============================================================================

/// Configuration for [`PeppolAs4Adapter`].
#[derive(Debug, Clone)]
pub struct PeppolAs4Config {
    pub base_url: String,
    pub api_token: String,
    pub timeout_secs: u64,
}

impl PeppolAs4Config {
    pub fn new(base_url: impl Into<String>, api_token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_token: api_token.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for a Peppol AS4 Access Point (`POST /as4/outbound/submit`).
#[derive(Debug, Clone)]
pub struct PeppolAs4Adapter {
    client: reqwest::Client,
    base_url: String,
    api_token: String,
}

impl PeppolAs4Adapter {
    pub fn new(config: PeppolAs4Config) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "peppol_as4")?;
        let api_token = require_secret(&config.api_token, "peppol_as4", "api_token")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            api_token,
        })
    }
}

#[derive(Debug, Deserialize)]
struct PeppolSubmitApiResponse {
    message_id: String,
    status: String,
    #[serde(default)]
    as4_receipt_id: Option<String>,
}

impl StatutoryTransportAdapter for PeppolAs4Adapter {
    fn transport_name(&self) -> &'static str {
        "peppol_as4"
    }

    fn jurisdiction(&self) -> StatutoryJurisdiction {
        StatutoryJurisdiction::PeppolEu
    }

    fn submit_document<'a>(
        &'a self,
        req: &'a StatutorySubmissionRequest,
    ) -> BoxFuture<'a, AdapterResult<StatutoryTransmissionReceipt>> {
        Box::pin(async move {
            require_non_empty_artifact(req, "peppol_as4")?;
            let receiver = req
                .recipient_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AdapterError::InvalidInput(
                        "Peppol AS4 submission requires recipient_id (Peppol participant ID)".into(),
                    )
                })?;

            let body = serde_json::json!({
                "document_id": req.document_id,
                "sender_participant_id": req.sender_id,
                "receiver_participant_id": receiver,
                "document_profile": req.artifact.format,
                "filename": req.artifact.filename,
                "mime_type": req.artifact.mime_type,
                "payload_base64": B64_STANDARD.encode(&req.artifact.content),
                "metadata": req.metadata,
            });

            let resp = self
                .client
                .post(format!("{}/as4/outbound/submit", self.base_url))
                .bearer_auth(&self.api_token)
                .header("Idempotency-Key", &req.idempotency_key)
                .json(&body)
                .send()
                .await?;
            let raw: PeppolSubmitApiResponse = ensure_success_json("peppol_as4", resp).await?;
            if raw.status.eq_ignore_ascii_case("rejected")
                || raw.status.eq_ignore_ascii_case("failed")
            {
                return Err(AdapterError::InvalidResponse {
                    provider: "peppol_as4".to_string(),
                    message: format!("Peppol AS4 access point rejected submission: {}", raw.status),
                });
            }

            Ok(StatutoryTransmissionReceipt {
                transport: "peppol_as4".to_string(),
                jurisdiction: StatutoryJurisdiction::PeppolEu,
                document_id: req.document_id.clone(),
                transmission_id: raw.message_id.clone(),
                status: raw.status,
                fiscal_uuid: Some(raw.message_id),
                protocol_or_ack_code: raw.as4_receipt_id,
                stamped_payload: None,
                submitted_at: Utc::now(),
            })
        })
    }
}

// ============================================================================
// 2. Mexico SAT PAC Transport (CFDI 4.0 Timbrado + CancelaCFD)
// ============================================================================

/// Configuration for [`MexicoSatPacAdapter`].
#[derive(Debug, Clone)]
pub struct MexicoSatPacConfig {
    pub base_url: String,
    pub api_key: String,
    pub timeout_secs: u64,
}

impl MexicoSatPacConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for an authorized Mexico SAT PAC (`POST /v4/cfdi/timbrar` & `/cancelar`).
#[derive(Debug, Clone)]
pub struct MexicoSatPacAdapter {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl MexicoSatPacAdapter {
    pub fn new(config: MexicoSatPacConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "mexico_sat_pac")?;
        let api_key = require_secret(&config.api_key, "mexico_sat_pac", "api_key")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            api_key,
        })
    }

    /// Cancels a previously stamped CFDI 4.0 UUID via `POST /v4/cfdi/cancelar` enforcing SAT
    /// Annex 20 Motivo codes (`"01"`, `"02"`, `"03"`, `"04"`).
    pub async fn cancel_cfdi(
        &self,
        req: &StatutoryCancellationRequest,
    ) -> AdapterResult<StatutoryCancellationReceipt> {
        if req.fiscal_uuid.trim().is_empty() {
            return Err(AdapterError::InvalidInput(
                "SAT PAC cancellation requires non-empty fiscal_uuid".to_string(),
            ));
        }
        let motivo = req.motivo.trim();
        if !matches!(motivo, "01" | "02" | "03" | "04") {
            return Err(AdapterError::InvalidInput(format!(
                "invalid SAT cancellation motivo '{motivo}'; must be 01, 02, 03, or 04"
            )));
        }
        if motivo == "01"
            && req
                .replacement_uuid
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
        {
            return Err(AdapterError::InvalidInput(
                "SAT cancellation motivo '01' requires replacement_uuid (FolioSustitucion)"
                    .to_string(),
            ));
        }

        let body = serde_json::json!({
            "uuid": req.fiscal_uuid,
            "rfc_emisor": req.issuer_tax_id,
            "motivo": motivo,
            "folio_sustitucion": req.replacement_uuid,
        });

        let resp = self
            .client
            .post(format!("{}/v4/cfdi/cancelar", self.base_url))
            .bearer_auth(&self.api_key)
            .header("Idempotency-Key", &req.idempotency_key)
            .json(&body)
            .send()
            .await?;
        let raw: SatCancelApiResponse = ensure_success_json("mexico_sat_pac", resp).await?;
        Ok(StatutoryCancellationReceipt {
            transport: "mexico_sat_pac".to_string(),
            fiscal_uuid: req.fiscal_uuid.clone(),
            status: raw.estatus,
            acuse_code: raw.codigo_estatus,
            acuse_xml: raw.acuse_xml,
        })
    }
}

#[derive(Debug, Deserialize)]
struct SatTimbradoApiResponse {
    uuid: String,
    codigo_estatus: String,
    #[serde(default)]
    xml_timbrado_base64: Option<String>,
    #[serde(default)]
    xml_timbrado: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SatCancelApiResponse {
    estatus: String,
    #[serde(default)]
    codigo_estatus: Option<String>,
    #[serde(default)]
    acuse_xml: Option<String>,
}

impl StatutoryTransportAdapter for MexicoSatPacAdapter {
    fn transport_name(&self) -> &'static str {
        "mexico_sat_pac"
    }

    fn jurisdiction(&self) -> StatutoryJurisdiction {
        StatutoryJurisdiction::MexicoSatPac
    }

    fn submit_document<'a>(
        &'a self,
        req: &'a StatutorySubmissionRequest,
    ) -> BoxFuture<'a, AdapterResult<StatutoryTransmissionReceipt>> {
        Box::pin(async move {
            require_non_empty_artifact(req, "mexico_sat_pac")?;
            let body = serde_json::json!({
                "document_id": req.document_id,
                "rfc_emisor": req.sender_id,
                "cfdi_xml_base64": B64_STANDARD.encode(&req.artifact.content),
            });

            let resp = self
                .client
                .post(format!("{}/v4/cfdi/timbrar", self.base_url))
                .bearer_auth(&self.api_key)
                .header("Idempotency-Key", &req.idempotency_key)
                .json(&body)
                .send()
                .await?;
            let raw: SatTimbradoApiResponse = ensure_success_json("mexico_sat_pac", resp).await?;
            let stamped = if let Some(b64) = raw.xml_timbrado_base64 {
                Some(B64_STANDARD.decode(b64).map_err(|e| {
                    AdapterError::InvalidResponse {
                        provider: "mexico_sat_pac".to_string(),
                        message: format!("invalid xml_timbrado_base64: {e}"),
                    }
                })?)
            } else {
                raw.xml_timbrado.map(String::into_bytes)
            };

            Ok(StatutoryTransmissionReceipt {
                transport: "mexico_sat_pac".to_string(),
                jurisdiction: StatutoryJurisdiction::MexicoSatPac,
                document_id: req.document_id.clone(),
                transmission_id: raw.uuid.clone(),
                status: "timbrado".to_string(),
                fiscal_uuid: Some(raw.uuid),
                protocol_or_ack_code: Some(raw.codigo_estatus),
                stamped_payload: stamped,
                submitted_at: Utc::now(),
            })
        })
    }
}

// ============================================================================
// 3. Italy SDI Transport (FatturaPA XML Transmission)
// ============================================================================

/// Configuration for [`ItalySdiAdapter`].
#[derive(Debug, Clone)]
pub struct ItalySdiConfig {
    pub base_url: String,
    pub api_token: String,
    pub timeout_secs: u64,
}

impl ItalySdiConfig {
    pub fn new(base_url: impl Into<String>, api_token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_token: api_token.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for Italy Sistema di Interscambio (`POST /sdi/v1/fatture`).
#[derive(Debug, Clone)]
pub struct ItalySdiAdapter {
    client: reqwest::Client,
    base_url: String,
    api_token: String,
}

impl ItalySdiAdapter {
    pub fn new(config: ItalySdiConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "italy_sdi")?;
        let api_token = require_secret(&config.api_token, "italy_sdi", "api_token")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            api_token,
        })
    }
}

#[derive(Debug, Deserialize)]
struct ItalySdiApiResponse {
    identificativo_sdi: Value,
    stato: String,
    #[serde(default)]
    messaggio: Option<String>,
}

impl StatutoryTransportAdapter for ItalySdiAdapter {
    fn transport_name(&self) -> &'static str {
        "italy_sdi"
    }

    fn jurisdiction(&self) -> StatutoryJurisdiction {
        StatutoryJurisdiction::ItalySdi
    }

    fn submit_document<'a>(
        &'a self,
        req: &'a StatutorySubmissionRequest,
    ) -> BoxFuture<'a, AdapterResult<StatutoryTransmissionReceipt>> {
        Box::pin(async move {
            require_non_empty_artifact(req, "italy_sdi")?;
            let codice_dest = req
                .recipient_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("0000000");

            let body = serde_json::json!({
                "document_id": req.document_id,
                "partita_iva_cedente": req.sender_id,
                "codice_destinatario": codice_dest,
                "nome_file": req.artifact.filename,
                "fatturapa_xml_base64": B64_STANDARD.encode(&req.artifact.content),
            });

            let resp = self
                .client
                .post(format!("{}/sdi/v1/fatture", self.base_url))
                .bearer_auth(&self.api_token)
                .header("Idempotency-Key", &req.idempotency_key)
                .json(&body)
                .send()
                .await?;
            let raw: ItalySdiApiResponse = ensure_success_json("italy_sdi", resp).await?;
            if raw.stato.eq_ignore_ascii_case("NS") {
                return Err(AdapterError::InvalidResponse {
                    provider: "italy_sdi".to_string(),
                    message: format!(
                        "Italy SDI returned Notifica di Scarto (NS): {}",
                        raw.messaggio.unwrap_or_else(|| "schema/business rule rejection".into())
                    ),
                });
            }
            let sdi_id = match raw.identificativo_sdi {
                Value::String(s) => s,
                other => other.to_string(),
            };

            Ok(StatutoryTransmissionReceipt {
                transport: "italy_sdi".to_string(),
                jurisdiction: StatutoryJurisdiction::ItalySdi,
                document_id: req.document_id.clone(),
                transmission_id: sdi_id.clone(),
                status: raw.stato.clone(),
                fiscal_uuid: Some(sdi_id),
                protocol_or_ack_code: Some(raw.stato),
                stamped_payload: None,
                submitted_at: Utc::now(),
            })
        })
    }
}

// ============================================================================
// 4. Brazil SEFAZ Transport (NF-e 4.00 Authorization)
// ============================================================================

/// Configuration for [`BrazilSefazAdapter`].
#[derive(Debug, Clone)]
pub struct BrazilSefazConfig {
    pub base_url: String,
    pub api_token: String,
    pub uf: String,
    /// `"1"` = Producao, `"2"` = Homologacao.
    pub ambiente: String,
    pub timeout_secs: u64,
}

impl BrazilSefazConfig {
    pub fn new(
        base_url: impl Into<String>,
        api_token: impl Into<String>,
        uf: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_token: api_token.into(),
            uf: uf.into(),
            ambiente: "1".to_string(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for Brazil SEFAZ NF-e 4.00 authorization (`POST /sefaz/v4/nfe/autorizacao`).
#[derive(Debug, Clone)]
pub struct BrazilSefazAdapter {
    client: reqwest::Client,
    base_url: String,
    api_token: String,
    uf: String,
    ambiente: String,
}

impl BrazilSefazAdapter {
    pub fn new(config: BrazilSefazConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "brazil_sefaz")?;
        let api_token =
            require_secret(&config.api_token, "brazil_sefaz", "api_token")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            api_token,
            uf: config.uf.trim().to_ascii_uppercase(),
            ambiente: config.ambiente,
        })
    }
}

#[derive(Debug, Deserialize)]
struct SefazAuthApiResponse {
    #[serde(rename = "cStat")]
    c_stat: String,
    #[serde(rename = "xMotivo")]
    x_motivo: String,
    #[serde(rename = "nProt", default)]
    n_prot: Option<String>,
    #[serde(rename = "chNFe", default)]
    ch_nfe: Option<String>,
    #[serde(rename = "nfeProcXmlBase64", default)]
    nfe_proc_xml_base64: Option<String>,
}

impl StatutoryTransportAdapter for BrazilSefazAdapter {
    fn transport_name(&self) -> &'static str {
        "brazil_sefaz"
    }

    fn jurisdiction(&self) -> StatutoryJurisdiction {
        StatutoryJurisdiction::BrazilSefaz
    }

    fn submit_document<'a>(
        &'a self,
        req: &'a StatutorySubmissionRequest,
    ) -> BoxFuture<'a, AdapterResult<StatutoryTransmissionReceipt>> {
        Box::pin(async move {
            require_non_empty_artifact(req, "brazil_sefaz")?;
            let normalized_cnpj = validate_cnpj(&req.sender_id)?;
            let body = serde_json::json!({
                "document_id": req.document_id,
                "cnpj_emitente": normalized_cnpj,
                "uf": self.uf,
                "tpAmb": self.ambiente,
                "nfe_xml_base64": B64_STANDARD.encode(&req.artifact.content),
            });

            let resp = self
                .client
                .post(format!("{}/sefaz/v4/nfe/autorizacao", self.base_url))
                .bearer_auth(&self.api_token)
                .header("Idempotency-Key", &req.idempotency_key)
                .json(&body)
                .send()
                .await?;
            let raw: SefazAuthApiResponse = ensure_success_json("brazil_sefaz", resp).await?;
            if raw.c_stat.trim() != "100" {
                return Err(AdapterError::InvalidResponse {
                    provider: "brazil_sefaz".to_string(),
                    message: format!(
                        "SEFAZ rejected NF-e (cStat={}): {}",
                        raw.c_stat, raw.x_motivo
                    ),
                });
            }
            let n_prot = raw.n_prot.ok_or_else(|| AdapterError::InvalidResponse {
                provider: "brazil_sefaz".to_string(),
                message: "SEFAZ cStat=100 response missing nProt authorization protocol".to_string(),
            })?;
            let stamped = raw
                .nfe_proc_xml_base64
                .map(|b64| {
                    B64_STANDARD.decode(b64).map_err(|e| AdapterError::InvalidResponse {
                        provider: "brazil_sefaz".to_string(),
                        message: format!("invalid nfeProcXmlBase64: {e}"),
                    })
                })
                .transpose()?;

            Ok(StatutoryTransmissionReceipt {
                transport: "brazil_sefaz".to_string(),
                jurisdiction: StatutoryJurisdiction::BrazilSefaz,
                document_id: req.document_id.clone(),
                transmission_id: n_prot.clone(),
                status: format!("authorized:{}", raw.x_motivo),
                fiscal_uuid: raw.ch_nfe.or_else(|| Some(n_prot.clone())),
                protocol_or_ack_code: Some(format!("cStat={};nProt={n_prot}", raw.c_stat)),
                stamped_payload: stamped,
                submitted_at: Utc::now(),
            })
        })
    }
}

// ============================================================================
// 5. India NIC IRP Transport (GST e-Invoice IRN Generation)
// ============================================================================

/// Configuration for [`IndiaNicIrpAdapter`].
#[derive(Debug, Clone)]
pub struct IndiaNicIrpConfig {
    pub base_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub auth_token: String,
    pub seller_gstin: String,
    pub timeout_secs: u64,
}

impl IndiaNicIrpConfig {
    pub fn new(
        base_url: impl Into<String>,
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
        auth_token: impl Into<String>,
        seller_gstin: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            auth_token: auth_token.into(),
            seller_gstin: seller_gstin.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for India NIC IRP (`POST /eicore/dec/v1.03/Invoice`).
#[derive(Debug, Clone)]
pub struct IndiaNicIrpAdapter {
    client: reqwest::Client,
    base_url: String,
    client_id: String,
    client_secret: String,
    auth_token: String,
    seller_gstin: String,
}

impl IndiaNicIrpAdapter {
    pub fn new(config: IndiaNicIrpConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "india_nic_irp")?;
        let client_id =
            require_secret(&config.client_id, "india_nic_irp", "client_id")?.to_string();
        let client_secret =
            require_secret(&config.client_secret, "india_nic_irp", "client_secret")?.to_string();
        let auth_token =
            require_secret(&config.auth_token, "india_nic_irp", "auth_token")?.to_string();
        let seller_gstin = validate_gstin(require_secret(
            &config.seller_gstin,
            "india_nic_irp",
            "seller_gstin",
        )?)?;
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            client_id,
            client_secret,
            auth_token,
            seller_gstin,
        })
    }
}

#[derive(Debug, Deserialize)]
struct NicIrpApiResponse {
    #[serde(rename = "Status")]
    status: i32,
    #[serde(rename = "Data", default)]
    data: Option<NicIrpDataRaw>,
    #[serde(rename = "ErrorDetails", default)]
    error_details: Option<Vec<Value>>,
}

#[derive(Debug, Deserialize)]
struct NicIrpDataRaw {
    #[serde(rename = "Irn")]
    irn: String,
    #[serde(rename = "AckNo")]
    ack_no: Value,
    #[serde(rename = "SignedInvoice", default)]
    signed_invoice: Option<String>,
    #[serde(rename = "Status", default)]
    irn_status: Option<String>,
}

impl StatutoryTransportAdapter for IndiaNicIrpAdapter {
    fn transport_name(&self) -> &'static str {
        "india_nic_irp"
    }

    fn jurisdiction(&self) -> StatutoryJurisdiction {
        StatutoryJurisdiction::IndiaNicIrp
    }

    fn submit_document<'a>(
        &'a self,
        req: &'a StatutorySubmissionRequest,
    ) -> BoxFuture<'a, AdapterResult<StatutoryTransmissionReceipt>> {
        Box::pin(async move {
            require_non_empty_artifact(req, "india_nic_irp")?;
            let invoice_json: Value =
                serde_json::from_slice(&req.artifact.content).map_err(|e| {
                    AdapterError::InvalidInput(format!(
                        "India NIC IRP artifact content must be valid JSON: {e}"
                    ))
                })?;

            let resp = self
                .client
                .post(format!("{}/eicore/dec/v1.03/Invoice", self.base_url))
                .header("client_id", &self.client_id)
                .header("client_secret", &self.client_secret)
                .header("Gstin", &self.seller_gstin)
                .header("AuthToken", &self.auth_token)
                .header("Idempotency-Key", &req.idempotency_key)
                .json(&invoice_json)
                .send()
                .await?;
            let raw: NicIrpApiResponse = ensure_success_json("india_nic_irp", resp).await?;
            if raw.status != 1 {
                return Err(AdapterError::InvalidResponse {
                    provider: "india_nic_irp".to_string(),
                    message: format!(
                        "NIC IRP rejected e-Invoice (Status={}): {:?}",
                        raw.status, raw.error_details
                    ),
                });
            }
            let data = raw.data.ok_or_else(|| AdapterError::InvalidResponse {
                provider: "india_nic_irp".to_string(),
                message: "NIC IRP Status=1 response missing Data payload".to_string(),
            })?;
            let ack_no = match data.ack_no {
                Value::String(s) => s,
                other => other.to_string(),
            };

            Ok(StatutoryTransmissionReceipt {
                transport: "india_nic_irp".to_string(),
                jurisdiction: StatutoryJurisdiction::IndiaNicIrp,
                document_id: req.document_id.clone(),
                transmission_id: ack_no.clone(),
                status: data.irn_status.unwrap_or_else(|| "ACT".to_string()),
                fiscal_uuid: Some(data.irn),
                protocol_or_ack_code: Some(ack_no),
                stamped_payload: data.signed_invoice.map(String::into_bytes),
                submitted_at: Utc::now(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_compliance_global::{compute_cnpj_with_check_digits, make_valid_gstin};
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sample_artifact(format: &str, filename: &str, mime: &str, content: &[u8]) -> ComplianceArtifact {
        ComplianceArtifact {
            format: format.to_string(),
            filename: filename.to_string(),
            mime_type: mime.to_string(),
            content: content.to_vec(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        }
    }

    #[tokio::test]
    async fn all_five_statutory_transports_submit_and_validate_via_wiremock() {
        let server = MockServer::start().await;

        // 1. Peppol AS4
        Mock::given(method("POST"))
            .and(path("/as4/outbound/submit"))
            .and(header("authorization", "Bearer peppol_tok"))
            .and(header("idempotency-key", "idem-peppol-1"))
            .respond_with(ResponseTemplate::new(202).set_body_json(json!({
                "message_id": "as4-msg-de-9901@ap.example",
                "status": "accepted",
                "as4_receipt_id": "rcpt-eu-441"
            })))
            .mount(&server)
            .await;

        // 2. Mexico SAT PAC timbrado + cancellation
        Mock::given(method("POST"))
            .and(path("/v4/cfdi/timbrar"))
            .and(header("authorization", "Bearer pac_key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "uuid": "550E8400-E29B-41D4-A716-446655440000",
                "codigo_estatus": "S - Comprobante timbrado exitosamente",
                "xml_timbrado_base64": B64_STANDARD.encode(b"<cfdi:Comprobante Version=\"4.0\"><tfd:TimbreFiscalDigital/></cfdi:Comprobante>")
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v4/cfdi/cancelar"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "estatus": "cancelado",
                "codigo_estatus": "201",
                "acuse_xml": "<AcuseCancelacion estatus=\"201\"/>"
            })))
            .mount(&server)
            .await;

        // 3. Italy SDI
        Mock::given(method("POST"))
            .and(path("/sdi/v1/fatture"))
            .and(header("authorization", "Bearer sdi_tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "identificativo_sdi": "9876543210",
                "stato": "RC"
            })))
            .mount(&server)
            .await;

        // 4. Brazil SEFAZ
        Mock::given(method("POST"))
            .and(path("/sefaz/v4/nfe/autorizacao"))
            .and(header("authorization", "Bearer sefaz_tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "cStat": "100",
                "xMotivo": "Autorizado o uso da NF-e",
                "nProt": "135260000123456",
                "chNFe": "35260612345678000195550010000000011000000010",
                "nfeProcXmlBase64": B64_STANDARD.encode(b"<nfeProc versao=\"4.00\"/>")
            })))
            .mount(&server)
            .await;

        let valid_cnpj = compute_cnpj_with_check_digits("123456780001").expect("valid cnpj");
        let valid_gstin = make_valid_gstin("29AABCT1332L1Z").expect("valid gstin");

        // 5. India NIC IRP
        Mock::given(method("POST"))
            .and(path("/eicore/dec/v1.03/Invoice"))
            .and(header("gstin", valid_gstin.as_str()))
            .and(header("authtoken", "nic_auth_tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "Status": 1,
                "Data": {
                    "Irn": "a1b2c3d4e5f60718293a4b5c6d7e8f901234567890abcdef1234567890abcdef",
                    "AckNo": "112010054021234",
                    "Status": "ACT",
                    "SignedInvoice": "eyJhbGciOiJSUzI1NiJ9.eyJkYXRhIjoiaW52In0.sig"
                }
            })))
            .mount(&server)
            .await;

        // 1. Peppol AS4
        let peppol = PeppolAs4Adapter::new(PeppolAs4Config::new(server.uri(), "peppol_tok"))
            .expect("peppol");
        let r_peppol = peppol
            .submit_document(&StatutorySubmissionRequest {
                document_id: "INV-DE-01".to_string(),
                artifact: sample_artifact(
                    "xrechnung_3.0_ubl",
                    "INV-DE-01.xml",
                    "application/xml",
                    b"<Invoice/>",
                ),
                sender_id: "0204:991-12345-67".to_string(),
                recipient_id: Some("0204:991-88888-01".to_string()),
                idempotency_key: "idem-peppol-1".to_string(),
                metadata: BTreeMap::new(),
            })
            .await
            .expect("peppol submit");
        assert_eq!(r_peppol.jurisdiction, StatutoryJurisdiction::PeppolEu);
        assert_eq!(r_peppol.protocol_or_ack_code.as_deref(), Some("rcpt-eu-441"));

        // 2. Mexico SAT PAC timbrado + cancellation + motivo 01 guard
        let pac = MexicoSatPacAdapter::new(MexicoSatPacConfig::new(server.uri(), "pac_key"))
            .expect("pac");
        let r_pac = pac
            .submit_document(&StatutorySubmissionRequest {
                document_id: "CFDI-MX-01".to_string(),
                artifact: sample_artifact(
                    "cfdi_4.0",
                    "CFDI-MX-01.xml",
                    "application/xml",
                    b"<cfdi:Comprobante Version=\"4.0\"/>",
                ),
                sender_id: "VTM200101AB1".to_string(),
                recipient_id: Some("XAXX010101000".to_string()),
                idempotency_key: "idem-pac-1".to_string(),
                metadata: BTreeMap::new(),
            })
            .await
            .expect("pac submit");
        assert_eq!(
            r_pac.fiscal_uuid.as_deref(),
            Some("550E8400-E29B-41D4-A716-446655440000")
        );
        assert!(r_pac.stamped_payload.is_some());

        // Motivo 01 without replacement_uuid must fail closed
        assert!(
            pac.cancel_cfdi(&StatutoryCancellationRequest {
                fiscal_uuid: "550E8400-E29B-41D4-A716-446655440000".to_string(),
                issuer_tax_id: "VTM200101AB1".to_string(),
                motivo: "01".to_string(),
                replacement_uuid: None,
                idempotency_key: "idem-cancel-bad".to_string(),
            })
            .await
            .is_err()
        );
        let cancel_ok = pac
            .cancel_cfdi(&StatutoryCancellationRequest {
                fiscal_uuid: "550E8400-E29B-41D4-A716-446655440000".to_string(),
                issuer_tax_id: "VTM200101AB1".to_string(),
                motivo: "02".to_string(),
                replacement_uuid: None,
                idempotency_key: "idem-cancel-ok".to_string(),
            })
            .await
            .expect("pac cancel");
        assert_eq!(cancel_ok.status, "cancelado");

        // 3. Italy SDI
        let sdi = ItalySdiAdapter::new(ItalySdiConfig::new(server.uri(), "sdi_tok")).expect("sdi");
        let r_sdi = sdi
            .submit_document(&StatutorySubmissionRequest {
                document_id: "IT-FPR12-01".to_string(),
                artifact: sample_artifact(
                    "fatturapa_1.2.2",
                    "IT01234567890_00001.xml",
                    "application/xml",
                    b"<p:FatturaElettronica/>",
                ),
                sender_id: "IT01234567890".to_string(),
                recipient_id: Some("M5UXCR1".to_string()),
                idempotency_key: "idem-sdi-1".to_string(),
                metadata: BTreeMap::new(),
            })
            .await
            .expect("sdi submit");
        assert_eq!(r_sdi.transmission_id, "9876543210");
        assert_eq!(r_sdi.status, "RC");

        // 4. Brazil SEFAZ
        let sefaz =
            BrazilSefazAdapter::new(BrazilSefazConfig::new(server.uri(), "sefaz_tok", "SP"))
                .expect("sefaz");
        let r_sefaz = sefaz
            .submit_document(&StatutorySubmissionRequest {
                document_id: "NFE-BR-01".to_string(),
                artifact: sample_artifact(
                    "nfe_4.00",
                    "NFE-BR-01.xml",
                    "application/xml",
                    b"<NFe/>",
                ),
                sender_id: valid_cnpj.clone(),
                recipient_id: None,
                idempotency_key: "idem-sefaz-1".to_string(),
                metadata: BTreeMap::new(),
            })
            .await
            .expect("sefaz submit");
        assert_eq!(r_sefaz.transmission_id, "135260000123456");
        assert!(r_sefaz.stamped_payload.is_some());

        // 5. India NIC IRP
        let nic = IndiaNicIrpAdapter::new(IndiaNicIrpConfig::new(
            server.uri(),
            "nic_cid",
            "nic_csec",
            "nic_auth_tok",
            valid_gstin.clone(),
        ))
        .expect("nic");
        let r_nic = nic
            .submit_document(&StatutorySubmissionRequest {
                document_id: "IN-GST-01".to_string(),
                artifact: sample_artifact(
                    "nic_einvoice_1.1",
                    "IN-GST-01.json",
                    "application/json",
                    br#"{"Version":"1.1","DocDtls":{"No":"INV/26/001"}}"#,
                ),
                sender_id: valid_gstin,
                recipient_id: Some("27AAPFU0939F1ZV".to_string()),
                idempotency_key: "idem-nic-1".to_string(),
                metadata: BTreeMap::new(),
            })
            .await
            .expect("nic submit");
        assert_eq!(r_nic.transmission_id, "112010054021234");
        assert!(r_nic.fiscal_uuid.as_deref().unwrap().len() == 64);
        assert!(r_nic.stamped_payload.is_some());
    }

    #[tokio::test]
    async fn sefaz_and_sdi_fail_closed_on_statutory_rejection_codes() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/sefaz/v4/nfe/autorizacao"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "cStat": "539",
                "xMotivo": "Rejeicao: Duplicidade de NF-e"
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/sdi/v1/fatture"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "identificativo_sdi": "99999",
                "stato": "NS",
                "messaggio": "CodiceDestinatario non valido"
            })))
            .mount(&server)
            .await;

        let valid_cnpj = compute_cnpj_with_check_digits("123456780001").expect("valid cnpj");
        let sefaz =
            BrazilSefazAdapter::new(BrazilSefazConfig::new(server.uri(), "sefaz_tok", "SP"))
                .unwrap();
        let req = StatutorySubmissionRequest {
            document_id: "DOC-ERR".to_string(),
            artifact: sample_artifact("xml", "doc.xml", "application/xml", b"<doc/>"),
            sender_id: valid_cnpj,
            recipient_id: None,
            idempotency_key: "idem-err".to_string(),
            metadata: BTreeMap::new(),
        };
        assert!(matches!(
            sefaz.submit_document(&req).await,
            Err(AdapterError::InvalidResponse { .. })
        ));

        let sdi = ItalySdiAdapter::new(ItalySdiConfig::new(server.uri(), "sdi_tok")).unwrap();
        assert!(matches!(
            sdi.submit_document(&req).await,
            Err(AdapterError::InvalidResponse { .. })
        ));
    }
}
