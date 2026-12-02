use proptest::prelude::*;
use sea_orm::ColumnTrait;

use super::*;

mod widget {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "fixture_widget")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub name: String,
        pub position: i32,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    crate::impl_repository_entity! {
        Entity,
        sortable: { "name" => Column::Name },
    }
}

mod plain {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "fixture_plain")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub name: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    crate::impl_repository_entity!(Entity);
}

#[test]
fn an_unknown_sort_key_is_rejected_with_the_key_it_was_given() {
    let result = Q::<widget::Entity>::new().order_by_key("notAColumn", SortDirection::Ascending);

    let error = result.err().expect("an unknown key must be rejected");
    assert!(matches!(error, AppError::InvalidSortKey { key } if key == "notAColumn"));
}

#[test]
fn an_allowlisted_sort_key_resolves_to_one_ordering_in_the_requested_direction() {
    let query = Q::<widget::Entity>::new()
        .order_by_key("name", SortDirection::Descending)
        .expect("`name` is allowlisted");

    let orderings = query.orderings();
    assert_eq!(orderings.len(), 1);
    let (column, order) = &orderings[0];
    assert!(matches!(column, widget::Column::Name));
    assert!(matches!(order, Order::Desc));
}

#[test]
fn an_entity_with_no_allowlist_rejects_even_a_column_it_actually_has() {
    let result = Q::<plain::Entity>::new().order_by_key("name", SortDirection::Ascending);

    let error = result
        .err()
        .expect("a no-allowlist entity rejects every key");
    assert!(matches!(error, AppError::InvalidSortKey { key } if key == "name"));
}

#[test]
fn take_clamps_a_page_size_above_the_maximum() {
    let query = Q::<widget::Entity>::new().take(10_000);

    assert_eq!(query.limit(), Some(MAX_PAGE_SIZE));
}

#[test]
fn take_passes_a_page_size_within_the_maximum_through_unchanged() {
    let query = Q::<widget::Entity>::new().take(50);

    assert_eq!(query.limit(), Some(50));
}

#[test]
fn page_clamps_the_size_and_computes_the_offset_from_the_clamped_size() {
    let query = Q::<widget::Entity>::new().page(3, 10_000);

    assert_eq!(query.limit(), Some(MAX_PAGE_SIZE));
    assert_eq!(query.offset(), Some(3 * MAX_PAGE_SIZE));
}

#[test]
fn a_new_query_has_the_soft_delete_filter_on() {
    let query = Q::<widget::Entity>::new();

    assert!(!query.includes_deleted());
}

#[test]
fn include_deleted_is_what_turns_the_soft_delete_filter_off() {
    let query = Q::<widget::Entity>::new().include_deleted();

    assert!(query.includes_deleted());
}

#[test]
fn no_ordinary_builder_method_turns_the_soft_delete_filter_off() {
    let query = Q::<widget::Entity>::new()
        .filter(widget::Column::Position.eq(1))
        .take(10)
        .order_asc(widget::Column::Name);

    assert!(!query.includes_deleted());
}

#[test]
fn default_is_the_same_empty_query_as_new() {
    let query = Q::<widget::Entity>::default();

    assert!(!query.includes_deleted());
    assert!(query.orderings().is_empty());
    assert_eq!(query.limit(), None);
    assert_eq!(query.offset(), None);
}

#[test]
fn from_condition_seeds_the_filter_and_keeps_the_soft_delete_filter_on() {
    let condition = Condition::all().add(widget::Column::Position.eq(1));

    let query: Q<widget::Entity> = condition.into();

    assert!(!query.includes_deleted());
    assert!(query.orderings().is_empty());
    assert_eq!(query.limit(), None);
}

/// One builder operation, drawn from every state-mutating method *except*
/// `include_deleted` — the method the property below asserts is the only way off.
#[derive(Debug, Clone)]
enum Op {
    Filter(i32),
    OrderAsc,
    OrderDesc,
    OrderByKey(bool),
    Take(u64),
    Skip(u64),
    Page(u64, u64),
}

fn any_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        any::<i32>().prop_map(Op::Filter),
        Just(Op::OrderAsc),
        Just(Op::OrderDesc),
        any::<bool>().prop_map(Op::OrderByKey),
        any::<u64>().prop_map(Op::Take),
        any::<u64>().prop_map(Op::Skip),
        (any::<u64>(), any::<u64>()).prop_map(|(index, size)| Op::Page(index, size)),
    ]
}

fn apply_op(query: QueryOptions<widget::Entity>, op: &Op) -> QueryOptions<widget::Entity> {
    match op {
        Op::Filter(value) => query.filter(widget::Column::Position.eq(*value)),
        Op::OrderAsc => query.order_asc(widget::Column::Name),
        Op::OrderDesc => query.order_desc(widget::Column::Position),
        Op::OrderByKey(ascending) => query
            .order_by_key(
                "name",
                if *ascending {
                    SortDirection::Ascending
                } else {
                    SortDirection::Descending
                },
            )
            .expect("`name` is allowlisted"),
        Op::Take(rows) => query.take(*rows),
        Op::Skip(rows) => query.skip(*rows),
        Op::Page(index, size) => query.page(*index, *size),
    }
}

proptest! {
    /// D16 as a property: nothing except `include_deleted` can turn the filter off.
    #[test]
    fn no_builder_sequence_drops_the_soft_delete_filter(
        ops in prop::collection::vec(any_op(), 0..24)
    ) {
        let query = ops.iter().fold(Q::<widget::Entity>::new(), apply_op);

        prop_assert!(!query.includes_deleted());
    }

    /// The anti-injection guarantee for an entity that declares no allowlist: no
    /// string a client can send resolves to a column.
    #[test]
    fn the_no_allowlist_entity_resolves_no_arbitrary_string(key in any::<String>()) {
        let result = Q::<plain::Entity>::new().order_by_key(&key, SortDirection::Ascending);

        prop_assert!(result.is_err());
    }

    /// The anti-injection guarantee for an allowlisted entity: it resolves *only* its
    /// exact allowlisted key and rejects everything else.
    #[test]
    fn the_allowlisted_entity_resolves_only_its_allowlisted_key(key in any::<String>()) {
        let result = Q::<widget::Entity>::new().order_by_key(&key, SortDirection::Ascending);

        prop_assert_eq!(result.is_ok(), key == "name");
    }
}
