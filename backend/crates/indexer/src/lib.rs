//! Realtime starts at the observed head. Catchup leases batches from the high end.
use chainloom_chain::{BlockRef, ChainIdentity};
use chainloom_rpc::ChainProvider;
use std::{num::NonZeroU64, ops::RangeInclusive};

pub async fn realtime_start(
    provider: &dyn ChainProvider,
    expected: ChainIdentity,
) -> anyhow::Result<BlockRef> {
    anyhow::ensure!(
        provider.identity().await? == expected,
        "chain identity mismatch"
    );
    provider.head().await
}

/// Descending batches, ascending heights within each batch.
pub fn batches(
    range: RangeInclusive<u64>,
    size: NonZeroU64,
) -> impl Iterator<Item = RangeInclusive<u64>> {
    let (lo, hi) = range.into_inner();
    let mut end = (lo <= hi).then_some(hi);
    std::iter::from_fn(move || {
        let upper = end?;
        let lower = lo.max(upper.saturating_sub(size.get() - 1));
        end = lower.checked_sub(1).filter(|n| *n >= lo);
        Some(lower..=upper)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chainloom_chain::B256;
    use chainloom_rpc::MockProvider;
    #[test]
    fn order_and_tail() {
        let actual: Vec<_> = batches(0..=42, NonZeroU64::new(10).unwrap()).collect();
        assert_eq!(actual, [33..=42, 23..=32, 13..=22, 3..=12, 0..=2]);
        assert_eq!(batches(7..=9, NonZeroU64::MAX).next(), Some(7..=9));
    }
    #[tokio::test]
    async fn restart_and_wrong_chain() {
        let id = ChainIdentity {
            chain_id: 1,
            genesis: B256::ZERO,
        };
        let provider = MockProvider {
            identity: id,
            head: BlockRef {
                number: 105,
                hash: B256::ZERO,
            },
        };
        assert_eq!(realtime_start(&provider, id).await.unwrap(), provider.head);
        assert!(
            realtime_start(&provider, ChainIdentity { chain_id: 2, ..id })
                .await
                .is_err()
        );
    }
}
mod service;
pub use service::run;
