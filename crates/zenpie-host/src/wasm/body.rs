use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;

use crate::bus::PluginError;

static LIVE_BODY_HANDLES: AtomicUsize = AtomicUsize::new(0);

pub fn live_body_handles() -> usize {
    LIVE_BODY_HANDLES.load(Ordering::Relaxed)
}

pub const MAX_LIVE_HANDLES: usize = 64;

pub const PIPE_CAPACITY: usize = 16;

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

    pub fn try_clone_bytes(&self) -> Option<Self> {
        match self {
            Body::Bytes(q) => Some(Body::Bytes(q.clone())),
            Body::Channel { .. } => None,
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
        }
    }

    pub async fn collect(mut self) -> Result<Vec<u8>, PluginError> {
        let mut out = Vec::new();
        while let Some(chunk) = self.next_chunk().await {
            out.extend_from_slice(&chunk?);
        }
        Ok(out)
    }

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

#[derive(Debug, Default)]
pub struct BodyTable {
    bodies: BTreeMap<u32, Body>,
    writers: BTreeMap<u32, mpsc::Sender<Result<Bytes, PluginError>>>,
    next: u32,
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
        Ok(self.next)
    }

    pub fn insert(&mut self, body: Body) -> Result<u32, PluginError> {
        let h = self.alloc()?;
        self.bodies.insert(h, body);
        LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        Ok(h)
    }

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

    pub fn take(&mut self, handle: u32) -> Option<Body> {
        let out = self.bodies.remove(&handle);
        if out.is_some() {
            LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
        }
        out
    }

    pub(crate) fn put_back(&mut self, handle: u32, body: Body) {
        if self.bodies.insert(handle, body).is_none() {
            LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn writer(&self, handle: u32) -> Option<mpsc::Sender<Result<Bytes, PluginError>>> {
        self.writers.get(&handle).cloned()
    }

    pub(crate) fn finish(&mut self, handle: u32, err: Option<PluginError>) {
        if let Some(tx) = self.writers.remove(&handle) {
            LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
            if let Some(err) = err {
                let _ = tx.try_send(Err(err));
            }
        }
    }

    pub(crate) fn drop_body(&mut self, handle: u32) {
        if self.bodies.remove(&handle).is_some() {
            LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub fn live(&self) -> usize {
        self.bodies.len() + self.writers.len()
    }

    pub(crate) fn active_writers_compact(&self) -> ActiveWriters {
        let mut iter = self.writers.values().cloned();
        let Some(first) = iter.next() else {
            return ActiveWriters::None;
        };
        let Some(second) = iter.next() else {
            return ActiveWriters::One(first);
        };
        let mut list = Vec::with_capacity(self.writers.len());
        list.push(first);
        list.push(second);
        list.extend(iter);
        ActiveWriters::Many(list)
    }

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

    pub(crate) fn close_writers(&mut self) {
        let count = self.writers.len();
        if count > 0 {
            self.writers.clear();
            LIVE_BODY_HANDLES.fetch_sub(count, Ordering::Relaxed);
        }
    }
}

pub(crate) enum ActiveWriters {
    None,
    One(mpsc::Sender<Result<Bytes, PluginError>>),
    Many(Vec<mpsc::Sender<Result<Bytes, PluginError>>>),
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
