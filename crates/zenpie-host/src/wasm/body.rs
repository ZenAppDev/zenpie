use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::{TryRecvError, TrySendError};

use crate::bus::{ErrorCode, PluginError};

static LIVE_BODY_HANDLES: AtomicUsize = AtomicUsize::new(0);

pub fn live_body_handles() -> usize {
    LIVE_BODY_HANDLES.load(Ordering::Relaxed)
}

pub const MAX_LIVE_HANDLES: usize = 64;

pub const PIPE_CAPACITY: usize = 16;

pub const MAX_CALL_BUFFERED_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct ByteBudget {
    used: Arc<AtomicUsize>,
    limit: usize,
}

impl ByteBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            used: Arc::new(AtomicUsize::new(0)),
            limit,
        }
    }

    pub(crate) fn used(&self) -> usize {
        self.used.load(Ordering::Acquire)
    }

    pub(crate) fn try_reserve(&self, bytes: usize) -> Result<ByteLease, PluginError> {
        if bytes == 0 {
            return Ok(ByteLease::default());
        }
        let res = self
            .used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                let next = cur.checked_add(bytes)?;
                (next <= self.limit).then_some(next)
            });
        match res {
            Ok(_) => Ok(ByteLease {
                used: Some(Arc::clone(&self.used)),
                bytes,
            }),
            Err(_) => Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单次调用缓冲字节数超过上限 {} 字节", self.limit),
            )),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ByteLease {
    used: Option<Arc<AtomicUsize>>,
    bytes: usize,
}

impl ByteLease {
    pub(crate) fn release(&mut self, n: usize) {
        let dec = n.min(self.bytes);
        if dec > 0 {
            self.bytes -= dec;
            if let Some(used) = &self.used {
                used.fetch_sub(dec, Ordering::AcqRel);
            }
        }
    }

    fn split_off(&mut self, at: usize) -> ByteLease {
        let kept = at.min(self.bytes);
        let rest = self.bytes - kept;
        self.bytes = kept;
        if rest == 0 {
            ByteLease::default()
        } else {
            ByteLease {
                used: self.used.clone(),
                bytes: rest,
            }
        }
    }
}

impl Drop for ByteLease {
    fn drop(&mut self) {
        if self.bytes > 0
            && let Some(used) = &self.used
        {
            used.fetch_sub(self.bytes, Ordering::AcqRel);
        }
    }
}

#[doc(hidden)]
#[derive(Debug)]
pub struct TrackedBytes {
    bytes: Bytes,
    lease: ByteLease,
}

impl TrackedBytes {
    pub(crate) fn new(bytes: Bytes, lease: ByteLease) -> Self {
        Self { bytes, lease }
    }

    pub(crate) fn untracked(bytes: Bytes) -> Self {
        Self {
            bytes,
            lease: ByteLease::default(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub(crate) fn into_bytes(self) -> Bytes {
        self.bytes
    }

    pub(crate) fn split_off(&mut self, at: usize) -> Self {
        let rest_bytes = self.bytes.split_off(at);
        let rest_lease = self.lease.split_off(at);
        Self {
            bytes: rest_bytes,
            lease: rest_lease,
        }
    }
}

#[derive(Debug)]
pub enum TryNextChunk {
    Item(Result<Bytes, PluginError>),
    Pending,
    Closed,
}

#[derive(Debug)]
pub enum Body {
    Bytes(VecDeque<Bytes>),
    Channel {
        head: VecDeque<Bytes>,
        rx: mpsc::Receiver<Result<Bytes, PluginError>>,
    },
    #[doc(hidden)]
    Pipe {
        head: VecDeque<TrackedBytes>,
        rx: mpsc::Receiver<Result<TrackedBytes, PluginError>>,
    },
}

impl Body {
    pub fn empty() -> Self {
        Body::Bytes(VecDeque::new())
    }

    pub fn from_bytes(bytes: impl Into<Bytes>) -> Self {
        let bytes = bytes.into();
        let mut q = VecDeque::new();
        if !bytes.is_empty() {
            q.push_back(bytes);
        }
        Body::Bytes(q)
    }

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

    fn untracked_buffered_len(&self) -> usize {
        match self {
            Body::Bytes(q) => q.iter().fold(0usize, |acc, b| acc.saturating_add(b.len())),
            Body::Channel { head, .. } => head
                .iter()
                .fold(0usize, |acc, b| acc.saturating_add(b.len())),
            Body::Pipe { .. } => 0,
        }
    }

    pub fn try_clone_bytes(&self) -> Option<Self> {
        match self {
            Body::Bytes(q) => Some(Body::Bytes(q.clone())),
            Body::Channel { .. } | Body::Pipe { .. } => None,
        }
    }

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
            Body::Pipe { head, rx } => {
                if let Some(chunk) = head.pop_front() {
                    Some(Ok(chunk.into_bytes()))
                } else {
                    rx.recv().await.map(|r| r.map(TrackedBytes::into_bytes))
                }
            }
        }
    }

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
            Body::Pipe { head, rx } => {
                if let Some(chunk) = head.pop_front() {
                    return TryNextChunk::Item(Ok(chunk.into_bytes()));
                }
                match rx.try_recv() {
                    Ok(item) => TryNextChunk::Item(item.map(TrackedBytes::into_bytes)),
                    Err(TryRecvError::Empty) => TryNextChunk::Pending,
                    Err(TryRecvError::Disconnected) => TryNextChunk::Closed,
                }
            }
        }
    }

    pub(crate) fn try_read_prefix(&mut self, cap: usize) -> TryNextChunk {
        match self {
            Body::Pipe { head, rx } => loop {
                let next = if let Some(chunk) = head.pop_front() {
                    Ok(chunk)
                } else {
                    match rx.try_recv() {
                        Ok(Ok(chunk)) => Ok(chunk),
                        Ok(Err(e)) => return TryNextChunk::Item(Err(e)),
                        Err(TryRecvError::Empty) => return TryNextChunk::Pending,
                        Err(TryRecvError::Disconnected) => return TryNextChunk::Closed,
                    }
                };
                match next {
                    Ok(c) if c.is_empty() => continue,
                    Ok(mut c) => {
                        if c.len() > cap {
                            let rest = c.split_off(cap);
                            head.push_front(rest);
                        }
                        return TryNextChunk::Item(Ok(c.into_bytes()));
                    }
                    Err(e) => return TryNextChunk::Item(Err(e)),
                }
            },
            _ => loop {
                match self.try_next_chunk() {
                    TryNextChunk::Item(Ok(c)) if c.is_empty() => continue,
                    TryNextChunk::Item(Ok(mut c)) => {
                        if c.len() > cap {
                            let rest = c.split_off(cap);
                            match self {
                                Body::Bytes(q) => q.push_front(rest),
                                Body::Channel { head, .. } => head.push_front(rest),
                                Body::Pipe { .. } => {}
                            }
                        }
                        return TryNextChunk::Item(Ok(c));
                    }
                    other => return other,
                }
            },
        }
    }

    pub(crate) async fn read_prefix(&mut self, cap: usize) -> Option<Result<Bytes, PluginError>> {
        match self {
            Body::Pipe { head, rx } => loop {
                let next = if let Some(chunk) = head.pop_front() {
                    Some(Ok(chunk))
                } else {
                    rx.recv().await
                };
                match next {
                    None => return None,
                    Some(Err(e)) => return Some(Err(e)),
                    Some(Ok(c)) if c.is_empty() => continue,
                    Some(Ok(mut c)) => {
                        if c.len() > cap {
                            let rest = c.split_off(cap);
                            head.push_front(rest);
                        }
                        return Some(Ok(c.into_bytes()));
                    }
                }
            },
            _ => loop {
                match self.next_chunk().await {
                    None => return None,
                    Some(Err(e)) => return Some(Err(e)),
                    Some(Ok(c)) if c.is_empty() => continue,
                    Some(Ok(mut c)) => {
                        if c.len() > cap {
                            let rest = c.split_off(cap);
                            match self {
                                Body::Bytes(q) => q.push_front(rest),
                                Body::Channel { head, .. } => head.push_front(rest),
                                Body::Pipe { .. } => {}
                            }
                        }
                        return Some(Ok(c));
                    }
                }
            },
        }
    }

    pub async fn collect_limited(mut self, max_bytes: usize) -> Result<Vec<u8>, PluginError> {
        let mut out = Vec::new();
        while let Some(chunk) = self.next_chunk().await {
            let chunk = chunk?;
            if out.len().saturating_add(chunk.len()) > max_bytes {
                return Err(PluginError::new(
                    ErrorCode::QuotaExhausted,
                    format!("消息体超过上限 {max_bytes} 字节"),
                ));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    pub fn push_front(self, rest: Bytes) -> Self {
        match self {
            Body::Bytes(mut q) => {
                q.push_front(rest);
                Body::Bytes(q)
            }
            Body::Channel { mut head, rx } => {
                head.push_front(rest);
                Body::Channel { head, rx }
            }
            Body::Pipe { mut head, rx } => {
                head.push_front(TrackedBytes::untracked(rest));
                Body::Pipe { head, rx }
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct BodySlot {
    pub(crate) body: Body,
    pub(crate) lease: ByteLease,
}

#[derive(Debug, Clone)]
pub(crate) struct PipeWriter {
    tx: mpsc::Sender<Result<TrackedBytes, PluginError>>,
    budget: Arc<ByteBudget>,
}

impl PipeWriter {
    pub(crate) fn reserve(&self, data: Bytes) -> Result<TrackedBytes, PluginError> {
        let lease = self.budget.try_reserve(data.len())?;
        Ok(TrackedBytes::new(data, lease))
    }

    pub(crate) fn try_send(
        &self,
        data: TrackedBytes,
    ) -> Result<(), TrySendError<Result<TrackedBytes, PluginError>>> {
        self.tx.try_send(Ok(data))
    }

    pub(crate) async fn send(&self, data: TrackedBytes) -> Result<(), ()> {
        self.tx.send(Ok(data)).await.map_err(|_| ())
    }

    fn try_send_err(&self, err: PluginError) {
        let _ = self.tx.try_send(Err(err));
    }

    async fn closed(&self) {
        self.tx.closed().await;
    }
}

#[derive(Debug)]
pub struct BodyTable {
    bodies: Vec<Option<BodySlot>>,
    writers: Vec<Option<PipeWriter>>,
    body_count: usize,
    writer_count: usize,
    budget: Arc<ByteBudget>,
}

impl Default for BodyTable {
    fn default() -> Self {
        Self::with_max_buffered_bytes(MAX_CALL_BUFFERED_BYTES)
    }
}

impl BodyTable {
    pub fn with_max_buffered_bytes(max_bytes: usize) -> Self {
        Self {
            bodies: Vec::new(),
            writers: Vec::new(),
            body_count: 0,
            writer_count: 0,
            budget: Arc::new(ByteBudget::new(max_bytes)),
        }
    }

    pub fn buffered_bytes(&self) -> usize {
        self.budget.used()
    }

    fn ensure_capacity(&self) -> Result<(), PluginError> {
        if self.body_count + self.writer_count >= MAX_LIVE_HANDLES {
            return Err(PluginError::new(
                ErrorCode::Refused,
                format!("活跃句柄超过上限 {MAX_LIVE_HANDLES}"),
            ));
        }
        Ok(())
    }

    pub fn insert(&mut self, body: Body) -> Result<u32, PluginError> {
        self.ensure_capacity()?;
        let lease = self.budget.try_reserve(body.untracked_buffered_len())?;
        let slot = BodySlot { body, lease };
        let h = if let Some(idx) = self.bodies.iter().position(Option::is_none) {
            self.bodies[idx] = Some(slot);
            (idx as u32) + 1
        } else {
            self.bodies.push(Some(slot));
            self.bodies.len() as u32
        };
        self.body_count += 1;
        LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        Ok(h)
    }

    pub fn new_pipe(&mut self) -> Result<(u32, u32), PluginError> {
        let (tx, rx) = mpsc::channel(PIPE_CAPACITY.max(1));
        let body = Body::Pipe {
            head: VecDeque::new(),
            rx,
        };
        let writer = PipeWriter {
            tx,
            budget: Arc::clone(&self.budget),
        };
        let r = self.insert(body)?;
        if let Err(e) = self.ensure_capacity() {
            self.drop_body(r);
            return Err(e);
        }
        let w = if let Some(idx) = self.writers.iter().position(Option::is_none) {
            self.writers[idx] = Some(writer);
            (idx as u32) + 1
        } else {
            self.writers.push(Some(writer));
            self.writers.len() as u32
        };
        self.writer_count += 1;
        LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        Ok((r, w))
    }

    pub fn take(&mut self, handle: u32) -> Option<Body> {
        self.take_slot(handle).map(|slot| slot.body)
    }

    pub(crate) fn take_slot(&mut self, handle: u32) -> Option<BodySlot> {
        let idx = handle.checked_sub(1)? as usize;
        let out = self.bodies.get_mut(idx)?.take()?;
        self.body_count -= 1;
        LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
        Some(out)
    }

    pub(crate) fn put_back_slot(&mut self, handle: u32, slot: BodySlot) {
        let Some(idx) = handle.checked_sub(1).map(|v| v as usize) else {
            return;
        };
        if idx >= self.bodies.len() {
            self.bodies.resize_with(idx + 1, || None);
        }
        if self.bodies[idx].replace(slot).is_none() {
            self.body_count += 1;
            LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub(crate) fn put_back(&mut self, handle: u32, body: Body) {
        let lease = self
            .budget
            .try_reserve(body.untracked_buffered_len())
            .unwrap_or_default();
        self.put_back_slot(handle, BodySlot { body, lease });
    }

    pub(crate) fn writer(&self, handle: u32) -> Option<PipeWriter> {
        let idx = handle.checked_sub(1)? as usize;
        self.writers.get(idx)?.clone()
    }

    pub(crate) fn finish(&mut self, handle: u32, err: Option<PluginError>) {
        let Some(idx) = handle.checked_sub(1).map(|v| v as usize) else {
            return;
        };
        if let Some(slot) = self.writers.get_mut(idx)
            && let Some(tx) = slot.take()
        {
            self.writer_count -= 1;
            LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
            if let Some(err) = err {
                tx.try_send_err(err);
            }
        }
    }

    pub(crate) fn drop_body(&mut self, handle: u32) {
        let _ = self.take(handle);
    }

    pub fn live(&self) -> usize {
        self.body_count + self.writer_count
    }

    pub(crate) fn active_writers_compact(&self) -> ActiveWriters {
        let mut iter = self.writers.iter().filter_map(Option::as_ref).cloned();
        let Some(first) = iter.next() else {
            return ActiveWriters::None;
        };
        let Some(second) = iter.next() else {
            return ActiveWriters::One(first);
        };
        let mut list = Vec::with_capacity(self.writer_count);
        list.push(first);
        list.push(second);
        list.extend(iter);
        ActiveWriters::Many(list)
    }

    pub(crate) fn finish_all_writers(&mut self, err: &PluginError) {
        if self.writer_count == 0 {
            return;
        }
        let count = self.writer_count;
        self.writer_count = 0;
        LIVE_BODY_HANDLES.fetch_sub(count, Ordering::Relaxed);
        for tx in self.writers.iter_mut().filter_map(Option::take) {
            tx.try_send_err(err.clone());
        }
    }

    pub(crate) fn close_writers(&mut self) {
        if self.writer_count > 0 {
            let count = self.writer_count;
            self.writer_count = 0;
            for slot in &mut self.writers {
                *slot = None;
            }
            LIVE_BODY_HANDLES.fetch_sub(count, Ordering::Relaxed);
        }
    }
}

pub(crate) enum ActiveWriters {
    None,
    One(PipeWriter),
    Many(Vec<PipeWriter>),
}

impl ActiveWriters {
    pub(crate) fn is_empty(&self) -> bool {
        matches!(self, Self::None)
    }

    pub(crate) async fn wait_all_closed(&self) {
        match self {
            Self::None => {}
            Self::One(tx) => tx.closed().await,
            Self::Many(list) => {
                for tx in list {
                    tx.closed().await;
                }
            }
        }
    }
}

impl Drop for BodyTable {
    fn drop(&mut self) {
        let remaining = self.live();
        if remaining > 0 {
            LIVE_BODY_HANDLES.fetch_sub(remaining, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, PoisonError};

    use super::*;

    static HANDLE_COUNTER_LOCK: Mutex<()> = Mutex::new(());

    fn lock_counter() -> std::sync::MutexGuard<'static, ()> {
        HANDLE_COUNTER_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[test]
    fn insert_take_and_drop_restores_live_body_handles() {
        let _guard = lock_counter();
        let base = live_body_handles();

        {
            let mut table = BodyTable::default();
            let h1 = table.insert(Body::from_bytes("a")).expect("insert h1");
            let h2 = table.insert(Body::from_bytes("b")).expect("insert h2");
            assert_eq!(table.live(), 2);
            assert_eq!(live_body_handles(), base + 2);

            assert!(table.take(h1).is_some());
            assert!(table.take(h1).is_none());
            assert_eq!(table.live(), 1);
            assert_eq!(live_body_handles(), base + 1);

            let h3 = table.insert(Body::from_bytes("c")).expect("reuse slot");
            assert_eq!(h3, h1);
            assert_eq!(table.live(), 2);
            assert_eq!(live_body_handles(), base + 2);

            assert!(table.take(h2).is_some());
            assert!(table.take(h3).is_some());
            assert_eq!(table.live(), 0);
            assert_eq!(live_body_handles(), base);
        }

        assert_eq!(live_body_handles(), base);
    }

    #[test]
    fn new_pipe_finish_and_drop_restores_live_body_handles() {
        let _guard = lock_counter();
        let base = live_body_handles();

        {
            let mut table = BodyTable::default();
            let (r1, w1) = table.new_pipe().expect("pipe 1");
            let (_r2, w2) = table.new_pipe().expect("pipe 2");
            assert_eq!(table.live(), 4);
            assert_eq!(live_body_handles(), base + 4);

            table.finish(w1, None);
            table.finish(w1, None);
            assert_eq!(table.live(), 3);
            assert_eq!(live_body_handles(), base + 3);

            assert!(table.take(r1).is_some());
            assert_eq!(table.live(), 2);
            assert_eq!(live_body_handles(), base + 2);

            table.finish(w2, Some(PluginError::internal("boom")));
            assert_eq!(table.live(), 1);
            assert_eq!(live_body_handles(), base + 1);
            // Leave r2 unclosed so BodyTable::drop cleans up the single remaining live handle.
        }

        assert_eq!(live_body_handles(), base);
    }

    #[test]
    fn close_writers_and_finish_all_writers_restore_live_body_handles() {
        let _guard = lock_counter();
        let base = live_body_handles();

        {
            let mut table = BodyTable::default();
            let (r1, _w1) = table.new_pipe().expect("pipe 1");
            let (r2, _w2) = table.new_pipe().expect("pipe 2");
            assert_eq!(table.live(), 4);
            assert_eq!(live_body_handles(), base + 4);

            table.close_writers();
            table.close_writers();
            assert_eq!(table.live(), 2);
            assert_eq!(live_body_handles(), base + 2);

            let (_r3, _w3) = table.new_pipe().expect("pipe 3");
            assert_eq!(table.live(), 4);
            assert_eq!(live_body_handles(), base + 4);

            table.finish_all_writers(&PluginError::internal("abort"));
            table.finish_all_writers(&PluginError::internal("abort again"));
            assert_eq!(table.live(), 3);
            assert_eq!(live_body_handles(), base + 3);

            table.drop_body(r1);
            table.drop_body(r2);
            assert_eq!(table.live(), 1);
            assert_eq!(live_body_handles(), base + 1);
        }

        assert_eq!(live_body_handles(), base);
    }

    #[test]
    fn unclosed_handles_and_put_back_restore_live_body_handles_on_drop() {
        let _guard = lock_counter();
        let base = live_body_handles();

        {
            let mut table = BodyTable::default();
            let h1 = table.insert(Body::empty()).expect("insert h1");
            let _h2 = table.insert(Body::empty()).expect("insert h2");
            let (_r, _w) = table.new_pipe().expect("pipe");
            assert_eq!(table.live(), 4);
            assert_eq!(live_body_handles(), base + 4);

            let taken = table.take(h1).expect("take h1");
            assert_eq!(table.live(), 3);
            assert_eq!(live_body_handles(), base + 3);

            table.put_back(h1, taken);
            assert_eq!(table.live(), 4);
            assert_eq!(live_body_handles(), base + 4);

            // Replacing an already-occupied slot must not double-increment.
            table.put_back(h1, Body::from_bytes("replaced"));
            assert_eq!(table.live(), 4);
            assert_eq!(live_body_handles(), base + 4);

            // Putting back past current vec length fills a new slot cleanly.
            table.put_back(10, Body::from_bytes("sparse"));
            assert_eq!(table.live(), 5);
            assert_eq!(live_body_handles(), base + 5);
        }

        assert_eq!(live_body_handles(), base);
    }

    #[test]
    fn new_pipe_capacity_rollback_restores_live_body_handles() {
        let _guard = lock_counter();
        let base = live_body_handles();

        {
            let mut table = BodyTable::default();
            for _ in 0..(MAX_LIVE_HANDLES - 1) {
                table.insert(Body::empty()).expect("insert up to cap - 1");
            }
            assert_eq!(table.live(), MAX_LIVE_HANDLES - 1);
            assert_eq!(live_body_handles(), base + MAX_LIVE_HANDLES - 1);

            let err = table.new_pipe().expect_err("pipe needs 2 handles");
            assert_eq!(err.code, crate::bus::ErrorCode::Refused);
            assert_eq!(table.live(), MAX_LIVE_HANDLES - 1);
            assert_eq!(live_body_handles(), base + MAX_LIVE_HANDLES - 1);
        }

        assert_eq!(live_body_handles(), base);
    }

    #[test]
    fn f1_body_table_caps_buffered_bytes_at_32_mib_and_reclaims_on_drop() {
        let mut table = BodyTable::default();
        let chunk = Bytes::from(vec![0u8; 16 * 1024 * 1024]);
        let h1 = table
            .insert(Body::from_bytes(chunk.clone()))
            .expect("first 16 MiB fits");
        let h2 = table
            .insert(Body::from_bytes(chunk.clone()))
            .expect("second 16 MiB fits (32 MiB total)");
        let err = table
            .insert(Body::from_bytes(chunk.clone()))
            .expect_err("third 16 MiB (48 MiB > 32 MiB) must fail with QuotaExhausted");
        assert_eq!(err.code, crate::bus::ErrorCode::QuotaExhausted);

        // Dropping one 16 MiB handle must reclaim budget so a new 16 MiB insert succeeds.
        table.drop_body(h1);
        let h3 = table
            .insert(Body::from_bytes(chunk))
            .expect("reclaimed 16 MiB should allow a new insert");
        table.drop_body(h2);
        table.drop_body(h3);
        assert_eq!(table.buffered_bytes(), 0);
    }

    #[tokio::test]
    async fn f3_body_collect_limited_enforces_cap() {
        let ok = Body::from_bytes("0123456789")
            .collect_limited(10)
            .await
            .expect("exact cap fits");
        assert_eq!(ok, b"0123456789");

        let (tx, body) = Body::channel(4);
        tokio::spawn(async move {
            let _ = tx.send(Ok(Bytes::from_static(b"123456"))).await;
            let _ = tx.send(Ok(Bytes::from_static(b"78901"))).await;
        });
        let err = body
            .collect_limited(10)
            .await
            .expect_err("11 bytes must exceed 10-byte cap");
        assert_eq!(err.code, ErrorCode::QuotaExhausted);
    }
}
