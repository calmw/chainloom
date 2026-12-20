-- Disposable migrated database. Pagination and current-balance fixtures roll back.
BEGIN;
DO $$
DECLARE
 token bytea := decode(repeat('11',20),'hex');
 a bytea := decode(repeat('a1',20),'hex');
 b bytea := decode(repeat('b2',20),'hex');
 c bytea := decode(repeat('c3',20),'hex');
 d bytea := decode(repeat('d4',20),'hex');
 blk bytea := decode(repeat('21',32),'hex');
 parent bytea := decode(repeat('20',32),'hex');
 page1 text[];
 page2 text[];
 full_list text[];
BEGIN
 INSERT INTO blocks(hash,height,parent_hash,canonical) VALUES (blk,300000,parent,true),(parent,299999,decode(repeat('19',32),'hex'),true);
 INSERT INTO addresses(address) VALUES(token),(a),(b),(c),(d);
 INSERT INTO token_registry VALUES(token);
 INSERT INTO balance_snapshots(address,contract,token_id,block_hash,height,value) VALUES
  (a,token,NULL,blk,300000,100),(b,token,NULL,blk,300000,100),(c,token,NULL,blk,300000,100),(d,token,NULL,blk,300000,90);
 SELECT array_agg(cl_hex(address) ORDER BY value DESC, address, token_id) INTO full_list
 FROM current_balances WHERE contract=token AND value>0;
 SELECT array_agg(cl_hex(address) ORDER BY value DESC, address, token_id) INTO page1 FROM (
  SELECT address,value,token_id FROM current_balances WHERE contract=token AND value>0
  ORDER BY value DESC, address, token_id LIMIT 2
 ) s;
 SELECT array_agg(cl_hex(address) ORDER BY value DESC, address, token_id) INTO page2 FROM (
  SELECT address,value,token_id FROM current_balances
  WHERE contract=token AND value>0
   AND (value < 100 OR (value = 100 AND address > b))
  ORDER BY value DESC, address, token_id LIMIT 2
 ) s;
 IF page1 IS DISTINCT FROM full_list[1:2] OR page2 IS DISTINCT FROM full_list[3:4] THEN
  RAISE EXCEPTION 'holder cursor skipped or repeated a tied balance: % % %', page1, page2, full_list;
 END IF;
 IF (SELECT value FROM current_balances WHERE address=a AND contract IS NULL) IS NOT NULL THEN
  RAISE EXCEPTION 'unexpected native balance';
 END IF;
 INSERT INTO balance_snapshots(address,block_hash,height,value) VALUES (a,blk,300000,7);
 IF (SELECT value FROM address_current_balances WHERE address=a) IS DISTINCT FROM 7 THEN
  RAISE EXCEPTION 'current native balance was not materialized';
 END IF;
END $$;
ROLLBACK;
