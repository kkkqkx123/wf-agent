//! Screen-only title generation reading face.

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

#[derive(Debug, Clone)]
pub struct TitleParams {
    pub session_id: String,
    pub profile_id: String,
}

pub async fn title(ctx: &ApiContext, params: TitleParams) -> ApiResult<Option<String>> {
    title_with_cancel(ctx, params, None).await
}

pub async fn title_with_cancel(
    ctx: &ApiContext,
    params: TitleParams,
    cancel: Option<tokio_util::sync::CancellationToken>,
) -> ApiResult<Option<String>> {
    let session_id = params.session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(ApiError::Validation(
            "title requires a session id".to_string(),
        ));
    }
    let profile_id = params.profile_id.trim().to_string();
    if profile_id.is_empty() {
        return Err(ApiError::Validation(
            "title requires a profile id".to_string(),
        ));
    }
    let history = match crate::conversation::query::tree_projected_history(ctx, &session_id).await {
        Ok(Some(tree_history)) => tree_history,
        Ok(None) => {
            match crate::agent::agent_message::conversation_history(ctx, &session_id, None).await {
                Ok(history) => history,
                Err(error) => {
                    tracing::debug!(
                        target: "wf_api",
                        session_id = %session_id,
                        error = %error,
                        "title history read failed; returning no title"
                    );
                    return Ok(None);
                }
            }
        }
        Err(error) => {
            tracing::debug!(
                target: "wf_api",
                session_id = %session_id,
                error = %error,
                "title tree history read failed; returning no title"
            );
            return Ok(None);
        }
    };
    // Gate before the side call: a denial means "do not generate", which the
    // caller already renders as "no title".
    let data = wf_chat::generation_data(&session_id, &profile_id, history.len());
    let denial = ctx
        .chat_host()
        .fire_hook(
            &session_id,
            wf_types::hook::BEFORE_TITLE_GENERATION,
            data,
            &cancel.clone().unwrap_or_default(),
        )
        .await;
    if wf_chat::gate_denial(&denial).is_some() {
        return Ok(None);
    }
    Ok(
        wf_execution_shared::title::request_title(&ctx.llm_gateway, &profile_id, &history, cancel)
            .await,
    )
}
