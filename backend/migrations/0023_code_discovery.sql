-- An empty eth_getCode result is an observation, not a contract.
CREATE OR REPLACE VIEW current_contract_codes AS
 SELECT * FROM (
  SELECT DISTINCT ON(c.address) c.*,b.height
  FROM contract_codes c JOIN blocks b ON b.hash=c.block_hash AND b.canonical
  ORDER BY c.address,b.height DESC
 ) latest WHERE octet_length(runtime_code)>0;
CREATE INDEX code_probe_by_address ON jobs(object_key)
 WHERE kind='contract_code' AND state IN ('queued','leased','done');

CREATE FUNCTION discover_code(a bytea,h bytea,force_check boolean) RETURNS void
 LANGUAGE plpgsql AS $$
BEGIN
 IF a IS NULL OR (NOT force_check AND EXISTS(
  SELECT FROM jobs WHERE kind='contract_code' AND object_key=a AND state IN ('queued','leased','done')
 )) THEN RETURN; END IF;
 INSERT INTO addresses(address) VALUES(a) ON CONFLICT DO NOTHING;
 INSERT INTO jobs(kind,block_hash,object_key,epoch)
 SELECT 'contract_code',h,a,epoch FROM chain_state
 ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE
 SET state='queued',epoch=excluded.epoch,attempts=0,retry_at=now()
 WHERE jobs.state IN ('dead','cancelled');
END $$;

CREATE FUNCTION discover_trace_code() RETURNS trigger LANGUAGE plpgsql
 SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF NEW.error IS NULL THEN
  PERFORM discover_code(NEW.to_address,NEW.block_hash,upper(NEW.kind) IN ('CREATE','CREATE2'));
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER trace_code AFTER INSERT ON internal_transactions FOR EACH ROW EXECUTE FUNCTION discover_trace_code();

-- Probe previously observed targets and emitters at the current canonical head.
WITH candidates AS (
 SELECT t.to_address a FROM canonical_transactions i JOIN transactions t USING(tx_hash)
 UNION SELECT emitter FROM logs l JOIN blocks b ON b.hash=l.block_hash AND b.canonical
 UNION SELECT to_address FROM internal_transactions i JOIN blocks b ON b.hash=i.block_hash AND b.canonical
)
SELECT discover_code(a,live_hash,false) FROM candidates CROSS JOIN chain_state
 WHERE live_hash IS NOT NULL AND a IS NOT NULL;
