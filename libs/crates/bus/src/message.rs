//! 总线消息模型与 Redis 原始回复解析。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 从事件类型推导流名：`task.assigned` → `events.task`。
pub fn stream_name(event_type: &str) -> String {
    let module = event_type
        .split('.')
        .next()
        .filter(|module| !module.is_empty())
        .unwrap_or("system");
    format!("events.{module}")
}

/// 消费到的一条事件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BusMessage {
    /// Redis 消息 ID（ACK 时使用）。
    pub id: String,
    /// 来源流名。
    pub stream: String,
    /// 事件类型（信封中的 type）。
    pub event_type: String,
    /// 完整事件信封 JSON。
    pub payload: Value,
}

/// 解析 `XREADGROUP` 原始回复为消息列表。
///
/// Redis 回复结构：
/// `[[stream_name, [[id, [field, value, ...]], ...]], ...]`
/// 空回复（BLOCK 超时）为 `Nil`。
pub fn parse_stream_reply(value: &redis::Value) -> Vec<BusMessage> {
    let mut messages = Vec::new();
    let redis::Value::Array(streams) = value else {
        return messages;
    };
    for stream in streams {
        let redis::Value::Array(stream_parts) = stream else {
            continue;
        };
        let (Some(redis::Value::BulkString(stream_name)), Some(redis::Value::Array(entries))) =
            (stream_parts.first(), stream_parts.get(1))
        else {
            continue;
        };
        let stream_name = String::from_utf8_lossy(stream_name).to_string();
        parse_entries(&stream_name, entries, &mut messages);
    }
    messages
}

/// Redis 6.2 返回游标和消息，7.x 另附已从待确认列表清除的 ID。
pub(crate) fn parse_autoclaim_reply(
    stream: &str,
    value: &redis::Value,
) -> Option<(String, Vec<BusMessage>)> {
    use redis::Value::{Array, BulkString};
    let Array(parts) = value else { return None };
    let (cursor, entries) = match parts.as_slice() {
        [BulkString(cursor), Array(entries)] | [BulkString(cursor), Array(entries), Array(_)] => {
            (cursor, entries)
        }
        _ => return None,
    };
    let next = std::str::from_utf8(cursor).ok()?;
    let (ms, seq) = next.split_once('-')?;
    ms.parse::<u64>().ok()?;
    seq.parse::<u64>().ok()?;
    let mut messages = Vec::new();
    parse_entries(stream, entries, &mut messages);
    Some((next.to_owned(), messages))
}

/// 解析 `XPENDING <stream> <group> <id> <id> 1` 回复中的累计投递次数。
///
/// 空数组表示消息不在待确认列表，返回 `Some(None)`；格式异常返回 `None`。
pub(crate) fn parse_pending_delivery_count(value: &redis::Value) -> Option<Option<u64>> {
    use redis::Value::{Array, Int};
    let Array(entries) = value else {
        return None;
    };
    let Some(first) = entries.first() else {
        return Some(None);
    };
    let Array(parts) = first else {
        return None;
    };
    let Int(deliveries) = parts.get(3)? else {
        return None;
    };
    u64::try_from(*deliveries).ok().map(Some)
}

fn parse_entries(stream_name: &str, entries: &[redis::Value], messages: &mut Vec<BusMessage>) {
    for entry in entries {
        let redis::Value::Array(entry_parts) = entry else {
            continue;
        };
        let Some(redis::Value::BulkString(id)) = entry_parts.first() else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let mut event_type = None;
        let mut payload = None;
        if let Some(redis::Value::Array(fields)) = entry_parts.get(1) {
            let mut index = 0;
            while index + 1 < fields.len() {
                if let (redis::Value::BulkString(field), redis::Value::BulkString(raw)) =
                    (&fields[index], &fields[index + 1])
                {
                    match field.as_slice() {
                        b"eventType" => {
                            event_type = Some(String::from_utf8_lossy(raw).to_string());
                        }
                        b"payload" => {
                            payload = serde_json::from_slice::<Value>(raw).ok();
                        }
                        _ => {}
                    }
                }
                index += 2;
            }
        }
        let payload = payload.unwrap_or(Value::Null);
        let event_type = event_type
            .or_else(|| {
                payload
                    .get("type")
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        messages.push(BusMessage {
            id: String::from_utf8_lossy(id).to_string(),
            stream: stream_name.to_owned(),
            event_type,
            payload,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stream_name_uses_module_prefix() {
        assert_eq!(stream_name("task.assigned"), "events.task");
        assert_eq!(stream_name("single"), "events.single");
        assert_eq!(stream_name(""), "events.system");
    }

    #[test]
    fn parse_message_from_redis_value() {
        let payload = json!({ "id": "e1", "type": "task.assigned", "title": "t" });
        let value = redis::Value::Array(vec![redis::Value::Array(vec![
            redis::Value::BulkString(b"events.task".to_vec()),
            redis::Value::Array(vec![redis::Value::Array(vec![
                redis::Value::BulkString(b"1-0".to_vec()),
                redis::Value::Array(vec![
                    redis::Value::BulkString(b"eventType".to_vec()),
                    redis::Value::BulkString(b"task.assigned".to_vec()),
                    redis::Value::BulkString(b"payload".to_vec()),
                    redis::Value::BulkString(serde_json::to_vec(&payload).expect("serialize")),
                ]),
            ])]),
        ])]);
        let messages = parse_stream_reply(&value);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, "1-0");
        assert_eq!(messages[0].stream, "events.task");
        assert_eq!(messages[0].event_type, "task.assigned");
        assert_eq!(messages[0].payload, payload);
    }

    #[test]
    fn parse_tolerates_empty_and_broken_replies() {
        assert!(parse_stream_reply(&redis::Value::Nil).is_empty());
        assert!(parse_stream_reply(&redis::Value::Array(vec![])).is_empty());
        assert!(parse_stream_reply(&redis::Value::Array(vec![redis::Value::Int(1)])).is_empty());
        // payload 缺失、非合法 JSON、或 Redis 6.2 被裁剪的 [id, Nil] 均保留 id 以供上层识别毒消息并 ACK
        let value = redis::Value::Array(vec![redis::Value::Array(vec![
            redis::Value::BulkString(b"events.x".to_vec()),
            redis::Value::Array(vec![
                redis::Value::Array(vec![
                    redis::Value::BulkString(b"1-0".to_vec()),
                    redis::Value::Array(vec![redis::Value::BulkString(b"eventType".to_vec())]),
                ]),
                redis::Value::Array(vec![
                    redis::Value::BulkString(b"2-0".to_vec()),
                    redis::Value::Array(vec![
                        redis::Value::BulkString(b"eventType".to_vec()),
                        redis::Value::BulkString(b"task.broken".to_vec()),
                        redis::Value::BulkString(b"payload".to_vec()),
                        redis::Value::BulkString(b"{bad-json".to_vec()),
                    ]),
                ]),
                redis::Value::Array(vec![
                    redis::Value::BulkString(b"3-0".to_vec()),
                    redis::Value::Nil,
                ]),
            ]),
        ])]);
        let messages = parse_stream_reply(&value);
        assert_eq!(
            messages,
            vec![
                BusMessage {
                    id: "1-0".into(),
                    stream: "events.x".into(),
                    event_type: String::new(),
                    payload: Value::Null,
                },
                BusMessage {
                    id: "2-0".into(),
                    stream: "events.x".into(),
                    event_type: "task.broken".into(),
                    payload: Value::Null,
                },
                BusMessage {
                    id: "3-0".into(),
                    stream: "events.x".into(),
                    event_type: String::new(),
                    payload: Value::Null,
                },
            ]
        );
    }

    #[test]
    fn parse_pending_delivery_count_handles_valid_and_invalid_replies() {
        use redis::Value::{Array, BulkString, Int, Nil};
        assert_eq!(parse_pending_delivery_count(&Array(vec![])), Some(None));
        let ok_reply = Array(vec![Array(vec![
            BulkString(b"1-0".to_vec()),
            BulkString(b"notify-1".to_vec()),
            Int(120),
            Int(5),
        ])]);
        assert_eq!(parse_pending_delivery_count(&ok_reply), Some(Some(5)));
        assert_eq!(parse_pending_delivery_count(&Nil), None);
        let negative = Array(vec![Array(vec![
            BulkString(b"1-0".to_vec()),
            BulkString(b"notify-1".to_vec()),
            Int(0),
            Int(-1),
        ])]);
        assert_eq!(parse_pending_delivery_count(&negative), None);
    }

    #[test]
    fn event_type_falls_back_to_payload_type() {
        let payload = json!({ "type": "im.message.created" });
        let value = redis::Value::Array(vec![redis::Value::Array(vec![
            redis::Value::BulkString(b"events.im".to_vec()),
            redis::Value::Array(vec![redis::Value::Array(vec![
                redis::Value::BulkString(b"2-0".to_vec()),
                redis::Value::Array(vec![
                    redis::Value::BulkString(b"payload".to_vec()),
                    redis::Value::BulkString(serde_json::to_vec(&payload).expect("serialize")),
                ]),
            ])]),
        ])]);
        let messages = parse_stream_reply(&value);
        assert_eq!(messages[0].event_type, "im.message.created");
    }

    #[test]
    fn autoclaim_accepts_both_versions_and_checks_cursor() {
        use redis::Value::{Array, BulkString, Nil};
        let mut parts = vec![BulkString(b"5-0".to_vec()), Array(vec![])];
        assert_eq!(
            parse_autoclaim_reply("s", &Array(parts.clone())),
            Some(("5-0".into(), vec![]))
        );
        parts.push(Array(vec![BulkString(b"3-0".to_vec())]));
        assert_eq!(
            parse_autoclaim_reply("s", &Array(parts)),
            Some(("5-0".into(), vec![]))
        );
        for cursor in ["", "1", "a-0", "0-b"] {
            let reply = Array(vec![BulkString(cursor.as_bytes().to_vec()), Array(vec![])]);
            assert!(parse_autoclaim_reply("s", &reply).is_none());
        }
        assert!(parse_autoclaim_reply("s", &Nil).is_none());
        assert!(parse_autoclaim_reply("s", &Array(vec![Nil, Array(vec![])])).is_none());
        assert!(
            parse_autoclaim_reply("s", &Array(vec![BulkString(vec![255]), Array(vec![])]))
                .is_none()
        );
    }
}
