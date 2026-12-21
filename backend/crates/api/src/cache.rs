//! One Moka cache per namespace per API process. All weights are estimated bytes.
use metrics::{counter, gauge};
use moka::future::Cache;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{future::Future, hash::Hash, sync::Arc, time::Duration};

pub struct Managed<K, V> {
    inner: Cache<K, (V, u32)>,
    weigh: fn(&K, &V) -> usize,
    entry_max: u64,
    name: &'static str,
    capacity: u64,
    hits: AtomicU64,
    misses: AtomicU64,
}

fn number(key: &str, default: u64, max: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
        .min(max)
}

enum Skip<V, E> {
    Failed(Arc<E>),
    Uncached(V),
}

impl<V: Clone, E> Clone for Skip<V, E> {
    fn clone(&self) -> Self {
        match self {
            Self::Failed(e) => Self::Failed(e.clone()),
            Self::Uncached(v) => Self::Uncached(v.clone()),
        }
    }
}

const MODULES: [(&str, u64, u64); 5] = [
    ("STATE_CHANGES", 128, 30),
    ("PROXY", 32, 60),
    ("COMPILER", 1, 3600),
    ("HOME", 4, 2),
    ("GAS", 1, 2),
];
fn scaled(request: u64, sum: u64, total: u64) -> u64 {
    if sum <= total {
        request
    } else {
        ((request as u128 * total as u128) / sum as u128) as u64
    }
}
fn budget(prefix: &str, mb: u64, seconds: u64) -> (u64, u64) {
    let ttl = number(
        &format!("{prefix}_CACHE_TTL_SECONDS"),
        seconds,
        if prefix == "STATE_CHANGES" {
            1800
        } else {
            86400
        },
    );
    let enabled = std::env::var(format!("{prefix}_CACHE_ENABLED")).as_deref() != Ok("false");
    let requested = if enabled && ttl > 0 {
        number(&format!("{prefix}_CACHE_MAX_MB"), mb, 4096) * 1024 * 1024
    } else {
        0
    };
    (requested, ttl)
}

impl<K, V> Managed<K, V>
where
    K: Hash + Eq + Clone + Send + Sync + 'static,
    V: Clone + Send + Sync + 'static,
{
    pub fn new(
        name: &'static str,
        prefix: &str,
        mb: u64,
        seconds: u64,
        weigh: fn(&K, &V) -> usize,
    ) -> Self {
        let (requested, ttl) = budget(prefix, mb, seconds);
        let sum = MODULES.iter().map(|&(p, m, t)| budget(p, m, t).0).sum();
        let total = number("CACHE_TOTAL_MAX_MB", 256, 12288) * 1024 * 1024;
        let capacity = scaled(requested, sum, total);
        let entry_max = (number("CACHE_MAX_ENTRY_KB", 512, 4194303) * 1024).min(capacity);
        gauge!("chainloom_cache_budget_bytes").set(total as f64);
        let inner = Cache::builder()
            .max_capacity(capacity)
            .time_to_live(Duration::from_secs(ttl.max(1)))
            .weigher(|_: &K, v: &(V, u32)| v.1)
            .eviction_listener(move |_, _, cause| {
                let reason = match cause {
                    moka::notification::RemovalCause::Size => "size",
                    moka::notification::RemovalCause::Expired => "expired",
                    moka::notification::RemovalCause::Explicit => "invalidated",
                    moka::notification::RemovalCause::Replaced => "replaced",
                };
                counter!("chainloom_cache_removals_total","cache"=>name,"reason"=>reason)
                    .increment(1);
            })
            .build();
        Self {
            inner,
            weigh,
            entry_max,
            name,
            capacity,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub async fn load<E: Send + Sync + 'static>(
        &self,
        key: K,
        loader: impl Future<Output = Result<V, E>>,
    ) -> Result<V, Arc<E>> {
        let name = self.name;
        if self.capacity == 0 {
            counter!("chainloom_cache_requests_total","cache"=>name,"result"=>"bypass")
                .increment(1);
            return loader.await.map_err(Arc::new);
        }
        if let Some((value, _)) = self.inner.get(&key).await {
            counter!("chainloom_cache_requests_total","cache"=>name,"result"=>"hit").increment(1);
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(value);
        }
        counter!("chainloom_cache_requests_total","cache"=>name,"result"=>"miss").increment(1);
        self.misses.fetch_add(1, Ordering::Relaxed);
        let result = self
            .inner
            .try_get_with(key.clone(), async {
                counter!("chainloom_cache_loads_total","cache"=>name).increment(1);
                let value = loader.await.map_err(|e| Skip::Failed(Arc::new(e)))?;
                if crate::metrics::guard::paused() {
                    counter!("chainloom_cache_skipped_total","cache"=>name,"reason"=>"pressure")
                        .increment(1);
                    return Err(Skip::Uncached(value));
                }
                let weight = (self.weigh)(&key, &value).max(1) as u64;
                if weight > self.entry_max {
                    counter!("chainloom_cache_skipped_total","cache"=>name,"reason"=>"oversize")
                        .increment(1);
                    return Err(Skip::Uncached(value));
                }
                Ok((value, weight as u32))
            })
            .await;
        match result {
            Ok((v, _)) => Ok(v),
            Err(skip) => match Arc::unwrap_or_clone(skip) {
                Skip::Failed(e) => Err(e),
                Skip::Uncached(v) => Ok(v),
            },
        }
    }

    pub async fn invalidate(&self, key: &K) {
        self.inner.invalidate(key).await;
    }

    pub async fn report(&self) {
        gauge!("chainloom_cache_entry_limit_bytes","cache"=>self.name).set(self.entry_max as f64);
        self.inner.run_pending_tasks().await;
        gauge!("chainloom_cache_entries","cache"=>self.name).set(self.inner.entry_count() as f64);
        gauge!("chainloom_cache_weight_bytes","cache"=>self.name)
            .set(self.inner.weighted_size() as f64);
        gauge!("chainloom_cache_capacity_bytes","cache"=>self.name).set(self.capacity as f64);
        let hits = self.hits.load(Ordering::Relaxed) as f64;
        let requests = hits + self.misses.load(Ordering::Relaxed) as f64;
        gauge!("chainloom_cache_hit_ratio","cache"=>self.name).set(hits / requests.max(1.0));
        gauge!("chainloom_cache_usage_ratio","cache"=>self.name)
            .set(self.inner.weighted_size() as f64 / self.capacity.max(1) as f64);
        for result in ["hit", "miss", "bypass"] {
            counter!("chainloom_cache_requests_total","cache"=>self.name,"result"=>result)
                .increment(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_budget() {
        assert_eq!(scaled(128, 161, 256), 128);
        assert_eq!(scaled(128, 161, 0), 0);
        assert!(
            [128, 32, 1]
                .iter()
                .map(|v| scaled(*v, 161, 100))
                .sum::<u64>()
                <= 100
        );
    }
    #[tokio::test]
    async fn oversized_and_eviction() {
        let mut c = Managed::new("test", "TEST_LOCAL_CACHE", 1, 60, |_: &u32, v: &usize| *v);
        c.entry_max = 65536;
        for k in 0..128 {
            assert_eq!(c.load(k, async { Ok::<_, ()>(65536) }).await, Ok(65536));
        }
        c.report().await;
        assert!(c.inner.weighted_size() <= c.capacity && c.inner.entry_count() < 128);
        assert_eq!(c.load(999, async { Ok::<_, ()>(65537) }).await, Ok(65537));
        assert!(!c.inner.contains_key(&999));
    }
    #[tokio::test]
    async fn coalesces_and_does_not_store_errors() {
        let c = Managed::new("test", "TEST_LOCAL_CACHE", 1, 60, |_: &u32, _: &u32| 128);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let get = || {
            c.load(1, async {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tokio::task::yield_now().await;
                Ok::<_, ()>(10)
            })
        };
        let (a, b) = tokio::join!(get(), get());
        assert_eq!((a, b), (Ok(10), Ok(10)));
        assert_eq!(calls.into_inner(), 1);
        c.report().await;
        assert_eq!(c.inner.weighted_size(), 128);
        c.invalidate(&1).await;
        assert!(c.load(1, async { Err(()) }).await.is_err());
        assert_eq!(c.load(1, async { Ok::<_, ()>(20) }).await, Ok(20));
    }
}
