INSERT INTO transactions(tx_hash,from_address,to_address,nonce,value,gas_limit,kind,gas_price,max_fee_per_gas,max_priority_fee_per_gas,input,extra,signature)
VALUES($1,$2,$3,$4::text::numeric,$5::text::numeric,$6::text::numeric,$7,$8::text::numeric,$9::text::numeric,$10::text::numeric,$11,$12,jsonb_strip_nulls(jsonb_build_object('v',$12::jsonb->'v','r',$12::jsonb->'r','s',$12::jsonb->'s')))
ON CONFLICT(tx_hash) DO UPDATE
SET tx_hash=excluded.tx_hash
WHERE transactions.extra=excluded.extra;
