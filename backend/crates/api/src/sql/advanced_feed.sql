WITH windowed AS (
 SELECT b.height,b.hash,b.timestamp FROM blocks b
 WHERE b.canonical AND b.timestamp>=coalesce($1::timestamptz,now()-interval '7 days')
 AND b.timestamp<=coalesce($2::timestamptz,now())
), coin AS (
 SELECT b.height,i.tx_index,0 AS log_index,0 AS batch_index,0 AS kind_rank,'coin'::text AS kind,
  jsonb_build_object('type','coin_transfer','timestamp',b.timestamp,'block_number',b.height,
  'transaction_hash',cl_hex(i.tx_hash),'transaction_index',i.tx_index,'log_index',0,'batch_index',0,'record_type','coin',
  'from',cl_address(t.from_address),'to',cl_address(t.to_address),
  'value',t.value::text,'token',null,'method',CASE WHEN length(t.input)>=4 THEN cl_hex(substring(t.input,1,4)) END) item
 FROM windowed b JOIN canonical_transactions i ON i.block_hash=b.hash
 JOIN transactions t USING(tx_hash)
 WHERE t.value>0 AND ($3='' OR position('COIN_TRANSFER' in $3)>0)
 AND ($4::bytea IS NULL OR t.from_address=$4 OR t.to_address=$4)
), tokens AS (
 SELECT e.height,e.tx_index,e.log_index,e.batch_index,1 AS kind_rank,'token'::text,
  e.item||jsonb_build_object('type',e.item->>'type','batch_index',e.batch_index,'record_type','token')
 FROM explorer_transfers e JOIN windowed b ON b.hash=e.block_hash
 WHERE ($3='' OR position(e.standard in $3)>0)
 AND ($4::bytea IS NULL OR e.sender=$4 OR e.recipient=$4)
 AND ($5::bytea IS NULL OR e.contract=$5)
)
SELECT item FROM (
 SELECT * FROM coin UNION ALL SELECT * FROM tokens
) s
WHERE (height,tx_index,log_index,batch_index,kind_rank)<($6,$7,$8,$9,$10)
ORDER BY height DESC,tx_index DESC,log_index DESC,batch_index DESC,kind_rank DESC
LIMIT $11 OFFSET $12
