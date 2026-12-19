INSERT INTO address_txs SELECT a,$1,$2,$3,bit_or(role)::smallint
FROM unnest($4::bytea[],ARRAY[1,2,4]) p(a,role)
WHERE a IS NOT NULL
GROUP BY a
ON CONFLICT DO NOTHING;
