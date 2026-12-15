//! `BodyHandle` 句柄表（03-plugin-abi.md 的「WIT 接口分层」一节）。
//!
//! - **直通路径**：`http-send` 返回的上游响应体以 [`Body::Channel`] 存进句柄表，插件把句柄原样塞进
//!   返回值，宿主取出后直接转发，数据帧不进入 Wasm 线性内存。
//! - **改写路径**：`body-new-pipe` 建一对读写句柄，插件逐块读上游、写管道。
//! - **防泄漏**：句柄表的生命周期就是一次导出调用（含提前返回后的流式阶段），
//!   作用域结束时整张表连同未释放句柄一起丢弃。

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;

use crate::bus::PluginError;

/// 进程内当前所有尚未释放的 `BodyHandle`（读 + 写）总数，用于流式零泄漏观测与断言。
static LIVE_BODY_HANDLES: AtomicUsize = AtomicUsize::new(0);

/// 当前进程内所有活跃 `BodyTable` 中尚未回收的句柄总数。
pub fn live_body_handles() -> usize {
    LIVE_BODY_HANDLES.load(Ordering::Relaxed)
}

/// 单次调用内最多同时存活的句柄数（默认 64）。
pub const MAX_LIVE_HANDLES: usize = 64;

/// 管道容量（块数）。写满后 `body-write-chunk` 挂起插件，形成背压。
pub const PIPE_CAPACITY: usize = 16;

/// 非阻塞探测流下一块的结果（用于判断上游是否已干净到达 EOF 或已有缓冲块）。
#[derive(Debug)]
pub enum TryNextChunk {
    /// 立即可用的下一块数据或流错误。
    Item(Result<Bytes, PluginError>),
    /// 上游通道仍打开，但当前暂无新块可读。
    Pending,
    /// 上游通道已干净关闭（EOF），无剩余数据。
    Closed,
}

/// 一段字节流。
#[derive(Debug)]
pub enum Body {
    /// 已在内存中的若干块。
    Bytes(VecDeque<Bytes>),
    /// 异步到达的块；发送端关闭即流结束，`Err` 表示带错误结束。
    /// `head` 缓存 `body-read-chunk` 缓冲区小于单块时退回的尾部片段，避免 O(N^2) 任务转发。
    Channel {
        /// 优先于通道消费的回推块。
        head: VecDeque<Bytes>,
        /// 异步接收端。
        rx: mpsc::Receiver<Result<Bytes, PluginError>>,
    },
}

impl Body {
    /// 空流。
    pub fn empty() -> Self {
        Body::Bytes(VecDeque::new())
    }

    /// 单块字节。
    pub fn from_bytes(bytes: impl Into<Bytes>) -> Self {
        let bytes = bytes.into();
        let mut q = VecDeque::new();
        if !bytes.is_empty() {
            q.push_back(bytes);
        }
        Body::Bytes(q)
    }

    /// 建一个通道流，返回写端与流本身。
    pub fn channel(capacity: usize) -> (mpsc::Sender<Result<Bytes, PluginError>>, Body) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (
            tx,
            Body::Channel {
                head: VecDeque::new(),
                rx,
            },
        )
    }

    /// 若当前流已是内存块（非流式通道），以 `O(1)` 引用计数克隆一份副本；流式通道返回 `None`。
    pub fn try_clone_bytes(&self) -> Option<Self> {
        match self {
            Body::Bytes(q) => Some(Body::Bytes(q.clone())),
            Body::Channel { .. } => None,
        }
    }

    /// 读下一块；`None` 为流结束。
    pub async fn next_chunk(&mut self) -> Option<Result<Bytes, PluginError>> {
        match self {
            Body::Bytes(q) => q.pop_front().map(Ok),
            Body::Channel { head, rx } => {
                if let Some(chunk) = head.pop_front() {
                    Some(Ok(chunk))
                } else {
                    rx.recv().await
                }
            }
        }
    }

    /// 非阻塞尝试读取下一块，用于在不等待上游的前提下区分已到达 EOF 与仍在等待上游。
    pub fn try_next_chunk(&mut self) -> TryNextChunk {
        match self {
            Body::Bytes(q) => match q.pop_front() {
                Some(chunk) => TryNextChunk::Item(Ok(chunk)),
                None => TryNextChunk::Closed,
            },
            Body::Channel { head, rx } => {
                if let Some(chunk) = head.pop_front() {
                    return TryNextChunk::Item(Ok(chunk));
                }
                match rx.try_recv() {
                    Ok(item) => TryNextChunk::Item(item),
                    Err(TryRecvError::Empty) => TryNextChunk::Pending,
                    Err(TryRecvError::Disconnected) => TryNextChunk::Closed,
                }
            }
        }
    }

    /// 读完整条流。
    pub async fn collect(mut self) -> Result<Vec<u8>, PluginError> {
        let mut out = Vec::new();
        while let Some(chunk) = self.next_chunk().await {
            out.extend_from_slice(&chunk?);
        }
        Ok(out)
    }

    /// 把读多了的尾巴放回流头（`body-read-chunk` 的缓冲区比块小时，O(1) 零任务放回）。
    pub(crate) fn push_front(self, rest: Bytes) -> Self {
        match self {
            Body::Bytes(mut q) => {
                q.push_front(rest);
                Body::Bytes(q)
            }
            Body::Channel { mut head, rx } => {
                head.push_front(rest);
                Body::Channel { head, rx }
            }
        }
    }
}

/// 一次导出调用的句柄表。
#[derive(Debug, Default)]
pub struct BodyTable {
    bodies: BTreeMap<u32, Body>,
    writers: BTreeMap<u32, mpsc::Sender<Result<Bytes, PluginError>>>,
    next: u32,
    created: u64,
}

impl BodyTable {
    fn alloc(&mut self) -> Result<u32, PluginError> {
        if self.bodies.len() + self.writers.len() >= MAX_LIVE_HANDLES {
            return Err(PluginError::new(
                crate::bus::ErrorCode::Refused,
                format!("活跃句柄超过上限 {MAX_LIVE_HANDLES}"),
            ));
        }
        self.next = self.next.wrapping_add(1).max(1);
        self.created += 1;
        Ok(self.next)
    }

    /// 放入一段流，返回读句柄。
    pub fn insert(&mut self, body: Body) -> Result<u32, PluginError> {
        let h = self.alloc()?;
        self.bodies.insert(h, body);
        LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        Ok(h)
    }

    /// 新建管道，返回 `(读句柄, 写句柄)`。
    pub fn new_pipe(&mut self) -> Result<(u32, u32), PluginError> {
        let (tx, body) = Body::channel(PIPE_CAPACITY);
        let r = self.insert(body)?;
        let w = match self.alloc() {
            Ok(w) => w,
            Err(e) => {
                self.drop_body(r);
                return Err(e);
            }
        };
        self.writers.insert(w, tx);
        LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        Ok((r, w))
    }

    /// 取走读句柄对应的流（取走后句柄失效）。
    pub fn take(&mut self, handle: u32) -> Option<Body> {
        let out = self.bodies.remove(&handle);
        if out.is_some() {
            LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
        }
        out
    }

    /// 放回读句柄（异步读完一块后）。
    pub(crate) fn put_back(&mut self, handle: u32, body: Body) {
        if self.bodies.insert(handle, body).is_none() {
            LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 写端。
    pub(crate) fn writer(&self, handle: u32) -> Option<mpsc::Sender<Result<Bytes, PluginError>>> {
        self.writers.get(&handle).cloned()
    }

    /// 关闭写端；`err` 非空时下游先收到错误再结束。
    pub(crate) fn finish(&mut self, handle: u32, err: Option<PluginError>) {
        if let Some(tx) = self.writers.remove(&handle) {
            LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
            if let Some(err) = err {
                // 管道满时尽力而为：错误收尾丢了也会以「流提前结束」呈现给下游。
                let _ = tx.try_send(Err(err));
            }
        }
    }

    /// 丢弃读句柄。
    pub(crate) fn drop_body(&mut self, handle: u32) {
        if self.bodies.remove(&handle).is_some() {
            LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// 当前仍存活的句柄数（读 + 写）。用于泄漏断言（03-plugin-abi.md 的「合规测试套件」一节 `body_handle_zero_leak`）。
    pub fn live(&self) -> usize {
        self.bodies.len() + self.writers.len()
    }

    /// 本次调用累计创建过的句柄数。
    pub fn created(&self) -> u64 {
        self.created
    }

    /// 克隆当前全部活跃写端（供流式插件阶段监测下游是否已全部关闭，以便客户端取消后即时中止上游读取）。
    pub(crate) fn active_writers(&self) -> Vec<mpsc::Sender<Result<Bytes, PluginError>>> {
        self.writers.values().cloned().collect()
    }

    /// 带错误收尾全部仍打开的写端（零额外 Vec 分配）。
    pub(crate) fn finish_all_writers(&mut self, err: &PluginError) {
        let count = self.writers.len();
        if count == 0 {
            return;
        }
        let writers = std::mem::take(&mut self.writers);
        LIVE_BODY_HANDLES.fetch_sub(count, Ordering::Relaxed);
        for tx in writers.into_values() {
            let _ = tx.try_send(Err(err.clone()));
        }
    }

    /// 关闭全部写端（导出调用结束或作废时）：下游读端随之看到流结束。
    pub(crate) fn close_writers(&mut self) {
        let count = self.writers.len();
        if count > 0 {
            self.writers.clear();
            LIVE_BODY_HANDLES.fetch_sub(count, Ordering::Relaxed);
        }
    }
}

impl Drop for BodyTable {
    fn drop(&mut self) {
        let remaining = self.bodies.len() + self.writers.len();
        if remaining > 0 {
            LIVE_BODY_HANDLES.fetch_sub(remaining, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pipe_roundtrip_and_finish_with_error() {
        let mut table = BodyTable::default();
        let (r, w) = table.new_pipe().expect("pipe");
        let tx = table.writer(w).expect("writer");
        tx.send(Ok(Bytes::from_static(b"a"))).await.expect("send");
        table.finish(w, Some(PluginError::internal("boom")));
        drop(tx);
        let mut body = table.take(r).expect("reader");
        assert_eq!(body.next_chunk().await.expect("chunk").expect("ok"), "a");
        assert!(body.next_chunk().await.expect("err item").is_err());
        assert!(body.next_chunk().await.is_none());
        assert_eq!(table.live(), 0);
    }

    #[tokio::test]
    async fn push_front_on_channel_keeps_order() {
        let (tx, body) = Body::channel(4);
        tx.send(Ok(Bytes::from_static(b"cd"))).await.expect("send");
        drop(tx);
        let body = body.push_front(Bytes::from_static(b"ab"));
        assert_eq!(body.collect().await.expect("collect"), b"abcd");
    }

    #[test]
    fn handle_limit_is_enforced() {
        let mut table = BodyTable::default();
        for _ in 0..MAX_LIVE_HANDLES {
            table.insert(Body::empty()).expect("insert");
        }
        assert!(table.insert(Body::empty()).is_err());
    }

    #[tokio::test]
    async fn try_next_chunk_distinguishes_item_pending_and_closed() {
        let mut mem = Body::from_bytes("hi");
        assert!(matches!(mem.try_next_chunk(), TryNextChunk::Item(Ok(b)) if &b[..] == b"hi"));
        assert!(matches!(mem.try_next_chunk(), TryNextChunk::Closed));

        let (tx, body) = Body::channel(4);
        let mut body = body.push_front(Bytes::from_static(b"head"));
        assert!(matches!(body.try_next_chunk(), TryNextChunk::Item(Ok(b)) if &b[..] == b"head"));
        assert!(matches!(body.try_next_chunk(), TryNextChunk::Pending));

        tx.send(Ok(Bytes::from_static(b"tail")))
            .await
            .expect("send");
        drop(tx);
        assert!(matches!(body.try_next_chunk(), TryNextChunk::Item(Ok(b)) if &b[..] == b"tail"));
        assert!(matches!(body.try_next_chunk(), TryNextChunk::Closed));
    }
}
