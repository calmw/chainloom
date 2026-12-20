-- Link an email or wallet address onto an existing local account.
CREATE FUNCTION cl_link(auth bytea, kind text, payload jsonb) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,cl_private,public,pg_temp AS $$
DECLARE uid bigint; v_email text; stored bytea; v_addr text; taken bigint;
BEGIN
 SELECT id INTO uid FROM users WHERE credential=auth AND active;
 IF uid IS NULL THEN RETURN NULL; END IF;
 IF kind='email' THEN
  IF EXISTS(SELECT FROM users WHERE id=uid AND email IS NOT NULL) THEN
   RETURN '{"invalid":true,"reason":"email already linked"}';
  END IF;
  v_email:=lower(trim(payload->>'email'));
  IF v_email !~ '^[^@]+@[^@]+\.[^@]+$' THEN RETURN '{"invalid":true}'; END IF;
  SELECT code_hash INTO stored FROM otp_codes WHERE otp_codes.email=v_email AND expires_at>now() AND attempts<5;
  UPDATE otp_codes SET attempts=attempts+1 WHERE otp_codes.email=v_email;
  IF stored IS NULL OR stored<>sha256(convert_to(payload->>'otp','UTF8')) THEN RETURN '{"invalid":true}'; END IF;
  SELECT id INTO taken FROM users WHERE users.email=v_email AND id<>uid;
  IF taken IS NOT NULL THEN RETURN '{"invalid":true,"reason":"email already used"}'; END IF;
  DELETE FROM otp_codes WHERE otp_codes.email=v_email;
  UPDATE users SET email=v_email WHERE id=uid;
 ELSIF kind='address' THEN
  v_addr:=lower(trim(payload->>'address'));
  IF v_addr !~ '^0x[0-9a-f]{40}$' THEN RETURN '{"invalid":true}'; END IF;
  IF EXISTS(SELECT FROM users WHERE id=uid AND address IS NOT NULL AND address<>v_addr) THEN
   RETURN '{"invalid":true,"reason":"address already linked"}';
  END IF;
  SELECT id INTO taken FROM users WHERE users.address=v_addr AND id<>uid;
  IF taken IS NOT NULL THEN RETURN '{"invalid":true,"reason":"address already used"}'; END IF;
  UPDATE users SET address=v_addr WHERE id=uid;
 ELSE
  RETURN '{"invalid":true}';
 END IF;
 SELECT jsonb_build_object('name',name,'nickname',name,'avatar',null,'address_hash',address,'email',email)
  INTO payload FROM users WHERE id=uid;
 RETURN payload;
END $$;
REVOKE EXECUTE ON FUNCTION cl_link(bytea,text,jsonb) FROM PUBLIC;

CREATE VIEW beacon_deposit_logs AS
SELECT l.block_hash, b.height, l.log_index, l.data, t.from_address, i.tx_hash, b.timestamp
FROM logs l
JOIN blocks b ON b.hash=l.block_hash AND b.canonical
JOIN canonical_transactions i ON i.block_hash=l.block_hash AND i.tx_index=l.tx_index
JOIN transactions t ON t.tx_hash=i.tx_hash
WHERE l.topic0=decode('649bbc62d0e31342afea4e5cd82d4049e7e1ee912fc0889aa790803be39038c5','hex');
