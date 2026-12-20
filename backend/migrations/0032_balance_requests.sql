-- The API can only request balance keys evidenced by the indicated transaction.
CREATE FUNCTION request_balances(h bytea, pos integer, missing jsonb) RETURNS void
 LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF jsonb_array_length(missing)>256 THEN RETURN; END IF;
 PERFORM pg_advisory_xact_lock_shared(220022,1);
 WITH wanted AS (
  SELECT decode(a,'hex') addr,decode(c,'hex') asset,tid::uint256 token_id
  FROM jsonb_to_recordset(missing) AS x(a text,c text,tid text)
 ), eligible AS (
  SELECT DISTINCT CASE WHEN asset IS NULL THEN 'native_balance' ELSE 'token_balance' END kind,
   coalesce(asset,''::bytea)||addr||coalesce(convert_to(token_id::text,'UTF8'),''::bytea) k
  FROM wanted w WHERE NOT EXISTS (
   SELECT FROM balance_snapshots s WHERE s.block_hash=h AND s.address=w.addr
    AND s.contract IS NOT DISTINCT FROM w.asset AND s.token_id IS NOT DISTINCT FROM w.token_id)
  AND CASE WHEN asset IS NULL THEN token_id IS NULL AND (
   EXISTS(SELECT FROM address_txs a WHERE a.block_hash=h AND a.tx_index=pos AND a.address=w.addr)
   OR EXISTS(SELECT FROM internal_transactions i WHERE i.block_hash=h AND i.tx_index=pos AND w.addr IN (i.from_address,i.to_address))
   OR EXISTS(SELECT FROM receipts r WHERE r.block_hash=h AND r.tx_index=pos AND r.contract_address=w.addr))
  ELSE EXISTS(SELECT FROM token_transfers t WHERE t.block_hash=h AND t.tx_index=pos AND t.contract=w.asset
   AND w.addr IN (t.sender,t.recipient) AND w.token_id IS NOT DISTINCT FROM
      CASE WHEN t.standard='ERC-1155' THEN t.token_id END) END
 )
 INSERT INTO jobs(kind,block_hash,object_key,epoch)
 SELECT e.kind,h,e.k,c.epoch FROM eligible e CROSS JOIN chain_state c
 JOIN blocks b ON b.hash=h AND b.canonical
 ORDER BY 1,3
 ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE
 SET state='queued',epoch=excluded.epoch,attempts=0,retry_at=now(),last_error=NULL
 WHERE jobs.state IN ('done','cancelled');
END $$;
REVOKE ALL ON FUNCTION request_balances(bytea,integer,jsonb) FROM PUBLIC;
