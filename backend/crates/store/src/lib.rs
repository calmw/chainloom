use sqlx::{PgPool, postgres::PgPoolOptions};

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

pub async fn connect(url: &str, limit: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(limit)
        .connect(url)
        .await
}

#[derive(Clone)]
pub struct ReadStore(PgPool);
impl ReadStore {
    pub async fn open(url: &str) -> Result<Self, sqlx::Error> {
        Ok(Self(PgPoolOptions::new()
.max_connections(20)
.acquire_timeout(std::time::Duration::from_secs(2))
.after_connect(|conn,_| Box::pin(async move {
sqlx::query("SELECT set_config('statement_timeout','4s',false), set_config('lock_timeout','500ms',false)").execute(conn).await?;
Ok(())
}))
.connect(url).await?))
    }
    pub async fn ready(&self) -> bool {
        sqlx::query("SELECT height FROM blocks LIMIT 0")
            .execute(&self.0)
            .await
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires empty disposable DATABASE_URL"]
    async fn constraints() {
        let db = connect(&std::env::var("DATABASE_URL").unwrap(), 1)
            .await
            .unwrap();
        let version: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(
            version / 10_000,
            17,
            "integration tests require PostgreSQL 17"
        );
        for _ in 0..2 {
            MIGRATOR.run(&db).await.unwrap();
        }
        let mut tx = db.begin().await.unwrap();
        let insert = "INSERT INTO missing_ranges(lo,hi,priority,epoch) VALUES ($1,$2,2,0)";
        for (lo, hi) in [(1i64, 10i64), (11, 20)] {
            sqlx::query(insert)
                .bind(lo)
                .bind(hi)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        let e = sqlx::query(insert)
            .bind(10i64)
            .bind(11i64)
            .execute(&mut *tx)
            .await
            .unwrap_err();
        assert_eq!(
            e.as_database_error().unwrap().code().as_deref(),
            Some("23P01")
        );
        tx.rollback().await.unwrap();

        let mut tx = db.begin().await.unwrap();
        let block = "INSERT INTO blocks(hash,height,parent_hash,canonical) VALUES ($1,42,$2,$3)";
        for (id, canonical) in [(1u8, true), (2, false), (3, true)] {
            let result = sqlx::query(block)
                .bind(vec![id; 32])
                .bind(vec![0u8; 32])
                .bind(canonical)
                .execute(&mut *tx)
                .await;
            if id == 3 {
                assert!(
                    result
                        .unwrap_err()
                        .as_database_error()
                        .unwrap()
                        .is_unique_violation()
                );
            } else {
                result.unwrap();
            }
        }
        tx.rollback().await.unwrap();
    }
}
pub mod import;

impl ReadStore {
    pub async fn status(&self) -> Result<Option<serde_json::Value>, sqlx::Error> {
        sqlx::query_scalar(include_str!("sql/select_missing_ranges.sql"))
            .fetch_optional(&self.0)
            .await
    }
}
mod assets;

impl ReadStore {
    pub async fn activity(&self, hash: &[u8]) -> Result<Option<serde_json::Value>, sqlx::Error> {
        sqlx::query_scalar(include_str!("sql/activity.sql"))
            .bind(hash)
            .fetch_optional(&self.0)
            .await
    }
    pub async fn balances(&self, address: &[u8]) -> Result<serde_json::Value, sqlx::Error> {
        sqlx::query_scalar(include_str!("sql/balances.sql"))
            .bind(address)
            .fetch_one(&self.0)
            .await
    }
    pub async fn token(&self, address: &[u8]) -> Result<Option<serde_json::Value>, sqlx::Error> {
        sqlx::query_scalar(include_str!("sql/token.sql"))
            .bind(address)
            .fetch_optional(&self.0)
            .await
    }
    pub async fn instance(
        &self,
        address: &[u8],
        id: String,
    ) -> Result<Option<serde_json::Value>, sqlx::Error> {
        sqlx::query_scalar("SELECT jsonb_build_object('owner','0x'||encode(owner,'hex'),'token_id',token_id::text,'height',source_height,'block_hash','0x'||encode(source_block,'hex')) FROM token_instances WHERE contract=$1 AND token_id=$2::text::numeric").bind(address).bind(id).fetch_optional(&self.0).await
    }
}
impl ReadStore {
    pub fn pool(&self) -> &PgPool {
        &self.0
    }
}
