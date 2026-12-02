# `src/utilities/redis/mod.rs`

Home of the one Redis connection the process owns (D9, D97). Like
`src/infrastructure/persistence/`, this module's `mod.rs` is its public surface and holds no
logic (code-style §8): the handle that wraps `redis::aio::ConnectionManager` lives in
[`operations`], and everything above this module reaches the cache through the re-export
below.

## `pub use self::operations::{BackoffKeys, BackoffPolicy};`

The two argument groups [`RedisHandle::record_failure`] and
[`RedisHandle::clear_backoff`] take. Re-exported beside the handle for the reason
code-style §8 gives — this `mod.rs` *is* the module's public surface — so a caller
reaching the cache through this module gets the handle and the types its methods
require from one path, rather than the handle from here and its arguments from the
child module. Neither carries a subject: `BackoffKeys` deliberately has no `Debug`
because its keys embed an email address, and `BackoffPolicy` is thresholds only.
