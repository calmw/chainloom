WITH days AS (
 SELECT day FROM canonical_days WHERE blocks>0
),
 bounds AS (
  SELECT CASE $2 WHEN 'WEEK' THEN date_trunc('week',day)::date WHEN 'MONTH' THEN date_trunc('month',day)::date WHEN 'YEAR' THEN date_trunc('year',day)::date ELSE day END AS bucket,
   day
  FROM days
 ),
 fees AS (
  SELECT (b.timestamp AT TIME ZONE 'UTC')::date AS day,
   coalesce(sum(r.gas_used*coalesce(r.effective_gas_price,t.gas_price)),0) fee,
   count(*) FILTER (WHERE r.status=1) ok,
   count(*) n,
   coalesce(avg(coalesce(r.effective_gas_price,t.gas_price)),0) gas_price
  FROM blocks b JOIN receipts r ON r.block_hash=b.hash
  JOIN canonical_transactions c USING(block_hash,tx_index) JOIN transactions t USING(tx_hash)
  WHERE b.canonical GROUP BY 1
 ),
 block_stats AS (
  SELECT (timestamp AT TIME ZONE 'UTC')::date AS day,
   coalesce(avg(size),0) block_size,
   coalesce(avg(gas_limit),0) gas_limit,
   coalesce(sum(gas_used),0) gas_used,
   coalesce(avg((block_reward_parts(hash)->>'miner_reward')::numeric),0) reward
  FROM blocks WHERE canonical GROUP BY 1
 ),
 accounts AS (
  SELECT first_day AS day, count(*) AS n FROM (
   SELECT x.address, min((b.timestamp AT TIME ZONE 'UTC')::date) AS first_day
   FROM address_txs x JOIN blocks b ON b.hash=x.block_hash
   WHERE b.canonical GROUP BY x.address
  ) s GROUP BY 1
 ),
 active AS (
  SELECT (b.timestamp AT TIME ZONE 'UTC')::date AS day, count(DISTINCT x.address) AS n
  FROM address_txs x JOIN blocks b ON b.hash=x.block_hash
  WHERE b.canonical GROUP BY 1
 ),
 native AS (
  SELECT (b.timestamp AT TIME ZONE 'UTC')::date AS day, count(*) AS n
  FROM canonical_transactions c JOIN blocks b ON b.hash=c.block_hash
  JOIN transactions t ON t.tx_hash=c.tx_hash
  WHERE b.canonical AND t.value>0 GROUP BY 1
 ),
 contracts AS (
  SELECT (b.timestamp AT TIME ZONE 'UTC')::date AS day, count(*) AS n
  FROM current_contract_codes c JOIN blocks b ON b.hash=c.block_hash
  WHERE b.canonical GROUP BY 1
 ),
 verified AS (
  SELECT (verified_at AT TIME ZONE 'UTC')::date AS day, count(*) AS n
  FROM current_verifications GROUP BY 1
 ),
 daily AS (
  SELECT d.day,
   coalesce(cd.transactions,0) transactions,
   coalesce(cd.blocks,0) blocks,
   coalesce(cd.gas_used,0) gas_used,
   coalesce(f.fee,0) fee,
   CASE WHEN coalesce(f.n,0)=0 THEN 0 ELSE f.ok::numeric/f.n END success_rate,
   coalesce(f.gas_price,0)/1e9 gas_price,
   coalesce(bs.gas_limit,0) gas_limit,
   coalesce(bs.block_size,0) block_size,
   coalesce(bs.reward,0) reward,
   coalesce(a.n,0) new_accounts,
   coalesce(ac.n,0) active_accounts,
   coalesce(nt.n,0) native_transfers,
   coalesce(ct.n,0) new_contracts,
   coalesce(v.n,0) new_verified
  FROM days d
  LEFT JOIN canonical_days cd USING(day)
  LEFT JOIN fees f USING(day)
  LEFT JOIN block_stats bs USING(day)
  LEFT JOIN accounts a USING(day)
  LEFT JOIN active ac USING(day)
  LEFT JOIN native nt USING(day)
  LEFT JOIN contracts ct USING(day)
  LEFT JOIN verified v USING(day)
 ),
 valued AS (
  SELECT day,
   CASE $1
    WHEN 'newTxns' THEN transactions
    WHEN 'newBlocks' THEN blocks
    WHEN 'gasUsedGrowth' THEN sum(gas_used) OVER (ORDER BY day)
    WHEN 'txnsFee' THEN fee
    WHEN 'averageTxnFee' THEN CASE WHEN transactions=0 THEN 0 ELSE fee/transactions END
    WHEN 'txnsGrowth' THEN sum(transactions) OVER (ORDER BY day)
    WHEN 'txnsSuccessRate' THEN success_rate
    WHEN 'accountsGrowth' THEN sum(new_accounts) OVER (ORDER BY day)
    WHEN 'newAccounts' THEN new_accounts
    WHEN 'activeAccounts' THEN active_accounts
    WHEN 'averageBlockSize' THEN block_size
    WHEN 'averageBlockRewards' THEN reward
    WHEN 'newNativeCoinTransfers' THEN native_transfers
    WHEN 'averageGasLimit' THEN gas_limit
    WHEN 'averageGasPrice' THEN gas_price
    WHEN 'newContracts' THEN new_contracts
    WHEN 'contractsGrowth' THEN sum(new_contracts) OVER (ORDER BY day)
    WHEN 'newVerifiedContracts' THEN new_verified
    WHEN 'verifiedContractsGrowth' THEN sum(new_verified) OVER (ORDER BY day)
    ELSE NULL END AS value
  FROM daily
 ),
 points AS (
  SELECT CASE $2 WHEN 'WEEK' THEN date_trunc('week',day)::date WHEN 'MONTH' THEN date_trunc('month',day)::date WHEN 'YEAR' THEN date_trunc('year',day)::date ELSE day END AS bucket,
   CASE
    WHEN $1 IN ('averageTxnFee','txnsSuccessRate','averageBlockSize','averageBlockRewards','averageGasLimit','averageGasPrice') THEN avg(value)
    WHEN $1 IN ('gasUsedGrowth','txnsGrowth','accountsGrowth','contractsGrowth','verifiedContractsGrowth') THEN max(value)
    ELSE sum(value) END AS value
  FROM valued
  WHERE value IS NOT NULL
   AND ($3::date IS NULL OR day>=$3::date) AND ($4::date IS NULL OR day<=$4::date)
  GROUP BY 1
 )
SELECT coalesce(jsonb_agg(jsonb_build_object('date',bucket,'date_to',bucket,'value',trim(trailing '.' from trim(to_char(value,'FM999999999999999999999999999999999999990.999999'))),'is_approximate',bucket=(now() AT TIME ZONE 'UTC')::date) ORDER BY bucket),'[]'::jsonb)
FROM points;
