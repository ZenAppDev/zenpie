use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};

use tokio::sync::watch;

type Flight<T> = Option<Result<T, String>>;
type Flights<T> = Mutex<BTreeMap<String, watch::Receiver<Flight<T>>>>;

#[derive(Debug)]
pub struct SingleFlight<T>(Flights<T>);

impl<T> Default for SingleFlight<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

struct Leader<'a, T> {
    flights: &'a Flights<T>,
    key: Option<String>,
    tx: watch::Sender<Flight<T>>,
}

impl<T> Leader<'_, T> {
    fn detach_key(&mut self) {
        if let Some(key) = self.key.take() {
            self.flights
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&key);
        }
    }
}

impl<T> Drop for Leader<'_, T> {
    fn drop(&mut self) {
        self.detach_key();
        if self.tx.receiver_count() > 0 && self.tx.borrow().is_none() {
            self.tx.send_replace(Some(Err("并发任务被取消".into())));
        }
    }
}

impl<T: Clone> SingleFlight<T> {
    pub async fn run<E: std::fmt::Display>(
        &self,
        key: &str,
        fetch: impl Future<Output = Result<T, E>>,
        error: impl FnOnce(String) -> E,
    ) -> Result<T, E> {
        let slot = {
            let mut flights = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(receiver) = flights.get(key) {
                Err(receiver.clone())
            } else {
                let (tx, receiver) = watch::channel(None);
                flights.insert(key.to_owned(), receiver);
                Ok(Leader {
                    flights: &self.0,
                    key: Some(key.to_owned()),
                    tx,
                })
            }
        };
        match slot {
            Ok(mut leader) => {
                let result = fetch.await;
                leader.detach_key();
                if leader.tx.receiver_count() > 0 {
                    leader.tx.send_replace(Some(
                        result
                            .as_ref()
                            .map(Clone::clone)
                            .map_err(ToString::to_string),
                    ));
                }
                result
            }
            Err(mut receiver) => {
                let result = receiver.wait_for(Option::is_some).await;
                result
                    .ok()
                    .and_then(|v| v.clone())
                    .unwrap_or_else(|| Err("并发任务被取消".into()))
                    .map_err(error)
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
