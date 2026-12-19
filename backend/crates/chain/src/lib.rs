//! Shared EVM domain types. No network or database dependencies.
pub use alloy_primitives::{Address, B256, U256};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockRef {
    pub number: u64,
    pub hash: B256,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainIdentity {
    pub chain_id: u64,
    pub genesis: B256,
}

/// A full block and receipts ordered by transaction position.
#[derive(Debug)]
pub struct Bundle {
    pub header: BlockRef,
    pub parent: B256,
    pub block: serde_json::Value,
    pub receipts: Vec<serde_json::Value>,
}
pub use alloy_primitives::hex;
pub use alloy_primitives::keccak256;
