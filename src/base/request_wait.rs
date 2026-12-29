//! Why a request to a model waits, told to whoever watches it: the client that waits does not
//! know which agent it works for.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestWait {
    /// The provider said 429: it is sent again.
    Refused {
        retry: usize,
        delay: Duration,
        reason: String,
    },
    /// It has waited for room in `tokens_per_minute`.
    Throttled { waited: Duration, limit: u64 },
}

type Watcher = Arc<dyn Fn(&RequestWait) + Send + Sync>;

tokio::task_local! {
    static WATCHER: Watcher;
}

/// Runs `request`, and tells `watcher` when it waits.
pub async fn watch_waits<T>(
    watcher: impl Fn(&RequestWait) + Send + Sync + 'static,
    request: impl Future<Output = T>,
) -> T {
    WATCHER.scope(Arc::new(watcher), request).await
}

pub fn report_wait(wait: &RequestWait) {
    let _ = WATCHER.try_with(|watcher| watcher(wait));
}
