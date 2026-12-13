//! 文档评论从业务接口经 outbox 投递至 Redis。
mod common;

use axum::http::StatusCode;
use club_bus::{outbox, Bus};
use common::*;
use doc_service::{drain_outbox_once, repo};
use sea_orm::EntityTrait;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn comment_relay_publishes_notify_envelope_and_marks_sent() {
    let app = spawn().await;
    let db = &app.state.db;
    let owner = Uuid::now_v7();
    let actor = Uuid::now_v7();
    let now = app.state.now();
    let space = repo::create_space(db, owner, "文档库", "team", now)
        .await
        .unwrap();
    repo::upsert_member(db, space.id, actor, "editor", now)
        .await
        .unwrap();
    let page = repo::create_node(db, space.id, None, "page", "评审", owner, now)
        .await
        .unwrap();
    request(
        &app.app,
        "POST",
        &format!("/api/v1/doc/spaces/{}/nodes/{}/comments", space.id, page.id),
        Some(&issue_token(&app, actor)),
        Some(&json!({"body":"补充数据"})),
    )
    .await
    .expect(StatusCode::CREATED);

    let now = app.state.now();
    let rows = outbox::fetch_due(db, 50, now).await.unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.status, "pending");
    let url = std::env::var("REDIS_TEST_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379".into());
    let bus = Bus::connect(&url).await.unwrap();
    let group = format!("doc-{}", row.id);
    bus.ensure_group("events.doc", &group).await.unwrap();
    assert_eq!(drain_outbox_once(db, &bus, now).await.unwrap(), 1);
    let sent = outbox::Entity::find_by_id(row.id)
        .one(db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sent.status, "sent");
    assert!(sent.sent_at.is_some());
    let messages = bus
        .read_group(&["events.doc"], &group, "notify", 50, 1000)
        .await
        .unwrap();
    let msg = messages
        .iter()
        .find(|m| m.payload == row.payload)
        .expect("评论事件");
    assert_eq!(msg.event_type, "doc.comment.created");
    let p = &msg.payload;
    assert!(p["id"].as_str().unwrap().parse::<Uuid>().is_ok());
    assert_eq!(p["type"], msg.event_type);
    assert_eq!(p["actorId"], json!(actor));
    assert_eq!(p["targetUsers"], json!([owner]));
    assert_eq!(
        p["resource"],
        json!({"type":"doc","id":page.id,"url":"/docs"})
    );
    assert!(p["title"].as_str().unwrap().contains("评审"));
    assert!(p["body"].as_str().unwrap().contains("补充数据"));
    assert_eq!(p["priority"], "default");
    bus.ack("events.doc", &group, std::slice::from_ref(&msg.id))
        .await
        .unwrap();
}
