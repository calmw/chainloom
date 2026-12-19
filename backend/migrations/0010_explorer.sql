-- Shared representations for the REST, socket and compatibility adapters.
CREATE FUNCTION cl_hex(bytea) RETURNS text LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
AS $$SELECT '0x'||encode($1,'hex')$$;
CREATE FUNCTION cl_address(bytea) RETURNS jsonb LANGUAGE sql STABLE STRICT AS $$
 SELECT jsonb_build_object('hash',cl_hex($1),'name',null,'implementations','[]'::jsonb,
 'is_contract',EXISTS(SELECT FROM current_contract_codes WHERE address=$1),
 'is_verified',EXISTS(SELECT FROM current_verifications WHERE address=$1),
 'private_tags','[]'::jsonb,'public_tags','[]'::jsonb,'watchlist_names','[]'::jsonb,
 'ens_domain_name',null,'metadata',null,'proxy_type',null,'is_scam',null)
$$;
CREATE VIEW explorer_blocks AS
SELECT b.*,jsonb_build_object(
 'height',height,'hash',cl_hex(hash),'parent_hash',cl_hex(parent_hash),'miner',cl_address(miner),
 'timestamp',timestamp,'size',size,'gas_limit',gas_limit::text,'gas_used',gas_used::text,
 'gas_used_percentage',coalesce(100*gas_used/nullif(gas_limit,0),0),
 'gas_target_percentage',coalesce(200*gas_used/nullif(gas_limit,0)-100,0),
 'base_fee_per_gas',base_fee::text,'burnt_fees',(base_fee*gas_used)::text,
 'nonce',extra->>'nonce','difficulty',extra->>'difficulty','total_difficulty',extra->>'totalDifficulty',
 'uncles_hashes',coalesce(extra->'uncles','[]'),'transactions_count',tx_count,'rewards','[]'::jsonb,
 'withdrawals_count',(SELECT count(*) FROM withdrawals WHERE block_hash=b.hash),
 'internal_transactions_count',(SELECT count(*) FROM internal_transactions WHERE block_hash=b.hash),
 'transaction_fees',(SELECT coalesce(sum(r.gas_used*coalesce(r.effective_gas_price,t.gas_price)),0)::text
 FROM receipts r JOIN tx_inclusions i USING(block_hash,tx_index) JOIN transactions t USING(tx_hash)
 WHERE r.block_hash=b.hash),'type',CASE WHEN canonical THEN 'block' ELSE 'reorg' END,
 'is_pending_update',false) AS item FROM blocks b;

CREATE VIEW explorer_txs AS
SELECT i.*,b.height,b.timestamp,t.from_address,t.to_address,r.contract_address,t.value,t.input,
 jsonb_build_object('hash',cl_hex(i.tx_hash),'block_number',b.height,'block_hash',cl_hex(i.block_hash),
 'position',i.tx_index,'timestamp',b.timestamp,'from',cl_address(t.from_address),'to',cl_address(t.to_address),
 'created_contract',cl_address(r.contract_address),'value',t.value::text,'nonce',t.nonce,'type',t.kind,
 'gas_limit',t.gas_limit::text,'gas_used',r.gas_used::text,'gas_price',coalesce(r.effective_gas_price,t.gas_price)::text,
 'max_fee_per_gas',t.max_fee_per_gas::text,'max_priority_fee_per_gas',t.max_priority_fee_per_gas::text,
 'base_fee_per_gas',b.base_fee::text,'transaction_burnt_fee',(r.gas_used*b.base_fee)::text,
 'fee',jsonb_build_object('type','actual','value',(r.gas_used*coalesce(r.effective_gas_price,t.gas_price))::text),
 'raw_input',cl_hex(t.input),'method',CASE WHEN length(t.input)>=4 THEN cl_hex(substring(t.input,1,4)) END,
 'decoded_input',null,'status',CASE WHEN r.status=0 THEN 'error' ELSE 'ok' END,
 'result',CASE WHEN r.status=0 THEN 'error' ELSE 'success' END,
 'confirmations',(SELECT live_height FROM chain_state)-b.height,'confirmation_duration','[]'::jsonb,
 'token_transfers','[]'::jsonb,'token_transfers_overflow',false,'authorization_list','[]'::jsonb,
 'transaction_types',ARRAY[CASE WHEN t.to_address IS NULL THEN 'contract_creation'
 WHEN length(t.input)>0 THEN 'contract_call' ELSE 'coin_transfer' END],
 'has_error_in_internal_transactions',EXISTS(SELECT FROM internal_transactions x WHERE x.block_hash=i.block_hash AND x.tx_index=i.tx_index AND error IS NOT NULL)) item
FROM canonical_transactions i JOIN blocks b ON b.hash=i.block_hash AND b.canonical
JOIN transactions t USING(tx_hash) JOIN receipts r USING(block_hash,tx_index);

CREATE VIEW explorer_tokens AS
SELECT s.contract,s.standard,t.name,t.symbol,jsonb_build_object('address_hash',cl_hex(s.contract),'type',s.standard,
 'name',t.name,'symbol',t.symbol,'decimals',t.decimals::text,'total_supply',t.total_supply::text,
 'exchange_rate',null,'icon_url',null,'circulating_market_cap',null,'volume_24h',null,
 'holders_count',(SELECT count(DISTINCT address)::text FROM current_balances WHERE contract=s.contract AND value>0)) item
FROM (SELECT DISTINCT ON (contract) contract,standard FROM token_transfers x JOIN blocks b ON b.hash=x.block_hash
 WHERE b.canonical ORDER BY contract,b.height DESC,tx_index DESC,log_index DESC) s LEFT JOIN tokens t USING(contract);

CREATE VIEW explorer_transfers AS
SELECT x.*,b.height,b.timestamp,i.tx_hash,jsonb_build_object(
 'block_hash',cl_hex(b.hash),'block_number',b.height,'timestamp',b.timestamp,'transaction_hash',cl_hex(i.tx_hash),
 'log_index',x.log_index,'from',cl_address(sender),'to',cl_address(recipient),'token',t.item,
 'type',CASE WHEN sender=decode(repeat('00',20),'hex') THEN 'token_minting'
 WHEN recipient=decode(repeat('00',20),'hex') THEN 'token_burning' ELSE 'token_transfer' END,
 'total',jsonb_build_object('value',amount::text,'token_id',token_id::text,'decimals',t.item->'decimals'),
 'method',null) item
FROM token_transfers x JOIN blocks b ON b.hash=x.block_hash AND b.canonical
JOIN canonical_transactions i USING(block_hash,tx_index) JOIN explorer_tokens t USING(contract);

CREATE VIEW explorer_internal AS
SELECT x.*,b.height,i.tx_hash,jsonb_build_object('block_number',b.height,'timestamp',b.timestamp,
 'transaction_hash',cl_hex(i.tx_hash),'transaction_index',tx_index,'index',trace_index,'type',lower(kind),
 'from',cl_address(from_address),'to',cl_address(to_address),'value',value::text,'gas_used',x.gas_used::text,
 'success',error IS NULL,'error',error,'input',cl_hex(input),'output',cl_hex(output),'trace_address',trace_path) item
FROM internal_transactions x JOIN blocks b ON b.hash=x.block_hash AND b.canonical JOIN canonical_transactions i USING(block_hash,tx_index);

CREATE VIEW explorer_logs AS
SELECT l.*,i.tx_hash,b.height,jsonb_build_object('address',cl_address(emitter),'block_number',b.height,
 'block_hash',cl_hex(b.hash),'transaction_hash',cl_hex(i.tx_hash),'index',log_index,'data',cl_hex(data),
 'topics',ARRAY[cl_hex(topic0),cl_hex(topic1),cl_hex(topic2),cl_hex(topic3)],'decoded',null) item
FROM logs l JOIN blocks b ON b.hash=l.block_hash AND b.canonical JOIN canonical_transactions i USING(block_hash,tx_index);

CREATE VIEW explorer_withdrawals AS
SELECT w.*,b.height,jsonb_build_object('index',withdrawal_index,'validator_index',validator_index,
 'amount',amount_wei::text,'receiver',cl_address(w.address),
 'block_number',height,'timestamp',timestamp) item
FROM withdrawals w JOIN blocks b ON b.hash=w.block_hash AND b.canonical;
CREATE INDEX withdrawals_height_lookup ON withdrawals(block_hash);
CREATE INDEX blocks_miner ON blocks(miner,height DESC) WHERE canonical;
