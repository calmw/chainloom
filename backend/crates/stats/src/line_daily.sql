WITH days AS (
 SELECT day FROM canonical_days WHERE blocks > 0
),
daily AS (
 SELECT d.day,
  coalesce(cd.transactions, 0) AS transactions,
  coalesce(cd.blocks, 0) AS blocks,
  coalesce(cd.gas_used, 0) AS gas_used,
  coalesce(s.fee, 0) AS fee,
  CASE WHEN coalesce(s.tx_n, 0) = 0 THEN 0 ELSE s.tx_ok::numeric / s.tx_n END AS success_rate,
  CASE WHEN coalesce(s.tx_n, 0) = 0 THEN 0 ELSE s.gas_price_sum / s.tx_n / 1e9 END AS gas_price,
  CASE WHEN coalesce(s.block_stat_n, 0) = 0 THEN 0 ELSE s.block_size_sum::numeric / s.block_stat_n END AS block_size,
  CASE WHEN coalesce(s.block_stat_n, 0) = 0 THEN 0 ELSE s.gas_limit_sum / s.block_stat_n END AS gas_limit,
  CASE WHEN coalesce(s.block_stat_n, 0) = 0 THEN 0 ELSE s.block_reward_sum / s.block_stat_n END AS reward,
  coalesce(s.new_accounts, 0) AS new_accounts,
  coalesce(s.active_accounts, 0) AS active_accounts,
  coalesce(s.native_transfers, 0) AS native_transfers,
  coalesce(s.new_contracts, 0) AS new_contracts,
  coalesce(s.new_verified, 0) AS new_verified
 FROM days d
 JOIN canonical_days cd USING (day)
 LEFT JOIN stats_daily s USING (day)
),
valued AS (
 SELECT day,
  CASE $1
   WHEN 'newTxns' THEN transactions::numeric
   WHEN 'newBlocks' THEN blocks::numeric
   WHEN 'gasUsedGrowth' THEN sum(gas_used) OVER (ORDER BY day)
   WHEN 'txnsFee' THEN fee
   WHEN 'averageTxnFee' THEN CASE WHEN transactions = 0 THEN 0 ELSE fee / transactions END
   WHEN 'txnsGrowth' THEN sum(transactions) OVER (ORDER BY day)
   WHEN 'txnsSuccessRate' THEN success_rate
   WHEN 'accountsGrowth' THEN sum(new_accounts) OVER (ORDER BY day)
   WHEN 'newAccounts' THEN new_accounts::numeric
   WHEN 'activeAccounts' THEN active_accounts::numeric
   WHEN 'averageBlockSize' THEN block_size
   WHEN 'averageBlockRewards' THEN reward
   WHEN 'newNativeCoinTransfers' THEN native_transfers::numeric
   WHEN 'averageGasLimit' THEN gas_limit
   WHEN 'averageGasPrice' THEN gas_price
   WHEN 'newContracts' THEN new_contracts::numeric
   WHEN 'contractsGrowth' THEN sum(new_contracts) OVER (ORDER BY day)
   WHEN 'newVerifiedContracts' THEN new_verified::numeric
   WHEN 'verifiedContractsGrowth' THEN sum(new_verified) OVER (ORDER BY day)
   ELSE NULL END AS value
 FROM daily
),
points AS (
 SELECT CASE $2
   WHEN 'WEEK' THEN date_trunc('week', day)::date
   WHEN 'MONTH' THEN date_trunc('month', day)::date
   WHEN 'YEAR' THEN date_trunc('year', day)::date
   ELSE day END AS bucket,
  CASE
   WHEN $1 IN ('averageTxnFee', 'txnsSuccessRate', 'averageBlockSize', 'averageBlockRewards', 'averageGasLimit', 'averageGasPrice') THEN avg(value)
   WHEN $1 IN ('gasUsedGrowth', 'txnsGrowth', 'accountsGrowth', 'contractsGrowth', 'verifiedContractsGrowth') THEN max(value)
   ELSE sum(value) END AS value
 FROM valued
 WHERE value IS NOT NULL
  AND ($3::date IS NULL OR day >= $3::date)
  AND ($4::date IS NULL OR day <= $4::date)
 GROUP BY 1
)
SELECT coalesce(
 jsonb_agg(
  jsonb_build_object(
   'date', bucket,
   'date_to', bucket,
   'value', trim(trailing '.' from trim(to_char(value, 'FM999999999999999999999999999999999999990.999999'))),
   'is_approximate', bucket = (now() AT TIME ZONE 'UTC')::date
  ) ORDER BY bucket
 ),
 '[]'::jsonb
)
FROM points;