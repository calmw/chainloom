WITH keys AS MATERIALIZED (
 SELECT l.block_hash,l.tx_index,l.log_index,l.height
 FROM logs l JOIN blocks b ON b.hash=l.block_hash AND b.canonical
 WHERE l.emitter=$1 AND (l.height,l.tx_index,l.log_index)<($2,$3,$4)
 ORDER BY l.height DESC,l.tx_index DESC,l.log_index DESC
 LIMIT $5 OFFSET $6
)
SELECT item FROM keys k JOIN explorer_logs e
 ON e.block_hash=k.block_hash AND e.tx_index=k.tx_index AND e.log_index=k.log_index
ORDER BY k.height DESC,k.tx_index DESC,k.log_index DESC
