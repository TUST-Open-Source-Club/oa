use super::*;

/// 创建项目请求。
#[derive(Debug, Deserialize)]
pub struct CreateProjectRequest {
    /// 名称。
    pub name: String,
    /// 描述。
    pub description: Option<String>,
}

/// `POST /projects`。
pub async fn create_project(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<Value>), AppError> {
    let user_id = user_id_of(&auth)?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "项目名称需为 1 ~ 64 字符",
            vec![FieldError::new("name", "非法")],
        ));
    }
    let model = repo::create_project(
        &state.db,
        user_id,
        name,
        input.description.as_deref().unwrap_or(""),
        state.now(),
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": model.id, "name": model.name })),
    ))
}

/// `GET /projects`。
pub async fn list_projects(
    State(state): State<SharedState>,
    auth: AuthUser,
) -> Result<Json<Value>, AppError> {
    let user_id = user_id_of(&auth)?;
    let projects = repo::list_projects(&state.db, user_id).await?;
    Ok(Json(json!(projects
        .iter()
        .map(|project| json!({ "id": project.id, "name": project.name, "description": project.description }))
        .collect::<Vec<_>>())))
}

/// 添加成员请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddMembersRequest {
    /// 用户列表。
    pub user_ids: Vec<Uuid>,
}

/// `POST /projects/{id}/members`（管理员）。
pub async fn add_members(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
    Json(input): Json<AddMembersRequest>,
) -> Result<Json<Value>, AppError> {
    let user_id = user_id_of(&auth)?;
    repo::ensure_admin(&state.db, project_id, user_id).await?;
    let mut added = 0;
    for member_id in &input.user_ids {
        repo::add_member(
            &state.db,
            project_id,
            *member_id,
            crate::entity::project_member::ROLE_MEMBER,
            state.now(),
        )
        .await?;
        added += 1;
    }
    Ok(Json(json!({ "added": added })))
}

/// 更新项目请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProjectRequest {
    /// 名称。
    pub name: Option<String>,
    /// 描述。
    pub description: Option<String>,
}

/// `PATCH /projects/{id}`：编辑项目。
pub async fn update_project(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
    Json(input): Json<UpdateProjectRequest>,
) -> Result<Json<Value>, AppError> {
    let user_id = user_id_of(&auth)?;
    let project = repo::find_project(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_PROJECT_NOT_FOUND", "项目不存在"))?;
    ensure_project_admin(&state, &project, user_id).await?;
    if let Some(name) = input.name.as_deref() {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(AppError::unprocessable(
                "TASK_VALIDATION",
                "项目名称需为 1 ~ 64 字符",
                vec![FieldError::new("name", "非法")],
            ));
        }
    }
    let updated = repo::update_project(
        &state.db,
        &project,
        input.name.map(|name| name.trim().to_string()),
        input.description,
    )
    .await?;
    Ok(Json(
        serde_json::json!({ "id": updated.id, "name": updated.name, "description": updated.description }),
    ))
}

/// `DELETE /projects/{id}`：删除项目及其全部任务。
pub async fn delete_project(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let project = repo::find_project(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_PROJECT_NOT_FOUND", "项目不存在"))?;
    ensure_project_admin(&state, &project, user_id).await?;
    repo::delete_project(&state.db, project_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
