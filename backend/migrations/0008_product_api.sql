-- Chainloom schema slice: 0008_product_api

-- --- from 0026_product_gaps.sql --- 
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

-- --- from 0027_constructor_args.sql --- 
-- Solidity creation input is creation bytecode followed by constructor arguments.
-- The bytecode ends with CBOR metadata: text "solc", 3 version bytes, then a 2-byte length.
CREATE FUNCTION contract_creation_input(a bytea) RETURNS bytea
LANGUAGE sql STABLE PARALLEL SAFE AS $$
 SELECT input FROM (
  SELECT t.input, b.height, 0 AS ord
  FROM receipts r
  JOIN blocks b ON b.hash=r.block_hash AND b.canonical
  JOIN tx_inclusions i ON i.block_hash=r.block_hash AND i.tx_index=r.tx_index
  JOIN transactions t ON t.tx_hash=i.tx_hash
  WHERE r.contract_address=a AND t.input IS NOT NULL
  UNION ALL
  SELECT it.input, b.height, 1
  FROM internal_transactions it
  JOIN blocks b ON b.hash=it.block_hash AND b.canonical
  WHERE it.to_address=a AND upper(it.kind) IN ('CREATE','CREATE2')
    AND it.error IS NULL AND it.input IS NOT NULL
 ) s
 ORDER BY height, ord
 LIMIT 1
$$;

CREATE FUNCTION solidity_constructor_args(input bytea) RETURNS bytea
LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE AS $$
DECLARE
 marker bytea := decode('64736f6c6343','hex');
 pos int;
 meta_end int;
 cbor_len int;
 cbor_start int;
BEGIN
 IF input IS NULL OR octet_length(input) < 12 THEN
  RETURN NULL;
 END IF;
 pos := octet_length(input) - octet_length(marker) + 1;
 WHILE pos > 0 LOOP
  EXIT WHEN substring(input FROM pos FOR octet_length(marker)) = marker;
  pos := pos - 1;
 END LOOP;
 IF pos <= 0 OR get_byte(input, pos + 5) <> 67 OR octet_length(input) < pos + 11 THEN
  RETURN NULL;
 END IF;
 meta_end := pos + 11;
 cbor_len := get_byte(input, pos + 9) * 256 + get_byte(input, pos + 10);
 cbor_start := meta_end - 2 - cbor_len;
 IF cbor_len < octet_length(marker) OR cbor_start < 0
    OR position(marker IN substring(input FROM cbor_start + 1 FOR cbor_len)) = 0 THEN
  RETURN NULL;
 END IF;
 IF meta_end = octet_length(input) THEN
  RETURN NULL;
 END IF;
 RETURN substring(input FROM meta_end + 1);
END $$;

REVOKE ALL ON FUNCTION contract_creation_input(bytea), solidity_constructor_args(bytea) FROM PUBLIC;

-- --- from 0028_constructor_args_fix.sql --- 
-- 0027 counted the CBOR type byte after the solc marker twice, so constructor arguments were never split off.
CREATE OR REPLACE FUNCTION solidity_constructor_args(input bytea) RETURNS bytea
LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE AS $$
DECLARE
 marker bytea := decode('64736f6c6343','hex');
 pos int;
 meta_end int;
 cbor_len int;
 cbor_start int;
BEGIN
 IF input IS NULL OR octet_length(input) < 11 THEN
  RETURN NULL;
 END IF;
 pos := octet_length(input) - octet_length(marker) + 1;
 WHILE pos > 0 LOOP
  EXIT WHEN substring(input FROM pos FOR octet_length(marker)) = marker;
  pos := pos - 1;
 END LOOP;
 IF pos <= 0 OR octet_length(input) < pos + 10 THEN
  RETURN NULL;
 END IF;
 meta_end := pos + 10;
 cbor_len := get_byte(input, pos + 8) * 256 + get_byte(input, pos + 9);
 cbor_start := meta_end - 2 - cbor_len;
 IF cbor_len < octet_length(marker) OR cbor_start < 0
    OR position(marker IN substring(input FROM cbor_start + 1 FOR cbor_len)) = 0 THEN
  RETURN NULL;
 END IF;
 IF meta_end = octet_length(input) THEN
  RETURN NULL;
 END IF;
 RETURN substring(input FROM meta_end + 1);
END $$;

-- --- from 0029_finish_changes.sql --- 
-- Optional tracer persists native rows only. Existing token projections are ignored.
CREATE FUNCTION finish_changes(h bytea, exact_rows jsonb)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE authoritative boolean;
BEGIN
 PERFORM pg_advisory_xact_lock(hashtextextended(encode(h,'hex'),25));
 SELECT exact_coin INTO authoritative FROM state_change_blocks WHERE block_hash=h;
 IF authoritative OR exact_rows IS NULL THEN RETURN; END IF;
 IF NOT EXISTS (SELECT FROM blocks WHERE hash=h AND canonical) THEN RETURN; END IF;
 DELETE FROM state_changes WHERE block_hash=h AND contract IS NULL;
 INSERT INTO state_changes(block_hash,tx_index,address,delta,exact_after,is_miner)
 SELECT h,x.pos,decode(x.addr,'hex'),x.final_value-x.initial_value,x.final_value,
   coalesce(decode(x.addr,'hex')=b.miner,false)
 FROM jsonb_to_recordset(exact_rows) AS x(pos integer,addr text,initial_value numeric,final_value numeric)
 JOIN blocks b ON b.hash=h WHERE x.final_value<>x.initial_value;
 INSERT INTO state_change_blocks VALUES(h,true)
 ON CONFLICT(block_hash) DO UPDATE SET exact_coin=true;
END $$;
REVOKE ALL ON FUNCTION finish_changes(bytea,jsonb) FROM PUBLIC;

-- --- from 0030_address_search_path.sql --- 
-- 0026 replaced cl_address and reset the function-level path set by 0012.
-- Private account functions deliberately exclude public from their own path.
ALTER FUNCTION public.cl_address(bytea) SET search_path=pg_catalog,public,pg_temp;
