\set ON_ERROR_STOP on
BEGIN;
-- Dedicated disposable DB only. Refuse any existing history.
DO $$BEGIN IF EXISTS(SELECT FROM blocks) OR EXISTS(SELECT FROM chain_state) THEN RAISE EXCEPTION 'use an empty test database'; END IF;END$$;
INSERT INTO blocks(hash,height,parent_hash,canonical,timestamp,gas_used,gas_limit,tx_count)
SELECT decode(lpad(to_hex(n+1),64,'0'),'hex'),n,decode(lpad(to_hex(n),64,'0'),'hex'),true,
 now()-(100000-n)*interval '12 seconds',21000,30000000,1 FROM generate_series(0,99999)n;
INSERT INTO addresses(address) SELECT decode(lpad(to_hex(n),40,'0'),'hex') FROM generate_series(1,100000)n;
INSERT INTO transactions(tx_hash,from_address,nonce,value,gas_limit,kind,input,extra)
SELECT hash,decode(lpad('1',40,'0'),'hex'),height,1,21000,0,''::bytea,'{}' FROM blocks;
INSERT INTO tx_inclusions SELECT hash,0,hash FROM blocks;
INSERT INTO canonical_transactions SELECT hash,hash,0 FROM blocks;
INSERT INTO receipts(block_hash,tx_index,status,gas_used,cumulative_gas_used,logs_bloom,extra)
SELECT hash,0,1,21000,21000,decode(repeat('00',256),'hex'),'{}' FROM blocks;
INSERT INTO chain_state(chain_id,genesis_hash,start_height,live_height,live_hash) SELECT 1,decode(lpad('1',64,'0'),'hex'),0,height,hash FROM blocks WHERE height=99999;
ANALYZE;

COMMIT;
