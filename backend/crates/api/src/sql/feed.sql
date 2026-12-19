-- Bound the key set before constructing the expensive JSON projection.
WITH keys AS MATERIALIZED (
 SELECT b.height,b.hash,i.tx_index FROM blocks b
 CROSS JOIN LATERAL (
  SELECT x.tx_index FROM tx_inclusions x
  WHERE x.block_hash=b.hash AND (b.height<$1 OR x.tx_index<$2)
  AND (NOT $3 OR EXISTS(SELECT FROM transactions t WHERE t.tx_hash=x.tx_hash AND kind=3))
  ORDER BY x.tx_index DESC LIMIT ($4::bigint+$5::bigint)
 ) i
 WHERE b.canonical AND b.tx_count>0 AND b.height<=$1
 ORDER BY b.height DESC,i.tx_index DESC LIMIT $4 OFFSET $5
)
SELECT (SELECT item FROM explorer_txs t WHERE t.block_hash=k.hash AND t.tx_index=k.tx_index)
FROM keys k ORDER BY height DESC,tx_index DESC
