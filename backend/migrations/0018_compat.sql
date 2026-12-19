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
