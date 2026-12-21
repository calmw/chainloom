-- Merged: 0011_supplements.sql 0012_accounts.sql 0013_protocols.sql 0014_rollups.sql

-- >>> 0011_supplements.sql
-- A node's pending payload is an expiring observation, not canonical history.
CREATE TABLE pending_payload (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 items jsonb NOT NULL CHECK(jsonb_typeof(items)='array'),
 observed_at timestamptz NOT NULL DEFAULT now()
);
CREATE VIEW explorer_pending AS
SELECT x AS item,x->>'hash' AS hash,observed_at FROM pending_payload
CROSS JOIN LATERAL jsonb_array_elements(items) AS j(x)
WHERE observed_at>now()-interval '30 seconds' AND NOT EXISTS(
 SELECT FROM canonical_transactions WHERE tx_hash=decode(substr(x->>'hash',3),'hex'));
CREATE TABLE uncle_headers (
 inclusion_hash bytea REFERENCES blocks, uncle_index int CHECK(uncle_index>=0),
 hash evm_hash NOT NULL, height bigint NOT NULL, item jsonb NOT NULL,
 PRIMARY KEY(inclusion_hash,uncle_index)
);
CREATE VIEW explorer_uncles AS SELECT u.* FROM uncle_headers u JOIN blocks b ON b.hash=u.inclusion_hash AND b.canonical;
CREATE TABLE nft_documents(
 contract evm_address REFERENCES token_registry, token_id uint256, block_hash bytea REFERENCES blocks,
 uri text NOT NULL, metadata jsonb, PRIMARY KEY(contract,token_id,block_hash)
);
CREATE VIEW current_nft_documents AS
 SELECT DISTINCT ON (contract,token_id) d.*,b.height FROM nft_documents d JOIN blocks b ON b.hash=d.block_hash
 WHERE canonical ORDER BY contract,token_id,height DESC;
CREATE VIEW explorer_instances AS
WITH ids AS (
 SELECT contract,token_id,owner,true AS is_unique FROM token_instances
 UNION ALL
 SELECT DISTINCT contract,token_id,NULL::bytea,false FROM token_transfers t JOIN blocks b ON b.hash=t.block_hash
 WHERE canonical AND standard='ERC-1155'
)
SELECT ids.*,jsonb_build_object('id',token_id::text,'owner',cl_address(owner),'token',t.item,
 'metadata',d.metadata,'token_uri',d.uri,'is_unique',is_unique,'image_url',
 CASE WHEN d.metadata->>'image' ~ '^https?://' THEN d.metadata->>'image' END) item
FROM ids JOIN explorer_tokens t USING(contract) LEFT JOIN current_nft_documents d USING(contract,token_id);

-- >>> 0012_accounts.sql
ALTER FUNCTION cl_address(bytea) SET search_path=pg_catalog,public,pg_temp;
-- Private data is reachable only through a credential-scoped function.
CREATE SCHEMA cl_private;
REVOKE ALL ON SCHEMA cl_private FROM PUBLIC;
CREATE TABLE cl_private.users (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,name text NOT NULL UNIQUE,
 credential bytea NOT NULL UNIQUE,active boolean NOT NULL DEFAULT true
);
CREATE TABLE cl_private.entries (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,owner_id bigint REFERENCES cl_private.users ON DELETE CASCADE,
 kind text NOT NULL CHECK(kind IN ('watchlist','tags/address','tags/transaction','api_keys')),
 name text NOT NULL CHECK(length(name) BETWEEN 1 AND 100),target text NOT NULL,
 credential bytea UNIQUE, UNIQUE(owner_id,kind,target)
);
CREATE FUNCTION cl_private.issue_account(display_name text) RETURNS text
LANGUAGE plpgsql SET search_path=pg_catalog,cl_private AS $$
DECLARE secret text:=gen_random_uuid()::text||gen_random_uuid()::text;
BEGIN
 INSERT INTO users(name,credential) VALUES(display_name,sha256(convert_to(secret,'UTF8')));
 RETURN secret;
END $$;
REVOKE EXECUTE ON FUNCTION cl_private.issue_account(text) FROM PUBLIC;

CREATE FUNCTION cl_account(auth bytea, resource text, verb text, entry_id bigint, body jsonb)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,cl_private,pg_temp AS $$
DECLARE uid bigint; result jsonb; secret text; dest text; label text:=trim(body->>'name'); master_key boolean;
BEGIN
 SELECT id INTO uid FROM users WHERE credential=auth AND active;
 master_key:=uid IS NOT NULL;
 IF NOT master_key THEN
  SELECT u.id INTO uid FROM entries e JOIN users u ON e.owner_id=u.id
    WHERE u.active AND e.kind='api_keys' AND e.credential=auth;
  IF uid IS NULL OR resource='api_keys' OR verb<>'GET' THEN RETURN NULL; END IF;
 END IF;
 IF resource='info' AND verb='GET' THEN
  SELECT jsonb_build_object('name',name,'nickname',name,'avatar',null,'address_hash',null,'email',null)
   INTO result FROM users WHERE id=uid;
  RETURN result;
 END IF;
 IF resource='transactions' AND verb='GET' THEN
  SELECT coalesce(jsonb_agg(item ORDER BY height DESC,tx_index DESC),'[]') INTO result FROM (
   SELECT t.item,t.height,t.tx_index FROM public.explorer_txs t WHERE EXISTS(
    SELECT FROM entries e WHERE owner_id=uid AND kind='watchlist' AND
      (decode(substr(e.target,3),'hex')=t.from_address OR decode(substr(e.target,3),'hex')=t.to_address))
    ORDER BY t.height DESC,t.tx_index DESC LIMIT 50) txs;
  RETURN jsonb_build_object('items',result,'next_page_params',null);
 END IF;
 IF resource NOT IN ('watchlist','tags/address','tags/transaction','api_keys') THEN RETURN NULL; END IF;
 IF verb='GET' THEN
  SELECT coalesce(jsonb_agg(jsonb_build_object('id',id,'name',name)||
   CASE kind WHEN 'api_keys' THEN jsonb_build_object('api_key',target)
   WHEN 'tags/transaction' THEN jsonb_build_object('transaction_hash',target)
   ELSE jsonb_build_object('address_hash',target,'address',public.cl_address(decode(substr(target,3),'hex'))) END ORDER BY id DESC),'[]')
   INTO result FROM entries WHERE owner_id=uid AND kind=resource;
  IF resource='api_keys' THEN RETURN result; END IF;
  RETURN jsonb_build_object('items',result,'next_page_params',null);
 ELSIF verb='DELETE' THEN
  DELETE FROM entries WHERE id=entry_id AND owner_id=uid AND kind=resource;
  RETURN jsonb_build_object('deleted',FOUND);
 END IF;
 IF label IS NULL OR length(label) NOT BETWEEN 1 AND 100 THEN RETURN '{"invalid":true}'; END IF;
 IF verb='PUT' THEN
  UPDATE entries SET name=label WHERE id=entry_id AND owner_id=uid AND kind=resource;
  RETURN jsonb_build_object('updated',FOUND);
 END IF;
 IF verb<>'POST' THEN RETURN NULL; END IF;
 PERFORM FROM users WHERE id=uid FOR UPDATE;
 IF (SELECT count(*) FROM entries WHERE owner_id=uid AND kind=resource)>=100 THEN RETURN '{"invalid":true}'; END IF;
 IF resource='api_keys' THEN
  secret:=gen_random_uuid()::text||gen_random_uuid()::text;
  dest:=left(secret,8)||'...';
 ELSIF resource='tags/transaction' THEN
  dest:=lower(body->>'transaction_hash');
  IF dest IS NULL OR dest !~ '^0x[0-9a-f]{64}$' THEN RETURN '{"invalid":true}'; END IF;
 ELSE
  dest:=lower(body->>'address_hash');
  IF dest IS NULL OR dest !~ '^0x[0-9a-f]{40}$' THEN RETURN '{"invalid":true}'; END IF;
 END IF;
 INSERT INTO entries(owner_id,kind,name,target,credential) VALUES(uid,resource,label,dest,sha256(convert_to(secret,'UTF8')))
 ON CONFLICT DO NOTHING RETURNING id INTO entry_id;
 IF entry_id IS NULL THEN RETURN '{"invalid":true}'; END IF;
 RETURN jsonb_strip_nulls(jsonb_build_object('id',entry_id,'name',label,'api_key',secret));
END $$;
REVOKE EXECUTE ON FUNCTION cl_account(bytea,text,text,bigint,jsonb) FROM PUBLIC;

-- >>> 0013_protocols.sql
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

-- >>> 0014_rollups.sql
-- The migrator wraps this file in one transaction. Pause writers during the initial scan.
LOCK TABLE blocks,addresses,jobs IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE canonical_days (
 day date PRIMARY KEY, blocks bigint NOT NULL, transactions bigint NOT NULL, gas_used numeric NOT NULL
) WITH (fillfactor=75);
INSERT INTO canonical_days
 SELECT coalesce((timestamp AT TIME ZONE 'UTC')::date,'-infinity'),count(*),coalesce(sum(tx_count),0),coalesce(sum(gas_used),0)
 FROM blocks WHERE canonical GROUP BY 1;
CREATE FUNCTION maintain_days() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF TG_OP <> 'INSERT' AND OLD.canonical THEN
  UPDATE canonical_days SET blocks=blocks-1,transactions=transactions-coalesce(OLD.tx_count,0),
   gas_used=gas_used-coalesce(OLD.gas_used,0)
  WHERE day=coalesce((OLD.timestamp AT TIME ZONE 'UTC')::date,'-infinity');
 END IF;
 IF TG_OP <> 'DELETE' AND NEW.canonical THEN
  INSERT INTO canonical_days VALUES(coalesce((NEW.timestamp AT TIME ZONE 'UTC')::date,'-infinity'),1,
    coalesce(NEW.tx_count,0),coalesce(NEW.gas_used,0))
  ON CONFLICT(day) DO UPDATE SET blocks=canonical_days.blocks+1,
   transactions=canonical_days.transactions+excluded.transactions, gas_used=canonical_days.gas_used+excluded.gas_used;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER canonical_day_changes AFTER INSERT OR DELETE OR UPDATE OF canonical,tx_count,gas_used,timestamp
 ON blocks FOR EACH ROW EXECUTE FUNCTION maintain_days();

-- Signed deltas are striped by writer, so unrelated workers need not all lock the same counter.
CREATE TABLE explorer_counts(
 kind text, stripe integer, total bigint NOT NULL, finished bigint NOT NULL, PRIMARY KEY(kind,stripe)
) WITH (fillfactor=70);
INSERT INTO explorer_counts SELECT 'address',-1,count(*),0 FROM addresses
 UNION ALL SELECT 'trace',-1,count(*),count(*) FILTER(WHERE state='done') FROM jobs WHERE kind='trace' AND state<>'cancelled';
CREATE FUNCTION maintain_counts() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE delta bigint:=0; completed bigint:=0;
BEGIN
 IF TG_ARGV[0]='address' THEN
  SELECT count(*) INTO delta FROM changed;
  IF TG_OP='DELETE' THEN delta:=-delta; END IF;
 ELSE
  IF TG_OP<>'INSERT' AND OLD.kind='trace' AND OLD.state<>'cancelled' THEN
    delta:=-1; completed:=-(OLD.state='done')::int;
  END IF;
  IF TG_OP<>'DELETE' AND NEW.kind='trace' AND NEW.state<>'cancelled' THEN
    delta:=delta+1; completed:=completed+(NEW.state='done')::int;
  END IF;
 END IF;
 IF delta<>0 OR completed<>0 THEN
  INSERT INTO explorer_counts VALUES(TG_ARGV[0],pg_backend_pid()%1024,delta,completed)
   ON CONFLICT(kind,stripe) DO UPDATE SET total=explorer_counts.total+excluded.total,
    finished=explorer_counts.finished+excluded.finished;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER address_count_insert AFTER INSERT ON addresses REFERENCING NEW TABLE AS changed
 FOR EACH STATEMENT EXECUTE FUNCTION maintain_counts('address');
CREATE TRIGGER address_count_delete AFTER DELETE ON addresses REFERENCING OLD TABLE AS changed
 FOR EACH STATEMENT EXECUTE FUNCTION maintain_counts('address');
CREATE TRIGGER trace_count_insert AFTER INSERT ON jobs FOR EACH ROW WHEN(NEW.kind='trace') EXECUTE FUNCTION maintain_counts('trace');
CREATE TRIGGER trace_count_delete AFTER DELETE ON jobs FOR EACH ROW WHEN(OLD.kind='trace') EXECUTE FUNCTION maintain_counts('trace');
CREATE TRIGGER trace_count_update AFTER UPDATE OF state,kind ON jobs FOR EACH ROW
 WHEN(OLD.kind='trace' OR NEW.kind='trace') EXECUTE FUNCTION maintain_counts('trace');
REVOKE EXECUTE ON FUNCTION maintain_days(),maintain_counts() FROM PUBLIC;
CREATE INDEX nonempty_canonical_height ON blocks(height DESC) INCLUDE(hash) WHERE canonical AND tx_count>0;
CREATE INDEX contract_creation_lookup ON receipts(contract_address,block_hash) WHERE contract_address IS NOT NULL;
CREATE INDEX active_trace_block ON jobs(block_hash) WHERE kind='trace' AND state<>'cancelled';
