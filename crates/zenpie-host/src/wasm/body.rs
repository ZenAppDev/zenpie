use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;

use crate::bus::PluginError;

type TerminalErrSlot = Arc<Mutex<Option<PluginError>>>;

fn take_terminal_err(slot: &TerminalErrSlot) -> Option<PluginError> {
    slot.lock().unwrap_or_else(PoisonError::into_inner).take()
}

fn store_terminal_err(slot: &TerminalErrSlot, err: PluginError) {
    let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.is_none() {
        *guard = Some(err);
    }
}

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
        terminal_err: TerminalErrSlot,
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
        let (tx, body, _) = Self::channel_with_error_slot(capacity);
        (tx, body)
    }

    fn channel_with_error_slot(
        capacity: usize,
    ) -> (
        mpsc::Sender<Result<Bytes, PluginError>>,
        Body,
        TerminalErrSlot,
    ) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let terminal_err = Arc::new(Mutex::new(None));
        (
            tx,
            Body::Channel {
                head: VecDeque::new(),
                rx,
                terminal_err: Arc::clone(&terminal_err),
            },
            terminal_err,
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
            Body::Channel {
                head,
                rx,
                terminal_err,
            } => {
                if let Some(chunk) = head.pop_front() {
                    Some(Ok(chunk))
                } else {
                    match rx.recv().await {
                        Some(item) => Some(item),
                        None => take_terminal_err(terminal_err).map(Err),
                    }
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
            Body::Channel {
                head,
                rx,
                terminal_err,
            } => {
                if let Some(chunk) = head.pop_front() {
                    return TryNextChunk::Item(Ok(chunk));
                }
                match rx.try_recv() {
                    Ok(item) => TryNextChunk::Item(item),
                    Err(TryRecvError::Empty) => TryNextChunk::Pending,
                    Err(TryRecvError::Disconnected) => match take_terminal_err(terminal_err) {
                        Some(err) => TryNextChunk::Item(Err(err)),
                        None => TryNextChunk::Closed,
                    },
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

    pub fn push_front(self, rest: Bytes) -> Self {
        match self {
            Body::Bytes(mut q) => {
                q.push_front(rest);
                Body::Bytes(q)
            }
            Body::Channel {
                mut head,
                rx,
                terminal_err,
            } => {
                head.push_front(rest);
                Body::Channel {
                    head,
                    rx,
                    terminal_err,
                }
            }
        }
    }
}

#[derive(Debug)]
struct WriterSlot {
    tx: mpsc::Sender<Result<Bytes, PluginError>>,
    terminal_err: TerminalErrSlot,
}

impl WriterSlot {
    fn deliver_error(self, err: PluginError) {
        if let Err(mpsc::error::TrySendError::Full(Err(unsent))) = self.tx.try_send(Err(err)) {
            store_terminal_err(&self.terminal_err, unsent);
        }
    }
}

#[derive(Debug, Default)]
pub struct BodyTable {
    bodies: Vec<Option<Body>>,
    writers: Vec<Option<WriterSlot>>,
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
        let (tx, body, terminal_err) = Body::channel_with_error_slot(PIPE_CAPACITY);
        let r = self.insert(body)?;
        if let Err(e) = self.ensure_capacity() {
            self.drop_body(r);
            return Err(e);
        }
        let writer = WriterSlot { tx, terminal_err };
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
        self.writers.get(idx)?.as_ref().map(|w| w.tx.clone())
    }

    pub(crate) fn finish(&mut self, handle: u32, err: Option<PluginError>) {
        let Some(idx) = handle.checked_sub(1).map(|v| v as usize) else {
            return;
        };
        if let Some(slot) = self.writers.get_mut(idx)
            && let Some(writer) = slot.take()
        {
            self.writer_count -= 1;
            LIVE_BODY_HANDLES.fetch_sub(1, Ordering::Relaxed);
            if let Some(err) = err {
                writer.deliver_error(err);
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
        let mut iter = self
            .writers
            .iter()
            .filter_map(Option::as_ref)
            .map(|w| w.tx.clone());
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
        for writer in self.writers.iter_mut().filter_map(Option::take) {
            writer.deliver_error(err.clone());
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

    pub(crate) fn all_closed(&self) -> bool {
        match self {
            Self::None => false,
            Self::One(tx) => tx.is_closed(),
            Self::Many(list) => list.iter().all(mpsc::Sender::is_closed),
        }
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
}
