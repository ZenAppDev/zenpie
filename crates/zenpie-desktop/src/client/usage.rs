//! 实时在途请求（`/api/v1/requests/inflight`）与插件化用量/上下文分析（`/api/v1/usage/*`）客户端方法。

use serde_json::{Value, json};
use zenpie_api::{
    FlowMetricsDto, InFlightRequest, TraceDetailDto, TracePreviewDto, UsageStatusDto,
    UsageSummaryDto, paths,
};

use super::{AdminClient, ClientError};

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

impl AdminClient {
    /// 获取当前瞬态在途请求快照（供实时流转图与托盘冷启动水合）。
    pub async fn inflight_requests(&self) -> Result<Vec<InFlightRequest>, ClientError> {
        self.get(paths::REQUESTS_INFLIGHT).await
    }

    /// 查询活跃 `usage-recorder` 插件状态与脱敏提示词预览开关。
    pub async fn usage_status(&self) -> Result<UsageStatusDto, ClientError> {
        self.get(paths::USAGE_STATUS).await
    }

    /// 按时间范围（`today` / `24h` / `7d` / `30d` / `all`）获取汇总用量与分桶统计。
    pub async fn usage_summary(&self, range: &str) -> Result<UsageSummaryDto, ClientError> {
        let q = encode_query_component(range.trim());
        self.get(&format!("{}?range={q}", paths::USAGE_SUMMARY))
            .await
    }

    /// 获取单条请求追踪的完整详情（含 8 分区 `context_breakdown` 明细）。
    pub async fn usage_trace_detail(
        &self,
        request_id: &str,
    ) -> Result<TraceDetailDto, ClientError> {
        let id = encode_query_component(request_id.trim());
        self.get(&format!("{}/{id}", paths::USAGE_TRACES)).await
    }

    /// 按需读取单条请求的脱敏提示词预览片段（仅内存易失缓存，支持按 `kind` / `item` 过滤）。
    pub async fn usage_trace_preview(
        &self,
        request_id: &str,
        kind: Option<&str>,
        item_name: Option<&str>,
    ) -> Result<TracePreviewDto, ClientError> {
        let id = encode_query_component(request_id.trim());
        let mut params = Vec::new();
        if let Some(k) = kind.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(format!("kind={}", encode_query_component(k)));
        }
        if let Some(it) = item_name.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(format!("item={}", encode_query_component(it)));
        }
        let path = if params.is_empty() {
            format!("{}/{id}/preview", paths::USAGE_TRACES)
        } else {
            format!("{}/{id}/preview?{}", paths::USAGE_TRACES, params.join("&"))
        };
        self.get(&path).await
    }

    /// 获取实时流转图近期窗口吞吐、P50 TTFT 与各节点今日累计指标。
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

    /// 清空活跃用量插件中的历史统计与追踪记录。
    pub async fn usage_clear(&self) -> Result<Value, ClientError> {
        self.post(paths::USAGE_CLEAR, &json!({})).await
    }
}
