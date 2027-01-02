#![allow(dead_code)]
mod schema;
mod schema_queries;

use schema::*;
use schema_queries::*;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = sqlx::PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    sqlx::query("INSERT INTO users (email) VALUES ('a@b.c')")
        .execute(&db)
        .await?;
    let mut user = get_user(&db, 1).await?.ok_or("no user")?;
    assert_eq!(user.plan, Plan::Free);
    user.email = "d@e.f".into();
    user.plan = Plan::Pro;
    user.tags = vec!["x".into(), "y".into()];
    user.avatar = Some(b"hi".to_vec());
    assert!(update_user(&db, &user).await?);
    user.email = "g@h.i".into();
    user.name = "another".into();
    let second = insert_user(&db, &user).await?;
    assert_eq!((second.id, second.plan, second.tags.len()), (2, Plan::Pro, 2));
    assert_eq!(get_user(&db, 1).await?.ok_or("no user")?.email, "d@e.f");
    assert!(delete_user(&db, 2).await?);
    assert!(get_user(&db, 2).await?.is_none());
    Ok(())
}
