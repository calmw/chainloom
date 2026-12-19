-- Run on a disposable migrated database. Assertions and fixtures are always rolled back.
BEGIN;
DO $$
DECLARE
 a bytea := decode(repeat('aa',20),'hex');
 b bytea := decode(repeat('bb',20),'hex');
 old_block bytea := decode(repeat('01',32),'hex');
 new_block bytea := decode(repeat('02',32),'hex');
 alt_block bytea := decode(repeat('03',32),'hex');
BEGIN
 INSERT INTO blocks(hash,height,parent_hash,canonical) VALUES
 (new_block,200001,old_block,true),(old_block,200000,alt_block,true),(alt_block,200001,old_block,false);
 INSERT INTO addresses(address) VALUES(a),(b);
 INSERT INTO token_registry VALUES(a);
 -- New first, late history next, same-height alternative last.
 INSERT INTO balance_snapshots(address,block_hash,height,value) VALUES
 (a,new_block,200001,0),(a,old_block,200000,10),(a,alt_block,200001,21);
 INSERT INTO balance_snapshots(address,contract,token_id,block_hash,height,value) VALUES
 (b,a,NULL,new_block,200001,5),(b,a,NULL,old_block,200000,6),(b,a,0,old_block,200000,7);
 INSERT INTO token_snapshots(contract,standard,symbol,source_block) VALUES
 (a,'ERC-20','NEW',new_block),(a,'ERC-20','OLD',old_block),(a,'ERC-20','FORK',alt_block);
 INSERT INTO instance_snapshots(contract,token_id,owner,source_block,tx_index,log_index,batch_index) VALUES
 (a,0,b,new_block,1,1,1),(a,0,a,new_block,1,1,0),(a,0,a,old_block,3,2,1);
 INSERT INTO contract_codes VALUES(a,new_block,new_block,'\x02'),(a,old_block,old_block,'\x01');
 IF (SELECT value FROM current_balances WHERE address=a) IS DISTINCT FROM 0 OR
    (SELECT value FROM current_balances WHERE address=b AND token_id IS NULL) IS DISTINCT FROM 5 OR
    (SELECT value FROM current_balances WHERE address=b AND token_id=0) IS DISTINCT FROM 7 OR
    (SELECT symbol FROM tokens WHERE contract=a) IS DISTINCT FROM 'NEW' OR
    (SELECT owner FROM token_instances WHERE contract=a) IS DISTINCT FROM b OR
    (SELECT block_hash FROM current_contract_codes WHERE address=a) IS DISTINCT FROM new_block
 THEN RAISE EXCEPTION 'older observation replaced current state'; END IF;
 UPDATE blocks SET canonical=false WHERE hash=new_block;
 IF (SELECT symbol FROM tokens WHERE contract=a) IS DISTINCT FROM 'OLD' OR
    (SELECT owner FROM token_instances WHERE contract=a) IS DISTINCT FROM a OR
    (SELECT value FROM current_balances WHERE address=a) IS DISTINCT FROM 10 OR
    (SELECT block_hash FROM current_contract_codes WHERE address=a) IS DISTINCT FROM old_block
 THEN RAISE EXCEPTION 'reorg rollback failed'; END IF;
 UPDATE blocks SET canonical=true WHERE hash=alt_block;
 IF (SELECT symbol FROM tokens WHERE contract=a) IS DISTINCT FROM 'FORK' OR
    (SELECT value FROM current_balances WHERE address=a) IS DISTINCT FROM 21
 THEN RAISE EXCEPTION 'same-height replacement failed'; END IF;
END $$;
ROLLBACK;
