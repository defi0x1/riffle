use eyre::WrapErr;
use sqlx::PgPool;

pub async fn record_sent_alerts(pool: &PgPool, chat_id: i64, keys: &[String]) -> eyre::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO sent_alerts (chat_id, alert_key)
        SELECT $1, key FROM UNNEST($2::text[]) AS key
        ON CONFLICT DO NOTHING
        "#,
        chat_id,
        keys,
    )
    .execute(pool)
    .await
    .wrap_err_with(|| format!("Recording {} sent alerts", keys.len()))?;

    Ok(())
}

pub async fn rearm_alerts(pool: &PgPool, chat_id: i64, keys: &[String]) -> eyre::Result<()> {
    sqlx::query!(
        "DELETE FROM sent_alerts WHERE chat_id = $1 AND alert_key = ANY($2)",
        chat_id,
        keys,
    )
    .execute(pool)
    .await
    .wrap_err_with(|| format!("Re-arming {} alerts", keys.len()))?;

    Ok(())
}
