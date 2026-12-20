-- Optional tracer persists native rows only. Existing token projections are ignored.
CREATE FUNCTION finish_changes(h bytea, exact_rows jsonb)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE authoritative boolean;
BEGIN
 PERFORM pg_advisory_xact_lock(hashtextextended(encode(h,'hex'),25));
 SELECT exact_coin INTO authoritative FROM state_change_blocks WHERE block_hash=h;
 IF authoritative OR exact_rows IS NULL THEN RETURN; END IF;
 IF NOT EXISTS (SELECT FROM blocks WHERE hash=h AND canonical) THEN RETURN; END IF;
 DELETE FROM state_changes WHERE block_hash=h AND contract IS NULL;
 INSERT INTO state_changes(block_hash,tx_index,address,delta,exact_after,is_miner)
 SELECT h,x.pos,decode(x.addr,'hex'),x.final_value-x.initial_value,x.final_value,
   coalesce(decode(x.addr,'hex')=b.miner,false)
 FROM jsonb_to_recordset(exact_rows) AS x(pos integer,addr text,initial_value numeric,final_value numeric)
 JOIN blocks b ON b.hash=h WHERE x.final_value<>x.initial_value;
 INSERT INTO state_change_blocks VALUES(h,true)
 ON CONFLICT(block_hash) DO UPDATE SET exact_coin=true;
END $$;
REVOKE ALL ON FUNCTION finish_changes(bytea,jsonb) FROM PUBLIC;
