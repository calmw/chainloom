//! Read-only node access. Keep transport-specific types private.
use anyhow::Result;
use async_trait::async_trait;
use chainloom_chain::{BlockRef, ChainIdentity};

#[async_trait]
pub trait ChainProvider: Send + Sync {
    async fn identity(&self) -> Result<ChainIdentity>;
    async fn head(&self) -> Result<BlockRef>;
}

pub struct MockProvider {
    pub identity: ChainIdentity,
    pub head: BlockRef,
}
#[async_trait]
impl ChainProvider for MockProvider {
    async fn identity(&self) -> Result<ChainIdentity> {
        Ok(self.identity)
    }
    async fn head(&self) -> Result<BlockRef> {
        Ok(self.head)
    }
}

use alloy_rpc_client::RpcClient;
use chainloom_chain::B256;

pub struct AlloyProvider(RpcClient);
#[derive(Debug, serde::Deserialize)]
struct Header {
    number: String,
    hash: B256,
}

impl AlloyProvider {
    pub fn http(url: &str) -> Result<Self> {
        let url = url
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid RPC URL"))?;
        Ok(Self(RpcClient::new_http(url)))
    }
    async fn header(&self, tag: &str) -> Result<BlockRef> {
        let h: Option<Header> = self
            .0
            .request("eth_getBlockByNumber", (tag, false))
            .await
            .map_err(|_| anyhow::anyhow!("block RPC failed"))?;
        let h = h.ok_or_else(|| anyhow::anyhow!("missing block"))?;
        Ok(BlockRef {
            number: quantity(&h.number)?,
            hash: h.hash,
        })
    }
}
fn quantity(hex: &str) -> Result<u64> {
    Ok(u64::from_str_radix(
        hex.strip_prefix("0x")
            .ok_or_else(|| anyhow::anyhow!("missing quantity prefix"))?,
        16,
    )?)
}
#[async_trait]
impl ChainProvider for AlloyProvider {
    async fn identity(&self) -> Result<ChainIdentity> {
        let id: String = self
            .0
            .request("eth_chainId", ())
            .await
            .map_err(|_| anyhow::anyhow!("chain ID RPC failed"))?;
        let genesis = self.header("0x0").await?;
        anyhow::ensure!(genesis.number == 0, "wrong genesis height");
        Ok(ChainIdentity {
            chain_id: quantity(&id)?,
            genesis: genesis.hash,
        })
    }
    async fn head(&self) -> Result<BlockRef> {
        self.header("latest").await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_transport::mock::Asserter;
    use serde_json::json;

    #[tokio::test]
    async fn decodes_node_identity_and_latest() {
        let replies = Asserter::new();
        replies.push_success(&"0x1");
        replies.push_success(&json!({"number":"0x0","hash":B256::ZERO}));
        replies.push_success(&json!({"number":"0x69","hash":B256::repeat_byte(42)}));
        let node = AlloyProvider(RpcClient::mocked(replies));
        assert_eq!(
            node.identity().await.unwrap(),
            ChainIdentity {
                chain_id: 1,
                genesis: B256::ZERO
            }
        );
        assert_eq!(
            node.head().await.unwrap(),
            BlockRef {
                number: 105,
                hash: B256::repeat_byte(42)
            }
        );
    }
}

mod blocks;
pub use blocks::TokenMetadata;
