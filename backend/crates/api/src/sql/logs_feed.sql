WITH keys AS MATERIALIZED (
 SELECT l.block_hash,l.tx_index,l.log_index,l.height
 FROM logs l JOIN blocks b ON b.hash=l.block_hash AND b.canonical
 WHERE l.emitter=$1 AND (
  CASE WHEN $3::int=2147483647
   THEN (l.height,l.log_index)<($2,$4)
   ELSE (l.height,l.tx_index,l.log_index)<($2,$3,$4)
  END
 )
 ORDER BY l.height DESC,l.log_index DESC,l.tx_index DESC
 LIMIT $5
)
SELECT item FROM keys k JOIN explorer_logs e
 ON e.block_hash=k.block_hash AND e.tx_index=k.tx_index AND e.log_index=k.log_index
ORDER BY k.height DESC,k.log_index DESC,k.tx_index DESC
