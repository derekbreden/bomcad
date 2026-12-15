use std::sync::Arc;

use axum::http::Method;
use bomcad_wire::{TenantDbODataProvider, dispatch_live_odata};
use serde::Deserialize;

use crate::caller::TenantContext;
use crate::envelope::{ApiError, PathParams, RawBody, RawQuery, RawReply};

#[derive(Debug, Deserialize)]
pub struct ODataRestPath {
    pub rest: String,
}

fn build_provider(ctx: &TenantContext) -> Result<TenantDbODataProvider, ApiError> {
    let mut provider = TenantDbODataProvider::new(Arc::clone(&ctx.db))
        .map_err(|e| ApiError::internal(format!("initializing tenant OData provider: {e}")))?
        .with_actor(ctx.actor().id.clone(), "bomcad-odata");
    if ctx.actor().allowed_companies.len() == 1 {
        provider = provider.with_company(ctx.actor().allowed_companies[0].clone());
    }
    if ctx.actor().allowed_plants.len() == 1 {
        provider = provider.with_default_plant(ctx.actor().allowed_plants[0].clone());
    }
    Ok(provider)
}

pub async fn get_odata(
    ctx: TenantContext,
    PathParams(path): PathParams<ODataRestPath>,
    RawQuery(query): RawQuery,
) -> Result<RawReply, ApiError> {
    let provider = build_provider(&ctx)?;
    let root = format!("/api/tenants/{}/odata", ctx.tenant());
    let resp = dispatch_live_odata(&provider, &Method::GET, &root, &path.rest, &query, &[]).await;
    Ok(RawReply(resp))
}

pub async fn post_odata(
    ctx: TenantContext,
    PathParams(path): PathParams<ODataRestPath>,
    RawQuery(query): RawQuery,
    body: RawBody,
) -> Result<RawReply, ApiError> {
    let provider = build_provider(&ctx)?;
    let root = format!("/api/tenants/{}/odata", ctx.tenant());
    let resp = dispatch_live_odata(&provider, &Method::POST, &root, &path.rest, &query, &body.bytes).await;
    Ok(RawReply(resp))
}
