WITH keys AS MATERIALIZED (
 SELECT x.height,x.block_hash,x.tx_index FROM address_txs x
 JOIN blocks b ON b.hash=x.block_hash AND b.canonical
 WHERE address=$1 AND (x.height,x.tx_index)<($2,$3)
 AND CASE $4 WHEN 'to' THEN (roles & 2)<>0 WHEN 'from' THEN (roles & 1)<>0 ELSE true END
 ORDER BY x.height DESC,x.tx_index DESC LIMIT $5 OFFSET $6
)
SELECT (SELECT item FROM explorer_txs t WHERE t.block_hash=k.block_hash AND t.tx_index=k.tx_index)
FROM keys k ORDER BY height DESC,tx_index DESC
