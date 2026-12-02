use std::time::Duration;

use sea_orm::{
    ActiveValue, DatabaseBackend, DatabaseConnection, DbErr, IntoMockRow, MockDatabase, RuntimeErr,
    Value,
};

use super::*;
use crate::core::enums::UserRole;
use crate::core::settings::config::RedisSettings;
use crate::infrastructure::persistence::MAX_PAGE_SIZE;
use crate::web::middlewares::current_user::CurrentUser;

/// A category name in the shape a caller supplies it: mixed case, so the lowercasing that
/// makes one key out of two spellings is visible in the assertions.
const MIXED_CASE_CATEGORY: &str = "Country";

#[track_caller]
fn parsed(raw: &str) -> LookupType {
    match LookupType::parse(raw) {
        Ok(category) => category,
        Err(error) => panic!("{raw:?} is a valid category but was rejected as {error:?}"),
    }
}

/// The administrator proof every write below needs. Building it *is* the authorization check
/// (§9): there is no other constructor, so a test cannot call a write path without performing
/// it, and neither can a handler.
#[track_caller]
fn admin() -> AdminActor {
    match AdminActor::elevate(&CurrentUser {
        user_id: 7,
        role: UserRole::Admin,
    }) {
        Ok(actor) => actor,
        Err(error) => panic!("an administrator failed to elevate: {error:?}"),
    }
}

/// A handle to a port nothing listens on, so every cache call in this module fails open —
/// which makes these tests exercise the *degraded* path deliberately rather than depending on
/// a Redis being up. The read therefore always misses (and always queries), and the
/// invalidation is always a no-op plus a `WARN`.
async fn dead_cache() -> RedisHandle {
    let settings = RedisSettings {
        url: "redis://127.0.0.1:1".to_owned(),
        connect_timeout_secs: 1,
    };

    match RedisHandle::connect(&settings).await {
        Ok(handle) => handle,
        Err(error) => {
            panic!("the tolerant connect hands back a handle for a dead port: {error:?}")
        }
    }
}

/// One stored row, every column populated so a conversion or an active model can be checked
/// for what it *drops* as well as what it keeps.
fn stored_row() -> lookup::Model {
    lookup::Model {
        lookup_id: 42,
        lookup_type: "country".to_owned(),
        code: "pt".to_owned(),
        name: "Portugal".to_owned(),
        created_on: chrono::Utc::now(),
        created_by: "7".to_owned(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
    }
}

/// One stored language, in the shape the write paths read back. `is_default` and
/// `language_id` are parameters because the set-default tests need two distinguishable rows,
/// one of which holds the flag.
fn stored_language(id: i64, code: &str, is_default: bool) -> language::Model {
    language::Model {
        language_id: id,
        code: code.to_owned(),
        name: "Portuguese".to_owned(),
        is_rtl: false,
        is_default,
        created_on: chrono::Utc::now(),
        created_by: "7".to_owned(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
    }
}

/// A service over a mock connection that answers each appended result set in order, and a
/// cache that is not there. The connection comes back so a test can read the statements out.
async fn service_over<M: IntoMockRow>(
    rows: Vec<Vec<M>>,
) -> (ReferenceDataService, DatabaseConnection) {
    let mut db = MockDatabase::new(DatabaseBackend::Postgres);
    for result in rows {
        db = db.append_query_results([result]);
    }
    let conn = db.into_connection();

    let service =
        ReferenceDataService::new(RepositoryFactory::new(conn.clone()), dead_cache().await);

    (service, conn)
}

/// Every SQL statement the mock connection saw, flattened across transactions.
fn statements(conn: DatabaseConnection) -> Vec<String> {
    conn.into_transaction_log()
        .iter()
        .flat_map(|entry| entry.statements().iter().map(|s| s.sql.clone()))
        .collect()
}

/// Every statement with its **bound values** appended, flattened across transactions.
fn statements_with_values(conn: DatabaseConnection) -> Vec<String> {
    conn.into_transaction_log()
        .iter()
        .flat_map(|entry| {
            entry
                .statements()
                .iter()
                .map(|s| format!("{} -- {:?}", s.sql, s.values))
        })
        .collect()
}

/// The assignment list of the one `UPDATE` in `sql` — everything between `SET` and `WHERE`.
#[track_caller]
fn set_clause(sql: &[String]) -> String {
    let update = sql
        .iter()
        .find(|statement| statement.starts_with("UPDATE"))
        .expect("the write issued an UPDATE");

    let (_, after_set) = update
        .split_once(" SET ")
        .expect("an UPDATE carries a SET clause");
    let (assignments, _) = after_set
        .split_once(" WHERE ")
        .expect("an UPDATE by primary key carries a WHERE clause");

    assignments.to_owned()
}

#[test]
fn the_category_key_is_the_exact_literal_the_spec_names() {
    assert_eq!(lookups_cache_key(&parsed("country")), "lookup:v1:country");
    assert_eq!(
        lookups_cache_key(&parsed("unit_of_measure")),
        "lookup:v1:unit_of_measure"
    );
}

#[test]
fn two_spellings_of_one_category_address_one_cache_entry() {
    assert_eq!(
        lookups_cache_key(&parsed(MIXED_CASE_CATEGORY)),
        lookups_cache_key(&parsed("COUNTRY"))
    );
}

#[test]
fn the_variable_segment_of_the_category_key_is_the_last_one() {
    let category = parsed(MIXED_CASE_CATEGORY);
    let key = lookups_cache_key(&category);

    let (namespace, variable) = key
        .rsplit_once(':')
        .expect("the category key carries a separator");

    assert_eq!(
        namespace, "lookup:v1",
        "the literal part precedes the category"
    );
    assert_eq!(
        variable,
        category.as_str(),
        "everything after the final separator is exactly the validated category"
    );
}

#[test]
fn the_lookup_key_space_cannot_collide_with_the_i18n_or_limiter_families() {
    let key = lookups_cache_key(&parsed("country"));

    assert!(key.starts_with("lookup:"));
    for family in ["i18n:", "rl:", "rlf:", "rlg:", "rlp:"] {
        assert!(!key.starts_with(family), "{key} collides with {family}");
    }
}

#[test]
fn the_cache_lifetime_is_shared_with_the_localization_reads_and_is_at_least_one_second() {
    assert!(RESOURCE_CACHE_TTL >= Duration::from_secs(1));
}

#[test]
fn the_creation_model_sets_the_category_and_leaves_every_audit_column_unset() {
    let model = creation_model(&parsed(MIXED_CASE_CATEGORY), "pt", "Portugal");

    assert!(matches!(model.lookup_type, ActiveValue::Set(ref t) if t == "country"));
    assert!(matches!(model.code, ActiveValue::Set(ref c) if c == "pt"));
    assert!(matches!(model.name, ActiveValue::Set(ref n) if n == "Portugal"));
    assert!(matches!(model.lookup_id, ActiveValue::NotSet));
    assert!(matches!(model.created_on, ActiveValue::NotSet));
    assert!(matches!(model.created_by, ActiveValue::NotSet));
    assert!(matches!(model.updated_on, ActiveValue::NotSet));
    assert!(matches!(model.updated_by, ActiveValue::NotSet));
    assert!(matches!(model.is_deleted, ActiveValue::NotSet));
    assert!(matches!(model.deleted_on, ActiveValue::NotSet));
}

#[test]
fn the_update_model_never_carries_the_category() {
    let model = update_model(42, "pt", "Portugal");

    assert!(
        matches!(model.lookup_type, ActiveValue::NotSet),
        "the update path put the category in the active model; a lookup can now change \
         category and §7's single-key invalidation is wrong"
    );
    assert!(matches!(model.lookup_id, ActiveValue::Set(42)));
    assert!(matches!(model.code, ActiveValue::Set(ref c) if c == "pt"));
    assert!(matches!(model.name, ActiveValue::Set(ref n) if n == "Portugal"));
    assert!(matches!(model.updated_on, ActiveValue::NotSet));
    assert!(matches!(model.updated_by, ActiveValue::NotSet));
}

#[test]
fn a_non_database_error_passes_through_unmapped() {
    assert!(matches!(
        map_unique_violation(AppError::NotFound),
        AppError::NotFound
    ));
    assert!(matches!(
        map_unique_violation(AppError::Forbidden),
        AppError::Forbidden
    ));
}

#[test]
fn a_database_error_that_is_not_a_unique_violation_stays_a_database_error() {
    let err = AppError::Database(DbErr::Query(RuntimeErr::Internal("connection lost".into())));

    assert!(matches!(map_unique_violation(err), AppError::Database(_)));
}

#[tokio::test]
async fn an_empty_category_is_one_ordered_soft_delete_filtered_read() {
    let (service, conn) = service_over(vec![Vec::<lookup::Model>::new()]).await;

    let entries = service
        .lookups(&parsed(MIXED_CASE_CATEGORY))
        .await
        .expect("an unknown category is not an error");

    assert!(
        entries.is_empty(),
        "an unknown category answers an empty array, not a 404: {entries:?}"
    );

    let sql = statements(conn);
    assert_eq!(
        sql.len(),
        1,
        "the read issued more than one statement: {sql:?}"
    );
    assert!(
        sql[0].contains(r#""lookups"."is_deleted""#),
        "the D16 predicate is absent from the category read:\n{}",
        sql[0]
    );
    assert!(
        sql[0].contains(r#""lookups"."lookup_type" = $1"#),
        "the category is not a bound parameter:\n{}",
        sql[0]
    );
    assert!(
        sql[0].contains(r#"ORDER BY "lookups"."name" ASC, "lookups"."lookup_id" ASC"#),
        "the (name, lookup_id) order is missing or reversed:\n{}",
        sql[0]
    );
}

#[tokio::test]
async fn an_update_against_an_absent_id_is_not_found_and_writes_nothing() {
    let (service, conn) = service_over(vec![Vec::<lookup::Model>::new()]).await;

    let error = service
        .update_lookup(&admin(), 42, "pt", "Portugal")
        .await
        .expect_err("no live row has that id");

    assert!(matches!(error, AppError::NotFound));

    let sql = statements(conn);
    assert_eq!(sql.len(), 1, "the absent-id path wrote something: {sql:?}");
    assert!(
        sql[0].starts_with("SELECT"),
        "the one statement was not the lookup: {sql:?}"
    );
}

#[tokio::test]
async fn a_delete_against_an_absent_id_is_not_found_and_writes_nothing() {
    let (service, conn) = service_over(vec![Vec::<lookup::Model>::new()]).await;

    let error = service
        .delete_lookup(&admin(), 42)
        .await
        .expect_err("no live row has that id");

    assert!(matches!(error, AppError::NotFound));

    let sql = statements(conn);
    assert_eq!(sql.len(), 1, "the absent-id path wrote something: {sql:?}");
}

#[tokio::test]
async fn the_emitted_update_names_the_two_editable_columns_and_never_the_category() {
    let (service, conn) = service_over(vec![vec![stored_row()], vec![stored_row()]]).await;

    let updated = service
        .update_lookup(&admin(), 42, "pt", "Portugal")
        .await
        .expect("the row resolves and the update lands");

    assert_eq!(updated.id, 42);

    let assignments = set_clause(&statements(conn));

    assert!(
        !assignments.contains(r#""lookup_type""#),
        "the emitted UPDATE assigns the category, so a lookup can change category:\n\
         {assignments}"
    );
    assert!(
        assignments.contains(r#""code""#),
        "the code is not updated:\n{assignments}"
    );
    assert!(
        assignments.contains(r#""name""#),
        "the name is not updated:\n{assignments}"
    );
    assert!(
        assignments.contains(r#""updated_on""#) && assignments.contains(r#""updated_by""#),
        "the update audit was not stamped:\n{assignments}"
    );
}

#[tokio::test]
async fn a_retire_sets_the_soft_delete_columns_rather_than_deleting_the_row() {
    let (service, conn) = service_over(vec![vec![stored_row()], vec![stored_row()]]).await;

    service
        .delete_lookup(&admin(), 42)
        .await
        .expect("the row resolves and the retire lands");

    let sql = statements(conn);
    assert!(
        !sql.iter().any(|statement| statement.starts_with("DELETE")),
        "the retire issued a hard DELETE: {sql:?}"
    );

    let assignments = set_clause(&sql);
    assert!(
        assignments.contains(r#""is_deleted""#) && assignments.contains(r#""deleted_on""#),
        "the soft-delete columns were not set:\n{assignments}"
    );
    assert!(
        assignments.contains(r#""updated_on""#) && assignments.contains(r#""updated_by""#),
        "the retire did not stamp the update audit, so a soft delete has no author:\n\
         {assignments}"
    );
}

#[tokio::test]
async fn a_create_inserts_once_and_opens_no_transaction() {
    let (service, conn) = service_over(vec![vec![stored_row()]]).await;

    let created = service
        .create_lookup(&admin(), &parsed(MIXED_CASE_CATEGORY), "pt", "Portugal")
        .await
        .expect("the insert lands");

    assert_eq!(created.code, "pt");

    let sql = statements(conn);
    assert_eq!(
        sql.len(),
        1,
        "the create issued more than the insert: {sql:?}"
    );
    assert!(
        sql[0].starts_with("INSERT"),
        "the one statement was not the insert: {sql:?}"
    );
    assert!(
        !sql.iter().any(|s| s.eq_ignore_ascii_case("BEGIN")),
        "a single-statement write opened a transaction: {sql:?}"
    );
}

#[tokio::test]
async fn an_unreachable_cache_does_not_fail_any_path() {
    let (service, _conn) = service_over(vec![Vec::new(), vec![stored_row()]]).await;

    assert!(service.lookups(&parsed("country")).await.is_ok());
    assert!(
        service
            .create_lookup(&admin(), &parsed("country"), "pt", "Portugal")
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_stored_category_that_cannot_re_validate_skips_the_forget_without_failing() {
    let (service, _conn) = service_over(vec![Vec::<lookup::Model>::new()]).await;

    service.forget_category("not a valid category", 42).await;
}

#[track_caller]
fn lang(raw: &str) -> LanguageCode {
    match LanguageCode::parse(raw) {
        Ok(code) => code,
        Err(error) => panic!("{raw:?} is a valid language code but was rejected as {error:?}"),
    }
}

#[test]
fn the_language_creation_model_forces_the_default_flag_false() {
    let model = language_creation_model(&lang("PT"), "Portuguese", false);

    assert!(
        matches!(model.is_default, ActiveValue::Set(false)),
        "a create can set the default flag, so §16 decision 3 is no longer enforced here"
    );
    assert!(
        matches!(model.code, ActiveValue::Set(ref c) if c == "pt"),
        "the code was not the lowercased one the newtype holds"
    );
    assert!(matches!(model.name, ActiveValue::Set(ref n) if n == "Portuguese"));
    assert!(matches!(model.is_rtl, ActiveValue::Set(false)));

    assert!(matches!(model.language_id, ActiveValue::NotSet));
    assert!(matches!(model.created_on, ActiveValue::NotSet));
    assert!(matches!(model.created_by, ActiveValue::NotSet));
    assert!(matches!(model.updated_on, ActiveValue::NotSet));
    assert!(matches!(model.updated_by, ActiveValue::NotSet));
    assert!(matches!(model.is_deleted, ActiveValue::NotSet));
    assert!(matches!(model.deleted_on, ActiveValue::NotSet));
}

#[test]
fn the_language_update_model_carries_neither_the_code_nor_the_default_flag() {
    let model = language_update_model(3, "Português", true);

    assert!(
        matches!(model.code, ActiveValue::NotSet),
        "the update path put the code in the active model; a language's address is now \
         mutable and its catalogue cache key can be stranded"
    );
    assert!(
        matches!(model.is_default, ActiveValue::NotSet),
        "the update path can move the default flag without clearing the incumbent, which \
         ux_languages_single_default refuses"
    );
    assert!(matches!(model.language_id, ActiveValue::Set(3)));
    assert!(matches!(model.name, ActiveValue::Set(ref n) if n == "Português"));
    assert!(matches!(model.is_rtl, ActiveValue::Set(true)));
    assert!(matches!(model.updated_on, ActiveValue::NotSet));
    assert!(matches!(model.updated_by, ActiveValue::NotSet));
}

#[test]
fn the_flag_model_moves_the_flag_and_disturbs_nothing_else() {
    for flag in [true, false] {
        let model = default_flag_model(9, flag);

        assert!(matches!(model.language_id, ActiveValue::Set(9)));
        assert!(matches!(model.is_default, ActiveValue::Set(f) if f == flag));
        assert!(matches!(model.code, ActiveValue::NotSet));
        assert!(matches!(model.name, ActiveValue::NotSet));
        assert!(matches!(model.is_rtl, ActiveValue::NotSet));
        assert!(matches!(model.is_deleted, ActiveValue::NotSet));
    }
}

#[test]
fn the_language_summary_keeps_the_four_wire_fields_and_drops_the_rest() {
    let summary = language_summary(stored_language(1, "pt", true));

    assert_eq!(summary.code, "pt");
    assert_eq!(summary.name, "Portuguese");
    assert!(!summary.is_rtl);
    assert!(
        summary.is_default,
        "the stored flag did not reach the wire shape"
    );
}

#[tokio::test]
async fn a_language_create_inserts_once_opens_no_transaction_and_writes_a_false_flag() {
    let (service, conn) = service_over(vec![vec![stored_language(1, "pt", false)]]).await;

    let created = service
        .create_language(&admin(), &lang("pt"), "Portuguese", false)
        .await
        .expect("the insert lands");

    assert_eq!(created.code, "pt");
    assert!(!created.is_default);

    let sql = statements_with_values(conn);
    assert_eq!(
        sql.len(),
        1,
        "the create issued more than the insert: {sql:?}"
    );
    assert!(
        sql[0].starts_with("INSERT"),
        "the one statement was not the insert: {sql:?}"
    );
    assert!(
        !sql.iter().any(|s| s.starts_with("BEGIN")),
        "a single-statement write opened a transaction: {sql:?}"
    );
    assert!(
        sql[0].contains("Bool(Some(false))"),
        "the insert did not bind a false default flag; §16 decision 3 is not enforced on the \
         wire to Postgres:\n{}",
        sql[0]
    );
}

#[tokio::test]
async fn a_language_update_against_an_absent_code_is_not_found_and_writes_nothing() {
    let (service, conn) = service_over(vec![Vec::<language::Model>::new()]).await;

    let error = service
        .update_language(&admin(), &lang("pt"), "Portuguese", false)
        .await
        .expect_err("no live language has that code");

    assert!(matches!(error, AppError::NotFound));

    let sql = statements(conn);
    assert_eq!(
        sql.len(),
        1,
        "the absent-code path wrote something: {sql:?}"
    );
    assert!(
        sql[0].starts_with("SELECT") && !sql[0].contains(r#""languages"."is_deleted" = TRUE"#),
        "the one statement was not the soft-delete-filtered lookup: {sql:?}"
    );
}

#[tokio::test]
async fn the_emitted_language_update_names_the_two_editable_columns_and_neither_of_the_others() {
    let (service, conn) = service_over(vec![
        vec![stored_language(1, "pt", false)],
        vec![stored_language(1, "pt", false)],
    ])
    .await;

    let updated = service
        .update_language(&admin(), &lang("pt"), "Português", true)
        .await
        .expect("the language resolves and the update lands");

    assert_eq!(updated.code, "pt");

    let assignments = set_clause(&statements(conn));

    assert!(
        !assignments.contains(r#""code""#),
        "the emitted UPDATE assigns the code, so a language's address is mutable:\n\
         {assignments}"
    );
    assert!(
        !assignments.contains(r#""is_default""#),
        "the emitted UPDATE assigns the default flag outside the transaction that clears the \
         incumbent:\n{assignments}"
    );
    assert!(
        assignments.contains(r#""name""#) && assignments.contains(r#""is_rtl""#),
        "the two editable columns are not updated:\n{assignments}"
    );
    assert!(
        assignments.contains(r#""updated_on""#) && assignments.contains(r#""updated_by""#),
        "the update audit was not stamped:\n{assignments}"
    );
}

#[tokio::test]
async fn a_language_retire_soft_deletes_and_touches_no_translation_table() {
    let (service, conn) = service_over(vec![
        vec![stored_language(1, "pt", false)],
        vec![stored_language(1, "pt", false)],
    ])
    .await;

    service
        .delete_language(&admin(), &lang("pt"))
        .await
        .expect("the language resolves and the retire lands");

    let sql = statements(conn);
    assert!(
        !sql.iter().any(|statement| statement.starts_with("DELETE")),
        "the retire issued a hard DELETE: {sql:?}"
    );
    assert!(
        !sql.iter().any(|s| s.contains("resource_values")),
        "the retire cascaded into the translations, which §6 says it must not: {sql:?}"
    );

    let assignments = set_clause(&sql);
    assert!(
        assignments.contains(r#""is_deleted""#) && assignments.contains(r#""deleted_on""#),
        "the soft-delete columns were not set:\n{assignments}"
    );
    assert!(
        assignments.contains(r#""updated_on""#) && assignments.contains(r#""updated_by""#),
        "the retire did not stamp the update audit, so a soft delete has no author:\n\
         {assignments}"
    );
}

#[tokio::test]
async fn a_language_delete_against_an_absent_code_is_not_found_and_writes_nothing() {
    let (service, conn) = service_over(vec![Vec::<language::Model>::new()]).await;

    let error = service
        .delete_language(&admin(), &lang("pt"))
        .await
        .expect_err("no live language has that code");

    assert!(matches!(error, AppError::NotFound));
    assert_eq!(
        statements(conn).len(),
        1,
        "the absent-code path wrote something"
    );
}

#[tokio::test]
async fn setting_the_default_clears_the_incumbent_before_setting_the_nominee() {
    let (service, conn) = service_over(vec![
        vec![stored_language(2, "pt", false)],
        vec![stored_language(1, "en", true)],
        vec![stored_language(1, "en", false)],
        vec![stored_language(2, "pt", true)],
    ])
    .await;

    service
        .set_default_language(&admin(), &lang("pt"))
        .await
        .expect("both rows resolve and the transition commits");

    let sql = statements_with_values(conn);

    assert!(
        sql.first().is_some_and(|s| s.starts_with("BEGIN")),
        "the two-row write did not open a transaction, so a failure between them leaves the \
         process with no default: {sql:?}"
    );
    assert!(
        sql.last().is_some_and(|s| s.starts_with("COMMIT")),
        "the transition did not commit: {sql:?}"
    );

    let updates: Vec<&String> = sql.iter().filter(|s| s.starts_with("UPDATE")).collect();
    assert_eq!(updates.len(), 2, "a transition is two updates: {sql:?}");
    assert!(
        updates[0].contains("Bool(Some(false))"),
        "the first UPDATE did not clear a flag; setting before clearing violates \
         ux_languages_single_default mid-transaction:\n{}",
        updates[0]
    );
    assert!(
        updates[0].contains("BigInt(Some(1))"),
        "the clear did not target the incumbent:\n{}",
        updates[0]
    );
    assert!(
        updates[1].contains("Bool(Some(true))") && updates[1].contains("BigInt(Some(2))"),
        "the second UPDATE did not set the flag on the nominee:\n{}",
        updates[1]
    );
}

#[tokio::test]
async fn setting_the_default_on_the_language_that_already_holds_it_writes_nothing() {
    let (service, conn) = service_over(vec![
        vec![stored_language(1, "pt", true)],
        vec![stored_language(1, "pt", true)],
    ])
    .await;

    service
        .set_default_language(&admin(), &lang("pt"))
        .await
        .expect("nominating the current default is a success");

    let sql = statements(conn);
    assert!(
        !sql.iter().any(|s| s.starts_with("UPDATE")),
        "the no-op issued an UPDATE: {sql:?}"
    );
    assert!(
        sql.iter().any(|s| s.eq_ignore_ascii_case("COMMIT")),
        "the empty transaction was not terminated, which UnitOfWork::drop logs at error: \
         {sql:?}"
    );
}

#[tokio::test]
async fn setting_the_default_with_no_incumbent_issues_only_the_set() {
    let (service, conn) = service_over(vec![
        vec![stored_language(2, "pt", false)],
        Vec::new(),
        vec![stored_language(2, "pt", true)],
    ])
    .await;

    service
        .set_default_language(&admin(), &lang("pt"))
        .await
        .expect("a first default is a transition like any other");

    let sql = statements_with_values(conn);
    let updates: Vec<&String> = sql.iter().filter(|s| s.starts_with("UPDATE")).collect();

    assert_eq!(updates.len(), 1, "the empty clear still wrote: {sql:?}");
    assert!(
        updates[0].contains("Bool(Some(true))"),
        "the one UPDATE was not the set:\n{}",
        updates[0]
    );
}

#[tokio::test]
async fn setting_the_default_on_an_absent_code_rolls_back_without_writing() {
    let (service, conn) = service_over(vec![Vec::<language::Model>::new()]).await;

    let error = service
        .set_default_language(&admin(), &lang("pt"))
        .await
        .expect_err("no live language has that code");

    assert!(matches!(error, AppError::NotFound));

    let sql = statements(conn);
    assert!(
        !sql.iter().any(|s| s.starts_with("UPDATE")),
        "the absent-code path wrote something: {sql:?}"
    );
    assert!(
        sql.iter().any(|s| s.eq_ignore_ascii_case("ROLLBACK")),
        "the failed transition did not roll back: {sql:?}"
    );
    assert!(
        !sql.iter().any(|s| s.eq_ignore_ascii_case("COMMIT")),
        "the failed transition committed: {sql:?}"
    );
}

#[tokio::test]
async fn an_unreachable_cache_does_not_fail_any_language_path() {
    let (service, _conn) = service_over(vec![
        vec![stored_language(1, "pt", false)],
        vec![stored_language(1, "pt", false)],
        vec![stored_language(1, "pt", false)],
        vec![stored_language(1, "pt", false)],
        vec![stored_language(1, "pt", false)],
        vec![stored_language(1, "pt", true)],
    ])
    .await;

    assert!(
        service
            .create_language(&admin(), &lang("pt"), "Portuguese", false)
            .await
            .is_ok()
    );
    assert!(
        service
            .update_language(&admin(), &lang("pt"), "Português", false)
            .await
            .is_ok()
    );
    assert!(service.delete_language(&admin(), &lang("pt")).await.is_ok());
}

/// One stored resource key. `resource_key` declares no `updated_*` columns, which is why this
/// model has four fewer fields than its siblings and why a retire of one stamps no edit audit.
fn stored_key(id: i64, key: &str) -> resource_key::Model {
    resource_key::Model {
        resource_key_id: id,
        key: key.to_owned(),
        created_on: chrono::Utc::now(),
        created_by: "7".to_owned(),
        is_deleted: false,
        deleted_on: None,
    }
}

/// One stored translation, addressed by the `(language_id, resource_key_id)` pair
/// `ux_resource_values_language_key` covers.
fn stored_value(
    id: i64,
    language_id: i64,
    resource_key_id: i64,
    value: &str,
) -> resource_value::Model {
    resource_value::Model {
        resource_value_id: id,
        language_id,
        resource_key_id,
        value: value.to_owned(),
        created_on: chrono::Utc::now(),
        created_by: "7".to_owned(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
    }
}

/// One request entry, in the validated shape the handler hands the service.
#[track_caller]
fn translation(code: &str, value: &str) -> Translation {
    Translation {
        lang: lang(code),
        value: value.to_owned(),
    }
}

/// A [`LiveLanguages`] over `(language_id, code)` pairs, for the helpers that take one and
/// touch no database.
#[track_caller]
fn live_languages_of(pairs: &[(i64, &str)]) -> LiveLanguages {
    LiveLanguages {
        by_code: pairs
            .iter()
            .map(|(id, code)| (lang(code).as_str().to_owned(), *id))
            .collect(),
        by_id: pairs.iter().map(|(id, code)| (*id, lang(code))).collect(),
    }
}

/// The `num_items` row `Repository::get_data_table`'s `COUNT(*)` reads back.
fn count_row(total: i64) -> BTreeMap<String, Value> {
    BTreeMap::from([("num_items".to_owned(), Value::BigInt(Some(total)))])
}

/// A service over a mock connection whose result sets the caller appends itself.
async fn service_over_plan(
    plan: impl FnOnce(MockDatabase) -> MockDatabase,
) -> (ReferenceDataService, DatabaseConnection) {
    let conn = plan(MockDatabase::new(DatabaseBackend::Postgres)).into_connection();

    let service =
        ReferenceDataService::new(RepositoryFactory::new(conn.clone()), dead_cache().await);

    (service, conn)
}

#[test]
fn the_search_pattern_escapes_both_wildcards_and_the_escape_character_itself() {
    assert_eq!(key_search_pattern("GENERAL"), "%GENERAL%");
    assert_eq!(key_search_pattern("100%"), r"%100\%%");
    assert_eq!(key_search_pattern("a_b"), r"%a\_b%");
    assert_eq!(key_search_pattern(r"\"), r"%\\%");
    assert_eq!(key_search_pattern(r"\%"), r"%\\\%%");
    assert_eq!(key_search_pattern(""), "%%");
}

#[test]
fn the_key_creation_model_writes_the_key_verbatim_and_stamps_nothing() {
    let model = key_creation_model("  General_Save  ");

    assert_eq!(model.key, ActiveValue::Set("  General_Save  ".to_owned()));
    assert_eq!(model.created_on, ActiveValue::NotSet);
    assert_eq!(model.created_by, ActiveValue::NotSet);
    assert_eq!(model.is_deleted, ActiveValue::NotSet);
}

#[test]
fn the_value_update_model_carries_neither_foreign_key() {
    let model = value_update_model(9, "Guardar");

    assert_eq!(model.resource_value_id, ActiveValue::Set(9));
    assert_eq!(model.value, ActiveValue::Set("Guardar".to_owned()));
    assert_eq!(model.language_id, ActiveValue::NotSet);
    assert_eq!(model.resource_key_id, ActiveValue::NotSet);
    assert_eq!(model.updated_on, ActiveValue::NotSet);
}

#[test]
fn a_body_naming_a_language_that_is_not_live_is_a_422_naming_lang() {
    let languages = live_languages_of(&[(1, "en")]);

    let error = resolve_translations(
        &languages,
        &[translation("en", "Save"), translation("pt", "Guardar")],
    )
    .expect_err("pt names no live language");

    match error {
        AppError::Validation { fields } => assert_eq!(fields, vec!["lang"]),
        other => panic!("an unknown language is a 422 naming lang, got {other:?}"),
    }
}

#[test]
fn two_entries_folding_to_one_language_are_refused_rather_than_last_one_wins() {
    let languages = live_languages_of(&[(1, "en")]);

    let error = resolve_translations(
        &languages,
        &[translation("en", "Save"), translation("EN", "Store")],
    )
    .expect_err("two entries resolving to one language is a malformed body");

    assert!(matches!(error, AppError::Validation { .. }));
}

#[test]
fn resolution_keeps_the_body_order_and_pairs_each_entry_with_its_language_id() {
    let languages = live_languages_of(&[(1, "en"), (2, "pt")]);
    let body = [translation("pt", "Guardar"), translation("EN", "Save")];

    let resolved = resolve_translations(&languages, &body).expect("both codes name live languages");

    assert_eq!(resolved, vec![(2, "Guardar"), (1, "Save")]);
}

#[test]
fn the_replace_union_carries_the_dropped_language_the_body_never_names() {
    let languages = live_languages_of(&[(1, "en"), (2, "pt")]);
    let resolved = vec![(1, "Save")];
    let existing = vec![
        stored_value(10, 1, 5, "Save"),
        stored_value(11, 2, 5, "Guardar"),
    ];

    let affected = affected_languages(&resolved, &existing, &languages);

    assert_eq!(
        affected
            .iter()
            .map(LanguageCode::as_str)
            .collect::<Vec<_>>(),
        vec!["en", "pt"],
        "the union dropped the language the body removed"
    );
}

#[test]
fn the_replace_union_counts_a_language_in_both_halves_once() {
    let languages = live_languages_of(&[(1, "en")]);

    let affected = affected_languages(
        &[(1, "Save")],
        &[stored_value(10, 1, 5, "Store")],
        &languages,
    );

    assert_eq!(affected.len(), 1);
}

#[test]
fn a_value_in_a_retired_language_is_in_neither_the_union_nor_the_assembled_detail() {
    let languages = live_languages_of(&[(1, "en")]);
    let existing = vec![
        stored_value(10, 1, 5, "Save"),
        stored_value(11, 2, 5, "Guardar"),
    ];

    let affected = affected_languages(&[], &existing, &languages);
    assert_eq!(
        affected
            .iter()
            .map(LanguageCode::as_str)
            .collect::<Vec<_>>(),
        vec!["en"]
    );

    let details = assemble_details(vec![stored_key(5, "GENERAL_SAVE")], existing, &languages);
    assert_eq!(
        details,
        vec![ResourceKeyDetail {
            id: 5,
            key: "GENERAL_SAVE".to_owned(),
            values: BTreeMap::from([("en".to_owned(), "Save".to_owned())]),
        }]
    );
}

#[test]
fn a_key_with_no_live_translations_assembles_to_an_empty_map_rather_than_being_dropped() {
    let details = assemble_details(
        vec![stored_key(5, "A"), stored_key(6, "B")],
        vec![stored_value(10, 1, 6, "Bee")],
        &live_languages_of(&[(1, "en")]),
    );

    assert_eq!(details.len(), 2);
    assert!(details[0].values.is_empty(), "{details:?}");
    assert_eq!(details[1].values.len(), 1);
}

#[test]
fn the_write_response_is_built_from_the_body_that_was_written() {
    let detail = detail_of(
        5,
        "GENERAL_SAVE".to_owned(),
        &[translation("PT", "Guardar"), translation("en", "Save")],
    );

    assert_eq!(
        detail,
        ResourceKeyDetail {
            id: 5,
            key: "GENERAL_SAVE".to_owned(),
            values: BTreeMap::from([
                ("en".to_owned(), "Save".to_owned()),
                ("pt".to_owned(), "Guardar".to_owned()),
            ]),
        },
        "the map is keyed by the folded code and ordered by it"
    );
}

#[tokio::test]
async fn the_paged_read_escapes_the_term_binds_it_and_names_an_explicit_escape_clause() {
    let (service, conn) = service_over_plan(|db| {
        db.append_query_results([vec![count_row(0)]])
            .append_query_results([Vec::<resource_key::Model>::new()])
    })
    .await;

    let page = service
        .list_resource_keys(&admin(), Some("100%"), 0, 25)
        .await
        .expect("a search matching nothing is an empty page, not an error");

    assert!(page.data.is_empty());
    assert_eq!(page.total_count, 0);

    let sql = statements_with_values(conn);
    assert_eq!(
        sql.len(),
        2,
        "an empty page still fetched values or languages: {sql:?}"
    );

    let page_query = &sql[1];
    assert!(
        page_query.contains(r"LIKE $1 ESCAPE E'\\'"),
        "the LIKE carries no explicit ESCAPE clause, so what `\\` means is a server \
         setting:\n{page_query}"
    );
    assert!(
        page_query.contains(r"%100\\%%"),
        "the search term is not the escaped pattern, bound:\n{page_query}"
    );
    assert!(
        page_query.contains(r#"ORDER BY "resource_keys"."key" ASC"#),
        "the fixed order is missing:\n{page_query}"
    );
    assert!(
        page_query.contains(r#""resource_keys"."is_deleted""#),
        "the D16 predicate is absent, so retired keys are listed:\n{page_query}"
    );
    assert!(
        sql[0].contains("COUNT(*)") && !sql[0].contains("LIMIT"),
        "the count is not over the unpaginated set:\n{}",
        sql[0]
    );
}

#[tokio::test]
async fn an_oversized_page_size_is_clamped_rather_than_rejected() {
    let (service, conn) = service_over_plan(|db| {
        db.append_query_results([vec![count_row(0)]])
            .append_query_results([Vec::<resource_key::Model>::new()])
    })
    .await;

    service
        .list_resource_keys(&admin(), None, 0, 10_000)
        .await
        .expect("an oversized page size is clamped, never a rejection");

    let sql = statements_with_values(conn);
    assert!(
        sql[1].contains(&format!("BigUnsigned(Some({MAX_PAGE_SIZE}))")),
        "the page size was not clamped to MAX_PAGE_SIZE:\n{}",
        sql[1]
    );
    assert!(
        !sql[1].contains("LIKE"),
        "an absent search term still built a predicate:\n{}",
        sql[1]
    );
}

#[tokio::test]
async fn a_populated_page_fetches_every_translation_in_one_further_read() {
    let (service, conn) = service_over_plan(|db| {
        db.append_query_results([vec![count_row(57)]])
            .append_query_results([vec![stored_key(5, "A"), stored_key(6, "B")]])
            .append_query_results([vec![
                stored_value(10, 1, 5, "Save"),
                stored_value(11, 1, 6, "Cancel"),
            ]])
            .append_query_results([vec![stored_language(1, "en", true)]])
    })
    .await;

    let page = service
        .list_resource_keys(&admin(), None, 1, 2)
        .await
        .expect("the page assembles");

    assert_eq!(
        page.total_count, 57,
        "total_count reports matches, not the page length"
    );
    assert_eq!(page.data.len(), 2);

    let sql = statements_with_values(conn);
    assert_eq!(sql.len(), 4, "the read is not four statements: {sql:?}");
    assert!(
        sql[2].contains(r#""resource_values"."resource_key_id" IN ($1, $2)"#),
        "the translations were not fetched for the whole page at once:\n{}",
        sql[2]
    );
    assert!(
        sql[1].contains("LIMIT $") && sql[1].contains("OFFSET $"),
        "the page is not paginated in the database:\n{}",
        sql[1]
    );
    assert!(
        sql[1].contains("BigUnsigned(Some(2)), BigUnsigned(Some(2))"),
        "the second page is not offset by one page:\n{}",
        sql[1]
    );
}

#[tokio::test]
async fn a_create_naming_one_live_and_one_unknown_language_writes_nothing() {
    let (service, conn) =
        service_over_plan(|db| db.append_query_results([vec![stored_language(1, "en", true)]]))
            .await;

    let error = service
        .create_resource_key(
            &admin(),
            "GENERAL_SAVE",
            &[translation("en", "Save"), translation("pt", "Guardar")],
        )
        .await
        .expect_err("pt names no live language");

    assert!(matches!(error, AppError::Validation { .. }));

    let sql = statements(conn);
    assert!(
        !sql.iter().any(|s| s.starts_with("INSERT")),
        "the rejected body wrote a row: {sql:?}"
    );
    assert!(
        sql.iter().any(|s| s.eq_ignore_ascii_case("ROLLBACK")),
        "the failed create did not roll back: {sql:?}"
    );
    assert!(
        !sql.iter().any(|s| s.eq_ignore_ascii_case("COMMIT")),
        "the failed create committed: {sql:?}"
    );
}

#[tokio::test]
async fn a_create_inserts_the_key_then_its_values_inside_one_transaction() {
    let (service, conn) = service_over_plan(|db| {
        db.append_query_results([vec![stored_language(1, "en", true)]])
            .append_query_results([vec![stored_key(5, "GENERAL_SAVE")]])
            .append_query_results([vec![stored_value(10, 1, 5, "Save")]])
    })
    .await;

    let detail = service
        .create_resource_key(&admin(), "GENERAL_SAVE", &[translation("en", "Save")])
        .await
        .expect("the key and its one value commit together");

    assert_eq!(detail.id, 5);
    assert_eq!(detail.values["en"], "Save");

    let sql = statements(conn);
    assert!(
        sql.first().is_some_and(|s| s.starts_with("BEGIN")),
        "{sql:?}"
    );
    assert!(
        sql.last().is_some_and(|s| s.starts_with("COMMIT")),
        "{sql:?}"
    );

    let inserts: Vec<&String> = sql.iter().filter(|s| s.starts_with("INSERT")).collect();
    assert_eq!(inserts.len(), 2, "a create is two inserts: {sql:?}");
    assert!(
        inserts[0].contains(r#""resource_keys""#) && inserts[1].contains(r#""resource_values""#),
        "the values were inserted before the key that owns them: {inserts:?}"
    );
    assert!(
        inserts[0].contains(r#""created_by""#),
        "the create audit was not stamped, so CLAUDE rule 6 is being satisfied by hand \
         somewhere:\n{}",
        inserts[0]
    );
}

#[tokio::test]
async fn a_replace_against_an_absent_id_is_not_found_and_writes_nothing() {
    let (service, conn) =
        service_over_plan(|db| db.append_query_results([Vec::<resource_key::Model>::new()])).await;

    let error = service
        .replace_resource_values(&admin(), 42, &[translation("en", "Save")])
        .await
        .expect_err("no live key has that id");

    assert!(matches!(error, AppError::NotFound));

    let sql = statements(conn);
    assert!(
        !sql.iter()
            .any(|s| s.starts_with("INSERT") || s.starts_with("UPDATE")),
        "the absent-id path wrote something: {sql:?}"
    );
    assert!(
        sql.iter().any(|s| s.eq_ignore_ascii_case("ROLLBACK")),
        "the failed replace did not roll back: {sql:?}"
    );
}

#[tokio::test]
async fn a_replace_updates_in_place_inserts_the_new_and_retires_only_what_the_body_dropped() {
    let (service, conn) = service_over_plan(|db| {
        db.append_query_results([vec![stored_key(5, "GENERAL_SAVE")]])
            .append_query_results([vec![
                stored_language(1, "en", true),
                stored_language(2, "pt", false),
                stored_language(3, "fr", false),
            ]])
            .append_query_results([vec![
                stored_value(10, 1, 5, "Save"),
                stored_value(11, 2, 5, "Guardar"),
            ]])
            .append_query_results([vec![stored_value(10, 1, 5, "Store")]])
            .append_query_results([vec![stored_value(12, 3, 5, "Enregistrer")]])
            .append_query_results([vec![stored_value(11, 2, 5, "Guardar")]])
    })
    .await;

    let detail = service
        .replace_resource_values(
            &admin(),
            5,
            &[translation("en", "Store"), translation("fr", "Enregistrer")],
        )
        .await
        .expect("the replace commits");

    assert_eq!(
        detail.values.keys().collect::<Vec<_>>(),
        vec!["en", "fr"],
        "the response is the submitted set exactly"
    );

    let sql = statements(conn);
    assert!(
        sql.last().is_some_and(|s| s.starts_with("COMMIT")),
        "{sql:?}"
    );

    let inserts: Vec<&String> = sql.iter().filter(|s| s.starts_with("INSERT")).collect();
    assert_eq!(
        inserts.len(),
        1,
        "only the new language is inserted: {sql:?}"
    );

    let updates: Vec<&String> = sql.iter().filter(|s| s.starts_with("UPDATE")).collect();
    assert_eq!(
        updates.len(),
        2,
        "the edit in place and the retire are the two updates: {sql:?}"
    );

    let edit = updates[0]
        .split_once(" SET ")
        .and_then(|(_, rest)| rest.split_once(" WHERE "))
        .map(|(assignments, _)| assignments.to_owned())
        .expect("the in-place edit is an UPDATE with a SET and a WHERE");
    assert!(
        !edit.contains(r#""language_id""#) && !edit.contains(r#""resource_key_id""#),
        "the in-place edit assigns a column of ux_resource_values_language_key, so the index \
         is contended inside the transaction:\n{edit}"
    );
    assert!(
        updates[1].contains(r#""is_deleted""#),
        "the language the body dropped was not retired:\n{}",
        updates[1]
    );
}

#[tokio::test]
async fn a_replace_with_an_empty_body_retires_every_live_value() {
    let (service, conn) = service_over_plan(|db| {
        db.append_query_results([vec![stored_key(5, "GENERAL_SAVE")]])
            .append_query_results([vec![stored_language(1, "en", true)]])
            .append_query_results([vec![stored_value(10, 1, 5, "Save")]])
            .append_query_results([vec![stored_value(10, 1, 5, "Save")]])
    })
    .await;

    let detail = service
        .replace_resource_values(&admin(), 5, &[])
        .await
        .expect("an empty set is a legitimate replace");

    assert!(detail.values.is_empty());

    let sql = statements(conn);
    let updates: Vec<&String> = sql.iter().filter(|s| s.starts_with("UPDATE")).collect();
    assert_eq!(updates.len(), 1, "{sql:?}");
    assert!(updates[0].contains(r#""is_deleted""#), "{}", updates[0]);
}

#[tokio::test]
async fn a_key_retire_reads_the_live_languages_before_it_writes_and_touches_no_value() {
    let (service, conn) = service_over_plan(|db| {
        db.append_query_results([vec![stored_key(5, "GENERAL_SAVE")]])
            .append_query_results([vec![
                stored_language(1, "en", true),
                stored_language(2, "pt", false),
            ]])
            .append_query_results([vec![stored_key(5, "GENERAL_SAVE")]])
    })
    .await;

    service
        .delete_resource_key(&admin(), 5)
        .await
        .expect("the key retires");

    let sql = statements(conn);
    assert_eq!(sql.len(), 3, "the retire is three statements: {sql:?}");
    assert!(
        sql[1].contains(r#""languages""#),
        "the live languages were not read before the write, so a fault there would follow a \
         committed delete:\n{}",
        sql[1]
    );
    assert!(
        sql[2].starts_with("UPDATE") && sql[2].contains(r#""is_deleted""#),
        "the retire was not a soft delete:\n{}",
        sql[2]
    );
    assert!(
        !sql.iter().any(|s| s.contains(r#""resource_values""#)),
        "the retire cascaded into the translations: {sql:?}"
    );
    assert!(
        !sql.iter().any(|s| s.starts_with("BEGIN")),
        "a single-statement write opened a transaction: {sql:?}"
    );
}

#[tokio::test]
async fn a_key_retire_against_an_absent_id_is_not_found_and_reads_no_languages() {
    let (service, conn) =
        service_over_plan(|db| db.append_query_results([Vec::<resource_key::Model>::new()])).await;

    let error = service
        .delete_resource_key(&admin(), 42)
        .await
        .expect_err("no live key has that id");

    assert!(matches!(error, AppError::NotFound));
    assert_eq!(statements(conn).len(), 1);
}

#[tokio::test]
async fn an_unreachable_cache_does_not_fail_any_resource_key_path() {
    let (service, _conn) = service_over_plan(|db| {
        db.append_query_results([vec![stored_language(1, "en", true)]])
            .append_query_results([vec![stored_key(5, "GENERAL_SAVE")]])
            .append_query_results([vec![stored_value(10, 1, 5, "Save")]])
            .append_query_results([vec![stored_key(5, "GENERAL_SAVE")]])
            .append_query_results([vec![stored_language(1, "en", true)]])
            .append_query_results([vec![stored_value(10, 1, 5, "Save")]])
            .append_query_results([vec![stored_value(10, 1, 5, "Store")]])
            .append_query_results([vec![stored_key(5, "GENERAL_SAVE")]])
            .append_query_results([vec![stored_language(1, "en", true)]])
            .append_query_results([vec![stored_key(5, "GENERAL_SAVE")]])
    })
    .await;

    assert!(
        service
            .create_resource_key(&admin(), "GENERAL_SAVE", &[translation("en", "Save")])
            .await
            .is_ok()
    );
    assert!(
        service
            .replace_resource_values(&admin(), 5, &[translation("en", "Store")])
            .await
            .is_ok()
    );
    assert!(service.delete_resource_key(&admin(), 5).await.is_ok());
}
