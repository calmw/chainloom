WITH keys AS MATERIALIZED (
 SELECT t.block_hash,t.tx_index,t.log_index,t.batch_index,t.height
 FROM token_transfers t JOIN blocks b ON b.hash=t.block_hash AND b.canonical
 WHERE (
  CASE
   WHEN $2::int<>2147483647 THEN (t.height,t.tx_index,t.log_index,t.batch_index)<($1,$2,$3,$4)
   WHEN $4::int<0 THEN (t.height,t.log_index)<($1,$3)
   ELSE (t.height,t.log_index,t.batch_index)<($1,$3,$4)
  END
 )
 AND ($5::bytea IS NULL OR t.contract=$5)
 AND ($6::bytea IS NULL OR t.sender=$6 OR t.recipient=$6)
 AND ($7='' OR ($7='from' AND t.sender=$6) OR ($7='to' AND t.recipient=$6))
 AND ($8::text IS NULL OR t.token_id=$8::numeric)
 AND (cardinality($9)=0 OR t.standard=ANY($9))
 ORDER BY t.height DESC,t.log_index DESC,t.batch_index DESC,t.tx_index DESC
 LIMIT $10
)
SELECT item FROM keys k JOIN explorer_transfers e
 ON e.block_hash=k.block_hash AND e.tx_index=k.tx_index AND e.log_index=k.log_index AND e.batch_index=k.batch_index
ORDER BY k.height DESC,k.log_index DESC,k.batch_index DESC,k.tx_index DESC
