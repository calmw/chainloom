-- The migrator wraps this file in one transaction. Pause writers during the initial scan.
LOCK TABLE blocks,addresses,jobs IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE canonical_days (
 day date PRIMARY KEY, blocks bigint NOT NULL, transactions bigint NOT NULL, gas_used numeric NOT NULL
) WITH (fillfactor=75);
INSERT INTO canonical_days
 SELECT coalesce((timestamp AT TIME ZONE 'UTC')::date,'-infinity'),count(*),coalesce(sum(tx_count),0),coalesce(sum(gas_used),0)
 FROM blocks WHERE canonical GROUP BY 1;
CREATE FUNCTION maintain_days() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF TG_OP <> 'INSERT' AND OLD.canonical THEN
  UPDATE canonical_days SET blocks=blocks-1,transactions=transactions-coalesce(OLD.tx_count,0),
   gas_used=gas_used-coalesce(OLD.gas_used,0)
  WHERE day=coalesce((OLD.timestamp AT TIME ZONE 'UTC')::date,'-infinity');
 END IF;
 IF TG_OP <> 'DELETE' AND NEW.canonical THEN
  INSERT INTO canonical_days VALUES(coalesce((NEW.timestamp AT TIME ZONE 'UTC')::date,'-infinity'),1,
    coalesce(NEW.tx_count,0),coalesce(NEW.gas_used,0))
  ON CONFLICT(day) DO UPDATE SET blocks=canonical_days.blocks+1,
   transactions=canonical_days.transactions+excluded.transactions, gas_used=canonical_days.gas_used+excluded.gas_used;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER canonical_day_changes AFTER INSERT OR DELETE OR UPDATE OF canonical,tx_count,gas_used,timestamp
 ON blocks FOR EACH ROW EXECUTE FUNCTION maintain_days();

-- Signed deltas are striped by writer, so unrelated workers need not all lock the same counter.
CREATE TABLE explorer_counts(
 kind text, stripe integer, total bigint NOT NULL, finished bigint NOT NULL, PRIMARY KEY(kind,stripe)
) WITH (fillfactor=70);
INSERT INTO explorer_counts SELECT 'address',-1,count(*),0 FROM addresses
 UNION ALL SELECT 'trace',-1,count(*),count(*) FILTER(WHERE state='done') FROM jobs WHERE kind='trace' AND state<>'cancelled';
CREATE FUNCTION maintain_counts() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE delta bigint:=0; completed bigint:=0;
BEGIN
 IF TG_ARGV[0]='address' THEN
  SELECT count(*) INTO delta FROM changed;
  IF TG_OP='DELETE' THEN delta:=-delta; END IF;
 ELSE
  IF TG_OP<>'INSERT' AND OLD.kind='trace' AND OLD.state<>'cancelled' THEN
    delta:=-1; completed:=-(OLD.state='done')::int;
  END IF;
  IF TG_OP<>'DELETE' AND NEW.kind='trace' AND NEW.state<>'cancelled' THEN
    delta:=delta+1; completed:=completed+(NEW.state='done')::int;
  END IF;
 END IF;
 IF delta<>0 OR completed<>0 THEN
  INSERT INTO explorer_counts VALUES(TG_ARGV[0],pg_backend_pid()%1024,delta,completed)
   ON CONFLICT(kind,stripe) DO UPDATE SET total=explorer_counts.total+excluded.total,
    finished=explorer_counts.finished+excluded.finished;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER address_count_insert AFTER INSERT ON addresses REFERENCING NEW TABLE AS changed
 FOR EACH STATEMENT EXECUTE FUNCTION maintain_counts('address');
CREATE TRIGGER address_count_delete AFTER DELETE ON addresses REFERENCING OLD TABLE AS changed
 FOR EACH STATEMENT EXECUTE FUNCTION maintain_counts('address');
CREATE TRIGGER trace_count_insert AFTER INSERT ON jobs FOR EACH ROW WHEN(NEW.kind='trace') EXECUTE FUNCTION maintain_counts('trace');
CREATE TRIGGER trace_count_delete AFTER DELETE ON jobs FOR EACH ROW WHEN(OLD.kind='trace') EXECUTE FUNCTION maintain_counts('trace');
CREATE TRIGGER trace_count_update AFTER UPDATE OF state,kind ON jobs FOR EACH ROW
 WHEN(OLD.kind='trace' OR NEW.kind='trace') EXECUTE FUNCTION maintain_counts('trace');
REVOKE EXECUTE ON FUNCTION maintain_days(),maintain_counts() FROM PUBLIC;
CREATE INDEX nonempty_canonical_height ON blocks(height DESC) INCLUDE(hash) WHERE canonical AND tx_count>0;
CREATE INDEX contract_creation_lookup ON receipts(contract_address,block_hash) WHERE contract_address IS NOT NULL;
CREATE INDEX active_trace_block ON jobs(block_hash) WHERE kind='trace' AND state<>'cancelled';
