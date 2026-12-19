WITH keys AS MATERIALIZED (
 SELECT i.block_hash,i.tx_index,i.trace_index,i.height
 FROM internal_transactions i JOIN blocks b ON b.hash=i.block_hash AND b.canonical
 WHERE (i.height,i.tx_index,i.trace_index)<($1,$2,$3)
 AND ($4 OR i.value<>0)
 AND ($5::bytea IS NULL OR i.from_address=$5 OR i.to_address=$5)
 AND ($6='' OR ($6='from' AND i.from_address=$5) OR ($6='to' AND i.to_address=$5))
 AND ($7::bytea IS NULL OR EXISTS(
  SELECT FROM canonical_transactions c WHERE c.block_hash=i.block_hash AND c.tx_index=i.tx_index AND c.tx_hash=$7))
 ORDER BY i.height DESC,i.tx_index DESC,i.trace_index DESC
 LIMIT $8 OFFSET $9
)
SELECT item FROM keys k JOIN explorer_internal e
 ON e.block_hash=k.block_hash AND e.tx_index=k.tx_index AND e.trace_index=k.trace_index
ORDER BY k.height DESC,k.tx_index DESC,k.trace_index DESC
