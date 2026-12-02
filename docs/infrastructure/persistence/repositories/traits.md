# `src/infrastructure/persistence/repositories/traits.rs`

This module replaces the reference architecture's `typeof(T).GetInterface(...)`
reflection (`BaseRepository.cs`, D14) with compile-time trait membership. It carries
two layers that must never disagree:

- [`RepositoryEntity`] is **total**: every entity implements it, and its defaulted
  hooks answer "does this entity soft-delete / audit / sort?" for every entity,
  including the ones that do not. The repository body reads these hooks, because it
  runs the same code for every `E` and needs a total answer.
- [`SoftDeletable`], [`Creatable`], and [`Updatable`] are **partial** markers: an
  entity implements one only when it carries the corresponding columns. They are
  what a *reader* and a service author see and bound on. The repository requires them
  on nothing but documentation.

The hazard the two layers create is the exact failure D16 exists to prevent: an
entity that implements [`SoftDeletable`] but leaves [`RepositoryEntity::soft_delete_columns`]
at its `None` default would compile and then silently return deleted rows. So both
are emitted from a single [`impl_repository_entity!`](crate::impl_repository_entity) invocation and can only agree.
Hand-writing either impl is a review finding (technical-spec §4, risk register).

## `pub struct SoftDeleteColumns<E: EntityTrait>`

Returned by [`RepositoryEntity::soft_delete_columns`] so the repository can apply the
D16 filter and stamp `deleted_on` generically, without naming a concrete column.

## `pub struct AuditColumns<E: EntityTrait>`

Returned by [`RepositoryEntity::creation_columns`] and
[`RepositoryEntity::updation_columns`] so audit stamping is generic over the entity.

## `pub trait RepositoryEntity: EntityTrait`

Implemented for every entity, always through [`impl_repository_entity!`](crate::impl_repository_entity). The
defaults describe an entity with no audit columns, no soft delete, and no sortable
columns; an entity that needs any of those declares it in the macro invocation, which
overrides the relevant hook *and* emits the matching marker trait so the two cannot
drift apart.

### `fn soft_delete_columns() -> Option<SoftDeleteColumns<Self>>`

`Some` exactly when the entity also implements [`SoftDeletable`]. The repository
reads this to decide whether to apply the D16 `is_deleted = false` filter, so a
wrong answer here is a soft-delete bug — which is why only the macro writes it.

### `fn creation_columns() -> Option<AuditColumns<Self>>`

`Some` exactly when the entity also implements [`Creatable`]. The repository
stamps these on `add`.

### `fn updation_columns() -> Option<AuditColumns<Self>>`

`Some` exactly when the entity also implements [`Updatable`]. The repository
stamps these on `update`.

### `fn sort_column(_key: &str) -> Option<Self::Column>`

The key is the **wire** spelling (camelCase, code-style §12); the mapping from
client string to column lives here, in exactly one place per entity, so the
`ORDER BY` injection surface inherited from `System.Linq.Dynamic.Core` has a
single allowlist to pass through (security §6, D14).

Returns `None` for any key the entity does not allow. The default rejects
**every** key: an entity that declares no `sortable` clause fails closed, which
is the safe direction (technical-spec §12, decision 5).

## `pub trait SoftDeletable: RepositoryEntity`

A service author bounds on this to state that an entity is soft-deletable; the
repository reads [`RepositoryEntity::soft_delete_columns`] instead, because that hook
is total. Both are written by [`impl_repository_entity!`](crate::impl_repository_entity) from the same column pair,
so they agree by construction.

## `macro_rules! impl_repository_entity`

Invoked in an entity module, where `Entity` and `Column` are in scope:

```ignore
impl_repository_entity! {
    Entity,
    soft_delete: (Column::IsDeleted, Column::DeletedOn),
    created:     (Column::CreatedOn, Column::CreatedBy),
    updated:     (Column::UpdatedOn, Column::UpdatedBy),
    sortable:    { "createdOn" => Column::CreatedOn, "name" => Column::Name },
}
```

Each of the four clauses is optional and, when present, must be terminated by a
comma (as above). The clauses appear in the fixed order `soft_delete`, `created`,
`updated`, `sortable`; omit any that do not apply. An entity with none —
`impl_repository_entity!(Entity);` — gets [`RepositoryEntity`]'s defaults and no
markers.

This is `macro_rules!` rather than a derive on purpose: a proc macro needs its own
crate, which is a workspace, which D2 forbids (technical-spec §4).

Why one macro and not two hand-written impls: the same column pair feeds both the
total [`RepositoryEntity`] hook the repository reads and the marker trait a service
author bounds on. Writing them separately reintroduces the D16 failure — a marker
present, a hook left at its `None` default, and soft-deleted rows silently returned.

> `($entity:ty) => {`

An entity with no clauses. Delegates to the main arm with an empty clause list.

> `(`

The main arm. Each clause is an independent optional group whose first token is a
distinct keyword, so the matcher decides presence on the keyword rather than on a
half-consumed comma — the robust form for optional `macro_rules!` clauses.

## `mod tests;`

### `mod defaulted`

#### `impl crate::infrastructure::persistence::RepositoryEntity for Entity {}`

Hand-written on purpose, to reach the trait defaults. A production entity that
did this would be a review finding (see the module docs); this one exists only
to prove the defaults fail closed.

### `fn the_trait_defaults_fail_closed()`

> `assert!(defaulted::Entity::sort_column("name").is_none());`

The default rejects every key — the fail-closed sort default (D16, security §6),
even a key naming a column the entity actually has.

### `fn the_macro_marker_getters_name_the_declared_columns()`

> `assert!(matches!(`

The marker traits a service author bounds on must name the same columns the
repository's hooks read — the two layers cannot disagree (technical-spec §4).
