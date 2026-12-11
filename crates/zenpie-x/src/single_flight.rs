//! 同键并发请求去重器（Single-Flight）：同一键的并发异步调用共享一次执行，并在 Leader 取消时通知等待者。

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};

use tokio::sync::watch;

type Flight<T> = Option<Result<T, String>>;
type Flights<T> = Mutex<BTreeMap<String, watch::Receiver<Flight<T>>>>;

/// 并发同键去重器。
#[derive(Debug)]
pub struct SingleFlight<T>(Flights<T>);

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
            self.tx.send_replace(Some(Err("并发任务被取消".into())));
        }
        self.flights
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

impl<T: Clone> SingleFlight<T> {
    /// 以 `key` 合并并发调用；首个进入者执行 `fetch`，其余等待者共享结果并在取消/失败时经 `error` 转换错误类型。
    pub async fn run<E: std::fmt::Display>(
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
            .unwrap_or_else(|| Err("并发任务被取消".into()))
            .map_err(error)
    }

    /// 以 `String` 作为错误类型的便捷包装。
    pub async fn run_str(
        &self,
        key: &str,
        fetch: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        self.run(key, fetch, std::convert::identity).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::SingleFlight;

    #[tokio::test]
    async fn deduplicates_concurrent_calls_and_propagates_errors() {
        let flight = Arc::new(SingleFlight::<u32>::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let (r1, r2) = tokio::join!(
            flight.run_str("k1", {
                let calls = Arc::clone(&calls);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    Ok(7)
                }
            }),
            flight.run_str("k1", {
                let calls = Arc::clone(&calls);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    Ok(7)
                }
            }),
        );
        assert_eq!(r1, Ok(7));
        assert_eq!(r2, Ok(7));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let (e1, e2) = tokio::join!(
            flight.run_str("k2", async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Err("boom".to_string())
            }),
            flight.run_str("k2", async { Ok(0) }),
        );
        assert_eq!(e1, Err("boom".to_string()));
        assert_eq!(e2, Err("boom".to_string()));
    }
}
