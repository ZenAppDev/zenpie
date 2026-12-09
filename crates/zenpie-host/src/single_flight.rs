//! 合并同一键的在途索引请求。调用方取消时，等待者也会收到明确结果。

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};

use tokio::sync::watch;

type Flight<T> = Option<Result<T, String>>;
type Flights<T> = Mutex<BTreeMap<String, watch::Receiver<Flight<T>>>>;

#[derive(Debug)]
pub(crate) struct SingleFlight<T>(Flights<T>);

impl<T> Default for SingleFlight<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

struct Leader<'a, T> {
    flights: &'a Flights<T>,
    key: String,
    tx: watch::Sender<Flight<T>>,
}

impl<T> Drop for Leader<'_, T> {
    fn drop(&mut self) {
        if self.tx.borrow().is_none() {
            self.tx.send_replace(Some(Err("索引同步任务被取消".into())));
        }
        self.flights
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

impl<T: Clone> SingleFlight<T> {
    pub(crate) async fn run<E: std::fmt::Display>(
        &self,
        key: &str,
        fetch: impl Future<Output = Result<T, E>>,
        error: impl FnOnce(String) -> E,
    ) -> Result<T, E> {
        let (leader, mut receiver) = {
            let mut flights = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(receiver) = flights.get(key) {
                (None, receiver.clone())
            } else {
                let (tx, receiver) = watch::channel(None);
                flights.insert(key.to_owned(), receiver.clone());
                (
                    Some(Leader {
                        flights: &self.0,
                        key: key.to_owned(),
                        tx,
                    }),
                    receiver,
                )
            }
        };
        if let Some(leader) = leader {
            let result = fetch.await;
            leader.tx.send_replace(Some(
                result
                    .as_ref()
                    .map(Clone::clone)
                    .map_err(ToString::to_string),
            ));
            return result;
        }
        let result = receiver.wait_for(Option::is_some).await;
        result
            .ok()
            .and_then(|v| v.clone())
            .unwrap_or_else(|| Err("索引同步任务被取消".into()))
            .map_err(error)
    }
}
