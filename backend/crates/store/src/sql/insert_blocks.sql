INSERT INTO blocks(hash,height,parent_hash,canonical,timestamp,miner,gas_limit,gas_used,base_fee,size,tx_count,state_root,receipts_root,transactions_root,extra_data,extra)
VALUES($1,$2,$3,true,to_timestamp($4),$5,$6::text::numeric,$7::text::numeric,$8::text::numeric,$9,$10,$11,$12,$13,$14,$15)
ON CONFLICT(hash) DO UPDATE
SET canonical=true
WHERE blocks.height=excluded.height AND blocks.parent_hash=excluded.parent_hash;
