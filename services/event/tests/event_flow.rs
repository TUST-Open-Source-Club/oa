//! event 集成测试：活动/表单/公开报名（验证码）/审核候补/签到/统计/导出。

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::json;
use uuid::Uuid;

/// 创建并开放活动。
async fn open_event(
    app: &TestApp,
    token: &str,
    slug: &str,
    capacity: i64,
    need_review: bool,
) -> String {
    let created = request(
        &app.app,
        "POST",
        "/api/v1/event/events",
        Some(token),
        Some(&json!({
            "slug": slug,
            "title": "迎新活动",
            "capacity": capacity,
            "needReview": need_review,
            "waitlistEnabled": true,
            "emailVerify": true
        })),
    )
    .await;
    let created = created.expect(StatusCode::CREATED);
    let event_id = created["id"].as_str().unwrap().to_string();
    request(
        &app.app,
        "PATCH",
        &format!("/api/v1/event/events/{event_id}"),
        Some(token),
        Some(&json!({ "status": "open" })),
    )
    .await
    .expect(StatusCode::OK);
    event_id
}

/// 发送验证码并返回 devCode。
async fn send_code(app: &TestApp, slug: &str, email: &str) -> String {
    let response = request(
        &app.app,
        "POST",
        &format!("/api/v1/event/public/events/{slug}/send-code"),
        None,
        Some(&json!({ "email": email })),
    )
    .await;
    response.expect(StatusCode::OK)["devCode"]
        .as_str()
        .expect("devCode")
        .to_string()
}

#[tokio::test]
async fn full_registration_lifecycle() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let token = issue_token(&app, owner);
    let event_id = open_event(&app, &token, "welcome-2026", 2, false).await;

    // 公开信息含表单
    let public = request(
        &app.app,
        "GET",
        "/api/v1/event/public/events/welcome-2026",
        None,
        None,
    )
    .await;
    let public = public.expect(StatusCode::OK);
    assert_eq!(public["title"], "迎新活动");
    assert_eq!(public["remaining"], 2);
    assert!(public["form"]["fields"].as_array().unwrap().len() >= 3);

    // 错误验证码 → 400
    let code_bad = send_code(&app, "welcome-2026", "a@club.example.com").await;
    let wrong = request(
        &app.app,
        "POST",
        "/api/v1/event/public/events/welcome-2026/registrations",
        None,
        Some(&json!({
            "code": if code_bad == "000000" { "111111" } else { "000000" },
            "answers": { "name": "张三", "email": "a@club.example.com", "phone": "13800000000" }
        })),
    )
    .await;
    wrong.expect(StatusCode::BAD_REQUEST);

    // 正确验证码 → 通过
    let code = send_code(&app, "welcome-2026", "a@club.example.com").await;
    let first = request(
        &app.app,
        "POST",
        "/api/v1/event/public/events/welcome-2026/registrations",
        None,
        Some(&json!({
            "code": code,
            "answers": { "name": "张三", "email": "a@club.example.com", "phone": "13800000000" }
        })),
    )
    .await;
    let first = first.expect(StatusCode::CREATED);
    assert_eq!(first["status"], "approved");
    let checkin_code = first["checkinCode"].as_str().unwrap().to_string();

    // 重复报名 → 409
    let code2 = send_code(&app, "welcome-2026", "a@club.example.com").await;
    let dup = request(
        &app.app,
        "POST",
        "/api/v1/event/public/events/welcome-2026/registrations",
        None,
        Some(&json!({
            "code": code2,
            "answers": { "name": "张三", "email": "a@club.example.com" }
        })),
    )
    .await;
    dup.expect(StatusCode::CONFLICT);

    // 第二个通过、第三个进入候补（容量 2）
    let code3 = send_code(&app, "welcome-2026", "b@club.example.com").await;
    request(
        &app.app,
        "POST",
        "/api/v1/event/public/events/welcome-2026/registrations",
        None,
        Some(
            &json!({ "code": code3, "answers": { "name": "李四", "email": "b@club.example.com" } }),
        ),
    )
    .await
    .expect(StatusCode::CREATED);
    let code4 = send_code(&app, "welcome-2026", "c@club.example.com").await;
    let waitlisted = request(
        &app.app,
        "POST",
        "/api/v1/event/public/events/welcome-2026/registrations",
        None,
        Some(
            &json!({ "code": code4, "answers": { "name": "王五", "email": "c@club.example.com" } }),
        ),
    )
    .await;
    assert_eq!(waitlisted.expect(StatusCode::CREATED)["status"], "waitlist");

    // 名单 + 统计
    let list = request(
        &app.app,
        "GET",
        &format!("/api/v1/event/events/{event_id}/registrations"),
        Some(&token),
        None,
    )
    .await;
    let list = list.expect(StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 3);
    let stats = request(
        &app.app,
        "GET",
        &format!("/api/v1/event/events/{event_id}/stats"),
        Some(&token),
        None,
    )
    .await;
    let stats = stats.expect(StatusCode::OK);
    assert_eq!(stats["approved"], 2);
    assert_eq!(stats["waitlist"], 1);

    // 取消第一个 → 候补递补
    let first_id = first["id"].as_str().unwrap().to_string();
    let cancelled = request(
        &app.app,
        "POST",
        &format!("/api/v1/event/events/{event_id}/registrations/{first_id}/review"),
        Some(&token),
        Some(&json!({ "action": "cancel" })),
    )
    .await;
    assert_eq!(cancelled.expect(StatusCode::OK)["status"], "cancelled");
    let promoted = request(
        &app.app,
        "GET",
        &format!("/api/v1/event/events/{event_id}/registrations?status=approved"),
        Some(&token),
        None,
    )
    .await;
    let promoted = promoted.expect(StatusCode::OK);
    let emails: Vec<&str> = promoted
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["email"].as_str().unwrap())
        .collect();
    assert!(
        emails.contains(&"c@club.example.com"),
        "候补应递补：{emails:?}"
    );

    // 签到：已通过的第二个报名
    let second = promoted
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["email"] == "b@club.example.com")
        .unwrap()
        .clone();
    let second_id = second["id"].as_str().unwrap();
    let checked = request(
        &app.app,
        "POST",
        &format!("/api/v1/event/events/{event_id}/registrations/{second_id}/checkin"),
        Some(&token),
        None,
    )
    .await;
    assert!(!checked.expect(StatusCode::OK)["checkedInAt"].is_null());

    // 公开状态查询（签到码 + 邮箱）
    let status = request(
        &app.app,
        "GET",
        &format!("/api/v1/event/public/registrations/{checkin_code}?email=a%40club.example.com"),
        None,
        None,
    )
    .await;
    let status = status.expect(StatusCode::OK);
    assert_eq!(status["status"], "cancelled");
    // 邮箱不匹配 → 404
    let mismatch = request(
        &app.app,
        "GET",
        &format!("/api/v1/event/public/registrations/{checkin_code}?email=x%40club.example.com"),
        None,
        None,
    )
    .await;
    mismatch.expect(StatusCode::NOT_FOUND);

    // 导出 Excel
    let export = request(
        &app.app,
        "GET",
        &format!("/api/v1/event/events/{event_id}/export.xlsx"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(export.status, StatusCode::OK);
    assert_eq!(&export.bytes[..2], b"PK", "xlsx 应为 zip 容器");
}

#[tokio::test]
async fn review_email_domain_and_toggles() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let token = issue_token(&app, owner);
    // 需要审核的事件
    let event_id = open_event(&app, &token, "review-me", 0, true).await;

    // 域名白名单（只允许 club.example.com）
    request(
        &app.app,
        "PATCH",
        &format!("/api/v1/event/events/{event_id}"),
        Some(&token),
        Some(&json!({ "emailDomains": ["club.example.com"] })),
    )
    .await
    .expect(StatusCode::OK);
    let blocked = request(
        &app.app,
        "POST",
        "/api/v1/event/public/events/review-me/send-code",
        None,
        Some(&json!({ "email": "x@evil.com" })),
    )
    .await;
    let blocked = blocked.expect(StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(blocked["code"], "EVENT_EMAIL_DOMAIN_NOT_ALLOWED");

    // 白名单内 → pending → 审核通过
    let code = send_code(&app, "review-me", "d@club.example.com").await;
    let created = request(
        &app.app,
        "POST",
        "/api/v1/event/public/events/review-me/registrations",
        None,
        Some(
            &json!({ "code": code, "answers": { "name": "赵六", "email": "d@club.example.com" } }),
        ),
    )
    .await;
    let created = created.expect(StatusCode::CREATED);
    assert_eq!(created["status"], "pending");
    let registration_id = created["id"].as_str().unwrap().to_string();
    let approved = request(
        &app.app,
        "POST",
        &format!("/api/v1/event/events/{event_id}/registrations/{registration_id}/review"),
        Some(&token),
        Some(&json!({ "action": "approve" })),
    )
    .await;
    assert_eq!(approved.expect(StatusCode::OK)["status"], "approved");
    // 未通过报名不可签到（用拒绝的来测）
    let rejected = request(
        &app.app,
        "POST",
        &format!("/api/v1/event/events/{event_id}/registrations/{registration_id}/review"),
        Some(&token),
        Some(&json!({ "action": "reject" })),
    )
    .await;
    rejected.expect(StatusCode::OK);
    let checkin = request(
        &app.app,
        "POST",
        &format!("/api/v1/event/events/{event_id}/registrations/{registration_id}/checkin"),
        Some(&token),
        None,
    )
    .await;
    checkin.expect(StatusCode::CONFLICT);

    // 关闭邮箱验证的事件：无验证码直接报名
    let open_id = open_event(&app, &token, "no-verify", 0, false).await;
    request(
        &app.app,
        "PATCH",
        &format!("/api/v1/event/events/{open_id}"),
        Some(&token),
        Some(&json!({ "emailVerify": false })),
    )
    .await
    .expect(StatusCode::OK);
    let direct = request(
        &app.app,
        "POST",
        "/api/v1/event/public/events/no-verify/registrations",
        None,
        Some(&json!({ "answers": { "name": "钱七", "email": "e@club.example.com" } })),
    )
    .await;
    assert_eq!(direct.expect(StatusCode::CREATED)["status"], "approved");
}

#[tokio::test]
async fn permissions_form_schema_and_validation() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let outsider = Uuid::now_v7();
    let token = issue_token(&app, owner);
    let outsider_token = issue_token(&app, outsider);
    let event_id = open_event(&app, &token, "perm-test", 0, false).await;

    // 非管理员 403
    let denied = request(
        &app.app,
        "GET",
        &format!("/api/v1/event/events/{event_id}/registrations"),
        Some(&outsider_token),
        None,
    )
    .await;
    denied.expect(StatusCode::FORBIDDEN);

    // 非法表单 schema → 422
    let bad_form = request(
        &app.app,
        "PUT",
        &format!("/api/v1/event/events/{event_id}/form"),
        Some(&token),
        Some(&json!({ "fields": [{ "key": "x", "type": "select", "label": "X" }] })),
    )
    .await;
    bad_form.expect(StatusCode::UNPROCESSABLE_ENTITY);

    // 合法表单保存并读取
    let form = json!({
        "fields": [
            { "key": "name", "type": "text", "label": "姓名", "required": true },
            { "key": "email", "type": "email", "label": "邮箱", "required": true },
            { "key": "diet", "type": "select", "label": "饮食", "required": false,
              "options": [ { "label": "无", "value": "none" }, { "label": "素食", "value": "veg" } ] }
        ]
    });
    let saved = request(
        &app.app,
        "PUT",
        &format!("/api/v1/event/events/{event_id}/form"),
        Some(&token),
        Some(&form),
    )
    .await;
    assert!(saved.expect(StatusCode::OK)["version"].as_i64().unwrap() >= 2);

    // 答案校验：缺少必填 → 422
    let missing = request(
        &app.app,
        "POST",
        "/api/v1/event/public/events/perm-test/registrations",
        None,
        Some(&json!({ "answers": { "email": "f@club.example.com" } })),
    )
    .await;
    missing.expect(StatusCode::UNPROCESSABLE_ENTITY);

    // 非法 slug / 重复 slug / 非法状态
    let bad_slug = request(
        &app.app,
        "POST",
        "/api/v1/event/events",
        Some(&token),
        Some(&json!({ "slug": "Bad Slug", "title": "x" })),
    )
    .await;
    bad_slug.expect(StatusCode::UNPROCESSABLE_ENTITY);
    let dup_slug = request(
        &app.app,
        "POST",
        "/api/v1/event/events",
        Some(&token),
        Some(&json!({ "slug": "perm-test", "title": "x" })),
    )
    .await;
    dup_slug.expect(StatusCode::CONFLICT);
    let bad_status = request(
        &app.app,
        "PATCH",
        &format!("/api/v1/event/events/{event_id}"),
        Some(&token),
        Some(&json!({ "status": "closed-forever" })),
    )
    .await;
    bad_status.expect(StatusCode::UNPROCESSABLE_ENTITY);

    // 未登录 401 与健康检查
    request(&app.app, "GET", "/api/v1/event/events", None, None)
        .await
        .expect(StatusCode::UNAUTHORIZED);
    let health = request(&app.app, "GET", "/healthz", None, None).await;
    assert_eq!(health.expect(StatusCode::OK)["status"], "ok");
    let ready = request(&app.app, "GET", "/readyz", None, None).await;
    assert_eq!(ready.expect(StatusCode::OK)["database"], "ok");
}

#[tokio::test]
async fn config_and_schema_validation_paths() {
    let err = event_service::db::connect_with_schema(&test_database_url(), "Bad-Name").await;
    assert!(err.is_err());
    assert!(event_service::config::Config::from_map(Default::default()).is_err());
    std::env::set_var("DATABASE_URL", test_database_url());
    let config = event_service::config::Config::from_env().expect("env config");
    assert_eq!(config.bind_addr, "0.0.0.0:8086");
    std::env::remove_var("DATABASE_URL");
}

async fn submit(app: &TestApp, slug: &str, email: &str) -> TestResponse {
    request(
        &app.app,
        "POST",
        &format!("/api/v1/event/public/events/{slug}/registrations"),
        None,
        Some(&json!({"answers":{"name":"测试","email":email}})),
    )
    .await
}

#[tokio::test]
async fn concurrent_pending_reserves_capacity_and_stats() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    let id = open_event(&app, &token, "limited", 2, true).await;
    let path = format!("/api/v1/event/events/{id}");
    request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"emailVerify":false})),
    )
    .await
    .expect(StatusCode::OK);
    let (a, b, c, d) = tokio::join!(
        submit(&app, "limited", "a@club.example.com"),
        submit(&app, "limited", "b@club.example.com"),
        submit(&app, "limited", "c@club.example.com"),
        submit(&app, "limited", "d@club.example.com")
    );
    let rows = [a, b, c, d].map(|r| r.expect(StatusCode::CREATED));
    assert_eq!(rows.iter().filter(|r| r["status"] == "pending").count(), 2);
    assert_eq!(rows.iter().filter(|r| r["status"] == "waitlist").count(), 2);
    let public = request(
        &app.app,
        "GET",
        "/api/v1/event/public/events/limited",
        None,
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(public["remaining"], 0);
    let registration = |status: &str| {
        rows.iter().find(|r| r["status"] == status).unwrap()["id"]
            .as_str()
            .unwrap()
    };
    let pending = format!("{path}/registrations/{}", registration("pending"));
    let wait = format!("{path}/registrations/{}", registration("waitlist"));
    let approve = json!({"action":"approve"});
    let pending_review = format!("{pending}/review");
    let wait_review = format!("{wait}/review");
    let (allowed, blocked) = tokio::join!(
        request(
            &app.app,
            "POST",
            &pending_review,
            Some(&token),
            Some(&approve)
        ),
        request(&app.app, "POST", &wait_review, Some(&token), Some(&approve))
    );
    allowed.expect(StatusCode::OK);
    assert_eq!(blocked.expect(StatusCode::CONFLICT)["code"], "EVENT_FULL");
    request(
        &app.app,
        "POST",
        &format!("{pending}/checkin"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    let stats = request(
        &app.app,
        "GET",
        &format!("{path}/stats"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(
        stats,
        json!({"approved":1,"pending":1,"waitlist":2,"checkedIn":1,"total":4})
    );
    // 拒绝另一条待审报名，候补获得待审名额，不能跳过审核。
    let other = rows
        .iter()
        .filter(|r| r["status"] == "pending")
        .nth(1)
        .unwrap()["id"]
        .as_str()
        .unwrap();
    request(
        &app.app,
        "POST",
        &format!("{path}/registrations/{other}/review"),
        Some(&token),
        Some(&json!({"action":"reject"})),
    )
    .await
    .expect(StatusCode::OK);
    let stats = request(
        &app.app,
        "GET",
        &format!("{path}/stats"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(
        stats,
        json!({"approved":1,"pending":1,"waitlist":1,"checkedIn":1,"total":4})
    );
}

#[tokio::test]
async fn concurrent_duplicate_and_no_waitlist() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    let id = open_event(&app, &token, "unique", 1, false).await;
    request(
        &app.app,
        "PATCH",
        &format!("/api/v1/event/events/{id}"),
        Some(&token),
        Some(&json!({"emailVerify":false,"waitlistEnabled":false})),
    )
    .await
    .expect(StatusCode::OK);
    let (a, b) = tokio::join!(
        submit(&app, "unique", "a@club.example.com"),
        submit(&app, "unique", "a@club.example.com")
    );
    let (ok, dup) = if a.status == StatusCode::CREATED {
        (a, b)
    } else {
        (b, a)
    };
    ok.expect(StatusCode::CREATED);
    assert_eq!(
        dup.expect(StatusCode::CONFLICT)["code"],
        "EVENT_ALREADY_REGISTERED"
    );
    assert_eq!(
        submit(&app, "unique", "b@club.example.com")
            .await
            .expect(StatusCode::CONFLICT)["code"],
        "EVENT_FULL"
    );
}

#[tokio::test]
async fn event_time_range_round_trip() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    let start = "2026-11-20T02:00:00Z";
    let end = "2026-11-20T03:00:00Z";
    let base = "/api/v1/event/events";
    let invalid = request(
        &app.app,
        "POST",
        base,
        Some(&token),
        Some(&json!({"slug":"dates","title":"活动","startAt":end,"endAt":start})),
    )
    .await;
    assert_eq!(
        invalid.expect(StatusCode::UNPROCESSABLE_ENTITY)["code"],
        "EVENT_VALIDATION"
    );
    let created = request(
        &app.app,
        "POST",
        base,
        Some(&token),
        Some(&json!({"slug":"dates","title":"活动","startAt":start,"endAt":end})),
    )
    .await
    .expect(StatusCode::CREATED);
    let path = format!("{base}/{}", created["id"].as_str().unwrap());
    let timestamp =
        |v: &serde_json::Value| chrono::DateTime::parse_from_rfc3339(v.as_str().unwrap()).unwrap();
    assert_eq!(timestamp(&created["startAt"]), timestamp(&json!(start)));
    assert_eq!(timestamp(&created["endAt"]), timestamp(&json!(end)));
    let invalid = request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"endAt":"2026-11-20T01:00:00Z"})),
    )
    .await;
    assert_eq!(
        invalid.expect(StatusCode::UNPROCESSABLE_ENTITY)["code"],
        "EVENT_VALIDATION"
    );
    request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"status":"open","startAt":end})),
    )
    .await
    .expect(StatusCode::OK);
    let public = request(
        &app.app,
        "GET",
        "/api/v1/event/public/events/dates",
        None,
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(timestamp(&public["startAt"]), timestamp(&json!(end)));
    assert_eq!(public["endAt"], public["startAt"]);
    request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"startAt":null,"endAt":null})),
    )
    .await
    .expect(StatusCode::OK);
    let cleared = request(&app.app, "GET", &path, Some(&token), None)
        .await
        .expect(StatusCode::OK);
    assert_eq!(cleared.get("startAt"), Some(&serde_json::Value::Null));
    assert_eq!(cleared.get("endAt"), Some(&serde_json::Value::Null));
}

#[tokio::test]
async fn failed_code_attempts_survive_registration_errors() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    open_event(&app, &token, "attempts", 1, false).await;
    let email = "attempts@club.example.com";
    let code = send_code(&app, "attempts", email).await;
    let wrong = if code == "000000" { "111111" } else { "000000" };
    for attempt in 0..6 {
        let response = request(
            &app.app,
            "POST",
            "/api/v1/event/public/events/attempts/registrations",
            None,
            Some(&json!({"code":wrong,"answers":{"name":"测试","email":email}})),
        )
        .await;
        if attempt < 5 {
            assert_eq!(
                response.expect(StatusCode::BAD_REQUEST)["code"],
                "EVENT_CODE_INVALID"
            );
        } else {
            assert_eq!(
                response.expect(StatusCode::TOO_MANY_REQUESTS)["code"],
                "EVENT_CODE_LOCKED"
            );
        }
    }
}

#[tokio::test]
async fn reapprove_old_registration_hits_unique_index_and_repeat_approve_is_idempotent() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    let id = open_event(&app, &token, "reapprove-unique", 0, false).await;
    let path = format!("/api/v1/event/events/{id}");
    request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"emailVerify": false})),
    )
    .await
    .expect(StatusCode::OK);

    // 1) 被拒绝后同邮箱重新报名，再对旧记录 approve 触发 v4 唯一索引 → 409
    let first_rej = submit(&app, "reapprove-unique", "rej@club.example.com")
        .await
        .expect(StatusCode::CREATED);
    let first_rej_id = first_rej["id"].as_str().unwrap();
    request(
        &app.app,
        "POST",
        &format!("{path}/registrations/{first_rej_id}/review"),
        Some(&token),
        Some(&json!({"action": "reject"})),
    )
    .await
    .expect(StatusCode::OK);
    let second_rej = submit(&app, "reapprove-unique", "rej@club.example.com")
        .await
        .expect(StatusCode::CREATED);
    assert_eq!(second_rej["status"], "approved");
    let conflict_rej = request(
        &app.app,
        "POST",
        &format!("{path}/registrations/{first_rej_id}/review"),
        Some(&token),
        Some(&json!({"action": "approve"})),
    )
    .await;
    assert_eq!(
        conflict_rej.expect(StatusCode::CONFLICT)["code"],
        "EVENT_ALREADY_REGISTERED"
    );

    // 2) 被取消后同邮箱重新报名，再对旧记录 approve 触发 v4 唯一索引 → 409
    let first_can = submit(&app, "reapprove-unique", "can@club.example.com")
        .await
        .expect(StatusCode::CREATED);
    let first_can_id = first_can["id"].as_str().unwrap();
    request(
        &app.app,
        "POST",
        &format!("{path}/registrations/{first_can_id}/review"),
        Some(&token),
        Some(&json!({"action": "cancel"})),
    )
    .await
    .expect(StatusCode::OK);
    let second_can = submit(&app, "reapprove-unique", "can@club.example.com")
        .await
        .expect(StatusCode::CREATED);
    assert_eq!(second_can["status"], "approved");
    let conflict_can = request(
        &app.app,
        "POST",
        &format!("{path}/registrations/{first_can_id}/review"),
        Some(&token),
        Some(&json!({"action": "approve"})),
    )
    .await;
    assert_eq!(
        conflict_can.expect(StatusCode::CONFLICT)["code"],
        "EVENT_ALREADY_REGISTERED"
    );

    // 3) 重复 approve 已通过记录保持幂等
    let second_can_id = second_can["id"].as_str().unwrap();
    let repeat = request(
        &app.app,
        "POST",
        &format!("{path}/registrations/{second_can_id}/review"),
        Some(&token),
        Some(&json!({"action": "approve"})),
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(repeat["id"], second_can["id"]);
    assert_eq!(repeat["status"], "approved");
}

#[tokio::test]
async fn capacity_shrink_and_undo_change_permissions() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let outsider = Uuid::now_v7();
    let token = issue_token(&app, owner);
    let outsider_token = issue_token(&app, outsider);
    let id = open_event(&app, &token, "shrink-undo", 3, true).await;
    let path = format!("/api/v1/event/events/{id}");
    request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"emailVerify": false})),
    )
    .await
    .expect(StatusCode::OK);

    // 1 个 approved + 1 个 pending，共占用 2 个名额
    let r1 = submit(&app, "shrink-undo", "u1@club.example.com")
        .await
        .expect(StatusCode::CREATED);
    let r2 = submit(&app, "shrink-undo", "u2@club.example.com")
        .await
        .expect(StatusCode::CREATED);
    assert_eq!(r1["status"], "pending");
    assert_eq!(r2["status"], "pending");
    request(
        &app.app,
        "POST",
        &format!("{path}/registrations/{}/review", r1["id"].as_str().unwrap()),
        Some(&token),
        Some(&json!({"action": "approve"})),
    )
    .await
    .expect(StatusCode::OK);

    // 缩容小于已占用数 → 422 EVENT_VALIDATION
    let too_small = request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"capacity": 1})),
    )
    .await;
    assert_eq!(
        too_small.expect(StatusCode::UNPROCESSABLE_ENTITY)["code"],
        "EVENT_VALIDATION"
    );

    // 缩容等于已占用数 → 200
    let exact = request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"capacity": 2})),
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(exact["capacity"], 2);

    // 调为 0（不限）→ 200
    let unlimited = request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"capacity": 0})),
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(unlimited["capacity"], 0);

    // 时间编辑（null -> t1/t2 -> t2/t3）与表单变更，验证 undo 权限与恢复
    let t1 = "2026-12-01T02:00:00Z";
    let t2 = "2026-12-01T04:00:00Z";
    let t3 = "2026-12-01T06:00:00Z";
    request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"startAt": t1, "endAt": t2})),
    )
    .await
    .expect(StatusCode::OK);
    request(
        &app.app,
        "PATCH",
        &path,
        Some(&token),
        Some(&json!({"startAt": t2, "endAt": t3})),
    )
    .await
    .expect(StatusCode::OK);
    let custom_form = json!({
        "fields": [
            { "key": "name", "type": "text", "label": "姓名", "required": true },
            { "key": "email", "type": "email", "label": "邮箱", "required": true }
        ]
    });
    request(
        &app.app,
        "PUT",
        &format!("{path}/form"),
        Some(&token),
        Some(&custom_form),
    )
    .await
    .expect(StatusCode::OK);

    let changes = request(
        &app.app,
        "GET",
        &format!("{path}/changes"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    let list = changes.as_array().unwrap();
    let form_change_id = list.iter().find(|item| item["action"] == "form").unwrap()["id"]
        .as_str()
        .unwrap();
    // list 按时间倒序：最新 update 是 t1/t2 -> t2/t3，次新 update 是 null -> t1/t2
    let updates: Vec<&serde_json::Value> = list
        .iter()
        .filter(|item| item["action"] == "update")
        .collect();
    let change_t2_t3 = updates[0]["id"].as_str().unwrap();
    let change_null_to_t1_t2 = updates[1]["id"].as_str().unwrap();

    // 非管理员撤销表单变更与活动编辑均返回 403
    request(
        &app.app,
        "POST",
        &format!("/api/v1/event/changes/{form_change_id}/undo"),
        Some(&outsider_token),
        None,
    )
    .await
    .expect(StatusCode::FORBIDDEN);
    request(
        &app.app,
        "POST",
        &format!("/api/v1/event/changes/{change_t2_t3}/undo"),
        Some(&outsider_token),
        None,
    )
    .await
    .expect(StatusCode::FORBIDDEN);

    // 管理员撤销时间编辑：恢复原值 t1/t2，再撤销恢复 null
    let timestamp =
        |v: &serde_json::Value| chrono::DateTime::parse_from_rfc3339(v.as_str().unwrap()).unwrap();
    let restored = request(
        &app.app,
        "POST",
        &format!("/api/v1/event/changes/{change_t2_t3}/undo"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(timestamp(&restored["startAt"]), timestamp(&json!(t1)));
    assert_eq!(timestamp(&restored["endAt"]), timestamp(&json!(t2)));

    let cleared = request(
        &app.app,
        "POST",
        &format!("/api/v1/event/changes/{change_null_to_t1_t2}/undo"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(cleared.get("startAt"), Some(&serde_json::Value::Null));
    assert_eq!(cleared.get("endAt"), Some(&serde_json::Value::Null));

    // 管理员撤销表单变更成功并恢复原表单字段
    request(
        &app.app,
        "POST",
        &format!("/api/v1/event/changes/{form_change_id}/undo"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    let form_after = request(&app.app, "GET", &format!("{path}/form"), Some(&token), None)
        .await
        .expect(StatusCode::OK);
    assert!(form_after["schema"]["fields"].as_array().unwrap().len() >= 3);
}
