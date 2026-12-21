-- Merged: 0031_state_versions.sql 0032_balance_requests.sql 0033_csv_exports.sql 0034_standard_gaps.sql

-- >>> 0031_state_versions.sql
-- Separate counters per source avoid lock inversion across worker types, shared by all API instances. Rollbacks undo the bump.
CREATE TABLE state_revisions (
 block_hash bytea REFERENCES blocks(hash) ON DELETE CASCADE,
 source text NOT NULL, revision bigint NOT NULL,
 PRIMARY KEY(block_hash,source)
);
CREATE VIEW state_versions AS
 SELECT block_hash,sum(revision)::bigint AS revision FROM state_revisions GROUP BY block_hash;
CREATE FUNCTION bump_state_version() RETURNS trigger
 LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF TG_OP='UPDATE' THEN
  INSERT INTO state_revisions
   SELECT block_hash,TG_TABLE_NAME,1 FROM (SELECT block_hash FROM changed UNION SELECT block_hash FROM previous) s ORDER BY 1
   ON CONFLICT(block_hash,source) DO UPDATE SET revision=state_revisions.revision+1;
 ELSE
  INSERT INTO state_revisions SELECT DISTINCT block_hash,TG_TABLE_NAME,1 FROM changed ORDER BY 1
   ON CONFLICT(block_hash,source) DO UPDATE SET revision=state_revisions.revision+1;
 END IF;
 RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION bump_state_version() FROM PUBLIC;
DO $$
DECLARE t text;
BEGIN
 FOREACH t IN ARRAY ARRAY['balance_snapshots','internal_transactions','call_traces','state_changes',
   'token_transfers','withdrawals','receipts'] LOOP
  EXECUTE format('CREATE TRIGGER version_insert AFTER INSERT ON %I REFERENCING NEW TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION bump_state_version()',t);
  EXECUTE format('CREATE TRIGGER version_update AFTER UPDATE ON %I REFERENCING OLD TABLE AS previous NEW TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION bump_state_version()',t);
  EXECUTE format('CREATE TRIGGER version_delete AFTER DELETE ON %I REFERENCING OLD TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION bump_state_version()',t);
 END LOOP;
END $$;

-- >>> 0032_balance_requests.sql
-- The API can only request balance keys evidenced by the indicated transaction.
CREATE FUNCTION request_balances(h bytea, pos integer, missing jsonb) RETURNS void
 LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF jsonb_array_length(missing)>256 THEN RETURN; END IF;
 PERFORM pg_advisory_xact_lock_shared(220022,1);
 WITH wanted AS (
  SELECT decode(a,'hex') addr,decode(c,'hex') asset,tid::uint256 token_id
  FROM jsonb_to_recordset(missing) AS x(a text,c text,tid text)
 ), eligible AS (
  SELECT DISTINCT CASE WHEN asset IS NULL THEN 'native_balance' ELSE 'token_balance' END kind,
   coalesce(asset,''::bytea)||addr||coalesce(convert_to(token_id::text,'UTF8'),''::bytea) k
  FROM wanted w WHERE NOT EXISTS (
   SELECT FROM balance_snapshots s WHERE s.block_hash=h AND s.address=w.addr
    AND s.contract IS NOT DISTINCT FROM w.asset AND s.token_id IS NOT DISTINCT FROM w.token_id)
  AND CASE WHEN asset IS NULL THEN token_id IS NULL AND (
   EXISTS(SELECT FROM address_txs a WHERE a.block_hash=h AND a.tx_index=pos AND a.address=w.addr)
   OR EXISTS(SELECT FROM internal_transactions i WHERE i.block_hash=h AND i.tx_index=pos AND w.addr IN (i.from_address,i.to_address))
   OR EXISTS(SELECT FROM receipts r WHERE r.block_hash=h AND r.tx_index=pos AND r.contract_address=w.addr))
  ELSE EXISTS(SELECT FROM token_transfers t WHERE t.block_hash=h AND t.tx_index=pos AND t.contract=w.asset
   AND w.addr IN (t.sender,t.recipient) AND w.token_id IS NOT DISTINCT FROM
      CASE WHEN t.standard='ERC-1155' THEN t.token_id END) END
 )
 INSERT INTO jobs(kind,block_hash,object_key,epoch)
 SELECT e.kind,h,e.k,c.epoch FROM eligible e CROSS JOIN chain_state c
 JOIN blocks b ON b.hash=h AND b.canonical
 ORDER BY 1,3
 ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE
 SET state='queued',epoch=excluded.epoch,attempts=0,retry_at=now(),last_error=NULL
 WHERE jobs.state IN ('done','cancelled');
END $$;
REVOKE ALL ON FUNCTION request_balances(bytea,integer,jsonb) FROM PUBLIC;

-- >>> 0033_csv_exports.sql
-- Public explorer exports only. The random ID is a bearer capability.
CREATE TABLE csv_exports (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
 body text NOT NULL,
 size_bytes integer GENERATED ALWAYS AS (octet_length(body)) STORED,
 expires_at timestamptz NOT NULL DEFAULT (now()+interval '1 hour'),
 CHECK(octet_length(body)<=33554432)
);
CREATE INDEX csv_exports_expiry ON csv_exports(expires_at);

CREATE FUNCTION csv_store(payload text) RETURNS text
 LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE result text;
BEGIN
 -- Serialize storage reservations only, not CSV generation or downloads.
 PERFORM pg_advisory_xact_lock(220022,33);
 DELETE FROM csv_exports WHERE expires_at<=now();
 IF (SELECT count(*)>=4096 OR coalesce(sum(size_bytes),0)+octet_length(payload)>536870912 FROM csv_exports)
 THEN RETURN NULL; END IF;
 INSERT INTO csv_exports(body) VALUES(payload) RETURNING id::text INTO result;
 RETURN result;
END $$;

CREATE FUNCTION csv_read(key uuid,include_body boolean)
 RETURNS TABLE(payload text,expiry text) LANGUAGE sql STABLE SECURITY DEFINER
 SET search_path=pg_catalog,public,pg_temp AS $$
 SELECT CASE WHEN include_body THEN body END,
        to_char(expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
 FROM csv_exports WHERE id=key AND expires_at>statement_timestamp()
$$;

CREATE FUNCTION csv_usage() RETURNS TABLE(files bigint,bytes bigint)
 LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF pg_try_advisory_xact_lock(220022,33) THEN
  DELETE FROM csv_exports WHERE expires_at<=now();
 END IF;
 RETURN QUERY SELECT count(*),coalesce(sum(size_bytes),0) FROM csv_exports WHERE expires_at>now();
END $$;
REVOKE ALL ON FUNCTION csv_store(text),csv_read(uuid,boolean),csv_usage() FROM PUBLIC;

-- >>> 0034_standard_gaps.sql
-- Standard EVM gaps: rewards, public tags, beacon status and market fields.
CREATE TABLE chain_reward_config(
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 static_reward numeric NOT NULL DEFAULT 0 CHECK(static_reward>=0),
 miner_gets_burnt_fees boolean NOT NULL DEFAULT false,
 miner_gets_fees boolean NOT NULL DEFAULT true
);
INSERT INTO chain_reward_config DEFAULT VALUES;

CREATE TABLE emission_rewards(
 start_height bigint NOT NULL,
 end_height bigint,
 reward numeric NOT NULL CHECK(reward>=0),
 PRIMARY KEY(start_height),
 CHECK(end_height IS NULL OR end_height>=start_height)
);

CREATE TABLE market_quotes(
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 tvl numeric,
 total_supply numeric,
 circulating_supply numeric,
 coin_image text,
 secondary_coin_price numeric,
 secondary_coin_image text,
 updated_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO market_quotes DEFAULT VALUES;

CREATE TABLE beacon_deposit_status(
 pubkey bytea NOT NULL,
 withdrawal_credentials bytea NOT NULL,
 amount numeric NOT NULL,
 signature bytea NOT NULL,
 status text NOT NULL CHECK(status IN ('pending','completed','invalid')),
 updated_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(pubkey,withdrawal_credentials,signature)
);

CREATE FUNCTION block_static_reward(n bigint) RETURNS numeric
LANGUAGE sql STABLE PARALLEL SAFE AS $$
 SELECT coalesce(
  (SELECT reward FROM emission_rewards WHERE start_height<=n AND (end_height IS NULL OR end_height>=n) ORDER BY start_height DESC LIMIT 1),
  (SELECT static_reward FROM chain_reward_config),
  0)
$$;

CREATE FUNCTION block_reward_parts(h bytea) RETURNS jsonb
LANGUAGE sql STABLE PARALLEL SAFE AS $$
 SELECT jsonb_build_object(
  'static_reward', block_static_reward(b.height)::text,
  'transaction_fees', fees.total::text,
  'burnt_fees', CASE WHEN cfg.miner_gets_burnt_fees OR b.base_fee IS NULL THEN '0' ELSE (coalesce(b.base_fee,0)*b.gas_used)::text END,
  'uncle_count', uncles.n,
  'uncle_reward', (block_static_reward(b.height)/32*uncles.n)::text,
  'miner_reward', (
    block_static_reward(b.height)
    + CASE WHEN cfg.miner_gets_fees THEN fees.total ELSE 0 END
    - CASE WHEN cfg.miner_gets_fees AND NOT cfg.miner_gets_burnt_fees AND b.base_fee IS NOT NULL THEN coalesce(b.base_fee,0)*b.gas_used ELSE 0 END
    + block_static_reward(b.height)/32*uncles.n
  )::text
 )
 FROM blocks b
 CROSS JOIN chain_reward_config cfg
 CROSS JOIN LATERAL (
  SELECT coalesce(sum(r.gas_used*coalesce(r.effective_gas_price,t.gas_price)),0) total
  FROM receipts r JOIN tx_inclusions i USING(block_hash,tx_index) JOIN transactions t USING(tx_hash)
  WHERE r.block_hash=b.hash
 ) fees
 CROSS JOIN LATERAL (
  SELECT CASE WHEN jsonb_typeof(b.extra->'uncles')='array' THEN jsonb_array_length(b.extra->'uncles')
   ELSE (SELECT count(*) FROM uncle_headers u WHERE u.inclusion_hash=b.hash) END AS n
 ) uncles
 WHERE b.hash=h
$$;

CREATE FUNCTION cl_public_tags(a bytea) RETURNS jsonb
LANGUAGE sql STABLE STRICT PARALLEL SAFE AS $$
 SELECT coalesce(jsonb_agg(tag ORDER BY tag->>'label'),'[]'::jsonb) FROM (
  SELECT jsonb_build_object('label','name','display_name',settings->>'contract','address_hash',cl_hex(a)) tag
  FROM current_verifications WHERE address=a AND coalesce(settings->>'contract','')<>''
  UNION ALL
  SELECT jsonb_build_object('label','protocol','display_name',coalesce(symbol,name),'address_hash',cl_hex(a))
  FROM explorer_tokens WHERE contract=a AND coalesce(symbol,name) IS NOT NULL
 ) s
$$;

CREATE OR REPLACE FUNCTION cl_address(bytea) RETURNS jsonb LANGUAGE sql STABLE STRICT AS $$
 SELECT jsonb_build_object('hash',cl_hex($1),'name',(
   SELECT settings->>'contract' FROM current_verifications WHERE address=$1
 ),'implementations','[]'::jsonb,
 'is_contract',EXISTS(SELECT FROM current_contract_codes WHERE address=$1),
 'is_verified',EXISTS(SELECT FROM current_verifications WHERE address=$1),
 'private_tags','[]'::jsonb,'public_tags',cl_public_tags($1),'watchlist_names','[]'::jsonb,
 'ens_domain_name',null,'metadata',null,'proxy_type',null,
 'is_scam',EXISTS(SELECT FROM scam_badges WHERE address=$1))
$$;

CREATE OR REPLACE VIEW explorer_blocks AS
SELECT b.*,jsonb_build_object(
 'height',height,'hash',cl_hex(hash),'parent_hash',cl_hex(parent_hash),'miner',cl_address(miner),
 'timestamp',timestamp,'size',size,'gas_limit',gas_limit::text,'gas_used',gas_used::text,
 'gas_used_percentage',coalesce(100*gas_used/nullif(gas_limit,0),0),
 'gas_target_percentage',coalesce(200*gas_used/nullif(gas_limit,0)-100,0),
 'base_fee_per_gas',base_fee::text,'burnt_fees',(base_fee*gas_used)::text,
 'nonce',extra->>'nonce','difficulty',extra->>'difficulty','total_difficulty',extra->>'totalDifficulty',
 'uncles_hashes',coalesce(extra->'uncles','[]'),'transactions_count',tx_count,
 'rewards', CASE WHEN miner IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(jsonb_build_object(
   'reward', block_reward_parts(hash)->>'miner_reward',
   'type', 'Miner Reward'
 )) END,
 'withdrawals_count',(SELECT count(*) FROM withdrawals WHERE block_hash=b.hash),
 'internal_transactions_count',(SELECT count(*) FROM internal_transactions WHERE block_hash=b.hash),
 'transaction_fees',(SELECT coalesce(sum(r.gas_used*coalesce(r.effective_gas_price,t.gas_price)),0)::text
 FROM receipts r JOIN tx_inclusions i USING(block_hash,tx_index) JOIN transactions t USING(tx_hash)
 WHERE r.block_hash=b.hash),'type',CASE WHEN canonical THEN 'block' ELSE 'reorg' END,
 'is_pending_update',false) AS item FROM blocks b;

CREATE FUNCTION receipt_blob_fee(extra jsonb) RETURNS numeric
LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE AS $$
DECLARE used text; price text; used_n numeric; price_n numeric;
BEGIN
 used := extra->>'blobGasUsed';
 price := coalesce(extra->>'blobGasPrice', extra->>'blobGasPricePerGas');
 IF used IS NULL OR used IN ('0x','0x0') THEN RETURN 0; END IF;
 used := regexp_replace(used,'^0x','');
 price := regexp_replace(coalesce(price,'0x1'),'^0x','');
 IF used !~ '^[0-9a-fA-F]+$' OR price !~ '^[0-9a-fA-F]+$' THEN RETURN 0; END IF;
 used_n := cl_unsigned(decode(used,'hex'));
 price_n := cl_unsigned(decode(price,'hex'));
 RETURN used_n * price_n;
END $$;

CREATE FUNCTION record_market(
 ts bigint, price float8, cap float8, tvl numeric, total_supply numeric, circulating numeric,
 image text, secondary_price numeric, secondary_image text, secondary boolean
) RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE observed timestamptz:=to_timestamp(ts);
BEGIN
 IF observed NOT BETWEEN now()-interval '15 minutes' AND now()+interval '30 seconds' THEN
  RAISE EXCEPTION 'invalid quote';
 END IF;
 IF NOT secondary AND price>0 THEN
  PERFORM record_quote(ts, price, cap);
 END IF;
 IF secondary AND secondary_price>0 THEN
  INSERT INTO secondary_market_history VALUES((observed AT TIME ZONE 'UTC')::date,secondary_price,NULL,'worker',observed)
  ON CONFLICT(day) DO UPDATE SET closing_price=excluded.closing_price,observed_at=excluded.observed_at
  WHERE secondary_market_history.source='worker' AND secondary_market_history.observed_at<excluded.observed_at;
 END IF;
 UPDATE market_quotes SET
  tvl=coalesce(record_market.tvl,market_quotes.tvl),
  total_supply=coalesce(record_market.total_supply,market_quotes.total_supply),
  circulating_supply=coalesce(circulating,market_quotes.circulating_supply),
  coin_image=coalesce(image,market_quotes.coin_image),
  secondary_coin_price=coalesce(secondary_price,market_quotes.secondary_coin_price),
  secondary_coin_image=coalesce(secondary_image,market_quotes.secondary_coin_image),
  updated_at=now();
END $$;

REVOKE ALL ON FUNCTION block_static_reward(bigint), block_reward_parts(bytea), cl_public_tags(bytea), receipt_blob_fee(jsonb), record_market(bigint,float8,float8,numeric,numeric,numeric,text,numeric,text,boolean) FROM PUBLIC;
