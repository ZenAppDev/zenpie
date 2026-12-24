use serde_json::{Value, json};
use zenpie_api::{
    BudgetStatusDto, FlowMetricsDto, InFlightRequest, TraceDetailDto, TracePreviewDto,
    UsageStatusDto, UsageSummaryDto, UsageSummaryQuery, UsageTracesQuery, paths,
};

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
        usage_status => paths::USAGE_STATUS => UsageStatusDto,
    );

    rest_action!(
        usage_clear => paths::USAGE_CLEAR => Value,
    );

    pub async fn usage_summary(&self, range: &str) -> Result<UsageSummaryDto, ClientError> {
        let range = range.trim();
        self.usage_summary_query(&UsageSummaryQuery {
            range: (!range.is_empty()).then(|| range.to_string()),
            ..UsageSummaryQuery::default()
        })
        .await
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

    pub async fn usage_flow_metrics(
        &self,
        window_secs: u64,
    ) -> Result<FlowMetricsDto, ClientError> {
        self.get(&format!(
            "{}?window_secs={}",
            paths::USAGE_FLOW_METRICS,
            window_secs.clamp(10, 3600)
        ))
        .await
    }
}
