-- Daily facts for Stats /api/v1/lines (replaces per-request full-chain scans).

CREATE TABLE stats_daily (
 day date PRIMARY KEY,
 fee numeric NOT NULL DEFAULT 0,
 tx_ok bigint NOT NULL DEFAULT 0,
 tx_n bigint NOT NULL DEFAULT 0,
 gas_price_sum numeric NOT NULL DEFAULT 0,
 block_size_sum bigint NOT NULL DEFAULT 0,
 gas_limit_sum numeric NOT NULL DEFAULT 0,
 block_reward_sum numeric NOT NULL DEFAULT 0,
 block_stat_n bigint NOT NULL DEFAULT 0,
 new_accounts bigint NOT NULL DEFAULT 0,
 active_accounts bigint NOT NULL DEFAULT 0,
 native_transfers bigint NOT NULL DEFAULT 0,
 new_contracts bigint NOT NULL DEFAULT 0,
 new_verified bigint NOT NULL DEFAULT 0
);

CREATE TABLE stats_address_first_day (
 address bytea PRIMARY KEY,
 day date NOT NULL
);

CREATE TABLE stats_address_active_day (
 address bytea NOT NULL,
 day date NOT NULL,
 PRIMARY KEY (address, day)
);

CREATE INDEX stats_address_active_day_day ON stats_address_active_day(day);

CREATE FUNCTION stats_ensure_day(d date) RETURNS void
LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
 INSERT INTO stats_daily(day) VALUES (d) ON CONFLICT DO NOTHING;
$$;

CREATE FUNCTION rebuild_stats_daily() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 TRUNCATE stats_daily, stats_address_first_day, stats_address_active_day;

 INSERT INTO stats_address_first_day(address, day)
 SELECT x.address, min((b.timestamp AT TIME ZONE 'UTC')::date)
 FROM address_txs x
 JOIN blocks b ON b.hash=x.block_hash AND b.canonical
 GROUP BY x.address;

 INSERT INTO stats_address_active_day(address, day)
 SELECT DISTINCT x.address, (b.timestamp AT TIME ZONE 'UTC')::date
 FROM address_txs x
 JOIN blocks b ON b.hash=x.block_hash AND b.canonical;

 INSERT INTO stats_daily(
  day, fee, tx_ok, tx_n, gas_price_sum,
  block_size_sum, gas_limit_sum, block_reward_sum, block_stat_n,
  new_accounts, active_accounts, native_transfers, new_contracts, new_verified
 )
 SELECT d.day,
  coalesce(f.fee, 0),
  coalesce(f.ok, 0),
  coalesce(f.n, 0),
  coalesce(f.gas_price_sum, 0),
  coalesce(bs.block_size_sum, 0),
  coalesce(bs.gas_limit_sum, 0),
  coalesce(bs.block_reward_sum, 0),
  coalesce(bs.n, 0),
  coalesce(a.n, 0),
  coalesce(ac.n, 0),
  coalesce(nt.n, 0),
  coalesce(ct.n, 0),
  coalesce(v.n, 0)
 FROM (SELECT day FROM canonical_days WHERE blocks > 0) d
 LEFT JOIN (
  SELECT (b.timestamp AT TIME ZONE 'UTC')::date AS day,
   sum(r.gas_used * coalesce(r.effective_gas_price, t.gas_price)) AS fee,
   count(*) FILTER (WHERE r.status = 1) AS ok,
   count(*) AS n,
   sum(coalesce(r.effective_gas_price, t.gas_price)) AS gas_price_sum
  FROM blocks b
  JOIN receipts r ON r.block_hash = b.hash
  JOIN canonical_transactions c USING (block_hash, tx_index)
  JOIN transactions t USING (tx_hash)
  WHERE b.canonical
  GROUP BY 1
 ) f USING (day)
 LEFT JOIN (
  SELECT (timestamp AT TIME ZONE 'UTC')::date AS day,
   sum(size) AS block_size_sum,
   sum(gas_limit) AS gas_limit_sum,
   sum((block_reward_parts(hash)->>'miner_reward')::numeric) AS block_reward_sum,
   count(*) AS n
  FROM blocks WHERE canonical
  GROUP BY 1
 ) bs USING (day)
 LEFT JOIN (
  SELECT day, count(*) AS n FROM stats_address_first_day GROUP BY 1
 ) a USING (day)
 LEFT JOIN (
  SELECT day, count(*) AS n FROM stats_address_active_day GROUP BY 1
 ) ac USING (day)
 LEFT JOIN (
  SELECT (b.timestamp AT TIME ZONE 'UTC')::date AS day, count(*) AS n
  FROM canonical_transactions c
  JOIN blocks b ON b.hash = c.block_hash AND b.canonical
  JOIN transactions t ON t.tx_hash = c.tx_hash
  WHERE t.value > 0
  GROUP BY 1
 ) nt USING (day)
 LEFT JOIN (
  SELECT (b.timestamp AT TIME ZONE 'UTC')::date AS day, count(*) AS n
  FROM current_contract_codes c
  JOIN blocks b ON b.hash = c.block_hash AND b.canonical
  GROUP BY 1
 ) ct USING (day)
 LEFT JOIN (
  SELECT (verified_at AT TIME ZONE 'UTC')::date AS day, count(*) AS n
  FROM contract_verifications
  GROUP BY 1
 ) v USING (day);
END;
$$;

CREATE FUNCTION stats_on_address_txs() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE d date;
BEGIN
 SELECT (timestamp AT TIME ZONE 'UTC')::date INTO d FROM blocks WHERE hash = NEW.block_hash AND canonical;
 IF d IS NULL THEN RETURN NEW; END IF;
 PERFORM stats_ensure_day(d);
 WITH first AS (
  INSERT INTO stats_address_first_day VALUES (NEW.address, d) ON CONFLICT DO NOTHING RETURNING 1
 )
 UPDATE stats_daily SET new_accounts = new_accounts + 1 WHERE day = d AND EXISTS (SELECT FROM first);
 WITH active AS (
  INSERT INTO stats_address_active_day VALUES (NEW.address, d) ON CONFLICT DO NOTHING RETURNING 1
 )
 UPDATE stats_daily SET active_accounts = active_accounts + 1 WHERE day = d AND EXISTS (SELECT FROM active);
 RETURN NEW;
END;
$$;

CREATE TRIGGER stats_address_txs AFTER INSERT ON address_txs
 FOR EACH ROW EXECUTE FUNCTION stats_on_address_txs();

CREATE FUNCTION stats_on_receipt() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE
 d date;
 gp numeric;
 fee_part numeric;
BEGIN
 IF NOT EXISTS (SELECT FROM canonical_transactions WHERE block_hash = NEW.block_hash AND tx_index = NEW.tx_index) THEN
  RETURN NEW;
 END IF;
 SELECT (b.timestamp AT TIME ZONE 'UTC')::date INTO d
 FROM blocks b WHERE b.hash = NEW.block_hash AND b.canonical;
 IF d IS NULL THEN RETURN NEW; END IF;
 SELECT coalesce(NEW.effective_gas_price, t.gas_price) INTO gp
 FROM transactions t
 JOIN tx_inclusions i ON i.tx_hash = t.tx_hash AND i.block_hash = NEW.block_hash AND i.tx_index = NEW.tx_index;
 fee_part := NEW.gas_used * coalesce(gp, 0);
 PERFORM stats_ensure_day(d);
 UPDATE stats_daily SET
  fee = stats_daily.fee + fee_part,
  tx_ok = stats_daily.tx_ok + CASE WHEN NEW.status = 1 THEN 1 ELSE 0 END,
  tx_n = stats_daily.tx_n + 1,
  gas_price_sum = stats_daily.gas_price_sum + coalesce(gp, 0)
 WHERE day = d;
 RETURN NEW;
END;
$$;

CREATE TRIGGER stats_receipt AFTER INSERT ON receipts
 FOR EACH ROW EXECUTE FUNCTION stats_on_receipt();

CREATE FUNCTION stats_on_canonical_tx() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE d date;
BEGIN
 IF NOT EXISTS (SELECT FROM transactions t WHERE t.tx_hash = NEW.tx_hash AND t.value > 0) THEN
  RETURN NEW;
 END IF;
 SELECT (timestamp AT TIME ZONE 'UTC')::date INTO d FROM blocks WHERE hash = NEW.block_hash AND canonical;
 IF d IS NULL THEN RETURN NEW; END IF;
 PERFORM stats_ensure_day(d);
 UPDATE stats_daily SET native_transfers = native_transfers + 1 WHERE day = d;
 RETURN NEW;
END;
$$;

CREATE TRIGGER stats_canonical_tx AFTER INSERT ON canonical_transactions
 FOR EACH ROW EXECUTE FUNCTION stats_on_canonical_tx();

CREATE FUNCTION stats_add_inserted_blocks() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 INSERT INTO stats_daily(day, block_size_sum, gas_limit_sum, block_reward_sum, block_stat_n)
 SELECT coalesce((timestamp AT TIME ZONE 'UTC')::date, '-infinity'::date),
  coalesce(sum(size), 0),
  coalesce(sum(gas_limit), 0),
  coalesce(sum((block_reward_parts(hash)->>'miner_reward')::numeric), 0),
  count(*)
 FROM inserted_blocks WHERE canonical
 GROUP BY 1
 ON CONFLICT(day) DO UPDATE SET
  block_size_sum = stats_daily.block_size_sum + excluded.block_size_sum,
  gas_limit_sum = stats_daily.gas_limit_sum + excluded.gas_limit_sum,
  block_reward_sum = stats_daily.block_reward_sum + excluded.block_reward_sum,
  block_stat_n = stats_daily.block_stat_n + excluded.block_stat_n;
 RETURN NULL;
END;
$$;

CREATE TRIGGER stats_block_insert AFTER INSERT ON blocks REFERENCING NEW TABLE AS inserted_blocks
 FOR EACH STATEMENT EXECUTE FUNCTION stats_add_inserted_blocks();

CREATE FUNCTION stats_on_contract_code() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE d date;
BEGIN
 SELECT (timestamp AT TIME ZONE 'UTC')::date INTO d FROM blocks WHERE hash = NEW.block_hash AND canonical;
 IF d IS NULL THEN RETURN NEW; END IF;
 PERFORM stats_ensure_day(d);
 UPDATE stats_daily SET new_contracts = new_contracts + 1 WHERE day = d;
 RETURN NEW;
END;
$$;

CREATE TRIGGER stats_contract_code AFTER INSERT ON contract_codes
 FOR EACH ROW EXECUTE FUNCTION stats_on_contract_code();

CREATE FUNCTION stats_on_verification() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE d date := (NEW.verified_at AT TIME ZONE 'UTC')::date;
BEGIN
 PERFORM stats_ensure_day(d);
 UPDATE stats_daily SET new_verified = new_verified + 1 WHERE day = d;
 RETURN NEW;
END;
$$;

CREATE TRIGGER stats_verification AFTER INSERT ON contract_verifications
 FOR EACH ROW EXECUTE FUNCTION stats_on_verification();

DO $$
BEGIN
  IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'chainloom_stats') THEN
    GRANT SELECT ON stats_daily TO chainloom_stats;
  END IF;
  IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'chainloom_api') THEN
    GRANT SELECT ON stats_daily TO chainloom_api;
  END IF;
END $$;

SELECT rebuild_stats_daily();