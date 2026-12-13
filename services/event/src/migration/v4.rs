//! 限制同一活动同一邮箱的有效报名数量。

use sea_orm_migration::prelude::*;

/// v4 有效报名唯一索引。
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS ux_registrations_event_email_active ON registrations (event_id, email) WHERE status IN ('approved', 'pending', 'waitlist')",
        ).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("DROP INDEX IF EXISTS ux_registrations_event_email_active")
            .await?;
        Ok(())
    }
}
