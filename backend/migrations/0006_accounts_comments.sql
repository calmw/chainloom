-- Merged: 0020_account_links.sql 0021_comments.sql

-- >>> 0020_account_links.sql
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

-- >>> 0021_comments.sql
-- 表、视图和字段注释。重复执行 COMMENT ON 会覆盖为同一说明。

COMMENT ON TABLE _sqlx_migrations IS 'sqlx 已执行的迁移记录';
COMMENT ON COLUMN _sqlx_migrations.version IS '迁移版本号';
COMMENT ON COLUMN _sqlx_migrations.description IS '迁移说明';
COMMENT ON COLUMN _sqlx_migrations.installed_on IS '执行时间';
COMMENT ON COLUMN _sqlx_migrations.success IS '是否执行成功';
COMMENT ON COLUMN _sqlx_migrations.checksum IS '迁移文件校验和';
COMMENT ON COLUMN _sqlx_migrations.execution_time IS '执行耗时，单位纳秒';

COMMENT ON TABLE chain_state IS '当前链的身份、同步进度和重组世代，全表只有一行';
COMMENT ON COLUMN chain_state.singleton IS '固定为 true，保证全表只有一行';
COMMENT ON COLUMN chain_state.chain_id IS '链 ID';
COMMENT ON COLUMN chain_state.genesis_hash IS '创世块哈希';
COMMENT ON COLUMN chain_state.start_height IS '开始索引的高度下限';
COMMENT ON COLUMN chain_state.epoch IS '重组世代，回滚后递增';
COMMENT ON COLUMN chain_state.coverage_revision IS '覆盖范围版本，补洞或回滚后递增';
COMMENT ON COLUMN chain_state.observed_height IS '节点当前观察到的最高高度';
COMMENT ON COLUMN chain_state.observed_hash IS '节点当前观察到的最高块哈希';
COMMENT ON COLUMN chain_state.live_height IS '已发布的主链最高高度';
COMMENT ON COLUMN chain_state.live_hash IS '已发布的主链最高块哈希';
COMMENT ON COLUMN chain_state.complete_through IS '从起始高度起连续完整索引到的高度';
COMMENT ON COLUMN chain_state.updated_at IS '最近更新时间';

COMMENT ON TABLE blocks IS '已观察到的区块头，含主链块和被重组掉的块';
COMMENT ON COLUMN blocks.hash IS '区块哈希';
COMMENT ON COLUMN blocks.height IS '区块高度';
COMMENT ON COLUMN blocks.parent_hash IS '父块哈希';
COMMENT ON COLUMN blocks.canonical IS '是否属于当前主链';
COMMENT ON COLUMN blocks.timestamp IS '出块时间';
COMMENT ON COLUMN blocks.miner IS '出块地址';
COMMENT ON COLUMN blocks.gas_limit IS '区块 gas 上限';
COMMENT ON COLUMN blocks.gas_used IS '区块已用 gas';
COMMENT ON COLUMN blocks.base_fee IS '基础费，单位 wei';
COMMENT ON COLUMN blocks.size IS '区块大小，单位字节';
COMMENT ON COLUMN blocks.tx_count IS '区块内交易数量';
COMMENT ON COLUMN blocks.state_root IS '状态根';
COMMENT ON COLUMN blocks.receipts_root IS '回执根';
COMMENT ON COLUMN blocks.transactions_root IS '交易根';
COMMENT ON COLUMN blocks.extra_data IS '区块 extraData';
COMMENT ON COLUMN blocks.extra IS '其余区块头字段的原始 JSON';

COMMENT ON TABLE coverage IS '已经连续索引完成的高度区间';
COMMENT ON COLUMN coverage.lo IS '区间起始高度';
COMMENT ON COLUMN coverage.hi IS '区间结束高度';
COMMENT ON COLUMN coverage.parent_hash IS '区间起始块的父哈希';
COMMENT ON COLUMN coverage.tip_hash IS '区间结束块哈希';

COMMENT ON TABLE missing_ranges IS '尚未补齐的高度区间及补洞租约';
COMMENT ON COLUMN missing_ranges.lo IS '缺失区间起始高度';
COMMENT ON COLUMN missing_ranges.hi IS '缺失区间结束高度';
COMMENT ON COLUMN missing_ranges.priority IS '补洞优先级，数值越大越先处理';
COMMENT ON COLUMN missing_ranges.epoch IS '领取任务时的重组世代';
COMMENT ON COLUMN missing_ranges.lease_token IS '当前租约令牌，空表示未被领取';
COMMENT ON COLUMN missing_ranges.lease_until IS '租约到期时间';
COMMENT ON COLUMN missing_ranges.attempts IS '已尝试次数';
COMMENT ON COLUMN missing_ranges.created_at IS '发现缺失的时间';
COMMENT ON COLUMN missing_ranges.retry_at IS '允许再次领取的时间';
COMMENT ON COLUMN missing_ranges.paused IS '是否暂停补洞';
COMMENT ON COLUMN missing_ranges.last_error IS '最近一次失败原因';

COMMENT ON TABLE addresses IS '链上出现过的地址';
COMMENT ON COLUMN addresses.address IS '地址';
COMMENT ON COLUMN addresses.inserted_at IS '首次写入时间';

COMMENT ON TABLE transactions IS '已观察到的交易正文，同一哈希只保存一份';
COMMENT ON COLUMN transactions.tx_hash IS '交易哈希';
COMMENT ON COLUMN transactions.from_address IS '发送地址';
COMMENT ON COLUMN transactions.to_address IS '接收地址，创建合约时为空';
COMMENT ON COLUMN transactions.nonce IS '发送方 nonce';
COMMENT ON COLUMN transactions.value IS '转账金额，单位 wei';
COMMENT ON COLUMN transactions.gas_limit IS '交易 gas 上限';
COMMENT ON COLUMN transactions.kind IS '交易类型，对应以太坊 transaction type';
COMMENT ON COLUMN transactions.gas_price IS 'legacy 交易 gas 价格';
COMMENT ON COLUMN transactions.max_fee_per_gas IS 'EIP-1559 最高费用';
COMMENT ON COLUMN transactions.max_priority_fee_per_gas IS 'EIP-1559 优先费';
COMMENT ON COLUMN transactions.input IS '调用数据';
COMMENT ON COLUMN transactions.signature IS '签名 v、r、s';
COMMENT ON COLUMN transactions.extra IS '节点返回的原始交易 JSON';

COMMENT ON TABLE tx_inclusions IS '交易被打包进某个区块的位置，含非主链块';
COMMENT ON COLUMN tx_inclusions.block_hash IS '所在区块哈希';
COMMENT ON COLUMN tx_inclusions.tx_index IS '交易在区块中的序号';
COMMENT ON COLUMN tx_inclusions.tx_hash IS '交易哈希';

COMMENT ON TABLE canonical_transactions IS '当前主链上的交易及其位置';
COMMENT ON COLUMN canonical_transactions.tx_hash IS '交易哈希';
COMMENT ON COLUMN canonical_transactions.block_hash IS '主链区块哈希';
COMMENT ON COLUMN canonical_transactions.tx_index IS '交易在区块中的序号';

COMMENT ON TABLE receipts IS '交易回执';
COMMENT ON COLUMN receipts.block_hash IS '所在区块哈希';
COMMENT ON COLUMN receipts.tx_index IS '交易在区块中的序号';
COMMENT ON COLUMN receipts.status IS '执行结果，1 成功，0 失败';
COMMENT ON COLUMN receipts.post_state IS '旧版回执中的状态根';
COMMENT ON COLUMN receipts.gas_used IS '本笔交易消耗的 gas';
COMMENT ON COLUMN receipts.cumulative_gas_used IS '区块内累计消耗的 gas';
COMMENT ON COLUMN receipts.effective_gas_price IS '实际 gas 价格';
COMMENT ON COLUMN receipts.contract_address IS '本笔交易创建的合约地址';
COMMENT ON COLUMN receipts.logs_bloom IS '日志 bloom';
COMMENT ON COLUMN receipts.extra IS '其余回执字段的原始 JSON';

COMMENT ON TABLE logs IS '交易回执中的事件日志';
COMMENT ON COLUMN logs.block_hash IS '所在区块哈希';
COMMENT ON COLUMN logs.tx_index IS '交易在区块中的序号';
COMMENT ON COLUMN logs.log_index IS '日志在区块中的序号';
COMMENT ON COLUMN logs.emitter IS '发出日志的合约地址';
COMMENT ON COLUMN logs.topic0 IS '事件签名主题';
COMMENT ON COLUMN logs.topic1 IS '第一个索引主题';
COMMENT ON COLUMN logs.topic2 IS '第二个索引主题';
COMMENT ON COLUMN logs.topic3 IS '第三个索引主题';
COMMENT ON COLUMN logs.data IS '未索引的事件数据';
COMMENT ON COLUMN logs.height IS '所在区块高度';

COMMENT ON TABLE address_txs IS '地址参与过的交易，用于地址交易历史';
COMMENT ON COLUMN address_txs.address IS '相关地址';
COMMENT ON COLUMN address_txs.block_hash IS '所在区块哈希';
COMMENT ON COLUMN address_txs.tx_index IS '交易在区块中的序号';
COMMENT ON COLUMN address_txs.height IS '所在区块高度';
COMMENT ON COLUMN address_txs.roles IS '角色位掩码：1 发送方，2 接收方，4 新建合约';

COMMENT ON TABLE jobs IS 'Worker 待处理任务';
COMMENT ON COLUMN jobs.id IS '任务编号';
COMMENT ON COLUMN jobs.kind IS '任务类型，例如 trace、native_balance、token_balance';
COMMENT ON COLUMN jobs.block_hash IS '任务对应的区块哈希';
COMMENT ON COLUMN jobs.object_key IS '任务对象键，通常是地址、合约或交易标识';
COMMENT ON COLUMN jobs.handler_version IS '处理逻辑版本';
COMMENT ON COLUMN jobs.epoch IS '入队时的重组世代';
COMMENT ON COLUMN jobs.state IS '状态：queued、leased、done、cancelled、dead';
COMMENT ON COLUMN jobs.attempts IS '已尝试次数';
COMMENT ON COLUMN jobs.retry_at IS '允许再次领取的时间';
COMMENT ON COLUMN jobs.lease_token IS '当前租约令牌';
COMMENT ON COLUMN jobs.lease_until IS '租约到期时间';
COMMENT ON COLUMN jobs.last_error IS '最近一次失败原因';
COMMENT ON COLUMN jobs.priority IS '领取优先级，数值越大越先处理';

COMMENT ON TABLE token_registry IS '已识别为代币的合约地址';
COMMENT ON COLUMN token_registry.contract IS '代币合约地址';

COMMENT ON TABLE token_snapshots IS '代币元数据的历史快照';
COMMENT ON COLUMN token_snapshots.contract IS '代币合约地址';
COMMENT ON COLUMN token_snapshots.standard IS '代币标准，例如 ERC-20、ERC-721、ERC-1155';
COMMENT ON COLUMN token_snapshots.name IS '代币名称';
COMMENT ON COLUMN token_snapshots.symbol IS '代币符号';
COMMENT ON COLUMN token_snapshots.decimals IS '小数位数';
COMMENT ON COLUMN token_snapshots.total_supply IS '总供应量';
COMMENT ON COLUMN token_snapshots.source_block IS '采集该快照时的区块哈希';
COMMENT ON COLUMN token_snapshots.updated_at IS '写入时间';

COMMENT ON TABLE token_transfers IS '从日志解析出的代币转移';
COMMENT ON COLUMN token_transfers.block_hash IS '所在区块哈希';
COMMENT ON COLUMN token_transfers.tx_index IS '交易在区块中的序号';
COMMENT ON COLUMN token_transfers.log_index IS '日志在区块中的序号';
COMMENT ON COLUMN token_transfers.batch_index IS '同一条 ERC-1155 批量日志中的序号';
COMMENT ON COLUMN token_transfers.contract IS '代币合约地址';
COMMENT ON COLUMN token_transfers.sender IS '转出地址';
COMMENT ON COLUMN token_transfers.recipient IS '转入地址';
COMMENT ON COLUMN token_transfers.token_id IS 'NFT 编号，ERC-20 为空';
COMMENT ON COLUMN token_transfers.amount IS '转移数量';
COMMENT ON COLUMN token_transfers.standard IS '代币标准';
COMMENT ON COLUMN token_transfers.height IS '所在区块高度';

COMMENT ON TABLE instance_snapshots IS 'NFT 实例的历史快照';
COMMENT ON COLUMN instance_snapshots.contract IS 'NFT 合约地址';
COMMENT ON COLUMN instance_snapshots.token_id IS 'NFT 编号';
COMMENT ON COLUMN instance_snapshots.metadata_uri IS '元数据 URI';
COMMENT ON COLUMN instance_snapshots.metadata IS '已解析的元数据';
COMMENT ON COLUMN instance_snapshots.owner IS '当时的持有地址';
COMMENT ON COLUMN instance_snapshots.source_block IS '快照对应的区块哈希';
COMMENT ON COLUMN instance_snapshots.tx_index IS '产生该快照的交易序号';
COMMENT ON COLUMN instance_snapshots.log_index IS '产生该快照的日志序号';
COMMENT ON COLUMN instance_snapshots.batch_index IS '批量转移中的序号';

COMMENT ON TABLE balance_snapshots IS '地址原生币或代币余额的历史快照';
COMMENT ON COLUMN balance_snapshots.id IS '快照编号';
COMMENT ON COLUMN balance_snapshots.address IS '持有地址';
COMMENT ON COLUMN balance_snapshots.contract IS '代币合约地址，原生币为空';
COMMENT ON COLUMN balance_snapshots.token_id IS 'NFT 编号，同质化余额为空';
COMMENT ON COLUMN balance_snapshots.block_hash IS '余额对应的区块哈希';
COMMENT ON COLUMN balance_snapshots.height IS '余额对应的区块高度';
COMMENT ON COLUMN balance_snapshots.value IS '余额数量';
COMMENT ON COLUMN balance_snapshots.fetched_at IS '采集时间';

COMMENT ON TABLE contract_codes IS '合约运行时代码快照';
COMMENT ON COLUMN contract_codes.address IS '合约地址';
COMMENT ON COLUMN contract_codes.block_hash IS '采集代码时的区块哈希';
COMMENT ON COLUMN contract_codes.code_hash IS '运行时代码哈希';
COMMENT ON COLUMN contract_codes.runtime_code IS '运行时代码';

COMMENT ON TABLE contract_verifications IS '合约源码验证结果';
COMMENT ON COLUMN contract_verifications.address IS '合约地址';
COMMENT ON COLUMN contract_verifications.code_hash IS '验证时匹配的运行时代码哈希';
COMMENT ON COLUMN contract_verifications.compiler IS '编译器版本';
COMMENT ON COLUMN contract_verifications.language IS '源码语言';
COMMENT ON COLUMN contract_verifications.settings IS '编译设置';
COMMENT ON COLUMN contract_verifications.sources IS '源码文件';
COMMENT ON COLUMN contract_verifications.abi IS '合约 ABI';
COMMENT ON COLUMN contract_verifications.verified_at IS '验证通过时间';
COMMENT ON COLUMN contract_verifications.provider IS '验证来源';

COMMENT ON TABLE withdrawals IS '区块中的验证者提款';
COMMENT ON COLUMN withdrawals.block_hash IS '所在区块哈希';
COMMENT ON COLUMN withdrawals.withdrawal_index IS '提款在区块中的序号';
COMMENT ON COLUMN withdrawals.validator_index IS '验证者编号';
COMMENT ON COLUMN withdrawals.address IS '提款接收地址';
COMMENT ON COLUMN withdrawals.amount_wei IS '提款金额，单位 wei';

COMMENT ON TABLE uncle_headers IS '叔块头';
COMMENT ON COLUMN uncle_headers.inclusion_hash IS '收录该叔块的主链区块哈希';
COMMENT ON COLUMN uncle_headers.uncle_index IS '叔块在该区块中的序号';
COMMENT ON COLUMN uncle_headers.hash IS '叔块哈希';
COMMENT ON COLUMN uncle_headers.height IS '叔块高度';
COMMENT ON COLUMN uncle_headers.item IS '叔块展示用 JSON';

COMMENT ON TABLE pending_payload IS '最近一次观察到的待打包交易';
COMMENT ON COLUMN pending_payload.singleton IS '固定为 true，保证全表只有一行';
COMMENT ON COLUMN pending_payload.items IS '待打包交易列表';
COMMENT ON COLUMN pending_payload.observed_at IS '观察时间';

COMMENT ON TABLE internal_transactions IS '调用追踪展开后的内部交易';
COMMENT ON COLUMN internal_transactions.block_hash IS '所在区块哈希';
COMMENT ON COLUMN internal_transactions.tx_index IS '交易在区块中的序号';
COMMENT ON COLUMN internal_transactions.trace_index IS '内部交易序号';
COMMENT ON COLUMN internal_transactions.trace_path IS '调用树路径';
COMMENT ON COLUMN internal_transactions.kind IS '调用类型，例如 call、create、delegatecall';
COMMENT ON COLUMN internal_transactions.from_address IS '调用发起地址';
COMMENT ON COLUMN internal_transactions.to_address IS '调用目标地址';
COMMENT ON COLUMN internal_transactions.value IS '调用携带的金额，单位 wei';
COMMENT ON COLUMN internal_transactions.gas_used IS '该次调用消耗的 gas';
COMMENT ON COLUMN internal_transactions.input IS '调用输入';
COMMENT ON COLUMN internal_transactions.output IS '调用返回数据';
COMMENT ON COLUMN internal_transactions.error IS '失败原因，成功时为空';
COMMENT ON COLUMN internal_transactions.height IS '所在区块高度';

COMMENT ON TABLE call_traces IS '每笔交易的原始调用追踪';
COMMENT ON COLUMN call_traces.block_hash IS '所在区块哈希';
COMMENT ON COLUMN call_traces.tx_index IS '交易在区块中的序号';
COMMENT ON COLUMN call_traces.root IS 'callTracer 返回的根调用 JSON';

COMMENT ON TABLE entry_points IS '允许识别为账户抽象入口的合约';
COMMENT ON COLUMN entry_points.address IS 'EntryPoint 合约地址';
COMMENT ON COLUMN entry_points.version IS 'EntryPoint 版本';

COMMENT ON TABLE canonical_days IS '按 UTC 日期汇总的主链出块和交易量';
COMMENT ON COLUMN canonical_days.day IS 'UTC 日期';
COMMENT ON COLUMN canonical_days.blocks IS '当天主链区块数';
COMMENT ON COLUMN canonical_days.transactions IS '当天主链交易数';
COMMENT ON COLUMN canonical_days.gas_used IS '当天消耗的 gas 合计';

COMMENT ON TABLE explorer_counts IS '分片计数器，用于首页统计';
COMMENT ON COLUMN explorer_counts.kind IS '计数种类，例如 address、trace';
COMMENT ON COLUMN explorer_counts.stripe IS '写入分片编号，-1 表示汇总基线';
COMMENT ON COLUMN explorer_counts.total IS '累计数量';
COMMENT ON COLUMN explorer_counts.finished IS '已完成数量';

COMMENT ON TABLE native_market_history IS '原生币每日行情';
COMMENT ON COLUMN native_market_history.day IS '行情日期';
COMMENT ON COLUMN native_market_history.closing_price IS '收盘价';
COMMENT ON COLUMN native_market_history.market_cap IS '市值';
COMMENT ON COLUMN native_market_history.source IS '行情来源';
COMMENT ON COLUMN native_market_history.observed_at IS '写入或采样时间';

COMMENT ON TABLE nft_documents IS 'NFT 元数据文档快照';
COMMENT ON COLUMN nft_documents.contract IS 'NFT 合约地址';
COMMENT ON COLUMN nft_documents.token_id IS 'NFT 编号';
COMMENT ON COLUMN nft_documents.block_hash IS '采集时的区块哈希';
COMMENT ON COLUMN nft_documents.uri IS '元数据 URI';
COMMENT ON COLUMN nft_documents.metadata IS '已下载的元数据 JSON';

COMMENT ON TABLE nft_images IS '已下载的 NFT 图片';
COMMENT ON COLUMN nft_images.contract IS 'NFT 合约地址';
COMMENT ON COLUMN nft_images.token_id IS 'NFT 编号';
COMMENT ON COLUMN nft_images.block_hash IS '采集时的区块哈希';
COMMENT ON COLUMN nft_images.mime IS '图片 MIME 类型';
COMMENT ON COLUMN nft_images.content IS '图片字节';

COMMENT ON TABLE address_current_balances IS '地址当前原生币余额';
COMMENT ON COLUMN address_current_balances.address IS '地址';
COMMENT ON COLUMN address_current_balances.value IS '当前余额，单位 wei';
COMMENT ON COLUMN address_current_balances.block_height IS '该余额对应的区块高度';
COMMENT ON COLUMN address_current_balances.block_hash IS '该余额对应的区块哈希';

COMMENT ON TABLE token_current_balances IS '地址当前代币余额';
COMMENT ON COLUMN token_current_balances.address IS '持有地址';
COMMENT ON COLUMN token_current_balances.contract IS '代币合约地址';
COMMENT ON COLUMN token_current_balances.token_id IS 'NFT 编号，同质化余额为空';
COMMENT ON COLUMN token_current_balances.value IS '当前余额';
COMMENT ON COLUMN token_current_balances.block_height IS '该余额对应的区块高度';
COMMENT ON COLUMN token_current_balances.block_hash IS '该余额对应的区块哈希';

COMMENT ON TABLE nft_current_owners IS 'NFT 当前持有人';
COMMENT ON COLUMN nft_current_owners.contract IS 'NFT 合约地址';
COMMENT ON COLUMN nft_current_owners.token_id IS 'NFT 编号';
COMMENT ON COLUMN nft_current_owners.owner IS '当前持有地址';
COMMENT ON COLUMN nft_current_owners.block_height IS '所有权对应的区块高度';
COMMENT ON COLUMN nft_current_owners.block_hash IS '所有权对应的区块哈希';

COMMENT ON TABLE token_holder_counts IS '代币当前持有人数';
COMMENT ON COLUMN token_holder_counts.contract IS '代币合约地址';
COMMENT ON COLUMN token_holder_counts.holders IS '余额大于零的持有人数';
COMMENT ON COLUMN token_holder_counts.updated_at IS '最近更新时间';
COMMENT ON COLUMN token_holder_counts.version IS '更新版本号';

COMMENT ON TABLE address_statistics IS '地址页使用的预聚合计数';
COMMENT ON COLUMN address_statistics.address IS '地址';
COMMENT ON COLUMN address_statistics.transactions_count IS '相关交易数';
COMMENT ON COLUMN address_statistics.gas_usage_count IS '作为发送方消耗的 gas 合计';
COMMENT ON COLUMN address_statistics.token_transfers_count IS '代币转移数';
COMMENT ON COLUMN address_statistics.token_balances_count IS '当前持有的代币种类数';
COMMENT ON COLUMN address_statistics.internal_transactions_count IS '内部交易数';
COMMENT ON COLUMN address_statistics.logs_count IS '相关日志数';
COMMENT ON COLUMN address_statistics.withdrawals_count IS '提款数';
COMMENT ON COLUMN address_statistics.validations_count IS '出块数';
COMMENT ON COLUMN address_statistics.updated_at IS '最近更新时间';
COMMENT ON COLUMN address_statistics.version IS '更新版本号';

COMMENT ON TABLE chain_events IS '待推送到实时频道的余额和状态事件';
COMMENT ON COLUMN chain_events.id IS '事件编号';
COMMENT ON COLUMN chain_events.topic IS '频道主题';
COMMENT ON COLUMN chain_events.event IS '事件名';
COMMENT ON COLUMN chain_events.payload IS '事件内容';
COMMENT ON COLUMN chain_events.created_at IS '写入时间';
COMMENT ON COLUMN chain_events.published_at IS '推送完成时间，空表示尚未推送';

COMMENT ON TABLE cl_private.users IS '本地账户';
COMMENT ON COLUMN cl_private.users.id IS '账户编号';
COMMENT ON COLUMN cl_private.users.name IS '账户显示名';
COMMENT ON COLUMN cl_private.users.credential IS '登录令牌的哈希';
COMMENT ON COLUMN cl_private.users.active IS '账户是否可用';
COMMENT ON COLUMN cl_private.users.address IS '已绑定的钱包地址';
COMMENT ON COLUMN cl_private.users.email IS '已绑定的邮箱';

COMMENT ON TABLE cl_private.entries IS '账户下的关注、标签、API 密钥和自定义 ABI';
COMMENT ON COLUMN cl_private.entries.id IS '条目编号';
COMMENT ON COLUMN cl_private.entries.owner_id IS '所属账户编号';
COMMENT ON COLUMN cl_private.entries.kind IS '条目类型';
COMMENT ON COLUMN cl_private.entries.name IS '条目名称';
COMMENT ON COLUMN cl_private.entries.target IS '目标地址、交易哈希或密钥前缀';
COMMENT ON COLUMN cl_private.entries.credential IS 'API 密钥哈希';
COMMENT ON COLUMN cl_private.entries.payload IS '附加内容，例如自定义 ABI';

COMMENT ON TABLE cl_private.otp_codes IS '邮箱验证码';
COMMENT ON COLUMN cl_private.otp_codes.email IS '邮箱';
COMMENT ON COLUMN cl_private.otp_codes.code_hash IS '验证码哈希';
COMMENT ON COLUMN cl_private.otp_codes.expires_at IS '过期时间';
COMMENT ON COLUMN cl_private.otp_codes.attempts IS '已校验次数';

COMMENT ON TABLE cl_private.siwe_nonces IS '钱包登录用过的一次性 nonce';
COMMENT ON COLUMN cl_private.siwe_nonces.nonce IS '一次性随机数';
COMMENT ON COLUMN cl_private.siwe_nonces.created_at IS '签发时间';

COMMENT ON VIEW tokens IS '每个代币在当前主链上的最新元数据';
COMMENT ON COLUMN tokens.contract IS '代币合约地址';
COMMENT ON COLUMN tokens.standard IS '代币标准';
COMMENT ON COLUMN tokens.name IS '代币名称';
COMMENT ON COLUMN tokens.symbol IS '代币符号';
COMMENT ON COLUMN tokens.decimals IS '小数位数';
COMMENT ON COLUMN tokens.total_supply IS '总供应量';
COMMENT ON COLUMN tokens.source_block IS '该元数据对应的区块哈希';
COMMENT ON COLUMN tokens.updated_at IS '快照写入时间';
COMMENT ON COLUMN tokens.source_height IS '该元数据对应的区块高度';

COMMENT ON VIEW token_instances IS '每个 NFT 在当前主链上的最新实例';
COMMENT ON COLUMN token_instances.contract IS 'NFT 合约地址';
COMMENT ON COLUMN token_instances.token_id IS 'NFT 编号';
COMMENT ON COLUMN token_instances.metadata_uri IS '元数据 URI';
COMMENT ON COLUMN token_instances.metadata IS '已解析的元数据';
COMMENT ON COLUMN token_instances.owner IS '当前持有地址';
COMMENT ON COLUMN token_instances.source_block IS '实例对应的区块哈希';
COMMENT ON COLUMN token_instances.tx_index IS '交易序号';
COMMENT ON COLUMN token_instances.log_index IS '日志序号';
COMMENT ON COLUMN token_instances.batch_index IS '批量转移序号';
COMMENT ON COLUMN token_instances.source_height IS '实例对应的区块高度';

COMMENT ON VIEW current_contract_codes IS '当前主链上各合约的最新运行时代码';
COMMENT ON COLUMN current_contract_codes.address IS '合约地址';
COMMENT ON COLUMN current_contract_codes.block_hash IS '代码对应的区块哈希';
COMMENT ON COLUMN current_contract_codes.code_hash IS '运行时代码哈希';
COMMENT ON COLUMN current_contract_codes.runtime_code IS '运行时代码';
COMMENT ON COLUMN current_contract_codes.height IS '代码对应的区块高度';

COMMENT ON VIEW current_verifications IS '与当前运行时代码匹配的验证结果';
COMMENT ON COLUMN current_verifications.address IS '合约地址';
COMMENT ON COLUMN current_verifications.code_hash IS '已验证的代码哈希';
COMMENT ON COLUMN current_verifications.compiler IS '编译器版本';
COMMENT ON COLUMN current_verifications.language IS '源码语言';
COMMENT ON COLUMN current_verifications.settings IS '编译设置';
COMMENT ON COLUMN current_verifications.sources IS '源码文件';
COMMENT ON COLUMN current_verifications.abi IS '合约 ABI';
COMMENT ON COLUMN current_verifications.verified_at IS '验证通过时间';
COMMENT ON COLUMN current_verifications.provider IS '验证来源';
COMMENT ON COLUMN current_verifications.block_hash IS '当前代码所在区块哈希';
COMMENT ON COLUMN current_verifications.height IS '当前代码所在区块高度';

COMMENT ON VIEW current_balances IS '当前原生币和代币余额的合并视图';
COMMENT ON COLUMN current_balances.id IS '兼容旧查询的编号，当前余额视图中为空';
COMMENT ON COLUMN current_balances.address IS '持有地址';
COMMENT ON COLUMN current_balances.contract IS '代币合约地址，原生币为空';
COMMENT ON COLUMN current_balances.token_id IS 'NFT 编号，同质化余额为空';
COMMENT ON COLUMN current_balances.block_hash IS '余额对应的区块哈希';
COMMENT ON COLUMN current_balances.height IS '余额对应的区块高度';
COMMENT ON COLUMN current_balances.value IS '当前余额';
COMMENT ON COLUMN current_balances.fetched_at IS '兼容旧查询的采集时间，当前余额视图中为空';

COMMENT ON VIEW current_nft_documents IS '当前主链上 NFT 的最新元数据文档';
COMMENT ON COLUMN current_nft_documents.contract IS 'NFT 合约地址';
COMMENT ON COLUMN current_nft_documents.token_id IS 'NFT 编号';
COMMENT ON COLUMN current_nft_documents.block_hash IS '文档对应的区块哈希';
COMMENT ON COLUMN current_nft_documents.uri IS '元数据 URI';
COMMENT ON COLUMN current_nft_documents.metadata IS '元数据 JSON';
COMMENT ON COLUMN current_nft_documents.height IS '文档对应的区块高度';

COMMENT ON VIEW beacon_deposit_logs IS '主链上的信标链存款事件日志';
COMMENT ON COLUMN beacon_deposit_logs.block_hash IS '所在区块哈希';
COMMENT ON COLUMN beacon_deposit_logs.height IS '所在区块高度';
COMMENT ON COLUMN beacon_deposit_logs.log_index IS '日志序号';
COMMENT ON COLUMN beacon_deposit_logs.data IS '存款事件原始数据';
COMMENT ON COLUMN beacon_deposit_logs.from_address IS '发起存款的地址';
COMMENT ON COLUMN beacon_deposit_logs.tx_hash IS '交易哈希';
COMMENT ON COLUMN beacon_deposit_logs.timestamp IS '出块时间';

COMMENT ON VIEW explorer_blocks IS '区块浏览视图，item 为接口返回的区块 JSON';
COMMENT ON COLUMN explorer_blocks.hash IS '区块哈希';
COMMENT ON COLUMN explorer_blocks.height IS '区块高度';
COMMENT ON COLUMN explorer_blocks.parent_hash IS '父块哈希';
COMMENT ON COLUMN explorer_blocks.canonical IS '是否属于当前主链';
COMMENT ON COLUMN explorer_blocks.timestamp IS '出块时间';
COMMENT ON COLUMN explorer_blocks.miner IS '出块地址';
COMMENT ON COLUMN explorer_blocks.gas_limit IS 'gas 上限';
COMMENT ON COLUMN explorer_blocks.gas_used IS '已用 gas';
COMMENT ON COLUMN explorer_blocks.base_fee IS '基础费';
COMMENT ON COLUMN explorer_blocks.size IS '区块大小';
COMMENT ON COLUMN explorer_blocks.tx_count IS '交易数量';
COMMENT ON COLUMN explorer_blocks.state_root IS '状态根';
COMMENT ON COLUMN explorer_blocks.receipts_root IS '回执根';
COMMENT ON COLUMN explorer_blocks.transactions_root IS '交易根';
COMMENT ON COLUMN explorer_blocks.extra_data IS 'extraData';
COMMENT ON COLUMN explorer_blocks.extra IS '原始区块头 JSON';
COMMENT ON COLUMN explorer_blocks.item IS '接口使用的区块 JSON';

COMMENT ON VIEW explorer_txs IS '主链交易浏览视图，item 为接口返回的交易 JSON';
COMMENT ON COLUMN explorer_txs.tx_hash IS '交易哈希';
COMMENT ON COLUMN explorer_txs.block_hash IS '所在区块哈希';
COMMENT ON COLUMN explorer_txs.tx_index IS '交易序号';
COMMENT ON COLUMN explorer_txs.height IS '区块高度';
COMMENT ON COLUMN explorer_txs.timestamp IS '出块时间';
COMMENT ON COLUMN explorer_txs.from_address IS '发送地址';
COMMENT ON COLUMN explorer_txs.to_address IS '接收地址';
COMMENT ON COLUMN explorer_txs.contract_address IS '本笔交易创建的合约地址';
COMMENT ON COLUMN explorer_txs.value IS '转账金额';
COMMENT ON COLUMN explorer_txs.input IS '调用数据';
COMMENT ON COLUMN explorer_txs.item IS '接口使用的交易 JSON';

COMMENT ON VIEW explorer_logs IS '主链日志浏览视图';
COMMENT ON COLUMN explorer_logs.block_hash IS '所在区块哈希';
COMMENT ON COLUMN explorer_logs.tx_index IS '交易序号';
COMMENT ON COLUMN explorer_logs.log_index IS '日志序号';
COMMENT ON COLUMN explorer_logs.emitter IS '发出日志的地址';
COMMENT ON COLUMN explorer_logs.topic0 IS '事件签名主题';
COMMENT ON COLUMN explorer_logs.topic1 IS '第一个索引主题';
COMMENT ON COLUMN explorer_logs.topic2 IS '第二个索引主题';
COMMENT ON COLUMN explorer_logs.topic3 IS '第三个索引主题';
COMMENT ON COLUMN explorer_logs.data IS '事件数据';
COMMENT ON COLUMN explorer_logs.tx_hash IS '交易哈希';
COMMENT ON COLUMN explorer_logs.height IS '区块高度';
COMMENT ON COLUMN explorer_logs.item IS '接口使用的日志 JSON';

COMMENT ON VIEW explorer_transfers IS '主链代币转移浏览视图';
COMMENT ON COLUMN explorer_transfers.block_hash IS '所在区块哈希';
COMMENT ON COLUMN explorer_transfers.tx_index IS '交易序号';
COMMENT ON COLUMN explorer_transfers.log_index IS '日志序号';
COMMENT ON COLUMN explorer_transfers.batch_index IS '批量转移序号';
COMMENT ON COLUMN explorer_transfers.contract IS '代币合约地址';
COMMENT ON COLUMN explorer_transfers.sender IS '转出地址';
COMMENT ON COLUMN explorer_transfers.recipient IS '转入地址';
COMMENT ON COLUMN explorer_transfers.token_id IS 'NFT 编号';
COMMENT ON COLUMN explorer_transfers.amount IS '转移数量';
COMMENT ON COLUMN explorer_transfers.standard IS '代币标准';
COMMENT ON COLUMN explorer_transfers.height IS '区块高度';
COMMENT ON COLUMN explorer_transfers.timestamp IS '出块时间';
COMMENT ON COLUMN explorer_transfers.tx_hash IS '交易哈希';
COMMENT ON COLUMN explorer_transfers.item IS '接口使用的转移 JSON';

COMMENT ON VIEW explorer_internal IS '主链内部交易浏览视图';
COMMENT ON COLUMN explorer_internal.block_hash IS '所在区块哈希';
COMMENT ON COLUMN explorer_internal.tx_index IS '交易序号';
COMMENT ON COLUMN explorer_internal.trace_index IS '内部交易序号';
COMMENT ON COLUMN explorer_internal.trace_path IS '调用树路径';
COMMENT ON COLUMN explorer_internal.kind IS '调用类型';
COMMENT ON COLUMN explorer_internal.from_address IS '调用发起地址';
COMMENT ON COLUMN explorer_internal.to_address IS '调用目标地址';
COMMENT ON COLUMN explorer_internal.value IS '调用金额';
COMMENT ON COLUMN explorer_internal.gas_used IS '消耗的 gas';
COMMENT ON COLUMN explorer_internal.input IS '调用输入';
COMMENT ON COLUMN explorer_internal.output IS '调用返回';
COMMENT ON COLUMN explorer_internal.error IS '失败原因';
COMMENT ON COLUMN explorer_internal.height IS '区块高度';
COMMENT ON COLUMN explorer_internal.tx_hash IS '交易哈希';
COMMENT ON COLUMN explorer_internal.item IS '接口使用的内部交易 JSON';

COMMENT ON VIEW explorer_tokens IS '代币列表浏览视图';
COMMENT ON COLUMN explorer_tokens.contract IS '代币合约地址';
COMMENT ON COLUMN explorer_tokens.standard IS '代币标准';
COMMENT ON COLUMN explorer_tokens.name IS '代币名称';
COMMENT ON COLUMN explorer_tokens.symbol IS '代币符号';
COMMENT ON COLUMN explorer_tokens.item IS '接口使用的代币 JSON';

COMMENT ON VIEW explorer_instances IS 'NFT 实例浏览视图';
COMMENT ON COLUMN explorer_instances.contract IS 'NFT 合约地址';
COMMENT ON COLUMN explorer_instances.token_id IS 'NFT 编号';
COMMENT ON COLUMN explorer_instances.owner IS '持有地址';
COMMENT ON COLUMN explorer_instances.is_unique IS '是否为唯一实例';
COMMENT ON COLUMN explorer_instances.item IS '接口使用的实例 JSON';

COMMENT ON VIEW explorer_withdrawals IS '主链提款浏览视图';
COMMENT ON COLUMN explorer_withdrawals.block_hash IS '所在区块哈希';
COMMENT ON COLUMN explorer_withdrawals.withdrawal_index IS '提款序号';
COMMENT ON COLUMN explorer_withdrawals.validator_index IS '验证者编号';
COMMENT ON COLUMN explorer_withdrawals.address IS '接收地址';
COMMENT ON COLUMN explorer_withdrawals.amount_wei IS '提款金额，单位 wei';
COMMENT ON COLUMN explorer_withdrawals.height IS '区块高度';
COMMENT ON COLUMN explorer_withdrawals.item IS '接口使用的提款 JSON';

COMMENT ON VIEW explorer_uncles IS '主链叔块浏览视图';
COMMENT ON COLUMN explorer_uncles.inclusion_hash IS '收录叔块的区块哈希';
COMMENT ON COLUMN explorer_uncles.uncle_index IS '叔块序号';
COMMENT ON COLUMN explorer_uncles.hash IS '叔块哈希';
COMMENT ON COLUMN explorer_uncles.height IS '叔块高度';
COMMENT ON COLUMN explorer_uncles.item IS '接口使用的叔块 JSON';

COMMENT ON VIEW explorer_pending IS '待打包交易浏览视图';
COMMENT ON COLUMN explorer_pending.item IS '接口使用的待打包交易 JSON';
COMMENT ON COLUMN explorer_pending.hash IS '交易哈希文本';
COMMENT ON COLUMN explorer_pending.observed_at IS '观察时间';

COMMENT ON VIEW explorer_operations IS '账户抽象 UserOperation 浏览视图';
COMMENT ON COLUMN explorer_operations.op_hash IS 'UserOperation 哈希';
COMMENT ON COLUMN explorer_operations.sender IS '智能账户地址';
COMMENT ON COLUMN explorer_operations.tx_hash IS '打包该操作的交易哈希';
COMMENT ON COLUMN explorer_operations.height IS '区块高度';
COMMENT ON COLUMN explorer_operations.log_index IS '日志序号';
COMMENT ON COLUMN explorer_operations.item IS '接口使用的操作 JSON';
