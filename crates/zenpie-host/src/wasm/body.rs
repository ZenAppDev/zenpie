use std::collections::VecDeque;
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
    bodies: Vec<Option<Body>>,
    writers: Vec<Option<mpsc::Sender<Result<Bytes, PluginError>>>>,
    body_count: usize,
    writer_count: usize,
}

impl BodyTable {
    fn ensure_capacity(&self) -> Result<(), PluginError> {
        if self.body_count + self.writer_count >= MAX_LIVE_HANDLES {
            return Err(PluginError::new(
                crate::bus::ErrorCode::Refused,
                format!("活跃句柄超过上限 {MAX_LIVE_HANDLES}"),
            ));
        }
        Ok(())
    }

    pub fn insert(&mut self, body: Body) -> Result<u32, PluginError> {
        self.ensure_capacity()?;
        let h = if let Some(idx) = self.bodies.iter().position(Option::is_none) {
            self.bodies[idx] = Some(body);
            (idx as u32) + 1
        } else {
            self.bodies.push(Some(body));
            self.bodies.len() as u32
        };
        self.body_count += 1;
        LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        Ok(h)
    }

    pub fn new_pipe(&mut self) -> Result<(u32, u32), PluginError> {
        let (tx, body) = Body::channel(PIPE_CAPACITY);
        let r = self.insert(body)?;
        if let Err(e) = self.ensure_capacity() {
            self.drop_body(r);
            return Err(e);
        }
        let w = if let Some(idx) = self.writers.iter().position(Option::is_none) {
            self.writers[idx] = Some(tx);
            (idx as u32) + 1
        } else {
            self.writers.push(Some(tx));
            self.writers.len() as u32
        };
        self.writer_count += 1;
        LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        Ok((r, w))
    }

    pub fn take(&mut self, handle: u32) -> Option<Body> {
        let idx = handle.checked_sub(1)? as usize;
        let out = self.bodies.get_mut(idx)?.take()?;
        self.body_count -= 1;
        LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
        Some(out)
    }

    pub(crate) fn put_back(&mut self, handle: u32, body: Body) {
        let Some(idx) = handle.checked_sub(1).map(|v| v as usize) else {
            return;
        };
        if idx >= self.bodies.len() {
            self.bodies.resize_with(idx + 1, || None);
        }
        if self.bodies[idx].replace(body).is_none() {
            self.body_count += 1;
            LIVE_BODY_HANDLES.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn writer(&self, handle: u32) -> Option<mpsc::Sender<Result<Bytes, PluginError>>> {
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
                let _ = tx.try_send(Err(err));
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
            let _ = tx.try_send(Err(err.clone()));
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
