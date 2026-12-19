//! Optional signature lookup; candidates are not verified ABI entries.
#[async_trait::async_trait]
pub trait SignatureLookup: Send + Sync {
    type Error;
    async fn candidates(&self, topic: chainloom_chain::B256) -> Result<Vec<String>, Self::Error>;
}
