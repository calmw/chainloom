-- Merged: 0035_reward_grants.sql 0036_reward_wei.sql 0037_market_sources.sql

-- >>> 0035_reward_grants.sql
-- Reward helpers read uncle headers; the API role does not own that table.
-- Service roles are created after migrate (deploy/roles.sql); skip GRANT here if absent.
ALTER FUNCTION block_reward_parts(bytea) SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp;
DO $$
BEGIN
  IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'chainloom_api') THEN
    GRANT SELECT ON uncle_headers TO chainloom_api;
  END IF;
END $$;
-- >>> 0036_reward_wei.sql
-- Reward amounts are wei integers, matching official block and Etherscan responses.
CREATE OR REPLACE FUNCTION block_reward_parts(h bytea) RETURNS jsonb
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
 SELECT jsonb_build_object(
  'static_reward', trunc(block_static_reward(b.height))::text,
  'transaction_fees', trunc(fees.total)::text,
  'burnt_fees', CASE WHEN cfg.miner_gets_burnt_fees OR b.base_fee IS NULL THEN '0' ELSE trunc(coalesce(b.base_fee,0)*b.gas_used)::text END,
  'uncle_count', uncles.n,
  'uncle_reward', trunc(block_static_reward(b.height)/32*uncles.n)::text,
  'miner_reward', trunc(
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
REVOKE ALL ON FUNCTION block_reward_parts(bytea) FROM PUBLIC;
DO $$
BEGIN
  IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'chainloom_api') THEN
    GRANT EXECUTE ON FUNCTION block_reward_parts(bytea) TO chainloom_api;
  END IF;
END $$;

-- >>> 0037_market_sources.sql
-- Live quotes, daily TVL/opening, token market data and source-aware writers.
ALTER TABLE market_quotes
 ADD COLUMN coin_price numeric,
 ADD COLUMN market_cap numeric,
 ADD COLUMN volume_24h numeric,
 ADD COLUMN coin_source text,
 ADD COLUMN coin_observed_at timestamptz,
 ADD COLUMN secondary_source text,
 ADD COLUMN secondary_observed_at timestamptz;

ALTER TABLE native_market_history
 ADD COLUMN tvl numeric CHECK (tvl IS NULL OR tvl >= 0),
 ADD COLUMN opening_price numeric CHECK (opening_price IS NULL OR opening_price >= 0);

ALTER TABLE secondary_market_history
 ADD COLUMN tvl numeric CHECK (tvl IS NULL OR tvl >= 0),
 ADD COLUMN opening_price numeric CHECK (opening_price IS NULL OR opening_price >= 0);

CREATE TABLE token_market (
 contract bytea PRIMARY KEY,
 fiat_value numeric CHECK (fiat_value IS NULL OR fiat_value >= 0),
 circulating_market_cap numeric CHECK (circulating_market_cap IS NULL OR circulating_market_cap >= 0),
 volume_24h numeric CHECK (volume_24h IS NULL OR volume_24h >= 0),
 circulating_supply numeric CHECK (circulating_supply IS NULL OR circulating_supply >= 0),
 icon_url text,
 source text NOT NULL CHECK (length(source) > 0),
 observed_at timestamptz NOT NULL DEFAULT now()
);

UPDATE market_quotes SET
 coin_price = (SELECT closing_price FROM native_market_history ORDER BY day DESC LIMIT 1),
 market_cap = (SELECT market_cap FROM native_market_history ORDER BY day DESC LIMIT 1),
 coin_observed_at = (SELECT observed_at FROM native_market_history ORDER BY day DESC LIMIT 1);

CREATE OR REPLACE FUNCTION record_quote(ts bigint, price float8, cap float8) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE observed timestamptz := to_timestamp(ts);
BEGIN
 IF observed NOT BETWEEN now() - interval '15 minutes' AND now() + interval '30 seconds' OR price <= 0 THEN
  RAISE EXCEPTION 'invalid quote';
 END IF;
 INSERT INTO native_market_history(day, closing_price, market_cap, source, observed_at)
 VALUES ((observed AT TIME ZONE 'UTC')::date, price, cap, 'worker', observed)
 ON CONFLICT (day) DO UPDATE SET
  closing_price = excluded.closing_price,
  market_cap = excluded.market_cap,
  observed_at = excluded.observed_at
 WHERE native_market_history.source = 'worker' AND native_market_history.observed_at < excluded.observed_at;
 UPDATE market_quotes SET
  coin_price = price,
  market_cap = coalesce(cap, market_quotes.market_cap),
  coin_source = 'custom',
  coin_observed_at = observed,
  updated_at = now();
END $$;

CREATE OR REPLACE FUNCTION record_market(
 ts bigint, price float8, cap float8, tvl numeric, total_supply numeric, circulating numeric,
 image text, secondary_price numeric, secondary_image text, secondary boolean
) RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE observed timestamptz := to_timestamp(ts);
BEGIN
 IF observed NOT BETWEEN now() - interval '15 minutes' AND now() + interval '30 seconds' THEN
  RAISE EXCEPTION 'invalid quote';
 END IF;
 IF NOT secondary AND price > 0 THEN
  PERFORM record_quote(ts, price, cap);
 END IF;
 IF secondary AND secondary_price > 0 THEN
  INSERT INTO secondary_market_history(day, closing_price, market_cap, source, observed_at)
  VALUES ((observed AT TIME ZONE 'UTC')::date, secondary_price, NULL, 'worker', observed)
  ON CONFLICT (day) DO UPDATE SET closing_price = excluded.closing_price, observed_at = excluded.observed_at
  WHERE secondary_market_history.source = 'worker' AND secondary_market_history.observed_at < excluded.observed_at;
 END IF;
 UPDATE market_quotes SET
  tvl = coalesce(record_market.tvl, market_quotes.tvl),
  total_supply = coalesce(record_market.total_supply, market_quotes.total_supply),
  circulating_supply = coalesce(circulating, market_quotes.circulating_supply),
  coin_image = coalesce(image, market_quotes.coin_image),
  secondary_coin_price = coalesce(secondary_price, market_quotes.secondary_coin_price),
  secondary_coin_image = coalesce(secondary_image, market_quotes.secondary_coin_image),
  secondary_source = CASE WHEN secondary THEN 'custom' ELSE market_quotes.secondary_source END,
  secondary_observed_at = CASE WHEN secondary THEN observed ELSE market_quotes.secondary_observed_at END,
  updated_at = now();
END $$;

CREATE FUNCTION record_live_coin(
 price numeric, cap numeric, tvl numeric, total_supply numeric, circulating numeric,
 image text, volume numeric, source text, secondary boolean
) RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE observed timestamptz := now();
DECLARE utc_day date := (observed AT TIME ZONE 'UTC')::date;
BEGIN
 IF source IS NULL OR length(source) = 0 THEN
  RAISE EXCEPTION 'invalid quote';
 END IF;
 IF secondary THEN
  IF price IS NULL OR price <= 0 THEN
   RAISE EXCEPTION 'invalid quote';
  END IF;
  INSERT INTO secondary_market_history(day, closing_price, market_cap, source, observed_at)
  VALUES (utc_day, price, cap, 'worker', observed)
  ON CONFLICT (day) DO UPDATE SET
   closing_price = excluded.closing_price,
   market_cap = coalesce(excluded.market_cap, secondary_market_history.market_cap),
   observed_at = excluded.observed_at
  WHERE secondary_market_history.source = 'worker' AND secondary_market_history.observed_at < excluded.observed_at;
  UPDATE market_quotes SET
   secondary_coin_price = price,
   secondary_coin_image = coalesce(image, market_quotes.secondary_coin_image),
   secondary_source = source,
   secondary_observed_at = observed,
   updated_at = now();
 ELSE
  IF price IS NULL OR price <= 0 THEN
   RAISE EXCEPTION 'invalid quote';
  END IF;
  INSERT INTO native_market_history(day, closing_price, market_cap, source, observed_at, tvl)
  VALUES (utc_day, price, cap, 'worker', observed, tvl)
  ON CONFLICT (day) DO UPDATE SET
   closing_price = excluded.closing_price,
   market_cap = coalesce(excluded.market_cap, native_market_history.market_cap),
   tvl = coalesce(excluded.tvl, native_market_history.tvl),
   observed_at = excluded.observed_at
  WHERE native_market_history.source = 'worker' AND native_market_history.observed_at < excluded.observed_at;
  UPDATE market_quotes SET
   coin_price = price,
   market_cap = coalesce(cap, market_quotes.market_cap),
   tvl = coalesce(record_live_coin.tvl, market_quotes.tvl),
   total_supply = coalesce(record_live_coin.total_supply, market_quotes.total_supply),
   circulating_supply = coalesce(circulating, market_quotes.circulating_supply),
   coin_image = coalesce(image, market_quotes.coin_image),
   volume_24h = coalesce(volume, market_quotes.volume_24h),
   coin_source = source,
   coin_observed_at = observed,
   updated_at = now();
 END IF;
END $$;

CREATE FUNCTION record_history_day(
 day date, price numeric, cap numeric, tvl numeric, opening numeric, secondary boolean
) RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
 IF day IS NULL OR day > (now() AT TIME ZONE 'UTC')::date THEN
  RAISE EXCEPTION 'invalid quote';
 END IF;
 IF secondary THEN
  IF price IS NULL OR price < 0 THEN
   RETURN;
  END IF;
  INSERT INTO secondary_market_history(day, closing_price, market_cap, source, observed_at, opening_price, tvl)
  VALUES (day, price, cap, 'worker', now(), opening, tvl)
  ON CONFLICT (day) DO UPDATE SET
   closing_price = excluded.closing_price,
   market_cap = coalesce(excluded.market_cap, secondary_market_history.market_cap),
   opening_price = coalesce(excluded.opening_price, secondary_market_history.opening_price),
   tvl = coalesce(excluded.tvl, secondary_market_history.tvl),
   observed_at = excluded.observed_at
  WHERE secondary_market_history.source = 'worker';
 ELSE
  IF price IS NULL AND cap IS NULL AND tvl IS NULL THEN
   RETURN;
  END IF;
  IF price IS NULL THEN
   UPDATE native_market_history SET
    market_cap = coalesce(cap, market_cap),
    tvl = coalesce(record_history_day.tvl, native_market_history.tvl)
   WHERE native_market_history.day = record_history_day.day AND source = 'worker';
   IF NOT FOUND AND (cap IS NOT NULL OR tvl IS NOT NULL) THEN
    RETURN;
   END IF;
   RETURN;
  END IF;
  INSERT INTO native_market_history(day, closing_price, market_cap, source, observed_at, opening_price, tvl)
  VALUES (day, price, cap, 'worker', now(), opening, tvl)
  ON CONFLICT (day) DO UPDATE SET
   closing_price = excluded.closing_price,
   market_cap = coalesce(excluded.market_cap, native_market_history.market_cap),
   opening_price = coalesce(excluded.opening_price, native_market_history.opening_price),
   tvl = coalesce(excluded.tvl, native_market_history.tvl),
   observed_at = excluded.observed_at
  WHERE native_market_history.source = 'worker';
 END IF;
END $$;

CREATE FUNCTION record_token_market(
 contract bytea, price numeric, cap numeric, volume numeric, supply numeric, icon text, source text
) RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
 IF contract IS NULL OR octet_length(contract) <> 20 OR source IS NULL OR length(source) = 0 THEN
  RAISE EXCEPTION 'invalid quote';
 END IF;
 IF price IS NULL OR price <= 0 THEN
  RETURN;
 END IF;
 INSERT INTO token_market(contract, fiat_value, circulating_market_cap, volume_24h, circulating_supply, icon_url, source, observed_at)
 VALUES (contract, price, cap, volume, supply, icon, source, now())
 ON CONFLICT (contract) DO UPDATE SET
  fiat_value = excluded.fiat_value,
  circulating_market_cap = coalesce(excluded.circulating_market_cap, token_market.circulating_market_cap),
  volume_24h = coalesce(excluded.volume_24h, token_market.volume_24h),
  circulating_supply = coalesce(excluded.circulating_supply, token_market.circulating_supply),
  icon_url = coalesce(excluded.icon_url, token_market.icon_url),
  source = excluded.source,
  observed_at = excluded.observed_at;
END $$;

DROP VIEW explorer_instances;
DROP VIEW explorer_transfers;
DROP VIEW explorer_tokens;
CREATE VIEW explorer_tokens AS
SELECT s.contract, s.standard, coalesce(i.name, t.name) AS name, coalesce(i.symbol, t.symbol) AS symbol,
 jsonb_build_object(
  'address_hash', cl_hex(s.contract), 'type', s.standard,
  'name', coalesce(i.name, t.name), 'symbol', coalesce(i.symbol, t.symbol),
  'decimals', t.decimals::text, 'total_supply', t.total_supply::text,
  'exchange_rate', m.fiat_value::text,
  'icon_url', coalesce(i.icon_url, m.icon_url),
  'circulating_market_cap', m.circulating_market_cap::text,
  'volume_24h', m.volume_24h::text,
  'holders_count', coalesce((SELECT holders FROM token_holder_counts WHERE contract = s.contract), 0)::text
 ) item
FROM (
 SELECT DISTINCT ON (contract) contract, standard
 FROM token_transfers x JOIN blocks b ON b.hash = x.block_hash
 WHERE b.canonical
 ORDER BY contract, b.height DESC, tx_index DESC, log_index DESC
) s
LEFT JOIN tokens t USING (contract)
LEFT JOIN imported_token_info i ON i.contract = s.contract
LEFT JOIN token_market m ON m.contract = s.contract;

CREATE VIEW explorer_transfers AS
SELECT x.block_hash, x.tx_index, x.log_index, x.batch_index, x.contract, x.sender, x.recipient, x.token_id, x.amount, x.standard,
 b.height, b.timestamp, i.tx_hash, jsonb_build_object(
 'block_hash', cl_hex(b.hash), 'block_number', b.height, 'timestamp', b.timestamp, 'transaction_hash', cl_hex(i.tx_hash),
 'log_index', x.log_index, 'batch_index', x.batch_index, 'transaction_index', x.tx_index, 'from', cl_address(sender), 'to', cl_address(recipient), 'token', t.item,
 'type', CASE WHEN sender = decode(repeat('00', 20), 'hex') THEN 'token_minting'
 WHEN recipient = decode(repeat('00', 20), 'hex') THEN 'token_burning' ELSE 'token_transfer' END,
 'total', jsonb_build_object('value', amount::text, 'token_id', token_id::text, 'decimals', t.item->'decimals'),
 'method', null) item
FROM token_transfers x JOIN blocks b ON b.hash = x.block_hash AND b.canonical
JOIN canonical_transactions i USING (block_hash, tx_index) JOIN explorer_tokens t USING (contract);

CREATE VIEW explorer_instances AS
WITH ids AS (
 SELECT contract, token_id, owner, true AS is_unique FROM token_instances
 UNION ALL
 SELECT DISTINCT contract, token_id, NULL::bytea, false FROM token_transfers t JOIN blocks b ON b.hash = t.block_hash
 WHERE canonical AND standard = 'ERC-1155'
)
SELECT ids.*, jsonb_build_object('id', token_id::text, 'owner', cl_address(owner), 'token', t.item,
 'metadata', d.metadata, 'token_uri', d.uri, 'is_unique', is_unique, 'image_url',
 CASE WHEN EXISTS (SELECT FROM nft_images m WHERE m.contract = d.contract AND m.token_id = d.token_id AND m.block_hash = d.block_hash) THEN '/api/v2/tokens/0x' || encode(ids.contract, 'hex') || '/instances/' || ids.token_id::text || '/image' WHEN d.metadata->>'image' ~ '^https?://' THEN d.metadata->>'image' END) item
FROM ids JOIN explorer_tokens t USING (contract) LEFT JOIN current_nft_documents d USING (contract, token_id);

REVOKE ALL ON FUNCTION record_live_coin(numeric, numeric, numeric, numeric, numeric, text, numeric, text, boolean) FROM PUBLIC;
REVOKE ALL ON FUNCTION record_history_day(date, numeric, numeric, numeric, numeric, boolean) FROM PUBLIC;
REVOKE ALL ON FUNCTION record_token_market(bytea, numeric, numeric, numeric, numeric, text, text) FROM PUBLIC;

COMMENT ON TABLE token_market IS '代币法币报价';
COMMENT ON COLUMN market_quotes.coin_price IS '本币现价';
COMMENT ON COLUMN native_market_history.tvl IS '当日链上锁仓';
COMMENT ON COLUMN native_market_history.opening_price IS '开盘价';
