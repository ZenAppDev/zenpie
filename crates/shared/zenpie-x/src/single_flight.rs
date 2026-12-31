use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::watch;

type ErasedValue = Arc<dyn Any + Send + Sync>;
type Flight = Option<Result<ErasedValue, String>>;

#[derive(Default)]
struct SingleFlightCore {
    flights: Mutex<HashMap<String, watch::Receiver<Flight>>>,
}

pub struct SingleFlight<T>(SingleFlightCore, PhantomData<fn() -> T>);

impl<T> fmt::Debug for SingleFlight<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SingleFlight").finish()
    }
}

impl<T> Default for SingleFlight<T> {
    fn default() -> Self {
        Self(SingleFlightCore::default(), PhantomData)
    }
}

enum Slot<'a> {
    Lead(ErasedLeader<'a>),
    Wait(watch::Receiver<Flight>),
}

struct ErasedLeader<'a> {
    core: &'a SingleFlightCore,
    key: Option<String>,
    tx: watch::Sender<Flight>,
}

impl SingleFlightCore {
    #[inline(never)]
    fn enter(&self, key: &str) -> Slot<'_> {
        let mut flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(receiver) = flights.get(key) {
            Slot::Wait(receiver.clone())
        } else {
            let (tx, receiver) = watch::channel(None);
            flights.insert(key.to_owned(), receiver);
            Slot::Lead(ErasedLeader {
                core: self,
                key: Some(key.to_owned()),
                tx,
            })
        }
    }

    #[inline(never)]
    async fn wait(mut rx: watch::Receiver<Flight>) -> Result<ErasedValue, String> {
        let result = rx.wait_for(Option::is_some).await;
        result
            .ok()
            .and_then(|v| v.clone())
            .unwrap_or_else(|| Err("并发任务被取消".into()))
    }
}

impl ErasedLeader<'_> {
    #[inline(never)]
    fn detach_key(&mut self) {
        if let Some(key) = self.key.take() {
            self.core
                .flights
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&key);
        }
    }

    #[inline(never)]
    fn has_waiters(&self) -> bool {
        self.tx.receiver_count() > 0
    }

    #[inline(never)]
    fn finish_ok(&mut self, val: ErasedValue) {
        self.tx.send_replace(Some(Ok(val)));
    }

    #[inline(never)]
    fn finish_err(&mut self, err: String) {
        self.tx.send_replace(Some(Err(err)));
    }
}

impl Drop for ErasedLeader<'_> {
    fn drop(&mut self) {
        self.detach_key();
        if self.tx.receiver_count() > 0 && self.tx.borrow().is_none() {
            self.tx.send_replace(Some(Err("并发任务被取消".into())));
        }
    }
}

impl<T: Clone + Send + Sync + 'static> SingleFlight<T> {
    pub async fn run<E: fmt::Display>(
        &self,
        key: &str,
        fetch: impl Future<Output = Result<T, E>>,
        error: impl FnOnce(String) -> E,
    ) -> Result<T, E> {
        match self.0.enter(key) {
            Slot::Lead(mut leader) => {
                let result = fetch.await;
                leader.detach_key();
                if leader.has_waiters() {
                    match &result {
                        Ok(val) => leader.finish_ok(Arc::new(val.clone())),
                        Err(e) => leader.finish_err(e.to_string()),
                    }
                }
                result
            }
            Slot::Wait(rx) => {
                let value = SingleFlightCore::wait(rx).await;
                let typed = value.and_then(|any| {
                    any.downcast::<T>()
                        .map(|v| (*v).clone())
                        .map_err(|_| "并发任务结果类型不匹配".to_string())
                });
                typed.map_err(error)
            }
        }
    }

    pub async fn run_str(
        &self,
        key: &str,
        fetch: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        self.run(key, fetch, std::convert::identity).await
    }
}
