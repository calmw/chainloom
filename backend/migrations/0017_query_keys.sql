-- Stamp source height so list queries can seek by chain position instead of OFFSET.
ALTER TABLE logs ADD COLUMN height bigint;
ALTER TABLE token_transfers ADD COLUMN height bigint;
ALTER TABLE internal_transactions ADD COLUMN height bigint;
UPDATE logs l SET height=b.height FROM blocks b WHERE b.hash=l.block_hash;
UPDATE token_transfers t SET height=b.height FROM blocks b WHERE b.hash=t.block_hash;
UPDATE internal_transactions i SET height=b.height FROM blocks b WHERE b.hash=i.block_hash;
ALTER TABLE logs ALTER COLUMN height SET NOT NULL;
ALTER TABLE token_transfers ALTER COLUMN height SET NOT NULL;
ALTER TABLE internal_transactions ALTER COLUMN height SET NOT NULL;
CREATE FUNCTION stamp_row_height() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.height IS NULL THEN
  SELECT height INTO NEW.height FROM blocks WHERE hash=NEW.block_hash;
 END IF;
 IF NEW.height IS NULL THEN
  RAISE EXCEPTION 'missing block height for %', NEW.block_hash;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER logs_height BEFORE INSERT ON logs FOR EACH ROW EXECUTE FUNCTION stamp_row_height();
CREATE TRIGGER transfers_height BEFORE INSERT ON token_transfers FOR EACH ROW EXECUTE FUNCTION stamp_row_height();
CREATE TRIGGER internals_height BEFORE INSERT ON internal_transactions FOR EACH ROW EXECUTE FUNCTION stamp_row_height();
CREATE INDEX logs_emitter_pos ON logs(emitter,height DESC,tx_index DESC,log_index DESC);
CREATE INDEX logs_chain_pos ON logs(height DESC,tx_index DESC,log_index DESC);
CREATE INDEX transfers_chain_pos ON token_transfers(height DESC,tx_index DESC,log_index DESC,batch_index DESC);
CREATE INDEX transfers_sender_pos ON token_transfers(sender,height DESC,tx_index DESC,log_index DESC,batch_index DESC);
CREATE INDEX transfers_recipient_pos ON token_transfers(recipient,height DESC,tx_index DESC,log_index DESC,batch_index DESC);
CREATE INDEX transfers_contract_pos ON token_transfers(contract,height DESC,tx_index DESC,log_index DESC,batch_index DESC);
CREATE INDEX internals_chain_pos ON internal_transactions(height DESC,tx_index DESC,trace_index DESC);
CREATE INDEX internals_from_pos ON internal_transactions(from_address,height DESC,tx_index DESC,trace_index DESC);
CREATE INDEX internals_to_pos ON internal_transactions(to_address,height DESC,tx_index DESC,trace_index DESC);
CREATE INDEX withdrawals_chain_pos ON withdrawals(block_hash,withdrawal_index DESC);
CREATE INDEX balances_contract_rank ON balance_snapshots(contract,token_id,value DESC,address);
DROP VIEW explorer_logs;
CREATE VIEW explorer_logs AS
SELECT l.block_hash,l.tx_index,l.log_index,l.emitter,l.topic0,l.topic1,l.topic2,l.topic3,l.data,i.tx_hash,b.height,
 jsonb_build_object('address',cl_address(emitter),'block_number',b.height,
 'block_hash',cl_hex(b.hash),'transaction_hash',cl_hex(i.tx_hash),'transaction_index',l.tx_index,'index',log_index,'data',cl_hex(data),
 'topics',ARRAY[cl_hex(topic0),cl_hex(topic1),cl_hex(topic2),cl_hex(topic3)],'decoded',null) item
FROM logs l JOIN blocks b ON b.hash=l.block_hash AND b.canonical JOIN canonical_transactions i USING(block_hash,tx_index);
DROP VIEW explorer_transfers;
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
REVOKE EXECUTE ON FUNCTION stamp_row_height() FROM PUBLIC;
