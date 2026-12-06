//! Process-wide logging setup.

pub fn init() {
    db_common::logging::init("food_db");
}
