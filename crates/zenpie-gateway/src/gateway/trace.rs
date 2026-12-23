use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;
use serde_json::{Value, json};
pub(crate) use zenpie_api::{InFlightRequest, RequestPhase};
use zenpie_api::{RequestTrace, TraceHop, TraceToolCall};

pub(crate) const PHASE_THROTTLE_MS: u64 = 150;
const MAX_INFLIGHT_ENTRIES: usize = 4_096;
const MAX_INFLIGHT_AGE_MS: u64 = 15 * 60 * 1000;

struct InFlightEntry {
    seq: u64,
    req: InFlightRequest,
    registered_at: Instant,
    last_emit_ms: u64,
}

struct PhaseUpdate<'a> {
    phase: RequestPhase,
    active_tool: Option<&'a str>,
    ttft_ms: Option<u64>,
    output_tokens_est: Option<u64>,
    now_ms: u64,
}

type PhaseEmitSink = Arc<dyn Fn(Value) + Send + Sync>;
type PhaseEmitPredicate = Arc<dyn Fn() -> bool + Send + Sync>;

struct PhaseSinkBox {
    sink: PhaseEmitSink,
    should_emit: Option<PhaseEmitPredicate>,
}

#[derive(Default)]
pub(crate) struct InFlightRegistry {
    next_seq: AtomicU64,
    entries: Mutex<BTreeMap<String, InFlightEntry>>,
    emit_sink: ArcSwapOption<PhaseSinkBox>,
}

impl std::fmt::Debug for InFlightRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InFlightRegistry")
            .field("active_count", &self.active_count())
            .finish()
    }
}

use super::lock as lock_unpoison;

impl InFlightRegistry {
    #[cfg(test)]
    pub(crate) fn set_emit_sink(&self, sink: PhaseEmitSink) {
        self.emit_sink.store(Some(Arc::new(PhaseSinkBox {
            sink,
            should_emit: None,
        })));
    }

    pub(crate) fn set_emit_sink_when(&self, sink: PhaseEmitSink, should_emit: PhaseEmitPredicate) {
        self.emit_sink.store(Some(Arc::new(PhaseSinkBox {
            sink,
            should_emit: Some(should_emit),
        })));
    }

    fn should_emit(&self) -> bool {
        let Some(entry) = self.emit_sink.load_full() else {
            return false;
        };
        entry.should_emit.as_ref().is_none_or(|pred| pred())
    }

    fn emit(&self, payload: Value) {
        if let Some(entry) = self.emit_sink.load_full() {
            (entry.sink)(payload);
        }
    }

    pub(crate) fn register(self: &Arc<Self>, mut req: InFlightRequest) -> InFlightGuard {
        let now_ms = req.started_at_ms;
        if req.phase_since_ms == 0 {
            req.phase_since_ms = now_ms;
        }
        req.provider = req.provider.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        });
        req.model = req.model.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        });
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let request_id = req.request_id.clone();
        let payload = self
            .should_emit()
            .then(|| build_phase_payload(&req, None, None, now_ms));
        {
            let mut map = lock_unpoison(&self.entries);
            if map.len() >= MAX_INFLIGHT_ENTRIES
                && let Some(oldest_key) = map
                    .iter()
                    .min_by_key(|(_, e)| e.req.started_at_ms)
                    .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
            map.insert(
                request_id.clone(),
                InFlightEntry {
                    seq,
                    req,
                    registered_at: Instant::now(),
                    last_emit_ms: now_ms,
                },
            );
        }
        if let Some(payload) = payload {
            self.emit(payload);
        }
        InFlightGuard {
            registry: Arc::clone(self),
            request_id,
            seq,
            finished: false,
            on_drop_cancel: None,
        }
    }

    fn set_target(
        &self,
        request_id: &str,
        seq: u64,
        provider: Option<&str>,
        model: Option<&str>,
        now_ms: u64,
    ) {
        let provider = provider.map(str::trim).filter(|s| !s.is_empty());
        let model = model.map(str::trim).filter(|s| !s.is_empty());
        let payload = {
            let mut map = lock_unpoison(&self.entries);
            let Some(entry) = map.get_mut(request_id) else {
                return;
            };
            if entry.seq != seq {
                return;
            }
            let mut changed = false;
            if let Some(p) = provider
                && entry.req.provider.as_deref() != Some(p)
            {
                entry.req.provider = Some(p.to_string());
                changed = true;
            }
            if let Some(m) = model
                && entry.req.model.as_deref() != Some(m)
            {
                entry.req.model = Some(m.to_string());
                changed = true;
            }
            if !changed {
                return;
            }
            entry.last_emit_ms = now_ms;
            self.should_emit()
                .then(|| build_phase_payload(&entry.req, None, None, now_ms))
        };
        if let Some(payload) = payload {
            self.emit(payload);
        }
    }

    fn update_phase(&self, request_id: &str, seq: u64, update: PhaseUpdate<'_>) {
        let PhaseUpdate {
            phase,
            active_tool,
            ttft_ms,
            output_tokens_est,
            now_ms,
        } = update;
        let payload = {
            let mut map = lock_unpoison(&self.entries);
            let Some(entry) = map.get_mut(request_id) else {
                return;
            };
            if entry.seq != seq {
                return;
            }

            let phase_changed = entry.req.phase != phase;
            let tool_changed =
                active_tool.is_some() && entry.req.active_tool.as_deref() != active_tool;
            let ttft_first_seen = entry.req.ttft_ms.is_none() && ttft_ms.is_some();

            if phase_changed {
                entry.req.phase = phase;
                entry.req.phase_since_ms = now_ms;
                if phase != RequestPhase::ToolCalling {
                    entry.req.active_tool = None;
                }
            }
            if let Some(tool) = active_tool {
                entry.req.active_tool = Some(tool.to_string());
            }
            if let Some(ttft) = ttft_ms {
                entry.req.ttft_ms.get_or_insert(ttft);
            }
            if let Some(toks) = output_tokens_est {
                entry.req.output_tokens_est = Some(
                    entry
                        .req
                        .output_tokens_est
                        .map_or(toks, |prev| prev.max(toks)),
                );
            }

            let must_emit = phase_changed
                || tool_changed
                || ttft_first_seen
                || phase.is_terminal()
                || now_ms.saturating_sub(entry.last_emit_ms) >= PHASE_THROTTLE_MS;
            if !must_emit {
                return;
            }
            entry.last_emit_ms = now_ms;
            self.should_emit()
                .then(|| build_phase_payload(&entry.req, None, None, now_ms))
        };
        if let Some(payload) = payload {
            self.emit(payload);
        }
    }

    fn finish(
        &self,
        request_id: &str,
        seq: u64,
        ok: bool,
        status: u16,
        total_ms: u64,
        now_ms: u64,
    ) {
        let mut entry = {
            let mut map = lock_unpoison(&self.entries);
            if map.get(request_id).is_none_or(|e| e.seq != seq) {
                return;
            }
            let Some(entry) = map.remove(request_id) else {
                return;
            };
            entry
        };
        if !self.should_emit() {
            return;
        }
        entry.req.phase = if ok {
            RequestPhase::Completed
        } else if status == 499 {
            RequestPhase::Cancelled
        } else {
            RequestPhase::Failed
        };
        entry.req.phase_since_ms = now_ms;
        entry.req.active_tool = None;
        let payload = build_phase_payload(&entry.req, Some(status), Some(total_ms), now_ms);
        self.emit(payload);
    }

    pub(crate) fn snapshot(&self) -> Vec<InFlightRequest> {
        self.snapshot_at(Instant::now(), zenpie_x::now_unix_ms())
    }

    fn snapshot_at(&self, now: Instant, now_ms: u64) -> Vec<InFlightRequest> {
        let max_age = Duration::from_millis(MAX_INFLIGHT_AGE_MS);
        let (list, swept_payloads) = {
            let mut map = lock_unpoison(&self.entries);
            let stale_keys: Vec<String> = map
                .iter()
                .filter(|(_, e)| now.saturating_duration_since(e.registered_at) > max_age)
                .map(|(k, _)| k.clone())
                .collect();
            let emit_swept = self.should_emit();
            let mut swept = Vec::with_capacity(if emit_swept { stale_keys.len() } else { 0 });
            for key in stale_keys {
                if let Some(mut entry) = map.remove(&key)
                    && emit_swept
                {
                    let total_ms = now_ms.saturating_sub(entry.req.started_at_ms);
                    entry.req.phase = RequestPhase::Failed;
                    entry.req.phase_since_ms = now_ms;
                    entry.req.active_tool = None;
                    swept.push(build_phase_payload(
                        &entry.req,
                        Some(504),
                        Some(total_ms),
                        now_ms,
                    ));
                }
            }
            let mut list: Vec<InFlightRequest> = map.values().map(|e| e.req.clone()).collect();
            list.sort_by_key(|r| r.started_at_ms);
            (list, swept)
        };
        for payload in swept_payloads {
            self.emit(payload);
        }
        list
    }

    pub(crate) fn active_count(&self) -> usize {
        lock_unpoison(&self.entries).len()
    }
}

type DropCancelHook = Box<dyn FnOnce(u64, Option<String>, Option<String>) + Send + Sync>;

pub(crate) struct InFlightGuard {
    registry: Arc<InFlightRegistry>,
    request_id: String,
    seq: u64,
    finished: bool,
    on_drop_cancel: Option<DropCancelHook>,
}

impl InFlightGuard {
    #[cfg(test)]
    pub(crate) fn request_id(&self) -> &str {
        &self.request_id
    }

    pub(crate) fn set_on_drop_cancel(
        &mut self,
        cb: impl FnOnce(u64, Option<String>, Option<String>) + Send + Sync + 'static,
    ) {
        self.on_drop_cancel = Some(Box::new(cb));
    }

    pub(crate) fn clear_on_drop_cancel(&mut self) {
        self.on_drop_cancel = None;
    }

    pub(crate) fn set_target(&self, provider: Option<&str>, model: Option<&str>, now_ms: u64) {
        self.registry
            .set_target(&self.request_id, self.seq, provider, model, now_ms);
    }

    pub(crate) fn update_phase(
        &self,
        phase: RequestPhase,
        active_tool: Option<&str>,
        ttft_ms: Option<u64>,
        output_tokens_est: Option<u64>,
        now_ms: u64,
    ) {
        self.registry.update_phase(
            &self.request_id,
            self.seq,
            PhaseUpdate {
                phase,
                active_tool,
                ttft_ms,
                output_tokens_est,
                now_ms,
            },
        );
    }

    pub(crate) fn complete(mut self, ok: bool, status: u16, total_ms: u64, now_ms: u64) {
        self.finished = true;
        self.on_drop_cancel = None;
        self.registry
            .finish(&self.request_id, self.seq, ok, status, total_ms, now_ms);
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if !self.finished {
            let now_ms = zenpie_x::now_unix_ms();
            let (total_ms, provider, model) = lock_unpoison(&self.registry.entries)
                .get(&self.request_id)
                .filter(|e| e.seq == self.seq)
                .map_or((0, None, None), |e| {
                    (
                        now_ms.saturating_sub(e.req.started_at_ms),
                        e.req.provider.clone(),
                        e.req.model.clone(),
                    )
                });
            self.registry
                .finish(&self.request_id, self.seq, false, 499, total_ms, now_ms);
            if let Some(cb) = self.on_drop_cancel.take() {
                cb(total_ms, provider, model);
            }
        }
    }
}

pub(crate) fn build_phase_payload(
    req: &InFlightRequest,
    status: Option<u16>,
    total_ms: Option<u64>,
    ts_ms: u64,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("request_id".into(), Value::String(req.request_id.clone()));
    obj.insert("instance_id".into(), Value::String(req.instance_id.clone()));
    obj.insert("kind".into(), Value::String(req.kind.clone()));
    obj.insert("phase".into(), Value::String(req.phase.as_str().into()));
    obj.insert("started_at_ms".into(), json!(req.started_at_ms));
    obj.insert("phase_since_ms".into(), json!(req.phase_since_ms));
    obj.insert("ts_ms".into(), json!(ts_ms));
    if let Some(a) = &req.agent {
        obj.insert("agent".into(), Value::String(a.clone()));
    }
    if let Some(p) = &req.provider {
        obj.insert("provider".into(), Value::String(p.clone()));
    }
    if let Some(m) = &req.model {
        obj.insert("model".into(), Value::String(m.clone()));
    }
    if let Some(proto) = &req.protocol {
        obj.insert("protocol".into(), Value::String(proto.clone()));
    }
    if let Some(ttft) = req.ttft_ms {
        obj.insert("ttft_ms".into(), json!(ttft));
    }
    if let Some(tool) = &req.active_tool {
        obj.insert("active_tool".into(), Value::String(tool.clone()));
    }
    if let Some(toks) = req.output_tokens_est {
        obj.insert("output_tokens_est".into(), json!(toks));
    }
    if let Some(code) = status {
        obj.insert("status".into(), json!(code));
    }
    if let Some(ms) = total_ms {
        obj.insert("total_ms".into(), json!(ms));
    }
    Value::Object(obj)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TraceTelemetry {
    pub(crate) total_ms: Option<u64>,
    pub(crate) ttft_ms: Option<u64>,
    pub(crate) first_text_ms: Option<u64>,
    pub(crate) generation_ms: Option<u64>,
    pub(crate) input_tokens: Option<u64>,
    pub(crate) output_tokens: Option<u64>,
    pub(crate) cache_read_tokens: Option<u64>,
    pub(crate) cache_write_tokens: Option<u64>,
    pub(crate) cache_write_1h_tokens: Option<u64>,
    pub(crate) reported_cost_usd: Option<f64>,
    pub(crate) served_model: Option<String>,
    pub(crate) reasoning_tokens: Option<u64>,
    pub(crate) reasoning_observed: bool,
    pub(crate) stop_reason: Option<String>,
    pub(crate) web_search_requests: Option<u32>,
    pub(crate) web_search_mode: Option<String>,
    pub(crate) tool_calls: Vec<TraceToolCall>,
}

#[derive(Debug)]
pub(crate) struct TraceBuilder {
    pub(crate) trace: RequestTrace,
    started: Instant,
}

impl TraceBuilder {
    pub(crate) fn new(instance_id: &str, kind: &str) -> Self {
        Self::new_at(instance_id, kind, zenpie_x::now_unix_ms())
    }

    pub(crate) fn new_at(instance_id: &str, kind: &str, started_at_ms: u64) -> Self {
        Self {
            trace: RequestTrace {
                request_id: String::new(),
                instance_id: instance_id.to_string(),
                started_at_ms,
                kind: kind.to_string(),
                ..RequestTrace::default()
            },
            started: Instant::now(),
        }
    }

    pub(crate) fn hop(&mut self, hop: TraceHop) {
        self.trace.hops.push(hop);
    }

    pub(crate) fn finish(mut self, status: u16, request_id: Option<&str>) -> RequestTrace {
        self.trace.status = status;
        self.trace.total_ms = self
            .trace
            .total_ms
            .max(self.started.elapsed().as_millis() as u64);
        if self.trace.request_id.is_empty()
            && let Some(id) = request_id
        {
            self.trace.request_id = id.to_string();
        }
        self.trace
    }
}

pub(crate) fn apply_telemetry_to_trace(trace: &mut RequestTrace, tel: TraceTelemetry) {
    if let Some(ms) = tel.total_ms {
        trace.total_ms = trace.total_ms.max(ms);
    }
    if let Some(ttft) = tel.ttft_ms {
        trace.ttft_ms = Some(ttft);
    }
    if let Some(v) = tel.input_tokens {
        trace.input_tokens = Some(v);
    }
    if let Some(v) = tel.output_tokens {
        trace.output_tokens = Some(v);
    }
    if let Some(v) = tel.cache_read_tokens {
        trace.cache_read_tokens = Some(v);
    }
    if let Some(v) = tel.cache_write_tokens {
        trace.cache_write_tokens = Some(v);
    }
    if let Some(m) = tel.served_model {
        trace.served_model = Some(m);
    }
    if let Some(v) = tel.reasoning_tokens {
        trace.reasoning_tokens = Some(v);
    }
    if tel.reasoning_observed {
        trace.reasoning_observed = true;
    }
    if let Some(sr) = tel.stop_reason {
        trace.stop_reason = Some(sr);
    }
    if let Some(ws) = tel.web_search_requests
        && ws > 0
    {
        trace.web_search_requests = Some(trace.web_search_requests.map_or(ws, |prev| prev.max(ws)));
    }
    if let Some(mode) = tel.web_search_mode {
        trace.web_search_mode = Some(mode);
    }
    if !tel.tool_calls.is_empty() {
        trace.tool_calls = tel.tool_calls;
    }
}

pub(crate) fn hop(target: &str, outcome: &str) -> TraceHop {
    TraceHop {
        target: target.to_string(),
        plugin: None,
        provider: None,
        peer_id: None,
        model: None,
        status: None,
        latency_ms: 0,
        outcome: outcome.to_string(),
        detail: None,
        upstream_protocol: None,
        translated: false,
        translation_warnings: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_req(id: &str, started_at_ms: u64) -> InFlightRequest {
        InFlightRequest {
            request_id: id.into(),
            instance_id: "inst_local".into(),
            kind: "inference".into(),
            agent: Some("claude-code".into()),
            provider: None,
            model: Some("claude-sonnet-4".into()),
            protocol: Some("anthropic".into()),
            phase: RequestPhase::Routing,
            started_at_ms,
            phase_since_ms: started_at_ms,
            ttft_ms: None,
            active_tool: None,
            output_tokens_est: None,
        }
    }

    #[test]
    fn phase_transitions_bypass_throttle_and_same_phase_throttles_150ms() {
        let reg = Arc::new(InFlightRegistry::default());
        let emitted = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink_buf = Arc::clone(&emitted);
        reg.set_emit_sink(Arc::new(move |val| {
            lock_unpoison(&sink_buf).push(val);
        }));

        let guard = reg.register(sample_req("req_1", 1_000));
        assert_eq!(reg.active_count(), 1);
        assert_eq!(lock_unpoison(&emitted).len(), 1);
        assert_eq!(lock_unpoison(&emitted)[0]["phase"], "routing");

        guard.set_target(Some("anthropic-main"), Some("claude-sonnet-4-6"), 1_020);
        assert_eq!(lock_unpoison(&emitted).len(), 2);
        assert_eq!(lock_unpoison(&emitted)[1]["provider"], "anthropic-main");

        guard.update_phase(RequestPhase::Thinking, None, Some(220), Some(12), 1_050);
        assert_eq!(lock_unpoison(&emitted).len(), 3);
        assert_eq!(lock_unpoison(&emitted)[2]["phase"], "thinking");
        assert_eq!(lock_unpoison(&emitted)[2]["ttft_ms"], 220);

        guard.update_phase(RequestPhase::Thinking, None, None, Some(24), 1_100);
        assert_eq!(lock_unpoison(&emitted).len(), 3);

        guard.update_phase(RequestPhase::Thinking, None, None, Some(64), 1_210);
        assert_eq!(lock_unpoison(&emitted).len(), 4);
        assert_eq!(lock_unpoison(&emitted)[3]["output_tokens_est"], 64);

        guard.update_phase(RequestPhase::ToolCalling, Some("Read"), None, None, 1_230);
        assert_eq!(lock_unpoison(&emitted).len(), 5);
        assert_eq!(lock_unpoison(&emitted)[4]["active_tool"], "Read");

        guard.update_phase(RequestPhase::ToolCalling, Some("Bash"), None, None, 1_240);
        assert_eq!(lock_unpoison(&emitted).len(), 6);
        assert_eq!(lock_unpoison(&emitted)[5]["active_tool"], "Bash");

        guard.complete(true, 200, 1_500, 2_500);
        assert_eq!(reg.active_count(), 0);
        assert_eq!(lock_unpoison(&emitted).len(), 7);
        assert_eq!(lock_unpoison(&emitted)[6]["phase"], "completed");
        assert_eq!(lock_unpoison(&emitted)[6]["status"], 200);
        assert_eq!(lock_unpoison(&emitted)[6]["total_ms"], 1_500);
    }

    #[test]
    fn raii_drop_guard_auto_cleans_and_emits_499_failed() {
        let reg = Arc::new(InFlightRegistry::default());
        let emitted = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink_buf = Arc::clone(&emitted);
        reg.set_emit_sink(Arc::new(move |val| {
            lock_unpoison(&sink_buf).push(val);
        }));

        {
            let guard = reg.register(sample_req("req_abort", 5_000));
            assert_eq!(guard.request_id(), "req_abort");
            assert_eq!(reg.snapshot().len(), 1);
        }

        assert_eq!(reg.active_count(), 0);
        let events = lock_unpoison(&emitted);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1]["request_id"], "req_abort");
        assert_eq!(events[1]["phase"], "cancelled");
        assert_eq!(events[1]["status"], 499);
    }

    #[test]
    fn set_target_trims_and_ignores_blank_values() {
        let reg = Arc::new(InFlightRegistry::default());
        let emitted = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink_buf = Arc::clone(&emitted);
        reg.set_emit_sink(Arc::new(move |val| {
            lock_unpoison(&sink_buf).push(val);
        }));

        let guard = reg.register(sample_req("req_trim", 1_000));
        guard.set_target(Some("   "), Some(""), 1_010);
        assert_eq!(lock_unpoison(&emitted).len(), 1);
        assert_eq!(reg.snapshot()[0].provider, None);

        guard.set_target(Some("  provider-a  "), Some("  model-x  "), 1_020);
        assert_eq!(lock_unpoison(&emitted).len(), 2);
        let snap = reg.snapshot();
        assert_eq!(snap[0].provider.as_deref(), Some("provider-a"));
        assert_eq!(snap[0].model.as_deref(), Some("model-x"));

        guard.set_target(Some(""), Some("  "), 1_030);
        assert_eq!(lock_unpoison(&emitted).len(), 2);
        assert_eq!(reg.snapshot()[0].provider.as_deref(), Some("provider-a"));
        guard.complete(true, 200, 100, 1_100);
    }

    #[test]
    fn duplicate_request_id_seq_guard_prevents_old_drop_clobbering_newer_flight() {
        let reg = Arc::new(InFlightRegistry::default());
        let emitted = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink_buf = Arc::clone(&emitted);
        reg.set_emit_sink(Arc::new(move |val| {
            lock_unpoison(&sink_buf).push(val);
        }));

        let old_guard = reg.register(sample_req("dup_req", 1_000));
        let new_guard = reg.register(sample_req("dup_req", 2_000));
        new_guard.set_target(Some("provider-new"), Some("model-new"), 2_010);

        old_guard.set_target(Some("provider-old"), Some("model-old"), 2_020);
        old_guard.update_phase(RequestPhase::Answering, None, Some(50), None, 2_030);
        drop(old_guard);

        assert_eq!(reg.active_count(), 1);
        let snap = reg.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].provider.as_deref(), Some("provider-new"));
        assert_eq!(snap[0].model.as_deref(), Some("model-new"));
        assert_eq!(snap[0].phase, RequestPhase::Routing);

        new_guard.complete(true, 200, 300, 2_300);
        assert_eq!(reg.active_count(), 0);
    }

    #[test]
    fn snapshot_sweeps_stale_entries_and_emits_terminal_failed() {
        let reg = Arc::new(InFlightRegistry::default());
        let emitted = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sink_buf = Arc::clone(&emitted);
        reg.set_emit_sink(Arc::new(move |val| {
            lock_unpoison(&sink_buf).push(val);
        }));

        let _stale_guard = reg.register(sample_req("req_stale", 10_000));
        assert_eq!(reg.active_count(), 1);

        let future_instant = Instant::now() + Duration::from_millis(MAX_INFLIGHT_AGE_MS + 1);
        let live = reg.snapshot_at(future_instant, 10_000 + MAX_INFLIGHT_AGE_MS + 1);
        assert!(live.is_empty());
        assert_eq!(reg.active_count(), 0);

        let events = lock_unpoison(&emitted);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1]["request_id"], "req_stale");
        assert_eq!(events[1]["phase"], "failed");
        assert_eq!(events[1]["status"], 504);
    }
}
