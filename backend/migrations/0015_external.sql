CREATE TABLE nft_images(
 contract evm_address,token_id uint256, block_hash bytea,
 mime text NOT NULL CHECK(mime IN ('image/png','image/jpeg')),
 content bytea NOT NULL CHECK(octet_length(content)<=1048576),
 PRIMARY KEY(contract,token_id,block_hash),
 FOREIGN KEY(contract,token_id,block_hash) REFERENCES nft_documents ON DELETE CASCADE
);
ALTER TABLE native_market_history ADD COLUMN observed_at timestamptz;
CREATE FUNCTION record_quote(ts bigint,price float8,cap float8) RETURNS void LANGUAGE plpgsql SECURITY DEFINER
 SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE observed timestamptz:=to_timestamp(ts);
BEGIN
 IF observed NOT BETWEEN now()-interval '15 minutes' AND now()+interval '30 seconds' OR price<=0 THEN
  RAISE EXCEPTION 'invalid quote';
 END IF;
 INSERT INTO native_market_history VALUES((observed AT TIME ZONE 'UTC')::date,price,cap,'worker',observed)
 ON CONFLICT(day) DO UPDATE SET closing_price=excluded.closing_price,market_cap=excluded.market_cap,observed_at=excluded.observed_at
 WHERE native_market_history.source='worker' AND native_market_history.observed_at<excluded.observed_at;
END$$;
REVOKE ALL ON FUNCTION record_quote(bigint,float8,float8) FROM PUBLIC;
CREATE OR REPLACE VIEW explorer_instances AS
WITH ids AS (
 SELECT contract,token_id,owner,true AS is_unique FROM token_instances
 UNION ALL
 SELECT DISTINCT contract,token_id,NULL::bytea,false FROM token_transfers t JOIN blocks b ON b.hash=t.block_hash
 WHERE canonical AND standard='ERC-1155'
)
SELECT ids.*,jsonb_build_object('id',token_id::text,'owner',cl_address(owner),'token',t.item,
 'metadata',d.metadata,'token_uri',d.uri,'is_unique',is_unique,'image_url',
 CASE WHEN EXISTS(SELECT FROM nft_images m WHERE m.contract=d.contract AND m.token_id=d.token_id AND m.block_hash=d.block_hash) THEN '/api/v2/tokens/0x'||encode(ids.contract,'hex')||'/instances/'||ids.token_id::text||'/image' WHEN d.metadata->>'image' ~ '^https?://' THEN d.metadata->>'image' END) item
FROM ids JOIN explorer_tokens t USING(contract) LEFT JOIN current_nft_documents d USING(contract,token_id);
