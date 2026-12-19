WITH days AS (
 SELECT day, blocks, transactions, gas_used FROM canonical_days WHERE blocks>0
  AND ($3::date IS NULL OR day>=$3::date) AND ($4::date IS NULL OR day<=$4::date)
),
 fees AS (
  SELECT (b.timestamp AT TIME ZONE 'UTC')::date AS day,
   coalesce(sum(r.gas_used*coalesce(r.effective_gas_price,t.gas_price)),0) fee,
   count(*) n
  FROM blocks b JOIN receipts r ON r.block_hash=b.hash
  JOIN canonical_transactions c USING(block_hash,tx_index) JOIN transactions t USING(tx_hash)
  WHERE b.canonical GROUP BY 1
 ),
 points AS (
  SELECT CASE $2 WHEN 'WEEK' THEN date_trunc('week',day)::date WHEN 'MONTH' THEN date_trunc('month',day)::date WHEN 'YEAR' THEN date_trunc('year',day)::date ELSE day END AS bucket,
   CASE $1
    WHEN 'newTxns' THEN sum(transactions)
    WHEN 'newBlocks' THEN sum(blocks)
    WHEN 'gasUsedGrowth' THEN sum(gas_used)
    WHEN 'txnsFee' THEN sum(coalesce(f.fee,0))
    WHEN 'averageTxnFee' THEN CASE WHEN sum(transactions)=0 THEN 0 ELSE sum(coalesce(f.fee,0))/sum(transactions) END
    ELSE 0 END AS value
  FROM days d LEFT JOIN fees f USING(day)
  GROUP BY 1
 )
SELECT coalesce(jsonb_agg(jsonb_build_object('date',bucket,'date_to',bucket,'value',trim(to_char(value,'FM999999999999999999999999999999999999990.999999')),'is_approximate',bucket=(now() AT TIME ZONE 'UTC')::date) ORDER BY bucket),'[]'::jsonb)
FROM points;
