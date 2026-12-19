//! Phoenix V2 JSON frames. Share one database poller across all local subscribers.
use super::v2;
use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::broadcast;
type Event = Arc<(String, String, Value)>;
pub type Bus = broadcast::Sender<Event>;
pub fn start(pool: Option<PgPool>) -> Bus {
    let (bus, _) = broadcast::channel(256);
    let tx = bus.clone();
    if let Some(pool) = pool {
        tokio::spawn(async move {
            let mut last = None;
            let mut cursor = None;
            let mut pending = std::collections::HashSet::<String>::new();
            let mut status = Value::Null;
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if tx.receiver_count() == 0 {
                    last = None;
                    cursor = None;
                    status = Value::Null;
                    continue;
                }
                let emit = |topic: &str, name: &str, payload: Value| {
                    let _ = tx.send(Arc::new((topic.to_string(), name.to_string(), payload)));
                };
                if let Some(after) = cursor {
                    type Update = (i64, String, i64, bool, String, Option<String>, bool);
                    if let Ok(rows) =
                        sqlx::query_as::<_, Update>(include_str!("sql/balance_events.sql"))
                            .bind(after)
                            .fetch_all(&pool)
                            .await
                    {
                        for (id, topic, height, native, value, rate, current) in rows {
                            cursor = Some(id);
                            if !current {
                                continue;
                            }
                            if native {
                                emit(
                                    &topic,
                                    "balance",
                                    json!({"balance":value,"block_number":height,"exchange_rate":rate}),
                                );
                                emit(
                                    &topic,
                                    "current_coin_balance",
                                    json!({"coin_balance":value,"block_number":height,"exchange_rate":rate}),
                                );
                                emit(
                                    &topic,
                                    "coin_balance",
                                    json!({"coin_balance":value,"block_number":height,"exchange_rate":rate}),
                                );
                            } else {
                                emit(&topic, "token_balance", json!({"block_number":height}));
                                emit(
                                    &topic,
                                    "updated_token_balances_erc_20",
                                    json!({"block_number":height}),
                                );
                                emit(
                                    &topic,
                                    "updated_token_balances_erc_721",
                                    json!({"block_number":height}),
                                );
                                emit(
                                    &topic,
                                    "updated_token_balances_erc_1155",
                                    json!({"block_number":height}),
                                );
                            }
                        }
                    }
                } else {
                    cursor = sqlx::query_scalar::<_, i64>(
                        "SELECT coalesce(max(id),0) FROM balance_snapshots",
                    )
                    .fetch_one(&pool)
                    .await
                    .ok();
                }
                if let Ok(s) = v2::status(&pool).await
                    && s != status
                {
                    emit(
                        "blocks:indexing",
                        "index_status",
                        json!({"finished":s["finished_indexing_blocks"],"ratio":s["indexed_blocks_ratio"].to_string()}),
                    );
                    emit(
                        "blocks:indexing_internal_transactions",
                        "index_status",
                        json!({"finished":s["finished_indexing"],"ratio":s["indexed_internal_transactions_ratio"].to_string()}),
                    );
                    status = s;
                }
                if let Ok(hashes) =
                    sqlx::query_scalar::<_, String>("SELECT hash FROM explorer_pending")
                        .fetch_all(&pool)
                        .await
                {
                    let incoming = hashes.into_iter().collect::<std::collections::HashSet<_>>();
                    let count = incoming.difference(&pending).count();
                    if count > 0 {
                        emit(
                            "transactions:new_pending_transaction",
                            "pending_transaction",
                            json!({"pending_transaction":count}),
                        );
                    }
                    pending = incoming;
                }
                let Ok(Some((height, hash))) = sqlx::query_as::<_, (i64, Vec<u8>)>(
                    "SELECT live_height,live_hash FROM chain_state WHERE live_hash IS NOT NULL",
                )
                .fetch_optional(&pool)
                .await
                else {
                    continue;
                };
                let Some((old, ref previous)) = last else {
                    last = Some((height, hash));
                    continue;
                };
                if *previous == hash {
                    continue;
                }
                let lo = if height > old {
                    old.max(height - 32)
                } else {
                    height - 1
                };
                let Ok(blocks)=sqlx::query_scalar::<_,Value>("SELECT item FROM explorer_blocks WHERE canonical AND height>$1 AND height<=$2 ORDER BY height").bind(lo).bind(height).fetch_all(&pool).await else{continue};
                let avg=sqlx::query_scalar::<_,String>("SELECT coalesce((extract(epoch FROM max(timestamp)-min(timestamp))*1000/nullif(max(height)-min(height),0))::text,'0') FROM (SELECT timestamp,height FROM blocks WHERE canonical ORDER BY height DESC LIMIT 100)b").fetch_one(&pool).await.unwrap_or_default();
                for b in blocks {
                    let Ok(items)=sqlx::query_scalar::<_,Value>("SELECT item FROM explorer_txs WHERE block_hash=decode($1,'hex') ORDER BY tx_index").bind(b["hash"].as_str().unwrap_or_default().trim_start_matches("0x")).fetch_all(&pool).await else{continue};
                    emit(
                        "blocks:new_block",
                        "new_block",
                        json!({"block":b,"average_block_time":avg}),
                    );
                    emit(
                        "blocks:new_block",
                        "new_blocks_count",
                        json!({"count":1,"type":"block"}),
                    );
                    if let Some(hash) = b["hash"].as_str() {
                        emit(
                            &format!("rewards:{hash}"),
                            "reward",
                            json!({"reward": b["rewards"]}),
                        );
                    }
                    if let Ok(Some(rate)) = sqlx::query_scalar::<_, Option<String>>(
                        "SELECT closing_price::text FROM native_market_history WHERE day BETWEEN current_date-1 AND current_date ORDER BY day DESC LIMIT 1",
                    )
                    .fetch_optional(&pool)
                    .await
                    {
                        emit(
                            "exchange_rate:new_rate",
                            "new_rate",
                            json!({"exchange_rate": rate}),
                        );
                    }
                    if !items.is_empty() {
                        emit(
                            "transactions:new_transaction",
                            "transaction",
                            json!({"transaction":items.len()}),
                        );
                        emit(
                            "transactions:new_transaction_feed",
                            "transaction",
                            json!({"transactions":items}),
                        );
                        by_address(&items, "transaction", "transactions", &emit);
                        if let Ok(transfers)=sqlx::query_scalar::<_,Value>("SELECT item FROM explorer_transfers WHERE block_hash=decode($1,'hex') ORDER BY tx_index,log_index,batch_index").bind(b["hash"].as_str().unwrap_or_default().trim_start_matches("0x")).fetch_all(&pool).await{
                            by_address(&transfers,"token_transfer","token_transfers",&emit);
                            let mut counts=HashMap::new();
                            for t in &transfers{
                                if let Some(a)=t["token"]["address_hash"].as_str(){*counts.entry(a).or_insert(0usize)+=1}
                            }
                            for (a,count) in &counts{
                                emit(&format!("tokens:{a}"),"token_transfer",json!({"token_transfer":count}));
                                if let Ok(Some(supply))=sqlx::query_scalar::<_,Option<String>>("SELECT total_supply::text FROM tokens WHERE contract=decode($1,'hex')").bind(a.trim_start_matches("0x")).fetch_optional(&pool).await{
                                    emit(&format!("tokens:{a}"),"total_supply",json!({"total_supply":supply}));
                                }
                            }
                            if let Ok(instances)=sqlx::query_scalar::<_,Value>("SELECT item FROM explorer_instances WHERE item->'token'->>'address_hash'=ANY($1) AND item->'metadata' IS NOT NULL AND item->'metadata'<>'null'::jsonb").bind(counts.keys().cloned().collect::<Vec<_>>()).fetch_all(&pool).await{
                                for inst in instances{
                                    if let Some(a)=inst["token"]["address_hash"].as_str(){
                                        emit(&format!("token_instances:{a}"),"fetched_token_instance_metadata",json!({"token_instance":inst}));
                                    }
                                }
                            }
                        }
                        for t in &items {
                            if let Some(created) = t["created_contract"]["hash"].as_str() {
                                emit(
                                    &format!("addresses:{created}"),
                                    "changed_bytecode",
                                    json!({}),
                                );
                                if let Ok(Some(code)) = sqlx::query_scalar::<_, String>(
                                    "SELECT cl_hex(runtime_code) FROM current_contract_codes WHERE address=decode($1,'hex')",
                                )
                                .bind(created.trim_start_matches("0x"))
                                .fetch_optional(&pool)
                                .await
                                {
                                    emit(
                                        &format!("addresses:{created}"),
                                        "fetched_bytecode",
                                        json!({"fetched_bytecode":code}),
                                    );
                                }
                            }
                        }
                        for t in items {
                            if let Some(h) = t["hash"].as_str() {
                                emit(
                                    &format!("transactions:{h}"),
                                    "collated",
                                    json!({"block":b,"average_block_time":avg}),
                                );
                                if let Ok(Some(trace)) = sqlx::query_scalar::<_, Value>(
                                    "SELECT jsonb_build_array(root) FROM call_traces JOIN canonical_transactions USING(block_hash,tx_index) WHERE tx_hash=decode($1,'hex')",
                                )
                                .bind(h.trim_start_matches("0x"))
                                .fetch_optional(&pool)
                                .await
                                {
                                    emit(&format!("transactions:{h}"), "raw_trace", trace);
                                }
                            }
                        }
                    }
                }
                last = Some((height, hash));
            }
        });
    }
    bus
}
pub async fn upgrade(ws: WebSocketUpgrade, State(bus): State<Bus>) -> Response {
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |socket| session(socket, bus.subscribe()))
}
async fn session(mut socket: WebSocket, mut rx: broadcast::Receiver<Event>) {
    let mut topics = HashMap::<String, Value>::new();
    loop {
        let output = tokio::select! {
        msg=tokio::time::timeout(Duration::from_secs(90),socket.recv())=>{
        let Ok(Some(Ok(frame)))=msg else{break};
        let Message::Text(text)=frame else{if matches!(frame,Message::Close(_)){break}continue};
        let Ok((join,r,topic,event,_))=serde_json::from_str::<(Value,Value,String,String,Value)>(&text) else{break};
        let ok=match event.as_str(){
        "heartbeat"=>topic=="phoenix",
        "phx_join" if topics.len()<100 && (["addresses:","tokens:","token_instances:"].iter().any(|prefix| topic.strip_prefix(prefix).is_some_and(|a|v2::bytes(a,20).is_ok())) ||matches!(topic.as_str(),"blocks:new_block"|"blocks:indexing"|"blocks:indexing_internal_transactions"|"transactions:new_transaction"|"transactions:new_transaction_feed"|"transactions:new_pending_transaction"|"exchange_rate:new_rate")||topic.strip_prefix("transactions:").is_some_and(|h|v2::bytes(h,32).is_ok())||topic.strip_prefix("rewards:").is_some_and(|h|v2::bytes(h,32).is_ok()))=>{
        topics.insert(topic.to_lowercase(),join.clone());true
        }
        "phx_leave"=>topics.remove(&topic.to_lowercase()).is_some(),
        _=>false
        };
        json!([join,r,topic,"phx_reply",{"status":if ok{"ok"}else{"error"},"response":if ok{json!({})}else{json!({"reason":"unsupported topic or event"})}}])
        }
        event=rx.recv()=>{
        let Ok(msg)=event else{break};
        let Some(join)=topics.get(&msg.0) else{continue};
        json!([join,null,msg.0,msg.1,msg.2])
        }
        };
        if socket
            .send(Message::Text(output.to_string().into()))
            .await
            .is_err()
        {
            break;
        }
    }
}

fn by_address(items: &[Value], event: &str, field: &str, emit: &impl Fn(&str, &str, Value)) {
    let mut groups = HashMap::new();
    for t in items {
        let from = t["from"]["hash"].as_str();
        let to = t["to"]["hash"].as_str().filter(|a| Some(*a) != from);
        for addr in from.into_iter().chain(to) {
            groups.entry(addr).or_insert_with(Vec::new).push(t);
        }
    }
    for (a, rows) in groups {
        emit(&format!("addresses:{a}"), event, json!({(field):rows}));
    }
}
