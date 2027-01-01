//! Databases reached through a driver or protocol of their own instead of SQLx.

pub(crate) mod clickhouse;
pub(crate) mod jdbc;
pub(crate) mod mongo;
pub(crate) mod oracle;
pub(crate) mod snowflake;
