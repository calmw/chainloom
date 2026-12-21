-- Per-block fee totals so rolling 24h stats read blocks, not every receipt.
ALTER TABLE blocks
 ADD COLUMN fee numeric NOT NULL DEFAULT 0,
 ADD COLUMN fee_n integer NOT NULL DEFAULT 0;

CREATE INDEX blocks_canonical_timestamp ON blocks (timestamp)
 WHERE canonical AND timestamp IS NOT NULL;

CREATE FUNCTION block_fee_on_receipt() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE price numeric;
BEGIN
 SELECT coalesce(NEW.effective_gas_price, t.gas_price) INTO price
 FROM tx_inclusions i
 JOIN transactions t ON t.tx_hash = i.tx_hash
 WHERE i.block_hash = NEW.block_hash AND i.tx_index = NEW.tx_index;
 IF price IS NULL THEN
  RETURN NEW;
 END IF;
 UPDATE blocks
 SET fee = fee + NEW.gas_used * price,
     fee_n = fee_n + 1
 WHERE hash = NEW.block_hash;
 RETURN NEW;
END;
$$;

CREATE TRIGGER block_fee_receipt AFTER INSERT ON receipts
 FOR EACH ROW EXECUTE FUNCTION block_fee_on_receipt();

UPDATE blocks b
SET fee = s.fee, fee_n = s.fee_n
FROM (
 SELECT r.block_hash,
  coalesce(sum(r.gas_used * coalesce(r.effective_gas_price, t.gas_price)), 0) AS fee,
  count(*) FILTER (WHERE coalesce(r.effective_gas_price, t.gas_price) IS NOT NULL)::integer AS fee_n
 FROM receipts r
 JOIN tx_inclusions i ON i.block_hash = r.block_hash AND i.tx_index = r.tx_index
 JOIN transactions t ON t.tx_hash = i.tx_hash
 GROUP BY r.block_hash
) s
WHERE b.hash = s.block_hash;

CREATE FUNCTION chain_fees_24h()
RETURNS TABLE(tx_n bigint, fee numeric, fee_n bigint)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
 SELECT coalesce(sum(tx_count), 0)::bigint,
        coalesce(sum(fee), 0),
        coalesce(sum(fee_n), 0)::bigint
 FROM blocks
 WHERE canonical AND timestamp > now() - interval '24 hours';
$$;

REVOKE ALL ON FUNCTION chain_fees_24h() FROM PUBLIC;
REVOKE ALL ON FUNCTION block_fee_on_receipt() FROM PUBLIC;

DO $$
BEGIN
 IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'chainloom_api') THEN
  GRANT EXECUTE ON FUNCTION chain_fees_24h() TO chainloom_api;
 END IF;
 IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'chainloom_stats') THEN
  GRANT EXECUTE ON FUNCTION chain_fees_24h() TO chainloom_stats;
 END IF;
END $$;

COMMENT ON COLUMN blocks.fee IS '该块回执手续费合计，缺 gas 价格的交易不计入';
COMMENT ON COLUMN blocks.fee_n IS '计入手续费的交易数';
COMMENT ON FUNCTION chain_fees_24h() IS '最近 24 小时主链交易数、手续费合计和计入手续费的交易数';
