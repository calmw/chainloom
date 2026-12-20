-- Bound the key set before constructing the expensive JSON projection.
WITH keys AS MATERIALIZED (
 SELECT b.height,b.hash,i.tx_index FROM blocks b
 CROSS JOIN LATERAL (
  SELECT x.tx_index FROM tx_inclusions x
  JOIN transactions t ON t.tx_hash=x.tx_hash
  LEFT JOIN receipts r ON r.block_hash=x.block_hash AND r.tx_index=x.tx_index
  WHERE x.block_hash=b.hash AND (b.height<$1 OR x.tx_index<$2)
  AND (
   $6='' OR EXISTS (
    SELECT FROM unnest(string_to_array($6, ',')) AS want(kind)
    WHERE (want.kind='blob_transaction' AND t.kind=3)
     OR (want.kind='contract_creation' AND t.to_address IS NULL)
     OR (want.kind='coin_transfer' AND t.to_address IS NOT NULL AND octet_length(t.input)=0)
     OR (want.kind='contract_call' AND t.to_address IS NOT NULL AND octet_length(t.input)>0)
     OR (want.kind='token_transfer' AND EXISTS(SELECT FROM token_transfers tt WHERE tt.block_hash=x.block_hash AND tt.tx_index=x.tx_index))
     OR (want.kind='token_creation' AND r.contract_address IS NOT NULL AND EXISTS(SELECT FROM token_registry g WHERE g.contract=r.contract_address))
   )
  )
  AND (
   $7='' OR $7='validated' OR
   ($7='failed' AND r.status=0) OR
   ($7='success' AND r.status=1)
  )
  AND ($8::bytea IS NULL OR substring(t.input from 1 for 4)=$8)
  ORDER BY x.tx_index DESC LIMIT ($4::bigint+$5::bigint)
 ) i
 WHERE b.canonical AND b.tx_count>0 AND b.height<=$1
 ORDER BY b.height DESC,i.tx_index DESC LIMIT $4 OFFSET $5
)
SELECT (SELECT item FROM explorer_txs t WHERE t.block_hash=k.hash AND t.tx_index=k.tx_index)
FROM keys k ORDER BY height DESC,tx_index DESC
