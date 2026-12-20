-- Imported token metadata, audit reports, scam badges and cached blob bodies.
CREATE TABLE imported_token_info(
 contract evm_address PRIMARY KEY,
 name text,
 symbol text,
 icon_url text,
 updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE audit_reports(
 id bigserial PRIMARY KEY,
 address evm_address NOT NULL,
 url text NOT NULL,
 publish_date date,
 company text NOT NULL,
 UNIQUE(address,url)
);
CREATE TABLE scam_badges(
 address evm_address PRIMARY KEY,
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE blob_bodies(
 hash evm_hash PRIMARY KEY,
 blob_data text,
 kzg_commitment text,
 kzg_proof text,
 fetched_at timestamptz NOT NULL DEFAULT now()
);

CREATE OR REPLACE FUNCTION cl_address(bytea) RETURNS jsonb LANGUAGE sql STABLE STRICT AS $$
 SELECT jsonb_build_object('hash',cl_hex($1),'name',null,'implementations','[]'::jsonb,
 'is_contract',EXISTS(SELECT FROM current_contract_codes WHERE address=$1),
 'is_verified',EXISTS(SELECT FROM current_verifications WHERE address=$1),
 'private_tags','[]'::jsonb,'public_tags','[]'::jsonb,'watchlist_names','[]'::jsonb,
 'ens_domain_name',null,'metadata',null,'proxy_type',null,
 'is_scam',EXISTS(SELECT FROM scam_badges WHERE address=$1))
$$;

DROP VIEW explorer_instances;
DROP VIEW explorer_transfers;
DROP VIEW explorer_tokens;
CREATE VIEW explorer_tokens AS
SELECT s.contract,s.standard,coalesce(i.name,t.name) AS name,coalesce(i.symbol,t.symbol) AS symbol,
 jsonb_build_object('address_hash',cl_hex(s.contract),'type',s.standard,
 'name',coalesce(i.name,t.name),'symbol',coalesce(i.symbol,t.symbol),'decimals',t.decimals::text,'total_supply',t.total_supply::text,
 'exchange_rate',null,'icon_url',i.icon_url,'circulating_market_cap',null,'volume_24h',null,
 'holders_count',coalesce((SELECT holders FROM token_holder_counts WHERE contract=s.contract),0)::text) item
FROM (SELECT DISTINCT ON (contract) contract,standard FROM token_transfers x JOIN blocks b ON b.hash=x.block_hash
 WHERE b.canonical ORDER BY contract,b.height DESC,tx_index DESC,log_index DESC) s
LEFT JOIN tokens t USING(contract)
LEFT JOIN imported_token_info i ON i.contract=s.contract;
CREATE VIEW explorer_transfers AS
SELECT x.block_hash,x.tx_index,x.log_index,x.batch_index,x.contract,x.sender,x.recipient,x.token_id,x.amount,x.standard,
 b.height,b.timestamp,i.tx_hash,jsonb_build_object(
 'block_hash',cl_hex(b.hash),'block_number',b.height,'timestamp',b.timestamp,'transaction_hash',cl_hex(i.tx_hash),
 'log_index',x.log_index,'batch_index',x.batch_index,'transaction_index',x.tx_index,'from',cl_address(sender),'to',cl_address(recipient),'token',t.item,
 'type',CASE WHEN sender=decode(repeat('00',20),'hex') THEN 'token_minting'
 WHEN recipient=decode(repeat('00',20),'hex') THEN 'token_burning' ELSE 'token_transfer' END,
 'total',jsonb_build_object('value',amount::text,'token_id',token_id::text,'decimals',t.item->'decimals'),
 'method',null) item
FROM token_transfers x JOIN blocks b ON b.hash=x.block_hash AND b.canonical
JOIN canonical_transactions i USING(block_hash,tx_index) JOIN explorer_tokens t USING(contract);
CREATE VIEW explorer_instances AS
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
