-- Merged: 0015_external.sql 0016_batch_days.sql 0017_query_keys.sql 0018_compat.sql

-- >>> 0015_external.sql
CREATE TABLE nft_images(
 contract evm_address,token_id uint256, block_hash bytea,
 mime text NOT NULL CHECK(mime IN ('image/png','image/jpeg')),
 content bytea NOT NULL CHECK(octet_length(content)<=1048576),
 PRIMARY KEY(contract,token_id,block_hash),
 FOREIGN KEY(contract,token_id,block_hash) REFERENCES nft_documents ON DELETE CASCADE
);
ALTER TABLE native_market_history ADD COLUMN observed_at timestamptz;
CREATE FUNCTION record_quote(ts bigint,price float8,cap float8) RETURNS void LANGUAGE plpgsql SECURITY DEFINER
 SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE observed timestamptz:=to_timestamp(ts);
BEGIN
 IF observed NOT BETWEEN now()-interval '15 minutes' AND now()+interval '30 seconds' OR price<=0 THEN
  RAISE EXCEPTION 'invalid quote';
 END IF;
 INSERT INTO native_market_history VALUES((observed AT TIME ZONE 'UTC')::date,price,cap,'worker',observed)
 ON CONFLICT(day) DO UPDATE SET closing_price=excluded.closing_price,market_cap=excluded.market_cap,observed_at=excluded.observed_at
 WHERE native_market_history.source='worker' AND native_market_history.observed_at<excluded.observed_at;
END$$;
REVOKE ALL ON FUNCTION record_quote(bigint,float8,float8) FROM PUBLIC;
CREATE OR REPLACE VIEW explorer_instances AS
WITH ids AS (
 SELECT contract,token_id,owner,true AS is_unique FROM token_instances
 UNION ALL
 SELECT DISTINCT contract,token_id,NULL::bytea,false FROM token_transfers t JOIN blocks b ON b.hash=t.block_hash
 WHERE canonical AND standard='ERC-1155'
)
SELECT ids.*,jsonb_build_object('id',token_id::text,'owner',cl_address(owner),'token',t.item,
 'metadata',d.metadata,'token_uri',d.uri,'is_unique',is_unique,'image_url',
 CASE WHEN EXISTS(SELECT FROM nft_images m WHERE m.contract=d.contract AND m.token_id=d.token_id AND m.block_hash=d.block_hash) THEN '/api/v2/tokens/0x'||encode(ids.contract,'hex')||'/instances/'||ids.token_id::text||'/image' WHEN d.metadata->>'image' ~ '^https?://' THEN d.metadata->>'image' END) item
FROM ids JOIN explorer_tokens t USING(contract) LEFT JOIN current_nft_documents d USING(contract,token_id);

-- >>> 0016_batch_days.sql
-- Keep row-level compensation for reorgs. Bulk inserts touch each day once.
CREATE FUNCTION add_inserted_days() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 INSERT INTO canonical_days
 SELECT coalesce((timestamp AT TIME ZONE 'UTC')::date,'-infinity'),count(*),
        coalesce(sum(tx_count),0),coalesce(sum(gas_used),0)
 FROM inserted_blocks WHERE canonical GROUP BY 1 ORDER BY 1
 ON CONFLICT(day) DO UPDATE SET blocks=canonical_days.blocks+excluded.blocks,
 transactions=canonical_days.transactions+excluded.transactions,
 gas_used=canonical_days.gas_used+excluded.gas_used;
 RETURN NULL;
END$$;
DROP TRIGGER canonical_day_changes ON blocks;
CREATE TRIGGER canonical_day_changes AFTER DELETE OR UPDATE OF canonical,tx_count,gas_used,timestamp
 ON blocks FOR EACH ROW EXECUTE FUNCTION maintain_days();
CREATE TRIGGER canonical_day_insert AFTER INSERT ON blocks REFERENCING NEW TABLE AS inserted_blocks
 FOR EACH STATEMENT EXECUTE FUNCTION add_inserted_days();

-- >>> 0017_query_keys.sql
-- Stamp source height so list queries can seek by chain position instead of OFFSET.
ALTER TABLE logs ADD COLUMN height bigint;
ALTER TABLE token_transfers ADD COLUMN height bigint;
ALTER TABLE internal_transactions ADD COLUMN height bigint;
UPDATE logs l SET height=b.height FROM blocks b WHERE b.hash=l.block_hash;
UPDATE token_transfers t SET height=b.height FROM blocks b WHERE b.hash=t.block_hash;
UPDATE internal_transactions i SET height=b.height FROM blocks b WHERE b.hash=i.block_hash;
ALTER TABLE logs ALTER COLUMN height SET NOT NULL;
ALTER TABLE token_transfers ALTER COLUMN height SET NOT NULL;
ALTER TABLE internal_transactions ALTER COLUMN height SET NOT NULL;
CREATE FUNCTION stamp_row_height() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.height IS NULL THEN
  SELECT height INTO NEW.height FROM blocks WHERE hash=NEW.block_hash;
 END IF;
 IF NEW.height IS NULL THEN
  RAISE EXCEPTION 'missing block height for %', NEW.block_hash;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER logs_height BEFORE INSERT ON logs FOR EACH ROW EXECUTE FUNCTION stamp_row_height();
CREATE TRIGGER transfers_height BEFORE INSERT ON token_transfers FOR EACH ROW EXECUTE FUNCTION stamp_row_height();
CREATE TRIGGER internals_height BEFORE INSERT ON internal_transactions FOR EACH ROW EXECUTE FUNCTION stamp_row_height();
CREATE INDEX logs_emitter_pos ON logs(emitter,height DESC,tx_index DESC,log_index DESC);
CREATE INDEX logs_chain_pos ON logs(height DESC,tx_index DESC,log_index DESC);
CREATE INDEX transfers_chain_pos ON token_transfers(height DESC,tx_index DESC,log_index DESC,batch_index DESC);
CREATE INDEX transfers_sender_pos ON token_transfers(sender,height DESC,tx_index DESC,log_index DESC,batch_index DESC);
CREATE INDEX transfers_recipient_pos ON token_transfers(recipient,height DESC,tx_index DESC,log_index DESC,batch_index DESC);
CREATE INDEX transfers_contract_pos ON token_transfers(contract,height DESC,tx_index DESC,log_index DESC,batch_index DESC);
CREATE INDEX internals_chain_pos ON internal_transactions(height DESC,tx_index DESC,trace_index DESC);
CREATE INDEX internals_from_pos ON internal_transactions(from_address,height DESC,tx_index DESC,trace_index DESC);
CREATE INDEX internals_to_pos ON internal_transactions(to_address,height DESC,tx_index DESC,trace_index DESC);
CREATE INDEX withdrawals_chain_pos ON withdrawals(block_hash,withdrawal_index DESC);
CREATE INDEX balances_contract_rank ON balance_snapshots(contract,token_id,value DESC,address);
DROP VIEW explorer_logs;
CREATE VIEW explorer_logs AS
SELECT l.block_hash,l.tx_index,l.log_index,l.emitter,l.topic0,l.topic1,l.topic2,l.topic3,l.data,i.tx_hash,b.height,
 jsonb_build_object('address',cl_address(emitter),'block_number',b.height,
 'block_hash',cl_hex(b.hash),'transaction_hash',cl_hex(i.tx_hash),'transaction_index',l.tx_index,'index',log_index,'data',cl_hex(data),
 'topics',ARRAY[cl_hex(topic0),cl_hex(topic1),cl_hex(topic2),cl_hex(topic3)],'decoded',null) item
FROM logs l JOIN blocks b ON b.hash=l.block_hash AND b.canonical JOIN canonical_transactions i USING(block_hash,tx_index);
DROP VIEW explorer_transfers;
CREATE VIEW explorer_transfers AS
SELECT x.block_hash,x.tx_index,x.log_index,x.batch_index,x.contract,x.sender,x.recipient,x.token_id,x.amount,x.standard,
 b.height,b.timestamp,i.tx_hash,jsonb_build_object(
 'block_hash',cl_hex(b.hash),'block_number',b.height,'timestamp',b.timestamp,'transaction_hash',cl_hex(i.tx_hash),
 'log_index',x.log_index,'batch_index',x.batch_index,'transaction_index',x.tx_index,'from',cl_address(sender),'to',cl_address(recipient),'token',t.item,
 'type',CASE WHEN sender=decode(repeat('00',20),'hex') THEN 'token_minting'
 WHEN recipient=decode(repeat('00',20),'hex') THEN 'token_burning' ELSE 'token_transfer' END,
 'total',jsonb_build_object('value',amount::text,'token_id',token_id::text,'decimals',t.item->'decimals'),
 'method',null) item
FROM token_transfers x JOIN blocks b ON b.hash=x.block_hash AND b.canonical
JOIN canonical_transactions i USING(block_hash,tx_index) JOIN explorer_tokens t USING(contract);
REVOKE EXECUTE ON FUNCTION stamp_row_height() FROM PUBLIC;

-- >>> 0018_compat.sql
-- Compatibility extras: NFT refetch, local account login, custom ABI storage.
ALTER TABLE cl_private.users ADD COLUMN IF NOT EXISTS address text UNIQUE
 CHECK (address IS NULL OR address ~ '^0x[0-9a-f]{40}$');
ALTER TABLE cl_private.users ADD COLUMN IF NOT EXISTS email text UNIQUE
 CHECK (email IS NULL OR length(email) BETWEEN 3 AND 254);
ALTER TABLE cl_private.entries DROP CONSTRAINT IF EXISTS entries_kind_check;
ALTER TABLE cl_private.entries ADD CONSTRAINT entries_kind_check
 CHECK (kind IN ('watchlist','tags/address','tags/transaction','api_keys','custom_abis'));
ALTER TABLE cl_private.entries ADD COLUMN IF NOT EXISTS payload jsonb;

CREATE TABLE cl_private.siwe_nonces (
 nonce text PRIMARY KEY CHECK (length(nonce) BETWEEN 8 AND 64),
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE cl_private.otp_codes (
 email text PRIMARY KEY CHECK (length(email) BETWEEN 3 AND 254),
 code_hash bytea NOT NULL,
 expires_at timestamptz NOT NULL,
 attempts integer NOT NULL DEFAULT 0
);

CREATE FUNCTION cl_refetch_nft(contract bytea, token_id numeric)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE n integer;
BEGIN
 IF octet_length(contract)<>20 THEN RETURN false; END IF;
 UPDATE jobs SET state='queued',retry_at=now(),attempts=0,lease_token=NULL,lease_until=NULL,last_error=NULL
 WHERE kind='nft_uri' AND state IN ('done','dead','cancelled','queued')
  AND substring(object_key FROM 1 FOR 20)=contract
  AND (token_id IS NULL OR convert_from(substring(object_key FROM 22),'UTF8')=token_id::text);
 GET DIAGNOSTICS n = ROW_COUNT;
 IF n=0 THEN
  INSERT INTO jobs(kind,block_hash,object_key,epoch)
  SELECT 'nft_uri',i.block_hash,
   contract||CASE WHEN t.standard='ERC-1155' THEN decode('01','hex') ELSE decode('00','hex') END||convert_to(i.token_id::text,'UTF8'),
   (SELECT epoch FROM chain_state)
  FROM explorer_instances i JOIN explorer_tokens t USING(contract)
  WHERE i.contract=cl_refetch_nft.contract AND (token_id IS NULL OR i.token_id=token_id)
  ON CONFLICT (kind,block_hash,object_key,handler_version) DO UPDATE
   SET state='queued',retry_at=now(),attempts=0,lease_token=NULL,lease_until=NULL;
  GET DIAGNOSTICS n = ROW_COUNT;
 END IF;
 RETURN n>0;
END $$;
REVOKE EXECUTE ON FUNCTION cl_refetch_nft(bytea,numeric) FROM PUBLIC;

CREATE FUNCTION cl_private.issue_wallet(wallet text) RETURNS text
LANGUAGE plpgsql SET search_path=pg_catalog,cl_private AS $$
DECLARE secret text:=gen_random_uuid()::text||gen_random_uuid()::text; uid bigint;
BEGIN
 wallet:=lower(wallet);
 IF wallet !~ '^0x[0-9a-f]{40}$' THEN RAISE EXCEPTION 'invalid wallet'; END IF;
 SELECT id INTO uid FROM users WHERE address=wallet;
 IF uid IS NULL THEN
  INSERT INTO users(name,credential,address) VALUES('wallet-'||substr(wallet,3),sha256(convert_to(secret,'UTF8')),wallet);
 ELSE
  UPDATE users SET credential=sha256(convert_to(secret,'UTF8')),active=true WHERE id=uid;
 END IF;
 RETURN secret;
END $$;
REVOKE EXECUTE ON FUNCTION cl_private.issue_wallet(text) FROM PUBLIC;

CREATE FUNCTION cl_login(kind text, secret text, payload jsonb) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,cl_private,public,pg_temp AS $$
DECLARE v_nonce text; v_email text; v_code text; stored bytea; v_token text; v_addr text;
BEGIN
 IF kind='siwe_message' THEN
  v_nonce:=replace(gen_random_uuid()::text,'-','');
  INSERT INTO siwe_nonces(nonce) VALUES(v_nonce);
  DELETE FROM siwe_nonces WHERE created_at<now()-interval '10 minutes';
  RETURN jsonb_build_object('nonce',v_nonce,'message',
   'localhost wants you to sign in with your Ethereum account:'||E'\n'||coalesce(payload->>'address','')||E'\n\n'||
   'Sign in to Chainloom.'||E'\n\nURI: http://localhost:3000\nVersion: 1\nChain ID: '||
   coalesce((SELECT chain_id::text FROM chain_state),'1')||E'\nNonce: '||v_nonce||E'\nIssued At: '||to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"'));
 END IF;
 IF kind='consume_nonce' THEN
  DELETE FROM siwe_nonces WHERE nonce=secret AND created_at>now()-interval '10 minutes' RETURNING nonce INTO v_nonce;
  RETURN jsonb_build_object('ok',v_nonce IS NOT NULL);
 END IF;
 IF kind='wallet' THEN
  v_token:=cl_private.issue_wallet(secret);
  RETURN jsonb_build_object('token',v_token,'address_hash',lower(secret));
 END IF;
 IF kind='send_otp' THEN
  v_email:=lower(trim(secret));
  IF v_email !~ '^[^@]+@[^@]+\.[^@]+$' THEN RETURN '{"invalid":true}'; END IF;
  v_code:=lpad((floor(random()*1000000))::int::text,6,'0');
  INSERT INTO otp_codes(email,code_hash,expires_at) VALUES(v_email,sha256(convert_to(v_code,'UTF8')),now()+interval '10 minutes')
  ON CONFLICT ON CONSTRAINT otp_codes_pkey DO UPDATE SET code_hash=excluded.code_hash,expires_at=excluded.expires_at,attempts=0;
  RETURN jsonb_build_object('ok',true,'dev_code',CASE WHEN payload->>'dev'='true' THEN v_code END);
 END IF;
 IF kind='confirm_otp' THEN
  v_email:=lower(trim(secret));
  SELECT code_hash INTO stored FROM otp_codes WHERE otp_codes.email=v_email AND expires_at>now() AND attempts<5;
  UPDATE otp_codes SET attempts=attempts+1 WHERE otp_codes.email=v_email;
  IF stored IS NULL OR stored<>sha256(convert_to(payload->>'code','UTF8')) THEN RETURN '{"invalid":true}'; END IF;
  DELETE FROM otp_codes WHERE otp_codes.email=v_email;
  SELECT address INTO v_addr FROM users WHERE users.email=v_email;
  v_token:=gen_random_uuid()::text||gen_random_uuid()::text;
  INSERT INTO users(name,credential,email) VALUES(split_part(v_email,'@',1)||'-'||substr(md5(v_email),1,6),sha256(convert_to(v_token,'UTF8')),v_email)
  ON CONFLICT ON CONSTRAINT users_email_key DO UPDATE SET credential=sha256(convert_to(v_token,'UTF8')),active=true;
  RETURN jsonb_build_object('token',v_token,'email',v_email,'address_hash',v_addr);
 END IF;
 RETURN NULL;
END $$;
REVOKE EXECUTE ON FUNCTION cl_login(text,text,jsonb) FROM PUBLIC;

CREATE OR REPLACE FUNCTION cl_account(auth bytea, resource text, verb text, entry_id bigint, body jsonb)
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
  SELECT jsonb_build_object('name',name,'nickname',name,'avatar',null,'address_hash',address,'email',email)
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
 IF resource NOT IN ('watchlist','tags/address','tags/transaction','api_keys','custom_abis') THEN RETURN NULL; END IF;
 IF verb='GET' THEN
  SELECT coalesce(jsonb_agg(jsonb_build_object('id',id,'name',name)||
   CASE kind WHEN 'api_keys' THEN jsonb_build_object('api_key',target)
   WHEN 'tags/transaction' THEN jsonb_build_object('transaction_hash',target)
   WHEN 'custom_abis' THEN jsonb_build_object('address_hash',target,'abi',payload)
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
  UPDATE entries SET name=label,payload=CASE WHEN resource='custom_abis' THEN coalesce(body->'abi',payload) ELSE payload END
   WHERE id=entry_id AND owner_id=uid AND kind=resource;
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
 ELSIF resource='custom_abis' THEN
  dest:=lower(body->>'address_hash');
  IF dest IS NULL OR dest !~ '^0x[0-9a-f]{40}$' OR jsonb_typeof(body->'abi') NOT IN ('array','object') THEN RETURN '{"invalid":true}'; END IF;
 ELSE
  dest:=lower(body->>'address_hash');
  IF dest IS NULL OR dest !~ '^0x[0-9a-f]{40}$' THEN RETURN '{"invalid":true}'; END IF;
 END IF;
 INSERT INTO entries(owner_id,kind,name,target,credential,payload) VALUES(uid,resource,label,dest,sha256(convert_to(secret,'UTF8')),body->'abi')
 ON CONFLICT DO NOTHING RETURNING id INTO entry_id;
 IF entry_id IS NULL THEN RETURN '{"invalid":true}'; END IF;
 RETURN jsonb_strip_nulls(jsonb_build_object('id',entry_id,'name',label,'api_key',secret,'address_hash',CASE WHEN resource='custom_abis' THEN dest END,'abi',CASE WHEN resource='custom_abis' THEN body->'abi' END));
END $$;
