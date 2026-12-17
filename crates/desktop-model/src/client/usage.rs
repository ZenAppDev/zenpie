

use serde_json::{Value, json};
use zenpie_api::{
    FlowMetricsDto, InFlightRequest, TraceDetailDto, TracePreviewDto, UsageStatusDto,
    UsageSummaryDto, paths,
};

use super::{AdminClient, ClientError, encode_query};

impl AdminClient {
    
    pub async fn inflight_requests(&self) -> Result<Vec<InFlightRequest>, ClientError> {
        self.get(paths::REQUESTS_INFLIGHT).await
    }

    
    pub async fn usage_status(&self) -> Result<UsageStatusDto, ClientError> {
        self.get(paths::USAGE_STATUS).await
    }

    
    pub async fn usage_summary(&self, range: &str) -> Result<UsageSummaryDto, ClientError> {
        let q = encode_query(range.trim());
        self.get(&format!("{}?range={q}", paths::USAGE_SUMMARY))
            .await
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
        if let Some(k) = kind.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(format!("kind={}", encode_query(k)));
        }
        if let Some(it) = item_name.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(format!("item={}", encode_query(it)));
        }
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
