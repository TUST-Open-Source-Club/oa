use super::*;
use sea_orm::TransactionTrait;

/// `GET /boards/{id}/export`：导出看板 JSON。
pub async fn export_board(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let columns = repo::list_columns_by_board(&state.db, board_id).await?;
    let labels = repo::list_labels(&state.db, board_id).await?;
    let filter = repo::TaskFilter::default();
    let tasks = repo::list_tasks_by_board(&state.db, board_id, &filter, state.now()).await?;
    let mut task_rows = Vec::with_capacity(tasks.len());
    for model in &tasks {
        let dto = task_dto(&state, model).await?;
        let index = columns
            .iter()
            .position(|column| column.id == model.column_id)
            .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
        task_rows.push(json!({
            "title": dto.title,
            "descriptionMd": dto.description_md,
            "priority": dto.priority,
            "dueAt": dto.due_at,
            "startAt": dto.start_at,
            "estimatedMinutes": dto.estimated_minutes,
            "column": columns[index].name,
            "columnIndex": index,
            "labels": dto.labels.iter().map(|label| label.name.clone()).collect::<Vec<_>>(),
            "assigneeIds": dto.assignee_ids,
        }));
    }
    let column_rows: Vec<Value> = columns
        .iter()
        .map(|column| {
            json!({
                "name": column.name,
                "position": column.position,
                "isDone": column.is_done,
                "wipLimit": column.wip_limit,
            })
        })
        .collect();
    let label_rows: Vec<Value> = labels
        .iter()
        .map(|label| json!({ "name": label.name, "color": label.color }))
        .collect();
    Ok(Json(json!({
        "format": "club-oa.task/board",
        "version": 1,
        "board": { "name": board.name, "swimlane": board.swimlane },
        "columns": column_rows,
        "labels": label_rows,
        "tasks": task_rows,
    })))
}

/// 导入看板（接受本服务导出格式或 Planka 导出）。
pub async fn import_board(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
    Json(input): Json<Value>,
) -> Result<(StatusCode, Json<Value>), AppError> {
    let user_id = user_id_of(&auth)?;
    let project = repo::find_project(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_PROJECT_NOT_FOUND", "项目不存在"))?;
    ensure_project_admin(&state, &project, user_id).await?;

    let board_name = input["board"]["name"]
        .as_str()
        .or_else(|| input["boardName"].as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("导入看板")
        .to_string();

    let swimlane = input["board"]
        .get("swimlane")
        .map_or(Some("none"), Value::as_str)
        .filter(|value| valid_swimlane(value))
        .ok_or_else(|| invalid("swimlane"))?;
    let defaults = [
        json!({"name":"待办"}),
        json!({"name":"进行中"}),
        json!({"name":"已完成","isDone":true}),
    ];
    let columns = input["columns"]
        .as_array()
        .or_else(|| input["lists"].as_array())
        .filter(|rows| !rows.is_empty())
        .map_or(defaults.as_slice(), Vec::as_slice);
    // 按 position 建列，但 columnIndex 始终指向原始数组。
    let mut order: Vec<_> = (0..columns.len()).collect();
    order.sort_by_key(|&index| columns[index]["position"].as_i64().unwrap_or(0));
    let mut created_columns = Vec::with_capacity(columns.len());
    let mut by_index = vec![0; columns.len()];

    let now = state.now();
    let txn = state.db.begin().await.map_err(repo::map_db_err)?;
    let board = repo::create_board(&txn, project_id, &board_name, now).await?;
    if swimlane != board.swimlane {
        repo::set_board_swimlane(&txn, &board, swimlane).await?;
    }
    for index in order {
        let row = &columns[index];
        let name = row["name"].as_str().unwrap_or("列");
        let done = row["isDone"].as_bool().unwrap_or(false);
        let column = repo::create_column_with(&txn, project_id, board.id, name, done, now).await?;
        if let Some(limit) = positive_int(row, "wipLimit", 99)? {
            repo::set_column_wip(&txn, &column, Some(limit)).await?;
        }
        by_index[index] = created_columns.len();
        created_columns.push((name.to_string(), column.id));
    }

    let mut label_ids = std::collections::HashMap::new();
    if let Some(rows) = input["labels"].as_array() {
        for row in rows {
            let name = row["name"].as_str().unwrap_or("标签");
            let color = row["color"].as_str().unwrap_or("#5E6AD2");
            let label = repo::create_label(&txn, board.id, name, color, now).await?;
            label_ids.insert(name, label.id);
        }
    }

    let (tasks, title, description, column, labels) = if let Some(tasks) = input["tasks"].as_array()
    {
        (
            tasks.as_slice(),
            "title",
            "descriptionMd",
            "column",
            "labels",
        )
    } else {
        (
            input["cards"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default(),
            "name",
            "description",
            "listName",
            "labelNames",
        )
    };
    for row in tasks {
        let priority = row
            .get("priority")
            .map_or(Some("normal"), Value::as_str)
            .filter(|value| matches!(*value, "low" | "normal" | "high" | "urgent"))
            .ok_or_else(|| invalid("priority"))?;
        let estimated = positive_int(row, "estimatedMinutes", 14400)?;
        let target = row["columnIndex"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|index| by_index.get(index))
            .map(|&i| &created_columns[i])
            .or_else(|| {
                created_columns
                    .iter()
                    .find(|(name, _)| row[column].as_str() == Some(name.as_str()))
            })
            .unwrap_or(&created_columns[0])
            .1;
        let mut seen = std::collections::HashSet::new();
        let assignees: Vec<Uuid> = row["assigneeIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str()?.parse().ok())
            .filter(|id| seen.insert(*id))
            .collect();
        let model = repo::create_task(
            &txn,
            project_id,
            target,
            row[title].as_str().unwrap_or("未命名卡片"),
            row[description].as_str().unwrap_or(""),
            assignees.first().copied(),
            priority,
            parse_time(&row["dueAt"]),
            parse_time(&row["startAt"]),
            user_id,
            now,
        )
        .await?;
        if !assignees.is_empty() {
            repo::set_task_assignees(&txn, model.id, &assignees, now).await?;
        }
        if estimated.is_some() {
            repo::set_task_estimate(&txn, &model, estimated).await?;
        }
        for name in row[labels]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(label_id) = label_ids.get(name) {
                repo::attach_label(&txn, model.id, *label_id).await?;
            }
        }
    }
    txn.commit().await.map_err(repo::map_db_err)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "boardId": board.id, "tasks": tasks.len() })),
    ))
}

fn invalid(field: &str) -> AppError {
    AppError::unprocessable("TASK_VALIDATION", format!("无效的 {field}"), vec![])
}

fn positive_int(row: &Value, field: &str, max: i32) -> Result<Option<i32>, AppError> {
    if row[field].is_null() {
        return Ok(None);
    }
    row[field]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| (1..=max).contains(n))
        .map(Some)
        .ok_or_else(|| invalid(field))
}

fn parse_time(value: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|time| time.to_utc())
}
