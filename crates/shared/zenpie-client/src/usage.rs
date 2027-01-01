use zenpie_api::{
    BudgetStatusDto, InFlightRequest, TraceDetailDto, TracePreviewDto, UsageSummaryDto,
    UsageSummaryQuery, UsageTracesQuery, paths,
};
use zenpie_x::json::{Value, json};

use super::{AdminClient, ClientError, encode_query, push_opt_param, query_path};

macro_rules! push_str_fields {
    ($params:expr, $q:expr, $($f:ident),* $(,)?) => {
        $(push_opt_param(&mut $params, stringify!($f), $q.$f.as_deref());)*
    };
}

macro_rules! push_disp_fields {
    ($params:expr, $q:expr, $($f:ident),* $(,)?) => {
        $(if let Some(v) = $q.$f { $params.push(format!("{}={v}", stringify!($f))); })*
    };
}

impl AdminClient {
    rest_get!(
        inflight_requests => paths::REQUESTS_INFLIGHT => Vec<InFlightRequest>,
    );

    pub async fn usage_clear(&self) -> Result<Value, ClientError> {
        validate_usage_clear(self.post(paths::USAGE_CLEAR, &json!({})).await?)
    }

    pub async fn usage_summary_query(
        &self,
        query: &UsageSummaryQuery,
    ) -> Result<UsageSummaryDto, ClientError> {
        let mut params = Vec::new();
        push_disp_fields!(params, query, tz_offset_mins);
        push_str_fields!(
            params,
            query,
            range,
            purpose,
            purpose_tag,
            billing_mode,
            agent,
            provider,
            model,
            route,
            key_id,
            session_id
        );
        self.get(&query_path(paths::USAGE_SUMMARY, params)).await
    }

    pub async fn usage_traces_query(&self, query: &UsageTracesQuery) -> Result<Value, ClientError> {
        let mut params = Vec::new();
        push_disp_fields!(params, query, limit, offset, tz_offset_mins);
        push_str_fields!(
            params,
            query,
            request_id,
            kind,
            purpose,
            purpose_tag,
            billing_mode,
            agent,
            provider,
            model,
            route,
            key_id,
            session_id,
            status_class,
            status,
            search,
            range
        );
        self.get(&query_path(paths::USAGE_TRACES, params)).await
    }

    pub async fn usage_budget(
        &self,
        tz_offset_mins: Option<i32>,
    ) -> Result<BudgetStatusDto, ClientError> {
        let path = match tz_offset_mins {
            Some(tz) => format!("{}?tz_offset_mins={tz}", paths::USAGE_BUDGET),
            None => paths::USAGE_BUDGET.to_string(),
        };
        self.get(&path).await
    }

    pub async fn usage_trace_detail(
        &self,
        request_id: &str,
    ) -> Result<TraceDetailDto, ClientError> {
        self.get(&format!(
            "{}/{}",
            paths::USAGE_TRACES,
            encode_query(request_id.trim())
        ))
        .await
    }

    pub async fn usage_trace_preview(
        &self,
        request_id: &str,
        kind: Option<&str>,
        item_name: Option<&str>,
    ) -> Result<TracePreviewDto, ClientError> {
        let mut params = Vec::new();
        push_opt_param(&mut params, "kind", kind);
        push_opt_param(&mut params, "item_name", item_name);
        self.get(&query_path(
            &format!(
                "{}/{}/preview",
                paths::USAGE_TRACES,
                encode_query(request_id.trim())
            ),
            params,
        ))
        .await
    }
}

// Plugin failures are also returned in successful RPC envelopes.
fn validate_usage_clear(result: Value) -> Result<Value, ClientError> {
    if result["ok"] == true && result["available"] != false {
        return Ok(result);
    }
    let reason = result["reason"].as_str().unwrap_or("usage_clear_failed");
    Err(ClientError::Api {
        status: 200,
        code: reason.to_owned(),
        message: result["message"].as_str().unwrap_or(reason).to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_clear_requires_explicit_confirmation_from_the_plugin() {
        assert!(validate_usage_clear(json!({"available":true,"ok":true})).is_ok());
        for reply in [
            json!({"available":false,"ok":true}),
            json!({"available":false,"reason":"usage_plugin_required"}),
            json!({"ok":false,"message":"failed"}),
            json!({}),
        ] {
            assert!(validate_usage_clear(reply).is_err());
        }
    }
}
