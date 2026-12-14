use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    food_db::app::run().await
}
