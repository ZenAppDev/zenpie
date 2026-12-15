//! 异步只读观察者执行总线、熔断保护与排空 flush 实现。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use zenpie_api::{ObserverCircuitState, ObserverFlushResult};
use zenpie_core::config::{MAX_OBSERVER_QUEUE_CAPACITY, ObserverConfigRecord};
use zenpie_host::Slot;
use zenpie_host::wasm::unwrap_result;
use zenpie_x::now_unix_ms;

use super::{OBSERVER_DRAIN_BUDGET, PipelineManager, Shared, lock, redact_value_in_place};

/// 观察者熔断器连续失败阈值（10-middleware-and-observer.md）。
const CIRCUIT_FAILURE_THRESHOLD: u32 = 5;
/// 观察者熔断器冷却时长（30 秒，10-middleware-and-observer.md）。
const CIRCUIT_COOLDOWN_MS: u64 = 30_000;
/// 队列满丢弃告警 SSE 限流间隔（毫秒）。
const DROP_ALERT_INTERVAL_MS: u64 = 2_000;

#[derive(Debug, Default)]
pub(super) struct ObserverMetrics {
    pub(super) queued: AtomicUsize,
    pub(super) delivered_events: AtomicU64,
    pub(super) dropped_events: AtomicU64,
    pub(super) error_count: AtomicU64,
    pub(super) consecutive_failures: AtomicU32,
    pub(super) circuit_open_until_ms: AtomicU64,
    pub(super) half_open_probe_in_flight: AtomicBool,
    pub(super) circuit_open_drops: AtomicU64,
    pub(super) last_error: Mutex<Option<String>>,
    pub(super) last_flushed_ms: AtomicU64,
    pub(super) last_drop_alert_ms: AtomicU64,
}

impl ObserverMetrics {
    pub(super) fn circuit_state(&self, now: u64) -> ObserverCircuitState {
        let until = self.circuit_open_until_ms.load(Ordering::Acquire);
        if until == 0 {
            ObserverCircuitState::Closed
        } else if now < until {
            ObserverCircuitState::Open
        } else {
            ObserverCircuitState::HalfOpen
        }
    }
}

/// 经宿主强制脱敏并一次性预序列化、所有活跃观察者共享的只读事件载荷。
#[derive(Debug)]
struct ObserverEvent {
    wire_args: Arc<[u8]>,
}

/// 热路径扇出目标（每次 `reconcile` 原子刷新）。
#[derive(Clone)]
pub(super) struct ObserverTarget {
    plugin_id: String,
    events: BTreeSet<String>,
    tx: mpsc::Sender<Arc<ObserverEvent>>,
    metrics: Arc<ObserverMetrics>,
}

/// 单个观察者后台工作任务的控制句柄。
pub(super) struct ObserverWorker {
    config: ObserverConfigRecord,
    tx: Option<mpsc::Sender<Arc<ObserverEvent>>>,
    flush_tx: mpsc::UnboundedSender<oneshot::Sender<ObserverFlushResult>>,
    handle: JoinHandle<()>,
    metrics: Arc<ObserverMetrics>,
}

impl PipelineManager {
    /// 对账观察者工作协程：插件启停 / 配置变更 / 重载时增量启停并优雅排空旧 worker。
    pub(crate) async fn reconcile_observers(&self, shared: &Arc<Shared>) {
        let cfg = shared.config();
        let active_set: BTreeSet<String> = shared
            .loader
            .loaded_for_slot(Slot::Observer)
            .into_iter()
            .collect();

        let desired: BTreeMap<String, ObserverConfigRecord> = cfg
            .pipeline
            .observers
            .iter()
            .filter(|o| o.enabled && active_set.contains(&o.plugin_id))
            .map(|o| (o.plugin_id.clone(), o.clone()))
            .collect();

        let mut to_drain: Vec<(String, ObserverWorker)> = Vec::new();
        {
            let mut workers = self.obs_workers.lock().await;
            let existing_ids: Vec<String> = workers.keys().cloned().collect();
            for id in existing_ids {
                let needs_restart = match desired.get(&id) {
                    None => true,
                    Some(d) => workers.get(&id).is_some_and(|w| &w.config != d),
                };
                if needs_restart && let Some(w) = workers.remove(&id) {
                    to_drain.push((id, w));
                }
            }
            // 先从热路径移除待下线观察者，避免排空期间继续涌入新事件
            self.rebuild_targets(&workers);
        }

        // 在锁外优雅排空并 flush 待停用 / 重建的观察者
        for (id, worker) in to_drain {
            drain_worker(&id, worker, OBSERVER_DRAIN_BUDGET).await;
        }

        // 启动新增或配置变更后的观察者工作协程
        {
            let mut workers = self.obs_workers.lock().await;
            for (id, rec) in desired {
                if workers.contains_key(&id) {
                    continue;
                }
                let cap = rec.queue_capacity.clamp(1, MAX_OBSERVER_QUEUE_CAPACITY);
                let (tx, rx) = mpsc::channel(cap);
                let (flush_tx, flush_rx) = mpsc::unbounded_channel();
                let metrics = self.obs_metrics_for(&id);
                let worker_shared = Arc::clone(shared);
                let worker_rec = rec.clone();
                let worker_metrics = Arc::clone(&metrics);
                let handle = tokio::spawn(observer_worker_loop(
                    worker_shared,
                    worker_rec,
                    rx,
                    flush_rx,
                    worker_metrics,
                ));
                workers.insert(
                    id,
                    ObserverWorker {
                        config: rec,
                        tx: Some(tx),
                        flush_tx,
                        handle,
                        metrics,
                    },
                );
            }
            self.rebuild_targets(&workers);
        }
    }

    #[cfg(test)]
    pub(crate) fn install_test_observer_sink(
        &self,
        events: &[&str],
    ) -> mpsc::UnboundedReceiver<Value> {
        let (tx, mut rx) = mpsc::channel::<Arc<ObserverEvent>>(64);
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let Ok(val) = serde_json::from_slice::<Value>(&ev.wire_args) {
                    let _ = out_tx.send(val);
                }
            }
        });
        let target = ObserverTarget {
            plugin_id: "test-observer".to_string(),
            events: events.iter().map(|s| (*s).to_string()).collect(),
            tx,
            metrics: Arc::new(ObserverMetrics::default()),
        };
        self.obs_targets.store(Arc::new(vec![target]));
        out_rx
    }

    fn rebuild_targets(&self, workers: &BTreeMap<String, ObserverWorker>) {
        let mut targets = Vec::with_capacity(workers.len());
        for (id, w) in workers {
            if let Some(tx) = &w.tx {
                targets.push(ObserverTarget {
                    plugin_id: id.clone(),
                    events: w.config.events.iter().cloned().collect(),
                    tx: tx.clone(),
                    metrics: Arc::clone(&w.metrics),
                });
            }
        }
        self.obs_targets.store(Arc::new(targets));
    }

    /// 非阻塞发射一条标准观察者事件（绝不阻塞请求热路径；无锁读取观察者目标并自动执行宿主强制脱敏守门）。
    pub(crate) fn emit_event(
        &self,
        shared: &Shared,
        event_type: &str,
        payload: Value,
        extra_secrets: &[&str],
    ) {
        let targets_snap = self.obs_targets.load();
        if targets_snap.is_empty() || !targets_snap.iter().any(|t| t.events.contains(event_type)) {
            return;
        }

        // 就地脱敏字符串叶子并一次性预序列化为共享字节切片，避免多观察者重复序列化与 JSON 往返解析
        let now = now_unix_ms();
        let mut envelope = payload;
        if let Value::Object(ref mut map) = envelope {
            map.entry("schema_version".to_string())
                .or_insert_with(|| Value::from(1));
            map.entry("timestamp_ms".to_string())
                .or_insert_with(|| Value::from(now));
        }
        redact_value_in_place(&shared.keypools, extra_secrets, &mut envelope);
        let wire_bytes = serde_json::to_vec(&json!({
            "event-type": event_type,
            "payload": envelope,
        }))
        .unwrap_or_default();
        let event = Arc::new(ObserverEvent {
            wire_args: Arc::from(wire_bytes),
        });

        for target in targets_snap
            .iter()
            .filter(|t| t.events.contains(event_type))
        {
            let mut acquired_half_open_probe = false;
            match target.metrics.circuit_state(now) {
                ObserverCircuitState::Open => {
                    target
                        .metrics
                        .circuit_open_drops
                        .fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                ObserverCircuitState::HalfOpen => {
                    // 半开态仅放行 1 条探测事件
                    if target
                        .metrics
                        .half_open_probe_in_flight
                        .swap(true, Ordering::AcqRel)
                    {
                        target
                            .metrics
                            .circuit_open_drops
                            .fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    acquired_half_open_probe = true;
                }
                ObserverCircuitState::Closed | _ => {}
            }

            match target.tx.try_send(Arc::clone(&event)) {
                Ok(()) => {
                    target.metrics.queued.fetch_add(1, Ordering::Relaxed);
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    // 仅当本次确实占用了半开探测槽才归还，避免误清另一并发探针标志
                    if acquired_half_open_probe {
                        target
                            .metrics
                            .half_open_probe_in_flight
                            .store(false, Ordering::Release);
                    }
                    let dropped = target
                        .metrics
                        .dropped_events
                        .fetch_add(1, Ordering::Relaxed)
                        + 1;
                    let prev_alert = target.metrics.last_drop_alert_ms.load(Ordering::Relaxed);
                    if now.saturating_sub(prev_alert) >= DROP_ALERT_INTERVAL_MS
                        && target
                            .metrics
                            .last_drop_alert_ms
                            .compare_exchange(prev_alert, now, Ordering::AcqRel, Ordering::Relaxed)
                            .is_ok()
                    {
                        shared.emit(
                            "observer.health_changed",
                            json!({
                                "plugin_id": target.plugin_id,
                                "reason": "queue_full_drop",
                                "dropped_events": dropped,
                            }),
                        );
                    }
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    if acquired_half_open_probe {
                        target
                            .metrics
                            .half_open_probe_in_flight
                            .store(false, Ordering::Release);
                    }
                }
            }
        }
    }

    /// 手动触发单个观察者 `flush()`（`POST /api/v1/observers/{id}/flush`）。
    pub(crate) async fn flush_observer(
        &self,
        plugin_id: &str,
    ) -> Result<ObserverFlushResult, String> {
        let flush_tx = {
            let workers = self.obs_workers.lock().await;
            workers
                .get(plugin_id)
                .map(|w| w.flush_tx.clone())
                .ok_or_else(|| format!("观察者 {plugin_id} 未处于激活启用状态"))?
        };
        let (tx, rx) = oneshot::channel();
        flush_tx
            .send(tx)
            .map_err(|_| format!("观察者 {plugin_id} 工作协程已退出"))?;
        tokio::time::timeout(OBSERVER_DRAIN_BUDGET, rx)
            .await
            .map_err(|_| format!("观察者 {plugin_id} flush 超时"))?
            .map_err(|_| format!("观察者 {plugin_id} 未返回 flush 结果"))
    }

    /// 在重载或停用指定观察者前，先优雅排空其队列并执行最终 `flush()`（10-middleware-and-observer.md）。
    pub(crate) async fn drain_observer(&self, plugin_id: &str, budget: Duration) {
        let worker = {
            let mut workers = self.obs_workers.lock().await;
            let removed = workers.remove(plugin_id);
            if removed.is_some() {
                self.rebuild_targets(&workers);
            }
            removed
        };
        if let Some(w) = worker {
            drain_worker(plugin_id, w, budget).await;
        }
    }

    /// 网关优雅停机时排空全部观察者队列并执行最终 `flush()`（`RunningGateway::wait()` 调用）。
    pub(crate) async fn drain_all_observers(&self, budget: Duration) {
        let drained: Vec<(String, ObserverWorker)> = {
            let mut workers = self.obs_workers.lock().await;
            let list: Vec<(String, ObserverWorker)> =
                std::mem::take(&mut *workers).into_iter().collect();
            self.rebuild_targets(&workers);
            list
        };
        if drained.is_empty() {
            return;
        }
        let futs = drained
            .into_iter()
            .map(|(id, w)| async move { drain_worker(&id, w, budget).await });
        futures_util::future::join_all(futs).await;
    }
}

async fn drain_worker(plugin_id: &str, mut worker: ObserverWorker, budget: Duration) {
    // 关闭事件发送端，通知 worker 消费完剩余队列后自动执行最后一次 flush() 并退出
    worker.tx.take();
    if tokio::time::timeout(budget, &mut worker.handle)
        .await
        .is_err()
    {
        tracing::warn!(plugin = %plugin_id, "观察者排空超过预算，强制终止后台任务");
        worker.handle.abort();
        worker.metrics.queued.store(0, Ordering::Relaxed);
        worker
            .metrics
            .half_open_probe_in_flight
            .store(false, Ordering::Release);
    }
}

async fn deliver_one_event(
    shared: &Shared,
    cfg: &ObserverConfigRecord,
    metrics: &ObserverMetrics,
    ev: &ObserverEvent,
) -> bool {
    let plugin = match shared.loader.plugin(&cfg.plugin_id).await {
        Ok(p) => p,
        Err(e) => {
            handle_observer_failure(shared, &cfg.plugin_id, metrics, format!("加载失败：{e}"));
            return false;
        }
    };
    let call_ctx = shared.call_ctx_for_scope(
        Duration::from_millis(cfg.timeout_ms.max(1)),
        zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some(&cfg.plugin_id),
        },
    );
    let res = plugin
        .call(&call_ctx, "observer", "on-event", ev.wire_args.to_vec())
        .await;
    match res.and_then(|mut out| {
        unwrap_result(out.value.take().unwrap_or(Value::Null))
            .map_err(|e| zenpie_host::wasm::CallError::Trap(e.to_string()))
    }) {
        Ok(_) => {
            metrics.delivered_events.fetch_add(1, Ordering::Relaxed);
            let was_open = metrics.circuit_open_until_ms.swap(0, Ordering::AcqRel) > 0;
            metrics.consecutive_failures.store(0, Ordering::Release);
            metrics
                .half_open_probe_in_flight
                .store(false, Ordering::Release);
            if was_open {
                shared.emit(
                    "observer.health_changed",
                    json!({
                        "plugin_id": cfg.plugin_id,
                        "circuit_state": "closed",
                        "reason": "recovered",
                    }),
                );
            }
            true
        }
        Err(e) => {
            handle_observer_failure(shared, &cfg.plugin_id, metrics, e.to_string());
            false
        }
    }
}

fn handle_observer_failure(
    shared: &Shared,
    plugin_id: &str,
    metrics: &ObserverMetrics,
    msg: String,
) {
    metrics.error_count.fetch_add(1, Ordering::Relaxed);
    *lock(&metrics.last_error) = Some(msg.clone());
    let was_half_open = metrics
        .half_open_probe_in_flight
        .swap(false, Ordering::AcqRel);
    let streak = metrics.consecutive_failures.fetch_add(1, Ordering::AcqRel) + 1;
    if was_half_open || streak >= CIRCUIT_FAILURE_THRESHOLD {
        let open_until = now_unix_ms().saturating_add(CIRCUIT_COOLDOWN_MS);
        let prev = metrics
            .circuit_open_until_ms
            .swap(open_until, Ordering::AcqRel);
        if prev == 0 || was_half_open {
            tracing::warn!(
                plugin = %plugin_id,
                streak,
                error = %msg,
                "观察者触发熔断保护，冷却 30s"
            );
            shared.emit(
                "observer.health_changed",
                json!({
                    "plugin_id": plugin_id,
                    "circuit_state": "open",
                    "consecutive_failures": streak,
                    "last_error": msg,
                }),
            );
        }
    }
}

async fn invoke_observer_flush(
    shared: &Shared,
    cfg: &ObserverConfigRecord,
    metrics: &ObserverMetrics,
) -> ObserverFlushResult {
    let plugin = match shared.loader.plugin(&cfg.plugin_id).await {
        Ok(p) => p,
        Err(e) => {
            let err = format!("加载观察者失败：{e}");
            metrics.error_count.fetch_add(1, Ordering::Relaxed);
            *lock(&metrics.last_error) = Some(err.clone());
            return ObserverFlushResult {
                plugin_id: cfg.plugin_id.clone(),
                flushed: false,
                delivered_events: metrics.delivered_events.load(Ordering::Relaxed),
                dropped_events: metrics.dropped_events.load(Ordering::Relaxed),
                error: Some(err),
            };
        }
    };
    let call_ctx = shared.call_ctx_for_scope(
        Duration::from_millis(cfg.timeout_ms.max(1)),
        zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some(&cfg.plugin_id),
        },
    );
    let res = plugin
        .call(&call_ctx, "observer", "flush", b"{}".to_vec())
        .await;
    match res.and_then(|out| {
        unwrap_result(out.value.unwrap_or(Value::Null))
            .map_err(|e| zenpie_host::wasm::CallError::Trap(e.to_string()))
    }) {
        Ok(_) => {
            metrics
                .last_flushed_ms
                .store(now_unix_ms(), Ordering::Relaxed);
            ObserverFlushResult {
                plugin_id: cfg.plugin_id.clone(),
                flushed: true,
                delivered_events: metrics.delivered_events.load(Ordering::Relaxed),
                dropped_events: metrics.dropped_events.load(Ordering::Relaxed),
                error: None,
            }
        }
        Err(e) => {
            let err = format!("flush 失败：{e}");
            metrics.error_count.fetch_add(1, Ordering::Relaxed);
            *lock(&metrics.last_error) = Some(err.clone());
            ObserverFlushResult {
                plugin_id: cfg.plugin_id.clone(),
                flushed: false,
                delivered_events: metrics.delivered_events.load(Ordering::Relaxed),
                dropped_events: metrics.dropped_events.load(Ordering::Relaxed),
                error: Some(err),
            }
        }
    }
}

async fn observer_worker_loop(
    shared: Arc<Shared>,
    cfg: ObserverConfigRecord,
    mut rx: mpsc::Receiver<Arc<ObserverEvent>>,
    mut flush_rx: mpsc::UnboundedReceiver<oneshot::Sender<ObserverFlushResult>>,
    metrics: Arc<ObserverMetrics>,
) {
    let flush_delay = Duration::from_secs(cfg.flush_interval_secs.max(1));
    let mut dirty = false;
    let mut flush_deadline: Option<tokio::time::Instant> = None;

    loop {
        let timer = async {
            match flush_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            maybe_reply = flush_rx.recv() => {
                if let Some(reply) = maybe_reply {
                    // 先把已入队的事件排空后再 flush，保证账本一致性
                    while let Ok(ev) = rx.try_recv() {
                        metrics.queued.fetch_sub(1, Ordering::Relaxed);
                        if deliver_one_event(&shared, &cfg, &metrics, &ev).await {
                            dirty = true;
                        }
                    }
                    let res = invoke_observer_flush(&shared, &cfg, &metrics).await;
                    if res.flushed {
                        dirty = false;
                        flush_deadline = None;
                    } else if dirty && flush_deadline.is_none() {
                        flush_deadline = Some(tokio::time::Instant::now() + flush_delay);
                    }
                    let _ = reply.send(res);
                }
            }
            maybe_ev = rx.recv() => {
                match maybe_ev {
                    Some(ev) => {
                        metrics.queued.fetch_sub(1, Ordering::Relaxed);
                        if deliver_one_event(&shared, &cfg, &metrics, &ev).await {
                            dirty = true;
                            if flush_deadline.is_none() {
                                flush_deadline = Some(tokio::time::Instant::now() + flush_delay);
                            }
                        }
                    }
                    None => {
                        // 通道已关闭（停用 / 热重载 / 优雅停机）：若未熔断且处于激活态，执行最后一次 flush()
                        let _ = invoke_observer_flush(&shared, &cfg, &metrics).await;
                        break;
                    }
                }
            }
            () = timer => {
                if dirty {
                    let res = invoke_observer_flush(&shared, &cfg, &metrics).await;
                    if res.flushed {
                        dirty = false;
                        flush_deadline = None;
                    } else {
                        flush_deadline = Some(tokio::time::Instant::now() + flush_delay);
                    }
                } else {
                    flush_deadline = None;
                }
            }
        }
    }
}
