use serde_json::{Value, json};
use zenpie_api::{
    BudgetStatusDto, FlowMetricsDto, InFlightRequest, TraceDetailDto, TracePreviewDto,
    UsageStatusDto, UsageSummaryDto, UsageSummaryQuery, UsageTracesQuery, paths,
};

use super::{AdminClient, ClientError, encode_query};

fn push_opt_param(params: &mut Vec<String>, key: &str, value: Option<&str>) {
    if let Some(v) = value.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(format!("{key}={}", encode_query(v)));
    }
}

impl AdminClient {
    pub async fn inflight_requests(&self) -> Result<Vec<InFlightRequest>, ClientError> {
        self.get(paths::REQUESTS_INFLIGHT).await
    }

    pub async fn usage_status(&self) -> Result<UsageStatusDto, ClientError> {
        self.get(paths::USAGE_STATUS).await
    }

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
        push_opt_param(&mut params, "range", query.range.as_deref());
        if let Some(tz) = query.tz_offset_mins {
            params.push(format!("tz_offset_mins={tz}"));
        }
        push_opt_param(&mut params, "purpose", query.purpose.as_deref());
        push_opt_param(&mut params, "purpose_tag", query.purpose_tag.as_deref());
        push_opt_param(&mut params, "billing_mode", query.billing_mode.as_deref());
        push_opt_param(&mut params, "agent", query.agent.as_deref());
        push_opt_param(&mut params, "provider", query.provider.as_deref());
        push_opt_param(&mut params, "model", query.model.as_deref());
        push_opt_param(&mut params, "route", query.route.as_deref());
        push_opt_param(&mut params, "key_id", query.key_id.as_deref());
        push_opt_param(&mut params, "session_id", query.session_id.as_deref());
        let path = if params.is_empty() {
            paths::USAGE_SUMMARY.to_string()
        } else {
            format!("{}?{}", paths::USAGE_SUMMARY, params.join("&"))
        };
        self.get(&path).await
    }

    pub async fn usage_traces_query(&self, query: &UsageTracesQuery) -> Result<Value, ClientError> {
        let mut params = Vec::new();
        push_opt_param(&mut params, "request_id", query.request_id.as_deref());
        if let Some(limit) = query.limit {
            params.push(format!("limit={limit}"));
        }
        if let Some(offset) = query.offset {
            params.push(format!("offset={offset}"));
        }
        push_opt_param(&mut params, "kind", query.kind.as_deref());
        push_opt_param(&mut params, "purpose", query.purpose.as_deref());
        push_opt_param(&mut params, "purpose_tag", query.purpose_tag.as_deref());
        push_opt_param(&mut params, "billing_mode", query.billing_mode.as_deref());
        push_opt_param(&mut params, "agent", query.agent.as_deref());
        push_opt_param(&mut params, "provider", query.provider.as_deref());
        push_opt_param(&mut params, "model", query.model.as_deref());
        push_opt_param(&mut params, "route", query.route.as_deref());
        push_opt_param(&mut params, "key_id", query.key_id.as_deref());
        push_opt_param(&mut params, "session_id", query.session_id.as_deref());
        push_opt_param(&mut params, "status_class", query.status_class.as_deref());
        push_opt_param(&mut params, "status", query.status.as_deref());
        push_opt_param(&mut params, "search", query.search.as_deref());
        push_opt_param(&mut params, "range", query.range.as_deref());
        if let Some(tz) = query.tz_offset_mins {
            params.push(format!("tz_offset_mins={tz}"));
        }
        let path = if params.is_empty() {
            paths::USAGE_TRACES.to_string()
        } else {
            format!("{}?{}", paths::USAGE_TRACES, params.join("&"))
        };
        self.get(&path).await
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
        let id = encode_query(request_id.trim());
        self.get(&format!("{}/{id}", paths::USAGE_TRACES)).await
    }

    pub async fn usage_trace_preview(
        &self,
        request_id: &str,
        kind: Option<&str>,
        item_name: Option<&str>,
    ) -> Result<TracePreviewDto, ClientError> {
        let id = encode_query(request_id.trim());
        let mut params = Vec::new();
        push_opt_param(&mut params, "kind", kind);
        push_opt_param(&mut params, "item_name", item_name);
        let path = if params.is_empty() {
            format!("{}/{id}/preview", paths::USAGE_TRACES)
        } else {
            format!("{}/{id}/preview?{}", paths::USAGE_TRACES, params.join("&"))
        };
        self.get(&path).await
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

    pub async fn usage_clear(&self) -> Result<Value, ClientError> {
        self.post(paths::USAGE_CLEAR, &json!({})).await
    }
}
