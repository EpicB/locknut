//! Schema migrations.

use sea_orm_migration::{MigrationTrait, MigratorTrait};

mod m20260724_000001_create_users;
mod m20260724_000002_create_refresh_tokens;
mod m20260726_000003_canonical_lowercase_email;
mod m20260726_000004_create_password_reset_codes;
mod m20260727_000005_create_languages;
mod m20260727_000006_create_resource_keys;
mod m20260727_000007_create_resource_values;
mod m20260727_000008_create_lookups;
mod m20260728_000009_create_uploads;
mod m20260921_000010_create_outbox_messages;
mod m20261123_000011_add_session_versions;

/// The migration runner for this crate.
pub struct Migrator;

impl MigratorTrait for Migrator {
    /// The ordered migration set, oldest first.
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20260724_000001_create_users::Migration),
            Box::new(m20260724_000002_create_refresh_tokens::Migration),
            Box::new(m20260726_000003_canonical_lowercase_email::Migration),
            Box::new(m20260726_000004_create_password_reset_codes::Migration),
            Box::new(m20260727_000005_create_languages::Migration),
            Box::new(m20260727_000006_create_resource_keys::Migration),
            Box::new(m20260727_000007_create_resource_values::Migration),
            Box::new(m20260727_000008_create_lookups::Migration),
            Box::new(m20260728_000009_create_uploads::Migration),
            Box::new(m20260921_000010_create_outbox_messages::Migration),
            Box::new(m20261123_000011_add_session_versions::Migration),
        ]
    }
}
