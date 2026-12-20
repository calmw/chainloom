-- Seek within each source. Build address and token JSON only for the final page.
WITH windowed AS NOT MATERIALIZED (
 SELECT b.height,b.hash,b.timestamp FROM blocks b
 WHERE b.canonical AND b.tx_count>0 AND b.height<=$6 AND b.timestamp>=coalesce($1::timestamptz,now()-interval '7 days')
 AND b.timestamp<=coalesce($2::timestamptz,now())
), coin AS (
 SELECT b.height,b.hash,i.tx_index,0 AS log_index,0 AS batch_index,0 AS kind_rank
 FROM windowed b JOIN canonical_transactions i ON i.block_hash=b.hash
 JOIN transactions t USING(tx_hash)
 JOIN receipts r USING(block_hash,tx_index)
 WHERE r.status IS DISTINCT FROM 0 AND (b.height,i.tx_index,0,0,0)<($6,$7,$8,$9,$10)
 AND t.value>0 AND ($3='' OR position('COIN_TRANSFER' in $3)>0)
 AND (cardinality($5::bytea[])=0 OR ''::bytea=ANY($5)) AND NOT (''::bytea=ANY($16::bytea[]))
 AND ($18::bytea IS NULL OR t.from_address=$18 OR t.to_address=$18)
 AND NOT coalesce(t.from_address=ANY($14::bytea[]),false) AND NOT coalesce(t.to_address=ANY($15::bytea[]),false)
 AND CASE WHEN cardinality($4::bytea[])=0 THEN cardinality($13::bytea[])=0 OR t.to_address=ANY($13)
          WHEN cardinality($13)=0 THEN t.from_address=ANY($4)
          WHEN $17 THEN t.from_address=ANY($4) AND t.to_address=ANY($13)
          ELSE t.from_address=ANY($4) OR t.to_address=ANY($13) END
 ORDER BY b.height DESC,i.tx_index DESC LIMIT ($11::bigint+$12::bigint)
), tokens AS (
 SELECT e.height,e.block_hash AS hash,e.tx_index,e.log_index,e.batch_index,1 AS kind_rank
 FROM token_transfers e JOIN windowed b ON b.hash=e.block_hash
 JOIN receipts r USING(block_hash,tx_index)
 WHERE r.status IS DISTINCT FROM 0 AND (e.height,e.tx_index,e.log_index,e.batch_index,1)<($6,$7,$8,$9,$10)
 AND ($3='' OR e.standard=ANY(string_to_array($3,',')))
 AND (cardinality($5::bytea[])=0 OR e.contract=ANY($5)) AND NOT (e.contract=ANY($16::bytea[]))
 AND ($18::bytea IS NULL OR e.sender=$18 OR e.recipient=$18)
 AND NOT coalesce(e.sender=ANY($14::bytea[]),false) AND NOT coalesce(e.recipient=ANY($15::bytea[]),false)
 AND CASE WHEN cardinality($4::bytea[])=0 THEN cardinality($13::bytea[])=0 OR e.recipient=ANY($13)
          WHEN cardinality($13)=0 THEN e.sender=ANY($4)
          WHEN $17 THEN e.sender=ANY($4) AND e.recipient=ANY($13)
          ELSE e.sender=ANY($4) OR e.recipient=ANY($13) END
 ORDER BY e.height DESC,e.tx_index DESC,e.log_index DESC,e.batch_index DESC LIMIT ($11+$12)
), page AS MATERIALIZED (
 SELECT * FROM coin UNION ALL SELECT * FROM tokens
 ORDER BY height DESC,tx_index DESC,log_index DESC,batch_index DESC,kind_rank DESC
 LIMIT $11 OFFSET $12
)
SELECT CASE WHEN p.kind_rank=0 THEN (
 SELECT jsonb_build_object('type','coin_transfer','timestamp',b.timestamp,'block_number',p.height,
  'transaction_hash',cl_hex(i.tx_hash),'transaction_index',p.tx_index,'log_index',0,'batch_index',0,'record_type','coin',
  'from',cl_address(t.from_address),'to',cl_address(t.to_address),
  'value',t.value::text,'token',null,'method',CASE WHEN length(t.input)>=4 THEN cl_hex(substring(t.input,1,4)) END)
 FROM canonical_transactions i JOIN transactions t USING(tx_hash) JOIN blocks b ON b.hash=i.block_hash
 WHERE i.block_hash=p.hash AND i.tx_index=p.tx_index
) ELSE (
 SELECT e.item||jsonb_build_object('record_type','token') FROM explorer_transfers e
 WHERE e.block_hash=p.hash AND e.tx_index=p.tx_index AND e.log_index=p.log_index AND e.batch_index=p.batch_index
) END FROM page p
ORDER BY height DESC,tx_index DESC,log_index DESC,batch_index DESC,kind_rank DESC
