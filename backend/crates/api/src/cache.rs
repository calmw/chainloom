//! One Moka cache per namespace per API process. All weights are estimated bytes.
use metrics::{counter, gauge};
use moka::future::Cache;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{future::Future, hash::Hash, sync::Arc, time::Duration};

pub struct Managed<K, V> {
    inner: Cache<K, V>,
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
        let ttl = number(
            &format!("{prefix}_CACHE_TTL_SECONDS"),
            seconds,
            if name == "state_changes" { 1800 } else { 86400 },
        );
        let enabled = std::env::var(format!("{prefix}_CACHE_ENABLED")).as_deref() != Ok("false");
        let capacity = if enabled && ttl > 0 {
            number(&format!("{prefix}_CACHE_MAX_MB"), mb, 4096) * 1024 * 1024
        } else {
            0
        };
        let inner = Cache::builder()
            .max_capacity(capacity)
            .time_to_live(Duration::from_secs(ttl.max(1)))
            .weigher(move |k, v| weigh(k, v).clamp(1, u32::MAX as usize) as u32)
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
        if let Some(value) = self.inner.get(&key).await {
            counter!("chainloom_cache_requests_total","cache"=>name,"result"=>"hit").increment(1);
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(value);
        }
        counter!("chainloom_cache_requests_total","cache"=>name,"result"=>"miss").increment(1);
        self.misses.fetch_add(1, Ordering::Relaxed);
        self.inner
            .try_get_with(key, async {
                counter!("chainloom_cache_loads_total","cache"=>name).increment(1);
                loader.await
            })
            .await
    }

    pub async fn invalidate(&self, key: &K) {
        self.inner.invalidate(key).await;
    }

    pub async fn report(&self) {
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
