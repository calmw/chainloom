-- Mutable projections cannot be safely updated by arrival time. Keep their provenance.
CREATE TABLE token_registry(contract evm_address PRIMARY KEY REFERENCES addresses);
INSERT INTO token_registry SELECT contract FROM tokens;
ALTER TABLE token_transfers DROP CONSTRAINT token_transfers_contract_fkey,
 ADD FOREIGN KEY(contract) REFERENCES token_registry;
ALTER TABLE balance_snapshots DROP CONSTRAINT balance_snapshots_contract_fkey,
 ADD FOREIGN KEY(contract) REFERENCES token_registry;
ALTER TABLE token_instances DROP CONSTRAINT token_instances_contract_fkey,
 ADD FOREIGN KEY(contract) REFERENCES token_registry;

ALTER TABLE tokens RENAME TO token_snapshots;
ALTER TABLE token_snapshots DROP CONSTRAINT tokens_pkey,
 ADD PRIMARY KEY(contract,source_block),
 ADD FOREIGN KEY(contract) REFERENCES token_registry;
ALTER TABLE token_instances RENAME TO instance_snapshots;
ALTER TABLE instance_snapshots DROP CONSTRAINT token_instances_pkey,
 ADD PRIMARY KEY(contract,token_id,source_block,tx_index,log_index,batch_index),
 ADD CHECK(tx_index>=0 AND log_index>=0 AND batch_index>=0);

CREATE VIEW tokens AS
 SELECT DISTINCT ON(t.contract) t.*,b.height AS source_height
 FROM token_snapshots t JOIN blocks b ON b.hash=t.source_block AND b.canonical
 ORDER BY t.contract,b.height DESC;
CREATE VIEW token_instances AS
 SELECT DISTINCT ON(t.contract,t.token_id) t.*,b.height AS source_height
 FROM instance_snapshots t JOIN blocks b ON b.hash=t.source_block AND b.canonical
 ORDER BY t.contract,t.token_id,b.height DESC,t.tx_index DESC,t.log_index DESC,t.batch_index DESC;
CREATE VIEW current_contract_codes AS
 SELECT DISTINCT ON(c.address) c.*,b.height
 FROM contract_codes c JOIN blocks b ON b.hash=c.block_hash AND b.canonical
 ORDER BY c.address,b.height DESC;
CREATE VIEW current_verifications AS
 SELECT v.*,c.block_hash,c.height FROM current_contract_codes c
 JOIN contract_verifications v USING(address,code_hash);
CREATE INDEX token_snapshot_block ON token_snapshots(source_block);
CREATE INDEX instance_snapshot_block ON instance_snapshots(source_block);
CREATE INDEX canonical_block_time ON blocks(timestamp) WHERE canonical;
-- A retry cannot silently mutate an already observed fact.
CREATE FUNCTION reject_snapshot_update() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 RAISE EXCEPTION 'immutable snapshot: %', TG_TABLE_NAME;
END $$;
CREATE TRIGGER immutable_balance BEFORE UPDATE ON balance_snapshots FOR EACH ROW EXECUTE FUNCTION reject_snapshot_update();
CREATE TRIGGER immutable_token BEFORE UPDATE ON token_snapshots FOR EACH ROW EXECUTE FUNCTION reject_snapshot_update();
CREATE TRIGGER immutable_instance BEFORE UPDATE ON instance_snapshots FOR EACH ROW EXECUTE FUNCTION reject_snapshot_update();
CREATE TRIGGER immutable_code BEFORE UPDATE ON contract_codes FOR EACH ROW EXECUTE FUNCTION reject_snapshot_update();
