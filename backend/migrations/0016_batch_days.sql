-- Keep row-level compensation for reorgs. Bulk inserts touch each day once.
CREATE FUNCTION add_inserted_days() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 INSERT INTO canonical_days
 SELECT coalesce((timestamp AT TIME ZONE 'UTC')::date,'-infinity'),count(*),
        coalesce(sum(tx_count),0),coalesce(sum(gas_used),0)
 FROM inserted_blocks WHERE canonical GROUP BY 1 ORDER BY 1
 ON CONFLICT(day) DO UPDATE SET blocks=canonical_days.blocks+excluded.blocks,
 transactions=canonical_days.transactions+excluded.transactions,
 gas_used=canonical_days.gas_used+excluded.gas_used;
 RETURN NULL;
END$$;
DROP TRIGGER canonical_day_changes ON blocks;
CREATE TRIGGER canonical_day_changes AFTER DELETE OR UPDATE OF canonical,tx_count,gas_used,timestamp
 ON blocks FOR EACH ROW EXECUTE FUNCTION maintain_days();
CREATE TRIGGER canonical_day_insert AFTER INSERT ON blocks REFERENCING NEW TABLE AS inserted_blocks
 FOR EACH STATEMENT EXECUTE FUNCTION add_inserted_days();
