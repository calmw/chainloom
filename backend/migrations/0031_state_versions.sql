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
