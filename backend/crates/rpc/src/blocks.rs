use super::*;
use anyhow::{Context, ensure};
use chainloom_chain::Bundle;
use serde_json::Value;
use std::collections::HashSet;

fn hash(v: &Value) -> Result<B256> {
    Ok(v.as_str().context("hash missing")?.parse()?)
}
fn num(v: &Value) -> Result<u64> {
    quantity(v.as_str().context("quantity missing")?)
}
fn array(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().context("array missing")
}

impl AlloyProvider {
    pub async fn at(&self, height: u64) -> Result<BlockRef> {
        let h = self.header(&format!("{height:#x}")).await?;
        ensure!(h.number == height, "wrong header height");
        Ok(h)
    }

    async fn receipts(&self, tag: &str, txs: &[Value]) -> Result<Vec<Value>> {
        if txs.is_empty() {
            return Ok(vec![]);
        }
        if txs.len() <= 200 {
            match self
                .0
                .request::<_, Option<Vec<Value>>>("eth_getBlockReceipts", (tag,))
                .await
            {
                Ok(Some(rows)) => return Ok(rows),
                Ok(None) => anyhow::bail!("receipts unavailable"),
                Err(e)
                    if e.as_error_resp()
                        .is_some_and(|e| matches!(e.code, -32601 | -32602))
                        || e.as_transport_err()
                            .and_then(|e| e.as_http_error())
                            .is_some_and(|h| h.status == 413) => {}
                Err(_) => anyhow::bail!("block receipt transport failed"),
            }
        }
        let mut out = Vec::with_capacity(txs.len());
        let mut width = 32;
        while out.len() < txs.len() {
            let chunk = &txs[out.len()..(out.len() + width).min(txs.len())];
            let mut batch = self.0.new_batch();
            let mut pending = vec![];
            for tx in chunk {
                pending.push(
                    batch.add_call::<_, Value>(
                        "eth_getTransactionReceipt",
                        &(hash(&tx["hash"])?,),
                    )?,
                );
            }
            match batch.send().await {
                Ok(()) => {
                    for item in pending {
                        out.push(
                            item.await
                                .map_err(|_| anyhow::anyhow!("receipt batch item failed"))?,
                        );
                    }
                }
                Err(e)
                    if width > 1
                        && e.as_transport_err()
                            .and_then(|e| e.as_http_error())
                            .is_some_and(|h| h.status == 413) =>
                {
                    width /= 2;
                }
                Err(e)
                    if e.as_transport_err()
                        .and_then(|e| e.as_http_error())
                        .is_some_and(|h| matches!(h.status, 400 | 413))
                        || e.as_error_resp()
                            .is_some_and(|e| matches!(e.code, -32602..=-32600)) =>
                {
                    for tx in chunk {
                        let r: Value = self
                            .0
                            .request("eth_getTransactionReceipt", (hash(&tx["hash"])?,))
                            .await
                            .map_err(|_| anyhow::anyhow!("transaction receipt failed"))?;
                        out.push(r);
                    }
                }
                Err(_) => anyhow::bail!("batch transport failed"),
            }
        }
        Ok(out)
    }

    pub async fn fetch(&self, height: u64) -> Result<Bundle> {
        let tag = format!("{height:#x}");
        let block: Value = self
            .0
            .request("eth_getBlockByNumber", (&tag, true))
            .await
            .map_err(|_| anyhow::anyhow!("block fetch failed"))?;
        ensure!(num(&block["number"])? == height, "height mismatch");
        let header = BlockRef {
            number: height,
            hash: hash(&block["hash"])?,
        };
        let parent = hash(&block["parentHash"])?;
        let txs = array(&block["transactions"])?;
        let mut receipts = self.receipts(&tag, txs).await?;
        ensure!(txs.len() == receipts.len(), "incomplete receipts");
        receipts.sort_by_key(|r| num(&r["transactionIndex"]).unwrap_or(u64::MAX));
        let mut indices = HashSet::new();
        for (i, (tx, r)) in txs.iter().zip(&receipts).enumerate() {
            let expected = hash(&tx["hash"])?;
            ensure!(hash(&r["transactionHash"])? == expected, "wrong receipt");
            for v in [tx, r].into_iter().chain(array(&r["logs"])?) {
                ensure!(
                    hash(&v["blockHash"])? == header.hash
                        && num(&v["blockNumber"])? == height
                        && num(&v["transactionIndex"])? == i as u64,
                    "foreign block or transaction"
                );
            }
            for log in array(&r["logs"])? {
                ensure!(
                    hash(&log["transactionHash"])? == expected
                        && log["removed"] != true
                        && indices.insert(num(&log["logIndex"])?)
                        && array(&log["topics"])?.len() <= 4,
                    "invalid log"
                );
            }
        }
        Ok(Bundle {
            header,
            parent,
            block,
            receipts,
        })
    }
}

impl AlloyProvider {
    pub async fn code_at(&self, address: chainloom_chain::Address, block: B256) -> Result<Vec<u8>> {
        let tag = serde_json::json!({"blockHash":block,"requireCanonical":true});
        let response: String = self
            .0
            .request("eth_getCode", (address, tag))
            .await
            .map_err(|_| anyhow::anyhow!("code lookup failed"))?;
        Ok(chainloom_chain::hex::decode(
            response.strip_prefix("0x").context("invalid bytecode")?,
        )?)
    }
}

use chainloom_chain::{Address, U256, hex};
pub struct TokenMetadata {
    pub name: Option<String>,
    pub symbol: Option<String>,
    pub decimals: u8,
    pub supply: U256,
}
fn abi_text(bytes: Vec<u8>) -> Option<String> {
    let data = if bytes.len() == 32 {
        &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(32)]
    } else {
        if bytes.len() < 64 || U256::from_be_slice(&bytes[..32]) != U256::from(32) {
            return None;
        }
        let len = usize::try_from(U256::from_be_slice(&bytes[32..64])).ok()?;
        if len > 1024 {
            return None;
        }
        bytes.get(64..64 + len)?
    };
    let text = std::str::from_utf8(data).ok()?;
    (!text.contains('\0')).then(|| text.to_owned())
}
impl AlloyProvider {
    pub async fn balance_at(&self, a: Address, b: B256) -> Result<U256> {
        let tag = serde_json::json!({"blockHash":b,"requireCanonical":true});
        let v: String = self
            .0
            .request("eth_getBalance", (a, tag))
            .await
            .map_err(|_| anyhow::anyhow!("balance unavailable"))?;
        Ok(v.parse()?)
    }
    async fn call(&self, a: Address, b: B256, data: &str) -> Result<Vec<u8>> {
        let tag = serde_json::json!({"blockHash":b,"requireCanonical":true});
        let req = serde_json::json!({"to":a,"data":data,"gas":"0x30d40"});
        let v: String = self
            .0
            .request("eth_call", (req, tag))
            .await
            .map_err(|_| anyhow::anyhow!("metadata unavailable"))?;
        Ok(hex::decode(v.strip_prefix("0x").context("bad metadata")?)?)
    }
    pub async fn token_at(&self, a: Address, b: B256) -> Result<TokenMetadata> {
        let decimals = self.call(a, b, "0x313ce567").await?;
        let supply = self.call(a, b, "0x18160ddd").await?;
        ensure!(
            decimals.len() == 32 && supply.len() == 32,
            "invalid ERC20 result"
        );
        Ok(TokenMetadata {
            decimals: u8::try_from(U256::from_be_slice(&decimals))?,
            supply: U256::from_be_slice(&supply),
            name: self.call(a, b, "0x06fdde03").await.ok().and_then(abi_text),
            symbol: self.call(a, b, "0x95d89b41").await.ok().and_then(abi_text),
        })
    }
}

impl AlloyProvider {
    pub async fn token_balance(
        &self,
        contract: Address,
        holder: Address,
        id: Option<U256>,
        b: B256,
    ) -> Result<U256> {
        let selector = if id.is_some() { "00fdd58e" } else { "70a08231" };
        let mut data = format!("0x{selector}{}{}", "00".repeat(12), hex::encode(holder));
        if let Some(id) = id {
            data.push_str(&hex::encode(id.to_be_bytes::<32>()));
        }
        let output = self.call(contract, b, &data).await?;
        ensure!(output.len() == 32, "invalid balanceOf");
        Ok(U256::from_be_slice(&output))
    }

    async fn check_inclusion(&self, block: B256, tx: B256) -> Result<()> {
        let receipt: Value = self
            .0
            .request("eth_getTransactionReceipt", (tx,))
            .await
            .map_err(|_| anyhow::anyhow!("receipt unavailable"))?;
        ensure!(
            hash(&receipt["blockHash"])? == block && hash(&receipt["transactionHash"])? == tx,
            "trace inclusion changed"
        );
        Ok(())
    }
    pub async fn trace_block(&self, block: B256, hashes: &[Vec<u8>]) -> Result<Vec<Value>> {
        let opts = serde_json::json!({"tracer":"callTracer","timeout":"15s"});
        match self
            .0
            .request("debug_traceBlockByHash", (block, &opts))
            .await
        {
            Ok(rows) => return Ok(rows),
            Err(e) if e.as_error_resp().is_some_and(|r| r.code == -32601) => {}
            Err(_) => anyhow::bail!("trace failed"),
        }
        let mut rows = Vec::with_capacity(hashes.len());
        for key in hashes {
            let tx = B256::try_from(key.as_slice())?;
            self.check_inclusion(block, tx).await?;
            let result: Value = self
                .0
                .request("debug_traceTransaction", (tx, &opts))
                .await
                .map_err(|_| anyhow::anyhow!("transaction trace unavailable"))?;
            self.check_inclusion(block, tx).await?;
            rows.push(serde_json::json!({"txHash":tx,"result":result}));
        }
        Ok(rows)
    }
}
