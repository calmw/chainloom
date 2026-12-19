//! API-facing read service; write pool is never exposed.
use chainloom_store::ReadStore;
#[derive(Clone)]
pub struct Queries(pub ReadStore);
impl Queries {
    pub async fn ready(&self) -> bool {
        self.0.ready().await
    }
}
impl Queries {
    pub async fn index_status(&self) -> Option<serde_json::Value> {
        self.0.status().await.ok().flatten()
    }
}
pub mod decode;
