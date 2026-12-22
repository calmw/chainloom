-- OTP 明文只交给 API 发信或开发回显，不写入账户表。
CREATE OR REPLACE FUNCTION cl_login(kind text, secret text, payload jsonb) RETURNS jsonb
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
  RETURN jsonb_build_object('ok',true,'otp_code',v_code,'dev_code',CASE WHEN payload->>'dev'='true' THEN v_code END);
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
