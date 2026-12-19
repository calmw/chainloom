-- Explicit per-chain allowlist prevents arbitrary lookalike events being treated as user operations.
CREATE TABLE entry_points(address evm_address PRIMARY KEY,version text NOT NULL);
CREATE INDEX operation_logs ON logs(topic1,emitter) WHERE topic0=decode('49628fd1471006c1482da88028e9ce4dbb080b815c9b0344d39e5a8e6ec1419f','hex');

CREATE FUNCTION cl_unsigned(bytea) RETURNS numeric LANGUAGE plpgsql IMMUTABLE STRICT PARALLEL SAFE AS $$
DECLARE result numeric:=0;
BEGIN
 FOR i IN 0..length($1)-1 LOOP result:=result*256+get_byte($1,i); END LOOP;
 RETURN result;
END $$;
CREATE VIEW explorer_operations AS
SELECT l.topic1 op_hash,substring(l.topic2 FROM 13) sender,i.tx_hash,b.height,l.log_index,
 jsonb_build_object('address',cl_address(substring(l.topic2 FROM 13)),'sender',cl_address(substring(l.topic2 FROM 13)),
 'hash',cl_hex(l.topic1),'entry_point',cl_address(emitter),'entry_point_version',e.version,
 'nonce',cl_hex(substring(data,1,32)),'status',cl_unsigned(substring(data,33,32))=1,
 'fee',cl_unsigned(substring(data,65,32))::text,'gas_used',cl_unsigned(substring(data,97,32))::text,
 'paymaster',cl_address(nullif(substring(topic3 FROM 13),decode(repeat('00',20),'hex'))),
 'timestamp',b.timestamp,'transaction_hash',cl_hex(i.tx_hash),'block_hash',cl_hex(b.hash),'block_number',b.height::text) item
 FROM logs l JOIN entry_points e ON e.address=l.emitter
 JOIN canonical_transactions i USING(block_hash,tx_index) JOIN blocks b ON b.hash=l.block_hash AND b.canonical
 WHERE topic0=decode('49628fd1471006c1482da88028e9ce4dbb080b815c9b0344d39e5a8e6ec1419f','hex')
 AND length(data)=128 AND topic1 IS NOT NULL AND topic3 IS NOT NULL
 AND substring(topic2,1,12)=decode(repeat('00',12),'hex') AND substring(topic3,1,12)=decode(repeat('00',12),'hex')
 AND cl_unsigned(substring(data,33,32)) IN (0,1);

CREATE TABLE call_traces(
 block_hash bytea,tx_index int,root jsonb NOT NULL,PRIMARY KEY(block_hash,tx_index),
 FOREIGN KEY(block_hash,tx_index) REFERENCES tx_inclusions
);
-- Curated prices only. A quote must include the date and its source.
CREATE TABLE native_market_history(
 day date PRIMARY KEY, closing_price numeric(48,18) NOT NULL CHECK(closing_price>=0),
 market_cap numeric(48,8) CHECK(market_cap>=0), source text NOT NULL CHECK(length(source)>0)
);
