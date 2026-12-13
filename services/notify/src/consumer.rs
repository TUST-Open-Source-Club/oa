//! Redis Streams 事件消费者。
//!
//! 以消费组 `notify` 读取各模块事件流；处理成功或无法解析（毒消息）均 ACK，
//! 避免阻塞消费组；Redis 暂不可用时退避重试。

use std::time::Duration;

use club_bus::{Bus, BusMessage};
use club_common::AppError;
use tokio::time::Instant;

use crate::domain::EventEnvelope;
use crate::ingest::apply_event;
use crate::state::SharedState;

/// 消费组名。
pub const GROUP: &str = "notify";
/// 单条消息最大投递次数；达到上限仍失败时强制 ACK 避免永久阻塞 PEL。
pub const MAX_DELIVERY_ATTEMPTS: u64 = 5;
/// 单轮认领每条流最多拉取的分页数，避免极端积压饿死新消息消费。
pub const MAX_RECLAIM_PAGES: usize = 10;
/// 订阅的模块流。
pub const STREAMS: &[&str] = &[
    "events.im",
    "events.task",
    "events.doc",
    "events.meeting",
    "events.event",
    "events.drive",
    "events.system",
];

async fn process_message(
    state: &SharedState,
    bus: &Bus,
    group: &str,
    message: BusMessage,
    max_attempts: u64,
) {
    match serde_json::from_value::<EventEnvelope>(message.payload) {
        Ok(event) => match apply_event(state, &event).await {
            Ok((created, pushed)) => {
                tracing::info!(
                    event = %event.event_type,
                    created,
                    pushed,
                    "总线事件已处理"
                );
            }
            Err(err) => {
                let deliveries = match bus
                    .pending_delivery_count(&message.stream, group, &message.id)
                    .await
                {
                    Ok(count) => count,
                    Err(query_err) => {
                        tracing::warn!(
                            error = %query_err,
                            id = %message.id,
                            "查询消息投递次数失败，暂不 ACK"
                        );
                        return;
                    }
                };
                if deliveries.is_some_and(|count| count >= max_attempts) {
                    tracing::error!(
                        error = %err,
                        id = %message.id,
                        deliveries = deliveries.unwrap_or_default(),
                        max_attempts,
                        "事件处理失败且达到投递上限，强制 ACK 放弃重试"
                    );
                } else {
                    // 处理失败且未达上限，暂不 ACK，留给后续重投排查
                    tracing::error!(
                        error = %err,
                        id = %message.id,
                        deliveries = ?deliveries,
                        "事件处理失败，暂不 ACK"
                    );
                    return;
                }
            }
        },
        Err(err) => {
            tracing::warn!(error = %err, id = %message.id, "事件解析失败，按毒消息 ACK");
        }
    }
    if let Err(err) = bus
        .ack(&message.stream, group, std::slice::from_ref(&message.id))
        .await
    {
        tracing::warn!(error = %err, "ACK 失败");
    }
}

/// 逐流分页认领并处理超时消息。单流认领失败时继续其他流，最后返回首次错误。
pub async fn reclaim_pending_once(
    state: &SharedState,
    bus: &Bus,
    streams: &[&str],
    group: &str,
    consumer: &str,
    min_idle_ms: u64,
    count: usize,
) -> Result<(), AppError> {
    let mut first_error = None;
    for stream in streams {
        let mut cursor = String::from("0-0");
        for _ in 0..MAX_RECLAIM_PAGES {
            let (next, messages) = match bus
                .autoclaim(stream, group, consumer, min_idle_ms, &cursor, count)
                .await
            {
                Ok(page) => page,
                Err(err) => {
                    tracing::warn!(stream, error = %err, "认领待确认消息失败");
                    first_error.get_or_insert(err);
                    break;
                }
            };
            for message in messages {
                process_message(state, bus, group, message, MAX_DELIVERY_ATTEMPTS).await;
            }
            // 空页也可能有后续消息，以服务端游标为准。
            if next == "0-0" {
                break;
            }
            cursor = next;
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// 消费者主循环（放入独立 tokio 任务；随进程退出）。
pub async fn run(state: SharedState, redis_url: String, consumer_name: String) {
    let bus = loop {
        match Bus::connect(&redis_url).await {
            Ok(bus) => break bus,
            Err(err) => {
                tracing::warn!(error = %err, "连接 Redis 失败，2 秒后重试");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    };
    for stream in STREAMS {
        if let Err(err) = bus.ensure_group(stream, GROUP).await {
            tracing::warn!(stream, error = %err, "创建消费组失败");
        }
    }
    tracing::info!(consumer = %consumer_name, "事件消费者已启动");

    let mut next_reclaim = Instant::now();
    loop {
        if Instant::now() >= next_reclaim {
            if let Err(err) =
                reclaim_pending_once(&state, &bus, STREAMS, GROUP, &consumer_name, 60_000, 20).await
            {
                tracing::warn!(error = %err, "部分事件流待确认消息认领失败");
            }
            next_reclaim = Instant::now() + Duration::from_secs(30);
        }
        match bus
            .read_group(STREAMS, GROUP, &consumer_name, 20, 5000)
            .await
        {
            Ok(messages) => {
                for message in messages {
                    process_message(&state, &bus, GROUP, message, MAX_DELIVERY_ATTEMPTS).await;
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "读取事件流失败，2 秒后重试");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}
