//! The realtime slice at the **load tier**: one real instance and its own generator, in one
//! process, driven at a population the environment chooses
//! (spec 2026-09-22-realtime-load-test; **bare `§` references are to its `technical-spec.md`**).
//!
//! One scenario lives here — [`one_full_token_lifecycle_at_the_configured_population`] — and it is
//! built a phase at a time, `tasks.md` box by box. **This file is at box 8**, so the scenario is
//! the preflight, the world, the mint, the ramp, the idle hold, the steady push on both delivery
//! paths, the quiet, the token deadline and the reconnect wave, the post-wave hold, the burst
//! ladder on both paths, the traffic ladder, the leak check and the teardown, with the rig
//! description, the resource samples, the report and the findings spine that every later phase
//! hangs off. (Box 7 left this paragraph saying box 6 and calling the traffic ladder future work;
//! it landed at `c33d51b`.)
//!
//! Box 8 added the one test here that is not part of that scenario and needs nothing it needs —
//! no database, no server, no runtime: the pin, on the configuration a capacity number is a
//! statement about.
//!
//! ## Timing a message that has no identity (§6, criterion 5)
//!
//! One message type exists and it is a **constant** — some forty bytes of `session.revoked` with
//! an empty payload — so a delivery carries nothing that says which send it was. The push
//! therefore keeps a per-account list of send instants and each connection keeps a log of its
//! arrivals, and the k-th arrival on a connection is matched to the k-th send to its account:
//! **timing by ordinal**, on the one monotonic clock both ends read. The two paths run in two
//! windows, one at a time per account, so there is never a second list an arrival could have come
//! from.
//!
//! What that costs is stated rather than hidden: **order is assumed, not asserted**, because it
//! cannot be observed, and a connection whose count is wrong has its latencies dropped from the
//! series — past a missing delivery the k-th arrival is no longer the k-th send. A loss and a
//! duplicate cancelling out on one connection would go unseen, and only a sequence number in the
//! message itself would catch it, which is a change to the message contract and not to this rig.
//!
//! ## A number without its rig is not a result (§8, criterion 14)
//!
//! Every report carries the machine it came off: processor, cores, memory total and available at
//! the start, kernel, descriptor limit, port range, accept backlog, build profile, commit —
//! **with the tree said to be dirty when it was**, because a record from a dirty tree cannot be
//! reproduced — and the database's and the cache's versions and whether each is on this machine.
//! For those two, **the host and nothing else**: never the URL, redacted or not, because a
//! redaction is a thing that can be got wrong once and leak a password forever ([`host_of`]).
//!
//! Criterion 14's last sentence — "No credential, token or connection string appears in it" — is
//! **checked rather than trusted**: [`leaks_in`] reads the finished report for the signing key,
//! for the three characters every JOSE header starts with, and for a scheme separator, before
//! anybody sees it. A hit is a finding like any other.
//!
//! ## Every figure from `/proc`, and no clock-tick constant (§8, criteria 15 and 18)
//!
//! Machine-wide processor utilisation comes from `/proc/stat` deltas and this process's share
//! from `/proc/self/stat` over the same total. Both are **ratios in the same units**, so neither
//! needs `sysconf(_SC_CLK_TCK)` — and therefore neither needs `libc`, FFI or an `unsafe` block
//! (CLAUDE rule 2, and the third of `tasks.md`'s four prohibitions). At **80% or above a window
//! is marked saturated** and the verdict says the bottleneck in it was not shown to be the
//! server.
//!
//! Resident memory and open descriptors are sampled before the ramp and at both ends of the idle
//! hold — three samples, as criterion 18 names them, and the push windows add processor windows
//! without adding samples — and the price of one connection is their difference over N — **printed as an upper
//! bound**, because both ends of every connection live in the measured process.
//!
//! Off Linux every one of those figures prints as "unavailable" and **nothing panics**: the run
//! is labelled not a capacity run and carries on. That path is one of the three §17 names as
//! unexercised by the small run.
//!
//! ## Every assertion is a finding, and the report is printed either way (criterion 11, §9)
//!
//! Nothing below panics to report a *measurement*. A failed check is pushed onto
//! [`Report::findings`] with its phase, its criterion and what was seen; the run carries on,
//! tears down, prints everything it gathered, and fails **once** at the end listing all of them
//! ([`Report::failure`]). A capacity run that fails is the most interesting one there will be,
//! and losing its report to the first panic would be the rig defeating its purpose.
//!
//! What still panics is an **arrangement** that could not be completed — the committed defaults
//! unreadable, the database unreachable, the migration set not applying, the subscriber never
//! live. Nothing measured after any of those would mean anything.
//!
//! There are exactly **two early exits**: a refusal before anything is built — [`refuse`] for a
//! variable this rig will not run on, [`refuse_preflight`] for a machine that cannot hold the
//! population or a channel that is not this rig's alone — and a ramp that never reaches N, which
//! still tears down, still prints, and reports the population it reached.
//!
//! ## Every socket is read from the moment it opens (§19 risk 1)
//!
//! One task per connection, reading continuously from the handshake to the close
//! ([`read_until_closed`]). This is not tidiness: a client answers pings only while it is being
//! polled, so an unpolled socket is reaped at three heartbeat intervals and the run would report
//! healthy clients reaped. The small run's four-second hold over its three-second reap window is
//! what catches that rig defect in CI. The vendored-source citations for why a reader that only
//! *reads* still gets its pong onto the wire are in [`read_until_closed`]'s own doc comment.
//!
//! ## No latency is asserted, and no duration bounds the run (§9)
//!
//! Every handshake time, every percentile and the total duration are **recorded and printed**,
//! never asserted. A bound loose enough for a shared runner is loose enough to pass a real
//! regression. The bounds that do exist are the rig's own — a handshake attempt, the close, the
//! leak poll — and each exists so that a wedge is a named failure instead of a hung binary.
//!
//! ## Scale comes from the environment, never from `#[ignore]` (§3)
//!
//! Unset, [`ENV_CONNECTIONS`] makes this the **small run** — 64 connections, a ten-second token, a
//! one-second heartbeat, under half a minute — and `cargo test` runs it on every push like any
//! other integration test. Set, it selects the **capacity profile**: the committed token lifetime,
//! the committed heartbeat, the committed pool, and however many connections were asked for. There
//! is no `#[ignore]` in this file and there may never be one (CLAUDE rule 10, testing.md, §3): an
//! attribute would add a second entry point that CI never executes, and the population has to come
//! from the environment anyway.
//!
//! **A variable that is set and does not parse is a refusal naming it** ([`refuse`]), never a
//! quiet fall back to the small run. The failure mode that rule exists for is specific: a mistyped
//! capacity run that passes in twenty-five seconds and gets read as a result.
//!
//! Four variables in all — [`ENV_CONNECTIONS`], [`ENV_STORM_WINDOW`],
//! [`ENV_CONNECTIONS_PER_ACCOUNT`], [`ENV_TOKEN_TTL_SECS`] — and they, plus whatever
//! `tests/common` already reads to find the test database and the test cache, are the only
//! environment this binary touches.
//!
//! ## Two measurements, two sources, and `Settings::load()` is never called
//!
//! `Settings::load()` reads `APP__…` out of the process environment (`src/core/settings/config.rs`), which in a
//! test process is the developer's **real** database URL and **real** signing key. It is never
//! called here (§1, §15). The starting point is `common::mock_settings()` — inert, and signing
//! with the committed test-only key — and the five settings a capacity run is a statement *about*
//! are overwritten from the committed `config/default.toml`, read through the `config` crate with
//! no environment source ([`measured_defaults`]). A run therefore measures the committed defaults
//! **by construction rather than by copy** (§14), which is what box 8's pin is the instrument for.
//!
//! ## The pin: a capacity number is a statement about a configuration (§14, criterion 10)
//!
//! The second test here reads those same five keys and compares them against five constants
//! recording the configuration the *published* capacity number describes. Any of the five moving
//! in `config/default.toml` fails the ordinary suite — per key, naming both values and the two
//! ways out: run the capacity run again on the new configuration, or correct the README's
//! statement to say it predates the change. Either way somebody reads the published limit at the
//! moment it stops holding, which is all D62 asks of a number CI cannot re-measure.
//!
//! **It bites from 2026-09-22.** [`PUBLISHED_CAPACITY_NUMBER`] is `Published` — the capacity run
//! box 11 recorded, at commit `845a1a3` — so the comparison is asserted rather than printed, and
//! any of the five moving now fails the ordinary suite. It was dormant until that run, and
//! deliberately: five constants holding today's committed values, compared against today's
//! committed values, would have passed forever while looking exactly like a pin that works, and a
//! dormant pin that failed would have been this file asserting that nobody may edit
//! `config/default.toml`.
//!
//! **A capacity run is never blocked by it** (criterion 10). §3's capacity command runs the whole
//! binary with no filter, so the pin would otherwise fail the run that was about to clear it: it
//! compares nothing at all when [`ENV_CONNECTIONS`] is set.
//!
//! ## Isolation: a private schema, ids nobody else draws, and no address to aim
//!
//! - **Schema** (D26, §5). Every run creates `test_load_{secs}_{pid}_{counter}`, applies the real
//!   [`Migrator`] inside it, and drops it with `CASCADE`. No existing suite's prefix is a prefix of
//!   this one, which matters: `tests/realtime.rs:417-421` reads a schema name it cannot parse as
//!   *infinitely old*, so a name it could half-parse would be dropped from under a live run.
//!   [`drop_stale_schemas`] does not copy that — an unparseable name is **skipped** — and its
//!   threshold is six hours rather than the 600 s every other suite uses, because a capacity run
//!   outlives 600 s and a second invocation would otherwise collect the first's live schema.
//! - **Account ids** (§5). `ws:v1:push` is one global, un-namespaced channel, so an account id is
//!   the only thing that decides which registry a payload reaches — exactly as
//!   `tests/realtime_fanout.rs` explains at length. The `users` sequence is restarted at a
//!   nanosecond-derived base ([`unique_id`]) **before the first insert**, and the run owns a
//!   contiguous range from it ([`OwnedIds`]) with spare ids past the seeded rows for the probes and
//!   for the traffic ladder's "connected nowhere" addresses (box 7).
//! - **Address** (§15). There is no host, port or URL parameter anywhere in this file. The rig
//!   binds `127.0.0.1:0` and dials what it bound, so it cannot be aimed at anything.
//! - **Credentials** (§5, §15). Seeded rows carry a placeholder that is not a valid Argon2id PHC
//!   string, so no seeded account can be signed into by anyone, the rig included, and no Argon2 is
//!   computed. Addresses are under `example.invalid`. Nothing here registers, logs in or refreshes,
//!   so the auth limiter is never touched and no `rl:*` key is written.
//!
//! ## Teardown on success **and** on failure
//!
//! The schema is dropped, and every socket closed, before the findings are counted, so a run that
//! fails still cleans up (§5). A failed check being a collected *finding* rather than a panic is
//! what makes that ordering hold for the whole run rather than for one assertion. What it does
//! not cover is a panic — an arrangement that could not be completed at all — and that is what
//! the six-hour sweep is for.
//!
//! ## An absent Postgres or Redis fails this binary loudly
//!
//! `common::test_cache()` pings and `Database::connect` is eager, so a stopped dependency is a
//! panic naming `docker compose up -d`, never a quiet skip — the convention `tests/rate_limit.rs`
//! set and every realtime suite follows.

mod common;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use axum::http::header::SEC_WEBSOCKET_PROTOCOL;
use chrono::Duration as ChronoDuration;
use futures_util::StreamExt;
use futures_util::future::join_all;
use rust_backend::core::entities::user;
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::config::Settings;
use rust_backend::core::utilities::realtime::IRealtimePush;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryFactory};
use rust_backend::migrations::Migrator;
use rust_backend::utilities::realtime::fanout::PUSH_CHANNEL;
use rust_backend::utilities::realtime::{
    ConnectionHandle, ConnectionRegistry, RealtimeMessage, RedisFanout,
};
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::controllers::ws::REALTIME_SUBPROTOCOL;
use rust_backend::web::extensions::jwt;
use rust_backend::web::startup;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
    Value,
};
use sea_orm_migration::MigratorTrait;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::http::Request as HandshakeRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message as WsMessage};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

// === The four variables, and the two profiles they select (§3) =================

/// The population, and the switch between the two profiles. Unset is the small run; set is a
/// capacity run at that many connections.
const ENV_CONNECTIONS: &str = "LOAD_TEST_CONNECTIONS";

/// How many reconnects may be in flight during the wave (box 5). Defaults to the population, which
/// is the worst case and therefore the default worth measuring.
const ENV_STORM_WINDOW: &str = "LOAD_TEST_STORM_WINDOW";

/// Connections per account. Defaults to the committed cap, and a value **above** it is refused:
/// raising the cap would measure a registry shape production forbids (§5).
const ENV_CONNECTIONS_PER_ACCOUNT: &str = "LOAD_TEST_CONNECTIONS_PER_ACCOUNT";

/// The token lifetime, for developing the rig without twenty-three-minute iterations. Setting it
/// labels the run "not a capacity run" (§3, criterion 15), which is why the profile records
/// *whether* it was set and not only the value.
const ENV_TOKEN_TTL_SECS: &str = "LOAD_TEST_TOKEN_TTL_SECS";

/// The small run's population: 64, which is 8 accounts at the committed cap of 8.
///
/// Small enough to cost CI seconds rather than minutes, and shaped like the capacity run rather
/// than simplified — the whole point of criterion 2 is that every phase the capacity run executes
/// is executed here too, so that the rig cannot rot between records.
const SMALL_POPULATION: usize = 64;

/// The small run's token lifetime.
///
/// Ten seconds, so one full lifecycle — ramp, hold, push, deadline, wave, post-wave hold — fits in
/// the seconds CI can spare. The capacity profile uses the committed `auth.access_ttl_secs`
/// instead, because what it is measuring is the server production can be (D59).
const SMALL_TOKEN_TTL_SECS: u64 = 10;

/// The small run's heartbeat interval.
///
/// One second, which makes the reap window three seconds (`interval × (misses + 1)`), which is
/// what box 2's four-second idle hold has to exceed for §19 risk 1 — a generator that stops
/// reading is a client that stops answering pings, and the rig has to catch that defect in CI
/// rather than in a capacity run.
const SMALL_HEARTBEAT_SECS: u64 = 1;

/// The committed defaults, read at compile time so that no working directory can point this at a
/// different file than the one beside this source.
///
/// `env!` is expanded by the compiler and reads nothing at run time, so this is not one of the
/// four environment variables above — it is the path of a committed file, fixed when the binary
/// was built.
const COMMITTED_DEFAULTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/config/default.toml");

// === Harness constants =========================================================

/// The name every per-run schema starts with — this file's own, and the sweep's `LIKE` pattern.
///
/// No other suite's prefix is a prefix of this one and this one is not a prefix of any other's
/// (§1, §5): `tests/realtime.rs` sweeps `test\_realtime\_%` and reads a name it cannot parse as
/// infinitely old, so a schema called `test_realtime_load_…` would be dropped mid-run by any
/// concurrent invocation of it. `test_load_` cannot be matched by that pattern at all.
const SCHEMA_PREFIX: &str = "test_load_";

/// How old a leftover schema must be before [`drop_stale_schemas`] drops it.
///
/// **Six hours, not the 600 s every other suite uses.** A capacity run takes about twenty-three
/// minutes, so the customary threshold would let a second invocation — or any suite that came to
/// share this prefix — drop a live run's schema at minute ten (§19 risk 4). Six hours is longer
/// than any run this rig can perform and short enough that debris from a crashed one is gone by
/// the next working day.
const STALE_SCHEMA_SECS: u64 = 21_600;

/// How many rows one [`Repository::add_range`] call inserts.
///
/// `add_range` issues one statement per row on one connection (`src/infrastructure/persistence/repositories/repository.rs`), so the
/// batch bounds the size of a single `Vec<ActiveModel>` rather than the number of round trips.
/// A capacity run seeds on the order of 1,300 rows; 128 keeps the peak allocation small without
/// making the seed a thousand separate awaits at the call site.
const SEED_BATCH: usize = 128;

/// Accounts dedicated to the burst ladder (box 6).
///
/// One. Its `4003` closes are provoked on purpose and must sit outside criterion 4, which is the
/// whole reason the ladder does not share the population's accounts (§7).
const LADDER_ACCOUNTS: usize = 1;

/// Ids the run reserves **past** its seeded rows.
///
/// The traffic ladder (box 7) addresses accounts that exist in this run's range and are connected
/// nowhere, and every readiness probe needs an id no account holds. Neither needs a row — a push
/// to an account with no connection is a registry miss that never reaches the database (§5).
///
/// Deliberately tight rather than generous: the range is reserved against a *nanosecond* clock
/// that another process draws from too ([`unique_id`]), so every id reserved is a slightly wider
/// window for a concurrent draw to land inside.
const SPARE_IDS: usize = 4_096;

/// The spare id the subscriber-readiness probe registers under.
///
/// Spare ids are handed out by **name** rather than by a running counter so that two phases
/// written in different boxes cannot silently pick the same one.
const READINESS_PROBE_ID: usize = 0;

/// The ceiling on establishing that instance A's subscriber is listening.
///
/// Fifteen seconds, for `tests/realtime_fanout.rs`'s reason: a `SUBSCRIBE` normally lands in
/// milliseconds, but the subscriber's own reconnect backoff starts at a second and doubles, so a
/// Redis that blinked can legitimately take several. Giving up sooner would report a fanout defect
/// for a pause the product documents.
const SUBSCRIBE_WINDOW: Duration = Duration::from_secs(15);

/// How long each readiness probe waits for its answer before the next one is published.
const PROBE_INTERVAL: Duration = Duration::from_millis(100);

/// What the `password_hash` column holds for every seeded account.
///
/// **Not a valid Argon2id PHC string, on purpose** (§5, §15). Verification against it fails to
/// parse and therefore fails, so no seeded account can be signed into by anyone — the rig
/// included — and seeding computes no Argon2 hash at all, which is what keeps N/8 rows from
/// costing N/8 × 19 MiB of key derivation.
const SEED_PASSWORD: &str = "not-a-hash: seeded by the load rig; this account cannot sign in";

/// How many handshakes the ramp keeps in flight at once (§4).
///
/// 256, and the number is about the *rig* rather than the server: every attempt in flight is a
/// socket pair, a pending upgrade and one waiter on a pool of ten, and a ramp that opened all N
/// at once would report the generator's scheduling as the server's admission latency. Low enough
/// that the pool's queue is the server's own behaviour, high enough that a population of tens of
/// thousands still ramps in seconds.
const HANDSHAKES_IN_FLIGHT: usize = 256;

/// The bound the rig puts on one handshake at capacity.
///
/// Sixty seconds, and it exists because **nothing else bounds it**: `/ws` is mounted outside the
/// shared `TimeoutLayer` (D60), so a wedged upgrade has nothing on either side to end it and an
/// unbounded `connect_async` would hang the whole binary — CI burns to its job limit and reports
/// "cancelled" with no failing test named. Far above the pool's five-second acquire wait, so a
/// handshake that merely queued behind the pool is never counted as a refusal (§10).
const CAPACITY_HANDSHAKE_BOUND: Duration = Duration::from_secs(60);

/// The same bound in the small run, where a wedge should be reported in seconds rather than in
/// minutes. Still twelve times the pool's wait, so it cannot fire on a queue.
const SMALL_HANDSHAKE_BOUND: Duration = Duration::from_secs(15);

/// Unanswered pings before the server reaps a connection.
///
/// **Two**, duplicated from `MISSED_BEATS_BEFORE_REAP` (`src/utilities/realtime/socket.rs:159`), which is
/// private and stays private: no task in this slice may add a `pub` to `src/` (§6). The
/// duplication is deliberate and is why the hold is expressed as [`reap_window`] rather than as a
/// literal — if that constant moves, the arithmetic here is wrong in one obvious place instead of
/// in a bare number.
const REAP_MISSES: u32 = 2;

/// Reap windows the capacity profile holds the population idle for (§4).
const CAPACITY_HOLD_WINDOWS: u32 = 2;

/// The small run's idle hold.
///
/// **Four seconds over a three-second reap window** (one-second heartbeat × (2 misses + 1)). It
/// is the rig's own test for §19 risk 1: a generator that stopped reading would have every
/// connection reaped inside this window, and criterion 4 would report it. A shorter hold would
/// pass with the defect present, which is the one thing this phase exists to prevent.
const SMALL_IDLE_HOLD: Duration = Duration::from_secs(4);

/// The envelope every steady-push delivery is compared against, **byte for byte** (criterion 5).
///
/// The literal `tests/realtime_fanout.rs:263` holds, and it is a copy on purpose rather than
/// something derived: `RealtimeMessage`'s fields are private, there is no published constant of
/// its wire form, and a rig that built its expectation by serialising the message would be
/// comparing the server's output against the server's own serializer — which agrees with itself
/// whatever the contract becomes. [`the_envelope_is_what_the_server_still_serialises`] pins the
/// copy against the real message, so a change to the wire shape fails in one test that names it
/// instead of in every delivery comparison of a twenty-three-minute run.
const SESSION_REVOKED: &str = r#"{"type":"session.revoked","payload":{}}"#;

/// The rate each steady-push window offers, on each path (§7).
///
/// A hundred a second, and **modest on purpose**: criterion 5 is an exactness assertion, and an
/// exact count is only load-proof well below saturation. At capacity it is one message per
/// account every 12.5 s; in the small run one every 80 ms. Neither comes near the 32-deep
/// outbound queue that a connection being read continuously drains as fast as it fills, which is
/// what keeps a `4003` out of a phase criterion 4 is also running through.
const PUSH_RATE_PER_SECOND: u64 = 100;

/// The interval between two sends, derived from the rate so that the two cannot disagree.
const PUSH_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / PUSH_RATE_PER_SECOND);

/// How long one path's steady push lasts at capacity (§4, §7): sixty seconds, then the other path.
const CAPACITY_PUSH_WINDOW: Duration = Duration::from_secs(60);

/// The same window in the small run.
///
/// A second and a half, which at a hundred a second is 150 messages per path — a series long
/// enough for a median, a 90th and a 99th to mean something (criterion 2's guard requires a
/// non-zero sample count in both rows), and short enough that both windows and their settles fit
/// inside the ten-second token the small run mints. The margin that leaves is about two seconds,
/// and the rig **prints it** at the end of the second window rather than leaving it to be
/// discovered as a wave of `4002`s inside a push phase.
const SMALL_PUSH_WINDOW: Duration = Duration::from_millis(1_500);

/// How long a capacity run waits for the last message of a window to arrive before counting.
///
/// Thirty seconds. It is not a latency assertion (§9) and nothing is measured against it: it is
/// the bound on waiting for a message that may never come, so that a lost delivery is a finding
/// with a number beside it rather than a run that never ends. Generous by three orders of
/// magnitude against the milliseconds a delivery takes, and paid in full only by a run that is
/// already failing criterion 5.
const CAPACITY_SETTLE_BOUND: Duration = Duration::from_secs(30);

/// The same bound in the small run, where a loss should be reported in seconds.
const SMALL_SETTLE_BOUND: Duration = Duration::from_secs(5);

/// How often the settle asks again.
const SETTLE_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// The quiet beat held after the last expected arrival, before the counts are taken.
///
/// Criterion 5 is exact in **both** directions, and "no more" is the half a settle that stops at
/// "all arrived" cannot see: a duplicate still in flight would land after the count and be read
/// as an arrival of the *next* phase, where its ordinal would mean nothing. A hundred
/// milliseconds is three orders of magnitude above a loopback delivery and costs a capacity run
/// a fifth of a second in twenty-three minutes.
const SURPLUS_BEAT: Duration = Duration::from_millis(100);

/// Connections named beside a grouped delivery finding.
///
/// [`CLOSE_EXAMPLES`]'s reason, for the same shape of failure: a capacity run whose subscriber
/// died mid-window would otherwise print ten thousand finding lines and stop being pasteable
/// into the record (§16).
const DELIVERY_EXAMPLES: usize = 3;

/// How long one socket is given to put its closing handshake on the wire.
///
/// Per socket, and only the rig's own close: the run does not measure it and does not assert on
/// it. Finite so that a server that stopped reading cannot hold the shutdown open.
const CLOSE_FRAME_BOUND: Duration = Duration::from_secs(5);

/// How long the whole population is given to finish closing.
///
/// Whatever has not ended by then is aborted, and the leak check below reports what that left in
/// the registry — which is the honest order: abandoning a task is a fact about the rig, and the
/// registry is where its consequence shows.
const CLOSE_WINDOW: Duration = Duration::from_secs(30);

/// The bound on criterion 9's poll.
///
/// A socket's deregistration happens in the server's own task after the transport ends, so the
/// count is asked for repeatedly rather than once — "zero" polled under a bound, never a single
/// read that would be racing the very cleanup it is about.
const LEAK_WINDOW: Duration = Duration::from_secs(30);

/// How often that poll asks again.
const LEAK_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Example connections named beside a grouped close finding.
///
/// A capacity run that reaped its whole population would otherwise print ten thousand finding
/// lines and stop being pasteable (§16). Closes are grouped by phase and code, with the count and
/// this many examples.
const CLOSE_EXAMPLES: usize = 3;

// === The deadline, the wave, and the canaries (§4, §10, §11.1, §11.5) ==========

/// The lifetime a canary token is minted at: **six hours** (§4).
///
/// Long enough that a canary outlives the whole schedule at capacity — twenty-three minutes — so
/// that the one thing the canaries are for holds: the same connections measured in quiet and in
/// the storm, with no deadline of their own to confound the comparison.
///
/// Under the server's own clamp, which matters: `MAX_TOKEN_LIFETIME` is 24 hours
/// (`src/utilities/realtime/socket.rs:187`) and `token_lifetime` takes the minimum of it and what the token
/// has left (`src/utilities/realtime/socket.rs:711-719`). Six hours is well inside it, so a canary's socket
/// deadline is its `exp` and not the clamp — and the second generation, minted at the same
/// lifetime (§4), carries no deadline pressure into the phases after the wave.
const CANARY_TTL_SECS: u64 = 21_600;

/// The canary probe stream's interval: **ten messages a second**, round-robin over the canaries.
///
/// A thin stream on purpose. It runs *through* the wave, where the server is doing the most
/// expensive thing this design ever does to itself, and a probe that offered a load of its own
/// would be measuring its own contribution. Ten a second across the whole canary set is under a
/// tenth of what the steady push offers.
const CANARY_PROBE_INTERVAL: Duration = Duration::from_millis(100);

/// How long before the token deadline the run enters [`Phase::Wave`].
///
/// One second, and it is a **lower** bound on safety rather than a guess. `jwt::sign` computes
/// `exp` as `Utc::now() + ttl` truncated to whole seconds (`src/web/extensions/jwt.rs:189-198`, `:204`), so for
/// a token minted at wall-clock instant `m` the expiry satisfies `exp > m + ttl - 1`. Entering
/// the wave at `t₀ + ttl - 1 s`, where t₀ is the start of the mint pass, is therefore strictly
/// before the earliest instant any population socket can be closed for expiry — which is what
/// makes "closed during the wave" the ordinary case and "closed during the quiet" the visible
/// symptom of a lead that is too short.
const WAVE_LEAD: Duration = Duration::from_secs(1);

/// How long the run waits for the whole population's `4002` after the wave phase opens.
///
/// Not a latency bound and nothing is measured against it (§9): it is the limit on waiting for a
/// close that may never come, so that a connection the server forgot to expire becomes a
/// criterion 7 finding with a number beside it rather than a run that never ends.
const CAPACITY_EXPIRY_GRACE: Duration = Duration::from_secs(60);

/// The same, in the small run.
const SMALL_EXPIRY_GRACE: Duration = Duration::from_secs(5);

/// Criterion 8's bound: **120 s** for the population to be back to exactly N.
///
/// Generous, as §9 requires of an assertion that must hold on any hardware — the number being
/// asserted is a count, and this only bounds how long the count is waited for.
const CAPACITY_RECOVERY_BOUND: Duration = Duration::from_secs(120);

/// The same, in the small run (§9's table: "120 s; 30 s small").
const SMALL_RECOVERY_BOUND: Duration = Duration::from_secs(30);

/// How long a refused reconnect waits before trying again (§4: "a short fixed delay").
///
/// Fixed rather than backed off, and short: §10 predicts 429s for accounts whose old connection
/// has not yet deregistered, and that race resolves in the time it takes the old socket task to
/// run its deregistration — not in an interval worth doubling. A backoff would also make the
/// recovery time a statement about the rig's patience instead of the server's throughput.
const RECONNECT_RETRY_DELAY: Duration = Duration::from_millis(250);

/// How often a reconnect task asks whether its first-generation socket has gone.
const RECONNECT_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The post-wave hold at capacity: **300 s**, which is five minutes and three reap windows (§4).
const CAPACITY_POST_WAVE_HOLD: Duration = Duration::from_secs(300);

/// How far into the post-wave hold the canary probe stream runs before it stops (§4).
const CAPACITY_PROBE_TAIL: Duration = Duration::from_secs(60);

/// The same, in the small run: under the four-second hold, so the stream stops inside it.
const SMALL_PROBE_TAIL: Duration = Duration::from_millis(800);

/// TCP's first two SYN retransmission intervals, which is what §8's accept-queue check looks for.
///
/// A handshake latency that lands on one of these was not slow in the server at all: its SYN was
/// dropped because the kernel's accept queue was full, and it waited out a retransmission timer.
/// **Reported as the accept queue and never as the pool** (§8) — production shares that queue,
/// so it is a finding, but it is a finding about `somaxconn`.
const SYN_BANDS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];

/// How close to a band a latency has to be to be counted in it.
const SYN_TOLERANCE: Duration = Duration::from_millis(250);

// === The burst ladder (§7, §11.2, criteria 6 and 20) ==========================

/// The first burst the ladder offers, and the step it doubles from (§7).
///
/// Eight rather than one: the interesting region is around the outbound queue's depth, and the
/// rungs below it exist to show that a burst well under the depth arrives whole — not to find a
/// boundary nobody expects to be there.
const LADDER_FIRST_BURST: usize = 8;

/// The one burst criterion 6 asserts: **the published outbound queue depth**.
///
/// Restated here rather than read from the server, because `OUTBOUND_QUEUE_DEPTH` is private to
/// `src/utilities/realtime/registry.rs` and §6 forbids this box widening `src/` to suit the rig. A mismatch
/// is therefore possible in principle, and is what [`check_criterion_six`]'s finding text is
/// written to make obvious: it quotes the three source lines the number comes from.
///
/// The arithmetic behind "exactly 32 fit", read out of the source rather than recalled. The
/// channel is built with `OUTBOUND_QUEUE_DEPTH + CLOSE_RESERVE` = 32 + 1 = 33 slots
/// (`src/utilities/realtime/registry.rs:98`, `:112`, `:360`), and `offer` refuses before sending whenever
/// free capacity is at or below `CLOSE_RESERVE` (`:213`), so that the close frame the refusal
/// provokes always has a slot of its own. With no draining at all, the k-th send of a burst sees
/// 34 − k free: the 32nd sees 2 and succeeds, leaving 1, and the 33rd sees 1 and is refused —
/// which is the `retain` that closes the connection with `4003` (`:455`). An idle connection's
/// queue really is empty, because the heartbeat ping is written by the socket task directly and
/// never passes through it (`src/utilities/realtime/socket.rs:618`), and a connection that is being read
/// only drains it further. So 32 is a floor on both paths, not a coin toss.
///
/// **It is also the exact edge, and that is worth saying rather than tuning around.** The close
/// reserve means criterion 6 asserts the *last* message that fits and not a comfortable one
/// inside the boundary: with nothing drained, the 33rd would be refused and the connection closed
/// `4003`, correctly. The margin is one slot, in the server's favour only because the connection
/// is being read. Two things follow, and both are properties of the published contract rather
/// than of this rig: a run that fails this assertion is reporting a queue that is shallower than
/// 32 or a reserve larger than one, not a flaky burst; and a client told "a burst of the queue
/// depth is safe" has been told the truth with no room in it, which is a finding the record
/// should carry rather than a number to round down.
const LADDER_ASSERTED_BURST: usize = 32;

/// Where the small run's ladder stops: **64**, twice the asserted depth (§7).
///
/// Deliberately close to the depth. The small run is not producing a capacity figure, and a
/// ladder that doubled to 65,536 in the ordinary suite would spend its time proving the rig can
/// allocate. Its consequence is stated in words by [`Ladder::verdict`]: a path that absorbs 64
/// here reports a **lower bound**, and never a limit.
const SMALL_LADDER_CEILING: usize = 64;

/// Where a capacity run's ladder stops: **65,536** (§7).
const CAPACITY_LADDER_CEILING: usize = 65_536;

// === The traffic ladder (§7, §11.4, §12, §19 risk 3, criterion 21) =============

/// The first rate the traffic ladder offers, in messages a second, and the step it doubles from.
///
/// A thousand: ten times the steady push's [`PUSH_RATE_PER_SECOND`], which is deliberately modest
/// because criterion 5 asserts exactness there (§7). Nothing is asserted here, so the ladder may
/// start where the interesting region plausibly begins — one subscriber decoding a thousand
/// payloads a second is already an order of magnitude past anything the product has a shape for
/// (D8), and every rung below that would be spent proving the obvious.
const TRAFFIC_FIRST_RATE: u64 = 1_000;

/// How many rungs a capacity run climbs: **eight**, so 1,000/s doubling to 128,000/s.
///
/// A ceiling on the *rungs* rather than on the rate, because what stops this ladder is meant to
/// be one of the three conditions §7 names and not arithmetic. Eight rungs at
/// [`CAPACITY_TRAFFIC_STEP`] is eighty seconds of a twenty-three-minute run.
const CAPACITY_TRAFFIC_STEPS: usize = 8;

/// How many rungs the small run climbs: **three** (§7's "1 s and three steps in the small run").
const SMALL_TRAFFIC_STEPS: usize = 3;

/// How long one rung offers its rate at capacity: **ten seconds** (§7).
///
/// Long enough that Redis's `pubsub` soft limit — 8 MiB sustained over 60 s, which is the second
/// half of what the preflight printed — cannot be reached by a step alone, so the first thing a
/// step can hit is the **hard** limit, which is instantaneous. That asymmetry is worth knowing
/// before reading a result: this ladder can observe the hard cut-off and cannot observe the soft
/// one, and a rate that would trip the soft limit given a minute of it looks clean here.
const CAPACITY_TRAFFIC_STEP: Duration = Duration::from_secs(10);

/// The same rung in the small run: **one second** (§7).
const SMALL_TRAFFIC_STEP: Duration = Duration::from_secs(1);

/// The slice of a step the offered rate is paced in.
///
/// Ten milliseconds, and the pacing is per-slot rather than per-message because a rate the ladder
/// reaches — 128,000 a second at the top rung — is a message every 7.8 µs, three orders of
/// magnitude under the timer granularity any `tokio::time::interval` can honour. So a slot's
/// worth of sends is **started together** and awaited, exactly as [`burst`] starts a burst, and
/// the slot is what is paced. The consequence is stated rather than hidden: the offered traffic
/// is a train of ten-millisecond bursts and not a smooth stream, which is the shape that loads a
/// serial subscriber hardest and is therefore the conservative choice for the number being looked
/// for.
const TRAFFIC_SLOT: Duration = Duration::from_millis(10);

/// How many times its own length a rung may overrun before the offering loop gives up.
///
/// Three. A rung whose slots stretch is the rig failing to keep up, which is a result
/// ([`TrafficStop::RigCeiling`]) and not a reason to let one step run for a minute — and the
/// figure that result rests on is `offered ÷ elapsed`, which is just as true of a step that was
/// cut short as of one that ran to its last slot.
const TRAFFIC_STEP_OVERRUN: u32 = 3;

/// How far the achieved rate may fall below the offered one before the ladder calls it the rig's
/// ceiling.
///
/// Four fifths. **A rig heuristic, printed as one** (§8): there is no property of the server that
/// changes at this number, and it is not derived from anything. It exists because the alternative
/// — stopping at the first slot that ran a microsecond long — would stop every ladder on its
/// first rung.
const TRAFFIC_FOLLOW_RATIO: f64 = 0.8;

/// How many times the first rung's probe p99 a later rung's may be before the ladder stops.
///
/// Ten. **Also a rig heuristic, and §7 requires it to be printed as one**: the server has no
/// ten-times anything in it, and a probe series ten times slower than the first rung's is
/// evidence that the subscriber is falling behind only in the way any multiple would be. It is
/// the same multiple §11.1 uses for the registry lock, borrowed for its shape rather than for any
/// shared reasoning.
const TRAFFIC_P99_MULTIPLE: u32 = 10;

/// How many ids the traffic is spread over.
///
/// Sixty-four, round-robin, and they are **spare ids that no account row holds and no registry in
/// the process has ever registered** (§5) — so the traffic loads the channel, Redis's delivery and
/// instance A's subscriber, and stops at the registry miss without touching a socket. One id would
/// do the same work; sixty-four is what the cross-instance waste per-account channels would remove
/// actually looks like (§12), at no cost.
const TRAFFIC_TARGETS: usize = 64;

/// The first spare-id ordinal the traffic addresses.
///
/// Spare ids are handed out by **name** rather than by a running counter ([`READINESS_PROBE_ID`]),
/// so this leaves ordinal 1 to [`TRAFFIC_READINESS_PROBE_ID`] and takes the block above it.
const TRAFFIC_FIRST_TARGET_ID: usize = 2;

/// The spare id the traffic ladder's closing readiness probe registers under.
///
/// A **second** id rather than [`READINESS_PROBE_ID`]'s, and the reason is a false pass rather
/// than tidiness: [`wait_until_subscribed`] publishes in a loop until one arrives, so its probe's
/// handle can hold the answers to the attempts that timed out. Re-using it would let a message
/// published before the ladder even started stand in for proof that the subscriber survived it.
const TRAFFIC_READINESS_PROBE_ID: usize = 1;

/// Distinguishes draws within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

// === The five measured settings, from the committed file (§14) =================

/// The five settings a capacity run is a statement about, as `config/default.toml` commits them.
///
/// Read from the committed file rather than taken from `common::mock_settings()`, whose pool
/// literal is documented "Nothing reads this" and whose 5 connections and 2-second wait are not
/// what production runs (§1, §10). A record produced this way describes the committed
/// configuration by construction; box 8's pin is what notices when that configuration moves.
struct Measured {
    /// `database.max_connections` — the pool every handshake's account read waits on.
    pool_max_connections: u32,
    /// `database.acquire_timeout_secs` — how long that wait may be before it becomes a 500 (§10).
    pool_acquire_timeout_secs: u64,
    /// `realtime.heartbeat_interval_secs` — the ping cadence, and a third of the reap window.
    heartbeat_interval_secs: u64,
    /// `realtime.max_connections_per_user` — the cap, and the default connections per account.
    max_connections_per_user: u32,
    /// `auth.access_ttl_secs` — the lifetime a capacity run crosses with the whole population.
    access_ttl_secs: u64,
}

/// Reads [`Measured`] out of the committed `config/default.toml`.
///
/// One file, **no environment source**, no per-environment overlay: `Settings::load()`'s layering
/// exists so an operator can override, and an override is exactly what must not reach a recorded
/// run. `config` is an ordinary dependency of this crate and so is in scope for its test targets;
/// nothing new is added to the manifest for it (§1).
///
/// # Panics
/// Panics if the file cannot be read or a key is missing or not a whole number. Each is a broken
/// arrangement rather than a finding: nothing measured afterwards would mean anything.
fn measured_defaults() -> Measured {
    let committed = config::Config::builder()
        .add_source(config::File::new(
            COMMITTED_DEFAULTS,
            config::FileFormat::Toml,
        ))
        .build()
        .unwrap_or_else(|error| {
            panic!("could not read the committed defaults at {COMMITTED_DEFAULTS}: {error}")
        });

    Measured {
        pool_max_connections: measured_u32(&committed, "database.max_connections"),
        pool_acquire_timeout_secs: measured_u64(&committed, "database.acquire_timeout_secs"),
        heartbeat_interval_secs: measured_u64(&committed, "realtime.heartbeat_interval_secs"),
        max_connections_per_user: measured_u32(&committed, "realtime.max_connections_per_user"),
        access_ttl_secs: measured_u64(&committed, "auth.access_ttl_secs"),
    }
}

/// One non-negative integer key of the committed file.
///
/// # Panics
/// Panics naming the key, so a renamed setting is a failure that says which one rather than a
/// default silently standing in for it.
fn measured_u64(committed: &config::Config, key: &str) -> u64 {
    let value = committed
        .get_int(key)
        .unwrap_or_else(|error| panic!("{COMMITTED_DEFAULTS} has no integer at {key}: {error}"));

    u64::try_from(value).unwrap_or_else(|_| panic!("{key} is {value}, which is not a count"))
}

/// The same, for the two keys whose [`Settings`] fields are `u32`.
fn measured_u32(committed: &config::Config, key: &str) -> u32 {
    let value = measured_u64(committed, key);

    u32::try_from(value).unwrap_or_else(|_| panic!("{key} is {value}, which does not fit a u32"))
}

// === The profile (§3) ==========================================================

/// Everything the environment decided, resolved once, before anything is built.
///
/// Resolved rather than consulted lazily so that every refusal happens before a schema exists, a
/// row is written or a socket is opened — which is what makes a refusal one of the run's only two
/// early exits (§9).
struct Profile {
    /// Whether [`ENV_CONNECTIONS`] was set. It is the profile switch, and — with
    /// [`Profile::token_ttl_from_environment`] — half of what box 3's verdict line reads.
    capacity: bool,
    /// N: the concurrent population the run holds across the token deadline.
    population: usize,
    /// Connections per account. At or below the committed cap, always.
    per_account: usize,
    /// ⌈N ÷ per-account⌉ rows: the accounts the population is spread over.
    accounts: usize,
    /// 1% of accounts, at least one. Canaries are a declared probe, not part of N (§4).
    canaries: usize,
    /// [`LADDER_ACCOUNTS`], carried on the profile so the seed and the report cannot disagree.
    ladder: usize,
    /// Most reconnects in flight during the wave (box 5).
    storm_window: usize,
    /// The lifetime every population token is minted at.
    token_ttl_secs: u64,
    /// Whether that lifetime came from [`ENV_TOKEN_TTL_SECS`]. A run where it did is **not** a
    /// capacity run however large its population (§3, criterion 15).
    token_ttl_from_environment: bool,
    /// The heartbeat the rig's instance runs at: committed at capacity, [`SMALL_HEARTBEAT_SECS`]
    /// in the small run.
    heartbeat_secs: u64,
}

impl Profile {
    /// How many `users` rows the run seeds: the population's accounts, the canaries, the ladder's.
    fn seeded_rows(&self) -> usize {
        self.accounts
            .saturating_add(self.canaries)
            .saturating_add(self.ladder)
    }

    /// Which of the two profiles was selected.
    ///
    /// **Not a verdict.** "capacity" here means only that [`ENV_CONNECTIONS`] was set and the
    /// committed lifetime, heartbeat and pool are in force; whether the run *counts* as a capacity
    /// run also turns on the build profile, on [`ENV_TOKEN_TTL_SECS`] and on the preflight, which
    /// is box 3's verdict line and not this.
    fn label(&self) -> &'static str {
        if self.capacity { "capacity" } else { "small" }
    }
}

/// Resolves the profile from the four variables, refusing anything it cannot read.
///
/// # Panics
/// Panics — before anything is built — on a variable that is set and does not parse, on a
/// population or per-account count of zero, and on a per-account count above the committed cap.
/// See [`refuse`] for why none of those falls back to a default instead.
fn profile_from_environment(measured: &Measured) -> Profile {
    let cap = usize::try_from(measured.max_connections_per_user)
        .unwrap_or_else(|_| refuse("realtime.max_connections_per_user does not fit a usize"));

    let requested = read_count(ENV_CONNECTIONS);
    let capacity = requested.is_some();
    let population = requested.unwrap_or(SMALL_POPULATION);
    if population == 0 {
        refuse(&format!(
            "{ENV_CONNECTIONS} is 0. A population of nothing is a mistyped capacity run, not a \
             request for the small one — unset the variable for that."
        ));
    }

    let per_account = read_count(ENV_CONNECTIONS_PER_ACCOUNT).unwrap_or(cap);
    if per_account == 0 {
        refuse(&format!(
            "{ENV_CONNECTIONS_PER_ACCOUNT} is 0. Every connection belongs to an account; zero per \
             account describes no run."
        ));
    }
    if per_account > cap {
        refuse(&format!(
            "{ENV_CONNECTIONS_PER_ACCOUNT} is {per_account}, above the committed \
             realtime.max_connections_per_user of {cap}. The rig does not raise the cap (§5): \
             above it every push would iterate a vector of senders the registry refuses to build \
             in production, so the number would be about a server that cannot exist. Lower the \
             variable, or change the committed default and record a new run against it."
        ));
    }

    let storm_window = read_count(ENV_STORM_WINDOW).unwrap_or(population);
    if storm_window == 0 {
        refuse(&format!(
            "{ENV_STORM_WINDOW} is 0. No reconnect could ever be in flight, so the wave would \
             never finish."
        ));
    }

    // Precedence, stated once: the variable wins over the profile, and the profile's own value is
    // the committed lifetime at capacity and ten seconds in the small run. The *presence* of the
    // variable is carried separately, because it is what disqualifies a run from being a record
    // even when it asked for a hundred thousand connections.
    let overridden_ttl = read_count(ENV_TOKEN_TTL_SECS);
    if overridden_ttl == Some(0) {
        refuse(&format!(
            "{ENV_TOKEN_TTL_SECS} is 0. Every token would already have expired when it was minted."
        ));
    }
    let token_ttl_secs = match overridden_ttl {
        Some(seconds) => u64::try_from(seconds).unwrap_or(u64::MAX),
        None if capacity => measured.access_ttl_secs,
        None => SMALL_TOKEN_TTL_SECS,
    };

    let accounts = population.div_ceil(per_account);

    Profile {
        capacity,
        population,
        per_account,
        accounts,
        // 1% of accounts, at least one (§4). `max` rather than a bare divide because the small
        // run has eight accounts and would otherwise have no canary at all — and the canaries are
        // the whole of promise 1's measurement.
        canaries: (accounts / 100).max(1),
        ladder: LADDER_ACCOUNTS,
        storm_window,
        token_ttl_secs,
        token_ttl_from_environment: overridden_ttl.is_some(),
        heartbeat_secs: if capacity {
            measured.heartbeat_interval_secs
        } else {
            SMALL_HEARTBEAT_SECS
        },
    }
}

/// One of the four variables as a count, or `None` when it is not set at all.
///
/// # Panics
/// Panics through [`refuse`] when the variable is present and is not a whole number — including
/// when it is present and empty, which is the shape a mistyped `LOAD_TEST_CONNECTIONS=` takes.
fn read_count(name: &str) -> Option<usize> {
    let raw = match std::env::var(name) {
        Ok(raw) => raw,
        Err(std::env::VarError::NotPresent) => return None,
        Err(std::env::VarError::NotUnicode(_)) => {
            refuse(&format!("{name} is set to something that is not text."))
        }
    };

    match raw.trim().parse::<usize>() {
        Ok(count) => Some(count),
        Err(error) => refuse(&format!(
            "{name} is set to {raw:?}, which is not a whole number ({error})."
        )),
    }
}

/// Ends the run before anything is built, saying which variable was wrong.
///
/// **Never a fall back.** A bad value that quietly became the small run would let a mistyped
/// capacity run finish in twenty-five seconds and be read as a result — the one failure §3 names,
/// and the reason this returns `!` rather than a default.
///
/// # Panics
/// Always.
fn refuse(detail: &str) -> ! {
    panic!(
        "the load rig refuses to start: {detail}\n\
         Nothing was built, nothing was written, and no socket was opened. The small run is what \
         happens when {ENV_CONNECTIONS} is *unset* — never what happens when a variable was set to \
         something this rig will not run (§3)."
    );
}

// === Settings (§14) ============================================================

/// The settings instance A runs under: the inert harness literal, the five measured keys from the
/// committed file, and then whatever the profile overrides.
///
/// The two-step is deliberate and the second step may rewrite two of the five. That is what a
/// profile *is*: at capacity it overwrites them with the values they already hold, and in the
/// small run it replaces the lifetime and the heartbeat — and **nothing else** — so that a
/// twenty-three-minute schedule fits in a CI job. Reading them from the file first is what makes
/// the capacity case an identity rather than a copied literal that can drift (§14).
///
/// `database.*` is inert here — `common::app_state` takes a connection rather than building a pool
/// — but is set anyway, so that the settings the report prints and the pool the rig actually built
/// ([`World::new`]) come from one source.
fn rig_settings(measured: &Measured, profile: &Profile) -> Settings {
    let mut settings = common::mock_settings();

    // The five a capacity run is a statement about.
    settings.database.max_connections = measured.pool_max_connections;
    settings.database.acquire_timeout_secs = measured.pool_acquire_timeout_secs;
    settings.realtime.heartbeat_interval_secs = measured.heartbeat_interval_secs;
    settings.realtime.max_connections_per_user = measured.max_connections_per_user;
    settings.auth.access_ttl_secs = measured.access_ttl_secs;

    // What the profile overrides, and nothing beyond it. Both are identities at capacity unless
    // LOAD_TEST_TOKEN_TTL_SECS was set, which is exactly the case that is not a capacity run.
    settings.auth.access_ttl_secs = profile.token_ttl_secs;
    settings.realtime.heartbeat_interval_secs = profile.heartbeat_secs;

    settings
}

// === The machine, read once, before anything is built (§8) =====================

/// One `/proc` file as text, or `None` where there is no such file.
///
/// **The only door to `/proc` in this file, and the reason nothing here panics off Linux.** Every
/// figure below is an `Option` that this returns `None` for on a system with no `/proc` — or on a
/// Linux that has it mounted with restrictions, which is the same situation from the report's
/// point of view — and the report prints "unavailable" for it (§8). The non-Linux path is one of
/// the three things §17 names as unexercised by the small run; it is written so that the worst it
/// can do is print less.
fn read_proc(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// What the machine is, and what it will let this process do (§8, criterion 14).
///
/// Read **once**, at the very start, before the preflight that judges it and long before anything
/// is built: the descriptor limit and the port range are what the preflight refuses on, and
/// available memory is a figure §19 risk 2 wants *at the start* rather than after N connections
/// have been paid for.
///
/// Every field is an `Option` because every field comes from `/proc`. There is no fallback and no
/// guess: a figure this could not read is printed as unavailable, and a limit this could not read
/// is a limit the preflight does not refuse on — it cannot prove a wall it cannot see, and
/// inventing one would refuse runs that would have worked.
struct Machine {
    /// `model name` from `/proc/cpuinfo`. Absent on architectures that do not publish one
    /// (aarch64 has `CPU implementer` instead), which is an unavailable cell rather than a guess.
    processor: Option<String>,
    /// How many `processor` lines `/proc/cpuinfo` has: logical cores, hyperthreads included.
    cores: Option<usize>,
    /// `MemTotal`, in kibibytes as `/proc/meminfo` reports it.
    total_memory_kb: Option<u64>,
    /// `MemAvailable` **at the start** (§19 risk 2). Both halves of every connection live in this
    /// process, and if the price of one turns out to be transport buffers, this is the number the
    /// population was bounded by.
    available_memory_kb: Option<u64>,
    /// `/proc/sys/kernel/osrelease`.
    kernel: Option<String>,
    /// The **soft** descriptor limit, with "unlimited" as [`u64::MAX`].
    descriptors: Option<u64>,
    /// `/proc/sys/net/ipv4/ip_local_port_range`, inclusive at both ends.
    port_range: Option<(u64, u64)>,
    /// `/proc/sys/net/core/somaxconn`: the accept backlog the wave queues behind (§8, §10).
    somaxconn: Option<u64>,
}

impl Machine {
    /// Reads every figure §8 asks for, skipping whatever this machine does not publish.
    fn read() -> Self {
        let cpuinfo = read_proc("/proc/cpuinfo");
        let meminfo = read_proc("/proc/meminfo");

        Self {
            processor: cpuinfo
                .as_deref()
                .and_then(|text| text.lines().find(|line| line.starts_with("model name")))
                .and_then(|line| line.split_once(':'))
                .map(|(_, model)| model.trim().to_owned()),
            cores: cpuinfo.as_deref().map(|text| {
                text.lines()
                    .filter(|line| line.starts_with("processor"))
                    .count()
            }),
            total_memory_kb: meminfo
                .as_deref()
                .and_then(|text| meminfo_kb(text, "MemTotal:")),
            available_memory_kb: meminfo
                .as_deref()
                .and_then(|text| meminfo_kb(text, "MemAvailable:")),
            kernel: read_proc("/proc/sys/kernel/osrelease").map(|text| text.trim().to_owned()),
            descriptors: descriptor_soft_limit(),
            port_range: local_port_range(),
            somaxconn: read_proc("/proc/sys/net/core/somaxconn")
                .and_then(|text| text.trim().parse().ok()),
        }
    }

    /// How many ephemeral source ports the local range holds, inclusive of both ends.
    fn ephemeral_ports(&self) -> Option<u64> {
        self.port_range
            .map(|(low, high)| high.saturating_sub(low).saturating_add(1))
    }

    /// The descriptor limit as a report cell, with [`u64::MAX`] read back as "unlimited".
    fn descriptor_cell(&self) -> String {
        match self.descriptors {
            Some(u64::MAX) => "unlimited".to_owned(),
            Some(limit) => limit.to_string(),
            None => UNAVAILABLE.to_owned(),
        }
    }
}

/// What a figure this machine does not publish prints as (§8).
///
/// One word, not a sentence, because it appears in a dozen cells; the report says once, in its
/// rig block, that an unavailable figure means either a system with no `/proc` or a `/proc` that
/// did not answer.
const UNAVAILABLE: &str = "unavailable";

/// One `/proc/meminfo` row, in the kibibytes that file reports.
fn meminfo_kb(meminfo: &str, key: &str) -> Option<u64> {
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
}

/// The **soft** descriptor limit from `/proc/self/limits`.
///
/// Soft rather than hard, because the soft limit is the one the kernel enforces on the next
/// `accept` and the one `ulimit -n` raises inside a shell without privilege — which is exactly
/// what the refusal message tells the operator to do (criterion 12).
///
/// "unlimited" is a real value of this field and reads back as [`u64::MAX`], so a machine with no
/// limit is never refused and never printed as a number.
fn descriptor_soft_limit() -> Option<u64> {
    let limits = read_proc("/proc/self/limits")?;
    let row = limits
        .lines()
        .find_map(|line| line.strip_prefix("Max open files"))?;
    let soft = row.split_whitespace().next()?;

    if soft == "unlimited" {
        Some(u64::MAX)
    } else {
        soft.parse().ok()
    }
}

/// The local ephemeral port range, inclusive at both ends.
///
/// A range whose low end is above its high end is a file this rig cannot read rather than a
/// machine with no ports, so it is `None` and nothing is refused on it.
fn local_port_range() -> Option<(u64, u64)> {
    let range = read_proc("/proc/sys/net/ipv4/ip_local_port_range")?;
    let mut fields = range.split_whitespace();
    let low: u64 = fields.next()?.parse().ok()?;
    let high: u64 = fields.next()?.parse().ok()?;

    (low <= high).then_some((low, high))
}

// === Processor windows: a ratio, so no clock-tick constant (§8, criterion 15) ==

/// Where a measurement window is marked processor-saturated.
///
/// 0.80 — **a rig heuristic, not a product number** (§8). Above it run queues are non-empty often
/// enough that a latency is mostly a wait for a core, so any verdict resting on that window reads
/// "not shown to be the server". It is machine-wide on purpose: Postgres and Redis compete for
/// the same cores and their time is in nobody's process share.
const SATURATED_AT: f64 = 0.80;

/// The processor counters at one instant: the machine's, and this process's.
///
/// **Ticks, deliberately un-converted.** `/proc/stat` and `/proc/self/stat` both count in the same
/// `USER_HZ` units, so every figure derived below is a *ratio* of one to the other and needs no
/// `sysconf(_SC_CLK_TCK)` — and therefore no `libc`, no FFI and no `unsafe` block (§8, CLAUDE
/// rule 2, and the third of `tasks.md`'s four prohibitions). That is the whole reason the report
/// speaks of processor *share* rather than of processor seconds.
#[derive(Clone, Copy)]
struct CpuSnapshot {
    /// Every field of the aggregate `cpu` line summed: the machine's total capacity since boot,
    /// across all cores, in ticks.
    total: u64,
    /// `idle` plus `iowait`: the part of that total nothing was computing in.
    idle: u64,
    /// This process's `utime` plus `stime`, in the same ticks.
    process: u64,
}

impl CpuSnapshot {
    /// Both counters at this instant, or `None` where `/proc` does not answer.
    fn read() -> Option<Self> {
        let stat = read_proc("/proc/stat")?;
        // The first line of `/proc/stat` is the aggregate across every core, and it is the only
        // one whose prefix is `cpu` followed by a space — `cpu0`, `cpu1` and the rest are
        // per-core and must not be summed on top of it.
        let aggregate = stat.lines().next()?.strip_prefix("cpu ")?;
        let fields: Vec<u64> = aggregate
            .split_whitespace()
            .filter_map(|field| field.parse().ok())
            .collect();
        // user, nice, system, idle, iowait — the first five are all that is required; the kernel
        // has added fields over time and summing whatever is present is the point.
        if fields.len() < 5 {
            return None;
        }

        Some(Self {
            total: fields.iter().copied().fold(0, u64::saturating_add),
            idle: fields[3].saturating_add(fields[4]),
            process: process_ticks()?,
        })
    }
}

/// This process's `utime` + `stime`, from `/proc/self/stat`.
///
/// The file's second field is the executable name **in parentheses and it may contain spaces**,
/// so the fields are taken from after the last `)` rather than by splitting the whole line. What
/// follows that parenthesis is field 3 (`state`), so `utime` (field 14) is index 11 and `stime`
/// (field 15) is index 12 — the arithmetic that makes this the one fragile read in the file, and
/// the reason it is written out here rather than left to be re-derived.
fn process_ticks() -> Option<u64> {
    let stat = read_proc("/proc/self/stat")?;
    let after_comm = stat.rsplit_once(')')?.1;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;

    Some(utime.saturating_add(stime))
}

/// What the processor did across one measurement window (criterion 15).
///
/// Two ratios over the same denominator — the machine's total ticks across the window — so the
/// process's share and the machine's busy fraction are directly comparable, and a window where
/// the machine was busy and this process was not is visibly somebody else's load.
#[derive(Clone, Copy)]
struct Window {
    /// The machine's busy fraction, 0–1, every core and every process included.
    machine_busy: f64,
    /// This process's share of the same total. Above 1 ÷ cores it was using more than one core.
    process_share: f64,
}

impl Window {
    /// The window between two samples, or `None` if either end has no counters or no time passed.
    fn between(start: Option<CpuSnapshot>, end: Option<CpuSnapshot>) -> Option<Self> {
        let (start, end) = (start?, end?);
        let total = end.total.checked_sub(start.total).filter(|d| *d > 0)?;
        let idle = end.idle.saturating_sub(start.idle);
        let process = end.process.saturating_sub(start.process);

        let total = total as f64;

        Some(Self {
            machine_busy: ((total - idle as f64) / total).clamp(0.0, 1.0),
            process_share: (process as f64 / total).clamp(0.0, 1.0),
        })
    }

    /// Whether this window is processor-saturated, at [`SATURATED_AT`].
    fn saturated(self) -> bool {
        self.machine_busy >= SATURATED_AT
    }

    /// The phase table's processor cell: the machine's busy fraction and the saturation mark.
    fn cell(self) -> String {
        format!(
            "{:.1}% busy{}",
            self.machine_busy * 100.0,
            if self.saturated() {
                " · SATURATED"
            } else {
                ""
            }
        )
    }
}

// === Resource samples, and the price of one connection (criterion 18) ==========

/// Resident memory, open descriptors and the processor counters at one instant (criterion 18).
///
/// Taken before the ramp and at both ends of the idle hold; boxes 4–7 add the after-wave one
/// (§4's soak condition). The samples double as the ends of the processor windows, which is why
/// the counters ride along rather than being read separately — two reads of `/proc/stat` a
/// microsecond apart would give two windows that do not quite abut.
struct ResourceSample {
    /// Where in the schedule this was taken, as the report prints it.
    label: &'static str,
    /// `VmRSS` from `/proc/self/status`, in the kibibytes that file reports.
    ///
    /// `/proc/self/status` rather than `/proc/self/statm`, whose figure is in **pages** and would
    /// need a page-size constant — the same reason the processor figures are ratios (§8).
    rss_kb: Option<u64>,
    /// How many entries `/proc/self/fd` has.
    ///
    /// An upper bound by one: reading the directory holds a descriptor of its own while it is
    /// being counted. Every figure derived from this is an upper bound anyway (criterion 18), so
    /// the bias is in the direction the report already claims.
    descriptors: Option<usize>,
    /// The processor counters, for the window ending here.
    cpu: Option<CpuSnapshot>,
}

impl ResourceSample {
    /// Every figure at this instant.
    fn take(label: &'static str) -> Self {
        Self {
            label,
            rss_kb: resident_kb(),
            descriptors: open_descriptors(),
            cpu: CpuSnapshot::read(),
        }
    }
}

/// This process's resident set, in kibibytes.
fn resident_kb() -> Option<u64> {
    let status = read_proc("/proc/self/status")?;

    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
}

/// How many descriptors this process holds.
fn open_descriptors() -> Option<usize> {
    Some(std::fs::read_dir("/proc/self/fd").ok()?.count())
}

/// The price of one connection, derived from two samples and N — **an upper bound**.
///
/// Criterion 18 requires the bound to be stated rather than implied, and the reason is §1's: the
/// generator and the server share this process, so every byte and every descriptor counted here
/// includes a *client* half that a real server never pays for. A figure that is quoted as the
/// server's cost per connection is being quoted wrong, and the sentence saying so travels with
/// the number.
fn connection_price(samples: &[ResourceSample], population: usize) -> String {
    let (Some(before), Some(after)) = (samples.first(), samples.get(1)) else {
        return "unavailable — the run took fewer than two resource samples".to_owned();
    };
    if population == 0 {
        return "unavailable — a population of nothing has no per-connection price".to_owned();
    }

    let per = |from: Option<u64>, to: Option<u64>| -> Option<f64> {
        let (from, to) = (i64::try_from(from?).ok()?, i64::try_from(to?).ok()?);

        Some((to - from) as f64 / population as f64)
    };
    let memory = per(before.rss_kb, after.rss_kb)
        .map_or_else(|| UNAVAILABLE.to_owned(), |kb| format!("≤ {kb:.1} KiB"));
    let descriptors = per(
        before.descriptors.map(|count| count as u64),
        after.descriptors.map(|count| count as u64),
    )
    .map_or_else(|| UNAVAILABLE.to_owned(), |count| format!("≤ {count:.2}"));

    format!(
        "{memory} resident and {descriptors} descriptor(s) per connection, over N = {population}, \
         between \"{}\" and \"{}\" — an UPPER BOUND on the server's: both ends of every connection \
         live in this process, so each figure includes a client half a real server never pays for",
        before.label, after.label
    )
}

/// §4's soak condition, stated rather than left as a subtraction for the reader.
///
/// `spec.md:107` puts a soak over many token lifetimes out of scope — "more is repetition unless
/// memory fails to return to its level after the wave" — which makes this one comparison the
/// thing that decides whether that follow-up is worth building. Every other number in the report
/// says what it means; this one would otherwise be two rows of a table and a subtraction.
///
/// **Recorded, never asserted** (§9). There is deliberately no threshold here. A single cycle
/// cannot tell allocator retention from per-cycle leakage — freeing an allocation does not return
/// its pages to the operating system — and that is precisely why §4 makes a *second* cycle the
/// trigger rather than this figure. A run that failed on it would be failing on the allocator's
/// behaviour, which is the third of §1's three ways to build this badly.
fn memory_across_the_cycle(
    samples: &[ResourceSample],
    before_label: &str,
    after_label: &str,
    reconnects: usize,
    logged_arrivals: usize,
) -> String {
    let find = |label: &str| {
        samples
            .iter()
            .find(|sample| sample.label == label)
            .and_then(|sample| sample.rss_kb)
    };
    let (Some(before), Some(after)) = (find(before_label), find(after_label)) else {
        return format!(
            "unavailable — this machine reported no resident size for \"{before_label}\" or \
             \"{after_label}\""
        );
    };

    let delta = i64::try_from(after).unwrap_or(i64::MAX) - i64::try_from(before).unwrap_or(0);
    let returned = if delta <= 0 {
        "resident memory DID return to its pre-wave level".to_owned()
    } else {
        format!(
            "resident memory did NOT return to its pre-wave level, and is {} above it",
            mebibytes_from_kb(delta.unsigned_abs())
        )
    };
    let each = if reconnects == 0 {
        UNAVAILABLE.to_owned()
    } else {
        format!("{:.1} KiB", delta as f64 / reconnects as f64)
    };
    // The rig's own bookkeeping is the other candidate, and it is arithmetic rather than a
    // judgement: the arrival log is the only structure that grows with the run.
    let log_kb = (logged_arrivals * size_of::<Arrival>()) as f64 / 1024.0;

    format!(
        "{} → {} across the expiry wave: {}, over {reconnects} reconnect(s), {each} each. \
         Recorded, never asserted (§9), and NOT called a leak on one cycle: resident memory is \
         not returned to the operating system merely because the allocation was freed, so this \
         measurement cannot separate allocator retention from per-cycle leakage — which is why \
         spec.md:107 makes a second token lifetime the trigger and not this figure. The rig's \
         own bookkeeping is the other candidate and is arithmetic rather than a judgement: \
         {logged_arrivals} logged arrival(s) at {} bytes each is {log_kb:.1} KiB, which cannot \
         account for it. Both ends of every connection live in this process, so a reconnect \
         allocates a fresh client half as well as a server one, and the per-reconnect figure is \
         an upper bound on the server's like every other figure in the table.",
        mebibytes_from_kb(before),
        mebibytes_from_kb(after),
        returned,
        size_of::<Arrival>(),
    )
}

// === Preflight: the second and last early exit (§8, criteria 12, 13) ===========

/// Descriptors the rig needs beyond the population's own two ends.
///
/// 256, covering the database pool at the committed ceiling, the cache connections (instance A's
/// subscriber, the publisher, the preflight's own), the listener, the standard streams, the
/// `/proc` reads every sample makes, and whatever the runtime holds. Generous on purpose: being
/// wrong in the other direction means a capacity run that dies at connection nine thousand with
/// `EMFILE` and reports the rig's wall as the server refusing.
const DESCRIPTOR_MARGIN: u64 = 256;

/// What the preflight established, for the rig description to print (§8).
struct Preflight {
    /// Descriptors the population needs: `2N` plus [`DESCRIPTOR_MARGIN`].
    descriptors_needed: u64,
    /// Ephemeral source ports the population needs: one per client socket.
    ports_needed: u64,
    /// What `PUBSUB NUMSUB ws:v1:push` answered **before instance A subscribed**, or `None` when
    /// the cache could not be asked.
    subscribers: Option<u64>,
    /// The cache's `redis_version`.
    cache_version: Option<String>,
    /// The cache's host. **Only the host** — never the URL, redacted or not (§15).
    cache_host: String,
    /// `client-output-buffer-limit` as the server reports it (§8; §19 risk 3 turns on its
    /// `pubsub` class).
    output_buffer_limit: Option<String>,
}

/// Refuses the run before anything opens, when the machine cannot hold the population asked for
/// or the channel is not this rig's alone (criteria 12, 13).
///
/// Three checks, in the order they can be answered without touching anything:
///
/// 1. **Descriptors**, against `2N` plus a margin, because both ends of every connection live in
///    this process (§1). The message names `ulimit -n`, which is what raises it.
/// 2. **The local port range**, against N. One source address to one listener is about 28,000
///    ports by default; past that the fix is several loopback source addresses, which is a *rig*
///    change and is named in the message so nobody finds the wall by hitting it (§8).
/// 3. **`PUBSUB NUMSUB ws:v1:push`**, at capacity scale only. A development server sharing the
///    compose cache would otherwise decode every ladder message and the numbers would include it.
///    The small run records the count and carries on: it is isolated by its ids, exactly as
///    `tests/realtime_fanout.rs` is, and asserts nothing a second listener could change.
///
/// **A limit this could not read is a limit it does not refuse on.** It cannot prove a wall it
/// cannot see, and inventing one would refuse runs that would have worked — so off Linux the
/// first two checks pass silently and the verdict line says the run is not a capacity run anyway.
///
/// There is no address to validate: the rig has none (§15).
///
/// # Panics
/// Panics through [`refuse_preflight`] on any of the three, before a schema exists, before a row
/// is written and before a socket is opened.
async fn preflight(profile: &Profile, machine: &Machine) -> Preflight {
    let population = u64::try_from(profile.population).unwrap_or(u64::MAX);
    let descriptors_needed = population
        .saturating_mul(2)
        .saturating_add(DESCRIPTOR_MARGIN);
    let ports_needed = population;

    if machine
        .descriptors
        .is_some_and(|limit| limit < descriptors_needed)
    {
        refuse_preflight(&format!(
            "the file-descriptor soft limit is {}, and {population} connections need at least \
             {descriptors_needed} — 2 × {population}, because both ends of every connection live \
             in this process, plus {DESCRIPTOR_MARGIN} for the pool, the cache, the listener and \
             the runtime. Raise it in the shell that starts the run with `ulimit -n \
             {descriptors_needed}` (or higher), or ask for fewer connections in {ENV_CONNECTIONS}.",
            machine.descriptor_cell()
        ));
    }

    if machine
        .ephemeral_ports()
        .is_some_and(|available| available < ports_needed)
    {
        let (low, high) = machine.port_range.unwrap_or_default();
        refuse_preflight(&format!(
            "the local port range is {low}–{high}, which is {} ephemeral ports, and {population} \
             connections need one source port each. Widen it \
             (`/proc/sys/net/ipv4/ip_local_port_range`), or ask for fewer connections in \
             {ENV_CONNECTIONS}. Past one range the fix is several loopback source addresses, \
             which is a change to this rig and not a setting — it is named here so that nobody \
             finds the wall by hitting it (§8).",
            machine.ephemeral_ports().unwrap_or_default()
        ));
    }

    let cache_host = host_of(&load_test_cache_url());
    let facts = cache_facts().await;
    let subscribers = facts.as_ref().and_then(|facts| facts.subscribers);

    if profile.capacity {
        match subscribers {
            Some(0) => {}
            Some(other) => refuse_preflight(&format!(
                "{other} client(s) are already subscribed to {PUSH_CHANNEL} on the cache at \
                 {cache_host}. A capacity run is the only thing that may be on that channel: \
                 another subscriber decodes every message this run publishes, and its cost would \
                 be inside every figure the report prints. Stop the development server, or the \
                 other suite, and start again. (The small run carries on past this: it is \
                 isolated by its account ids and asserts nothing a second listener could change.)"
            )),
            None => refuse_preflight(&format!(
                "the cache at {cache_host} could not be asked how many clients are subscribed to \
                 {PUSH_CHANNEL}, and a capacity run may not proceed without the answer — a second \
                 subscriber would be inside every figure the report prints. Is Redis running? \
                 Start it with `docker compose up -d`, or point TEST_REDIS_URL at a reachable \
                 cache (see .env.example)."
            )),
        }
    }

    Preflight {
        descriptors_needed,
        ports_needed,
        subscribers,
        cache_version: facts.as_ref().and_then(|facts| facts.version.clone()),
        cache_host,
        output_buffer_limit: facts.and_then(|facts| facts.output_buffer_limit),
    }
}

/// Ends the run before anything is built, because the machine will not hold the population asked
/// for or the channel is not this rig's alone (§8).
///
/// **The second and last early exit before anything opens**, and distinct from [`refuse`] only in
/// what it says after the detail: a profile refusal is about a variable somebody typed, and this
/// is about the machine the run was asked to perform on. Both are `!`, and both happen before the
/// schema exists, before a row is written and before a socket is opened.
///
/// # Panics
/// Always.
fn refuse_preflight(detail: &str) -> ! {
    panic!(
        "the load rig refuses to start: {detail}\n\
         Nothing was built, nothing was written, and no socket was opened — the preflight runs \
         before the schema, before the seed and before instance A subscribes. A run that found \
         this wall by hitting it would report the rig's limit as the server's (§8)."
    );
}

/// The test cache's URL, resolved exactly as `common::test_cache` resolves it.
///
/// **A deliberate copy, and the reason for it is structural.** The preflight has to ask
/// `PUBSUB NUMSUB`, `INFO` and `CONFIG GET`, and `RedisHandle` carries `publish`, `subscribe`,
/// the limiter's scripts and a `ping` — it has **no raw-command door and does not gain one**,
/// because no task in this slice adds a `pub` to `src/` (§6). So the question goes to the `redis`
/// crate directly, and that needs a URL. `tests/common/mod.rs` has no public `test_redis_url()`
/// and may not grow one here: boxes 1–8 touch one file (`tasks.md`, "Before you start").
///
/// The three lines repeat the resolution rule, and the order matters: `dotenvy` first, because
/// `cargo test` does not load `.env` and `dotenvy` does not override a variable already in the
/// environment — so CI, which sets `TEST_REDIS_URL` as a real job variable, still wins, while
/// locally the `.env` value applies. `TEST_REDIS_URL` is not a fifth variable of §3: it is one of
/// the two this binary already reads through `tests/common` to find the test database and the
/// test cache.
///
/// **The value never reaches the report** (§15) — only [`host_of`] its host does.
fn load_test_cache_url() -> String {
    dotenvy::dotenv().ok();

    std::env::var("TEST_REDIS_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "redis://localhost:6379".to_owned())
}

/// The host of a URL, and **nothing else of it** (§15, criterion 14).
///
/// The report names the database and the cache by host only: never the URL, redacted or not. A
/// redaction is a thing that can be got wrong once and leak a password forever, and a host is all
/// the record needs — the question it answers is "was the dependency on this machine", not "how
/// do I reach it".
///
/// Everything before the last `@` of the authority is dropped before anything else happens, so no
/// credential survives any branch. A string with no scheme is not a URL this can read, and the
/// answer is unavailable rather than a guess at which part of it was a host.
fn host_of(url: &str) -> String {
    let Some((_, after_scheme)) = url.split_once("://") else {
        return UNAVAILABLE.to_owned();
    };
    // Trim the path and query first, then the userinfo, then the port. In the other order the
    // no-userinfo branch has nothing to fall back to but the whole remainder, and a URL that
    // carries its password in a query after a host with no port puts it straight in the report.
    let authority = after_scheme.split(['/', '?']).next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);

    // An IPv6 literal is bracketed and full of the separator the port split uses.
    let host = authority.strip_prefix('[').map_or_else(
        || authority.split(':').next().unwrap_or_default(),
        |rest| rest.split(']').next().unwrap_or_default(),
    );

    if host.is_empty() {
        UNAVAILABLE.to_owned()
    } else {
        host.to_owned()
    }
}

/// Whether a host names this machine.
///
/// Loopback and the unspecified address only. A compose service published on `localhost` **is**
/// on this machine and competes for the same cores, which is the whole reason §8 asks: a latency
/// measured against a Postgres on the same processor is not the latency of a deployment where it
/// is elsewhere.
fn on_this_machine(host: &str) -> &'static str {
    match host {
        "localhost" | "127.0.0.1" | "::1" | "0.0.0.0" => {
            "on this machine, competing for the same cores"
        }
        UNAVAILABLE => "location unknown",
        _ => "not on this machine",
    }
}

/// What one direct `redis` connection can tell the rig about the cache.
struct CacheFacts {
    /// `PUBSUB NUMSUB ws:v1:push`.
    subscribers: Option<u64>,
    /// `redis_version` from `INFO server`.
    version: Option<String>,
    /// `client-output-buffer-limit`, verbatim.
    output_buffer_limit: Option<String>,
}

/// Asks the cache the three things the preflight and the rig description need.
///
/// **Through the `redis` crate directly** (§8, box 3), for the reason [`load_test_cache_url`]
/// gives: `RedisHandle` has no raw-command door and must not gain one. `redis` is an ordinary
/// dependency of this crate, so its test targets may use it and the manifest does not change.
///
/// Every failure is `None` rather than a panic: a cache that cannot be reached is a *capacity*
/// run's refusal (see [`preflight`]) and a small run's unavailable cell, and `common::test_cache`
/// will panic naming `docker compose up -d` a moment later either way.
///
/// The connection is dropped on the way out — nothing here subscribes, so the count it just read
/// stays true.
async fn cache_facts() -> Option<CacheFacts> {
    let client = redis::Client::open(load_test_cache_url()).ok()?;
    let mut connection = client.get_multiplexed_async_connection().await.ok()?;

    // A map at both ends of the protocol: RESP2 answers these as a flat array and RESP3 as a map,
    // and `BTreeMap` decodes either, so the rig does not depend on which was negotiated.
    let subscribers = redis::cmd("PUBSUB")
        .arg("NUMSUB")
        .arg(PUSH_CHANNEL)
        .query_async::<BTreeMap<String, u64>>(&mut connection)
        .await
        .ok()
        .and_then(|counts| counts.get(PUSH_CHANNEL).copied());
    let version = redis::cmd("INFO")
        .arg("server")
        .query_async::<String>(&mut connection)
        .await
        .ok()
        .and_then(|info| info_field(&info, "redis_version:"));
    let output_buffer_limit = redis::cmd("CONFIG")
        .arg("GET")
        .arg("client-output-buffer-limit")
        .query_async::<BTreeMap<String, String>>(&mut connection)
        .await
        .ok()
        .and_then(|config| config.get("client-output-buffer-limit").cloned());

    Some(CacheFacts {
        subscribers,
        version,
        output_buffer_limit,
    })
}

/// One `key:value` row of an `INFO` section.
fn info_field(info: &str, key: &str) -> Option<String> {
    info.lines()
        .find_map(|line| line.strip_prefix(key))
        .map(|value| value.trim().to_owned())
}

/// The `pubsub` class of `client-output-buffer-limit`, in prose (§19 risk 3).
///
/// The raw string is printed beside this one, because §8 says "as the server reports it" and a
/// decoding is a place to be wrong. This exists because the number that matters — how far behind
/// a subscriber may fall before Redis cuts it off — is the third of eleven fields in a string
/// nobody reads at a glance, and the traffic ladder (box 7) is a measurement *of* it.
fn pubsub_output_buffer(limit: &str) -> Option<String> {
    let mut fields = limit
        .split_whitespace()
        .skip_while(|field| *field != "pubsub")
        .skip(1);
    let hard: u64 = fields.next()?.parse().ok()?;
    let soft: u64 = fields.next()?.parse().ok()?;
    let seconds: u64 = fields.next()?.parse().ok()?;

    Some(format!(
        "hard {}, soft {} over {seconds} s",
        mebibytes(hard),
        mebibytes(soft)
    ))
}

// === The rig description (§8, criterion 14) ====================================

/// Everything §8 requires a report to say about the machine its numbers came off.
///
/// **A number without its rig is not a result.** This block is why: a population, a latency and a
/// memory figure are statements about one processor, one kernel, one build profile and one
/// commit, and a record that does not carry them cannot be compared with the next one or
/// reproduced by anybody.
struct Rig {
    /// The machine, read before anything was built.
    machine: Machine,
    /// What the preflight established on the way past.
    preflight: Preflight,
    /// `SHOW server_version`.
    database_version: Option<String>,
    /// The database's host. **Only the host** — never the URL (§15).
    database_host: String,
    /// The commit, and whether the tree it was built from was dirty.
    commit: String,
}

impl Rig {
    /// Gathers what could not be read before the world existed: the database's version, and the
    /// commit.
    async fn gather(machine: Machine, preflight: Preflight, conn: &DatabaseConnection) -> Self {
        Self {
            machine,
            preflight,
            database_version: database_version(conn).await,
            database_host: host_of(&common::test_database_url()),
            commit: commit(),
        }
    }
}

/// The database's version, or `None` if it will not say.
async fn database_version(conn: &DatabaseConnection) -> Option<String> {
    let statement = Statement::from_string(DatabaseBackend::Postgres, "SHOW server_version");

    conn.query_one_raw(statement)
        .await
        .ok()??
        .try_get::<String>("", "server_version")
        .ok()
}

/// The commit this binary was built from, and **whether the tree was dirty**.
///
/// Asked of `git` through the standard library's process API (§8) — there is no `git2` in the
/// manifest and this slice adds no dependency. "unknown" if that fails, for a checkout that is
/// not a repository or a machine with no `git`, because a rig that panicked over provenance
/// would refuse to run in exactly the container a capacity run wants.
///
/// **A dirty tree is said to be dirty, loudly**, because a record produced from one cannot be
/// reproduced: the commit printed beside the number is not the code that produced it.
///
/// Blocking, and deliberately not wrapped: it runs once, before t₀, on the arranging path where
/// the rig is already doing blocking `/proc` reads, and a `spawn_blocking` here would buy a
/// millisecond nothing measures.
fn commit() -> String {
    let Some(commit) = git(&["rev-parse", "--short", "HEAD"]) else {
        return "unknown — git did not answer, so this run cannot be tied to a commit".to_owned();
    };

    match git(&["status", "--porcelain"]) {
        Some(changes) if changes.is_empty() => commit,
        Some(_) => format!(
            "{commit} · DIRTY TREE — the working copy had uncommitted changes, so this run is NOT \
             reproducible from that commit"
        ),
        None => format!("{commit} · cleanliness unknown — git would not report the working copy"),
    }
}

/// One `git` invocation in this crate's directory, trimmed, or `None` on any failure.
fn git(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(args)
        // The manifest directory rather than the working directory: `cargo test` chooses the
        // latter, and a rig that reported the commit of whatever repository it happened to be
        // launched from would be worse than reporting nothing.
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// The build profile, as the verdict and the rig block read it.
///
/// `debug_assertions` rather than a feature or an environment variable: it is on in the dev
/// profile and off in the release one, and first-party code is at `opt-level = 0` in the former
/// (§8). A population measured on it is measuring the compiler as much as the server.
fn unoptimised() -> bool {
    cfg!(debug_assertions)
}

/// The rig description, as label-and-value pairs (§8, criterion 14).
///
/// **For the database and the cache: host only** — never the URL, redacted or not (§15). The last
/// row restates the measured settings in one line so that this block, quoted on its own beside a
/// number, is a complete statement of what the number is about.
fn rig_lines(rig: &Rig, profile: &Profile, measured: &Measured) -> Vec<(&'static str, String)> {
    let machine = &rig.machine;
    let preflight = &rig.preflight;

    vec![
        (
            "processor",
            machine
                .processor
                .clone()
                .unwrap_or_else(|| UNAVAILABLE.to_owned()),
        ),
        (
            "cores (logical)",
            machine
                .cores
                .map_or_else(|| UNAVAILABLE.to_owned(), |cores| cores.to_string()),
        ),
        (
            "memory",
            format!(
                "{} total · {} available at the start",
                machine
                    .total_memory_kb
                    .map_or_else(|| UNAVAILABLE.to_owned(), gibibytes_from_kb),
                machine
                    .available_memory_kb
                    .map_or_else(|| UNAVAILABLE.to_owned(), gibibytes_from_kb),
            ),
        ),
        (
            "kernel",
            machine
                .kernel
                .clone()
                .unwrap_or_else(|| UNAVAILABLE.to_owned()),
        ),
        (
            "descriptor limit",
            format!(
                "{} soft · this run needs {} (2 × {} + {DESCRIPTOR_MARGIN} margin)",
                machine.descriptor_cell(),
                preflight.descriptors_needed,
                profile.population,
            ),
        ),
        (
            "local port range",
            format!(
                "{} · this run needs {}",
                machine.port_range.map_or_else(
                    || UNAVAILABLE.to_owned(),
                    |(low, high)| format!(
                        "{low}–{high} ({} ports)",
                        machine.ephemeral_ports().unwrap_or_default()
                    )
                ),
                preflight.ports_needed,
            ),
        ),
        (
            "accept backlog",
            machine
                .somaxconn
                .map_or_else(|| UNAVAILABLE.to_owned(), |backlog| backlog.to_string()),
        ),
        (
            "build profile",
            if unoptimised() {
                "dev — UNOPTIMISED: first-party code is at opt-level 0".to_owned()
            } else {
                "release — optimised".to_owned()
            },
        ),
        ("commit", rig.commit.clone()),
        (
            "database",
            format!(
                "postgres {} · host {} ({})",
                rig.database_version
                    .clone()
                    .unwrap_or_else(|| UNAVAILABLE.to_owned()),
                rig.database_host,
                on_this_machine(&rig.database_host),
            ),
        ),
        (
            "cache",
            format!(
                "redis {} · host {} ({})",
                preflight
                    .cache_version
                    .clone()
                    .unwrap_or_else(|| UNAVAILABLE.to_owned()),
                preflight.cache_host,
                on_this_machine(&preflight.cache_host),
            ),
        ),
        (
            "cache pub/sub buffer",
            preflight
                .output_buffer_limit
                .as_deref()
                .and_then(pubsub_output_buffer)
                .unwrap_or_else(|| UNAVAILABLE.to_owned()),
        ),
        (
            "cache buffer, as reported",
            preflight
                .output_buffer_limit
                .clone()
                .unwrap_or_else(|| UNAVAILABLE.to_owned()),
        ),
        (
            "channel before instance A",
            format!(
                "{PUSH_CHANNEL} had {} subscriber(s)",
                preflight.subscribers.map_or_else(
                    || format!("{UNAVAILABLE} — the cache would not say how many"),
                    |count| count.to_string()
                )
            ),
        ),
        (
            "settings in effect",
            format!(
                "pool {} / {} s · heartbeat {} s · cap {} · lifetime {} s · {} per account · {} \
                 canary · storm window {}",
                measured.pool_max_connections,
                measured.pool_acquire_timeout_secs,
                profile.heartbeat_secs,
                measured.max_connections_per_user,
                profile.token_ttl_secs,
                profile.per_account,
                profile.canaries,
                profile.storm_window,
            ),
        ),
    ]
}

/// A byte count as mebibytes, for a report cell.
fn mebibytes(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

/// A kibibyte count — what `/proc` reports memory in — as mebibytes.
fn mebibytes_from_kb(kb: u64) -> String {
    format!("{:.1} MiB", kb as f64 / 1024.0)
}

/// The same, as gibibytes, for the machine's own memory.
fn gibibytes_from_kb(kb: u64) -> String {
    format!("{:.1} GiB", kb as f64 / (1024.0 * 1024.0))
}

// === Identity: schema names and account ids (§5) ===============================

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// An account id base no other run, suite or process will draw.
///
/// Nanoseconds since the epoch — about `1.8e18`, inside `i64` until 2262 — plus a thousand per
/// draw within this process. `ws:v1:push` is global and un-namespaced, so the id is the only thing
/// that decides which registry a payload reaches; this is `tests/realtime_fanout.rs`'s mechanism
/// and its reason, and the rig draws from it **once**, so that everything it addresses is an
/// offset from one base rather than a second draw that could walk into the first's range.
fn unique_id() -> i64 {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_nanos()).unwrap_or(0));
    let within_run = i64::try_from(COUNTER.fetch_add(1, Ordering::Relaxed)).unwrap_or(0);

    since_epoch.saturating_add(within_run.saturating_mul(1_000))
}

/// A schema name carrying its own creation time, so the sweep can tell a live one from debris with
/// no shared state between processes.
fn unique_schema() -> String {
    format!(
        "{SCHEMA_PREFIX}{}_{}_{}",
        epoch_secs(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Drops same-prefix schemas older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// The self-heal for a run that panicked and never reached its own teardown. Every failure is
/// swallowed: two runs may pick the same victim, and losing that race is not a failure.
///
/// **An unparseable name is skipped, not treated as infinitely old.** `tests/realtime.rs:417-421`
/// reads one as `0` and drops it, which is safe only while nothing extends its prefix; copying
/// that here would mean a future suite named `test_load_something_` could have its live schema
/// dropped at minute ten of a capacity run. Skipping leaves debris the next sweep will also skip,
/// which is the harmless direction of being wrong.
///
/// The `\_` escapes are real: `_` is a single-character wildcard in `LIKE`.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_load\_%'",
    );
    let Ok(rows) = conn.query_all_raw(listing).await else {
        return;
    };

    let now = epoch_secs();
    for row in rows {
        let Ok(name) = row.try_get::<String>("", "nspname") else {
            continue;
        };
        // Defence in depth on an identifier that came back from the database rather than from
        // `unique_schema`: a name carrying a quote could not be interpolated safely.
        if name.contains('"') {
            continue;
        }
        let Some(created) = name
            .strip_prefix(SCHEMA_PREFIX)
            .and_then(|rest| rest.split('_').next())
            .and_then(|secs| secs.parse::<u64>().ok())
        else {
            continue;
        };
        if now.saturating_sub(created) < STALE_SCHEMA_SECS {
            continue;
        }

        let _ = conn
            .execute_unprepared(&format!("DROP SCHEMA \"{name}\" CASCADE"))
            .await;
    }
}

/// The contiguous band of account ids one run owns.
///
/// Two halves, because later phases need both: the ids the seeded rows actually hold, and ids past
/// them that belong to this run and have **no row at all** — the traffic ladder's "connected
/// nowhere" addresses and every probe id (§5). A push to an id with no connection is a registry
/// miss that never reaches the database, so the second half costs nothing to own.
struct OwnedIds {
    /// The first id the run's sequence hands out.
    first: i64,
    /// One past the last seeded row: where the spare ids begin.
    spare_first: i64,
    /// One past the whole owned band.
    end: i64,
}

impl OwnedIds {
    /// The band reserved for a run whose sequence starts at `base` and which seeds `seeded` rows.
    fn reserved(base: i64, seeded: usize) -> Self {
        let seeded = i64::try_from(seeded).unwrap_or(i64::MAX);
        let spare = i64::try_from(SPARE_IDS).unwrap_or(i64::MAX);
        let spare_first = base.saturating_add(seeded);

        Self {
            first: base,
            spare_first,
            end: spare_first.saturating_add(spare),
        }
    }

    /// The `ordinal`-th spare id: an id this run owns that no seeded row holds.
    ///
    /// # Panics
    /// Panics if `ordinal` falls outside the reserved band, which would mean addressing an id the
    /// run does not own — the one thing that could reach another suite's registry.
    fn spare(&self, ordinal: usize) -> i64 {
        let id = self
            .spare_first
            .saturating_add(i64::try_from(ordinal).unwrap_or(i64::MAX));
        assert!(
            id < self.end,
            "spare id {ordinal} is outside the {SPARE_IDS} this run reserved"
        );

        id
    }
}

// === The world: pool, schema, seed (§5, §10) ===================================

/// One run's world: the pool, the private schema with the real migration set inside it, the
/// repository factory every write goes through, and the settings every instance is built from.
///
/// Instances are **not** fields, exactly as in `tests/realtime_fanout.rs`: each is a value the run
/// holds, so that it can be dropped — and its server and subscriber aborted — at a point the run
/// chooses, and so that box 4's instance B is not a harness change.
struct World {
    /// The pool. Used for the schema DDL, shared with instance A's state.
    conn: DatabaseConnection,
    /// This run's private schema.
    schema: String,
    /// The only door to the data: every seeded row is written through a `Repository<E>`, so audit
    /// columns are stamped and D16's soft-delete filter applies (CLAUDE rules 5–7, which tests are
    /// exempt from and which the rig has no reason to differ on).
    db: RepositoryFactory,
    /// The base the `users` sequence was restarted at, before the first insert.
    id_base: i64,
    /// One `Settings` for the whole run — what instance A is built from and what box 2 will sign
    /// tokens against.
    settings: Settings,
}

impl World {
    /// A migrated private schema on a pool built at the **committed** size and wait.
    ///
    /// The pool is the rig's own and not `common::mock_settings()`'s 5 connections and 2-second
    /// wait, nor `tests/realtime.rs:510`'s 5 (§10): every handshake in the ramp and the wave is
    /// one account read on this pool, so its size and its acquire timeout are two of the five
    /// things a record is *about*. A rig that quietly used a smaller pool would report the rig's
    /// limit as the server's.
    ///
    /// # Panics
    /// Panics if the database cannot be reached, if the schema cannot be created, or if the
    /// migration set does not apply. Each is a broken arrangement, and the schema — if it exists
    /// at all — is left for the sweep.
    async fn new(settings: Settings, measured: &Measured) -> Self {
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            .max_connections(measured.pool_max_connections)
            // One connection kept warm, as every other suite does; the pool grows to the committed
            // ceiling under the ramp, which is the behaviour being measured.
            .min_connections(1)
            .acquire_timeout(Duration::from_secs(measured.pool_acquire_timeout_secs))
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
            // tomls). A capacity run that logged every statement would be measuring the logger.
            .sqlx_logging(false);

        let conn = Database::connect(options).await.unwrap_or_else(|error| {
            panic!(
                "could not connect to the test database: {error}\n\
                 Is Postgres running? Start it with `docker compose up -d`, or point \
                 TEST_DATABASE_URL at a reachable database (see .env.example)."
            )
        });

        drop_stale_schemas(&conn).await;
        conn.execute_unprepared(&format!("CREATE SCHEMA \"{schema}\""))
            .await
            .expect("create this run's private schema");
        Migrator::up(&conn, None)
            .await
            .expect("apply the real migration set inside this run's schema");

        // Before the first insert, and the line this run's isolation on the global channel rests
        // on: a freshly migrated schema hands out 1, 2, 3…, and an account id is what decides
        // which registry a fanout payload reaches. Resolved through `pg_get_serial_sequence`
        // rather than by spelling `users_user_id_seq`, so a rename in the migration fails here
        // instead of quietly leaving the run un-isolated. `false` as the third argument makes
        // `base` the *next* value handed out rather than the last one used.
        let id_base = unique_id();
        conn.execute_unprepared(&format!(
            "SELECT setval(pg_get_serial_sequence('\"{schema}\".users', 'user_id'), {id_base}, \
             false)"
        ))
        .await
        .expect("restart this run's account-id sequence at a globally unique base");

        Self {
            db: RepositoryFactory::new(conn.clone()),
            conn,
            schema,
            id_base,
            settings,
        }
    }

    /// Seeds every account the run needs, through the repository, in batches.
    ///
    /// Three populations in one pass, in the order the [`OwnedIds`] band describes: the accounts
    /// the population is spread over, the canaries, and the ladder's. The ids come back from the
    /// database rather than being assumed from the base — the sequence is what allocates them, and
    /// reading them back is what makes "the run owns these ids" a fact rather than an inference.
    async fn seed(&self, profile: &Profile) -> Seeded {
        let session = common::anonymous_session();
        let repository = self.db.repository::<user::Entity>(&session);

        Seeded {
            accounts: seed_accounts(&repository, "member", profile.accounts).await,
            canaries: seed_accounts(&repository, "canary", profile.canaries).await,
            ladder: seed_accounts(&repository, "ladder", profile.ladder).await,
        }
    }

    /// How many live `users` rows the schema holds.
    ///
    /// Through `Repository::count`, so the count is the one the server's own reads would see:
    /// D16's filter is applied by the repository and never written by hand (CLAUDE rule 5).
    async fn count_accounts(&self) -> u64 {
        self.db
            .repository::<user::Entity>(&common::anonymous_session())
            .count(Q::<user::Entity>::new())
            .await
            .expect("counting the seeded accounts succeeds")
    }

    /// One instance: its own registry, its own [`RedisFanout`], its own subscriber, and a real
    /// server on an ephemeral loopback port.
    ///
    /// **This is `main.rs`'s composition in `main.rs`'s order**, by way of
    /// `tests/realtime_fanout.rs::TestCluster::instance`: the registry is built first, the fanout
    /// wraps it and draws this instance's id, `run_subscriber()` is spawned on an `Arc` clone of
    /// that same fanout — one value, so the instance recognises its own published payloads — and
    /// the same `Arc` goes onto the state as `Arc<dyn IRealtimePush>`, replacing the bare registry
    /// the harness constructed the state with.
    ///
    /// `into_make_service_with_connect_info` is `main.rs`'s and is load-bearing rather than
    /// ceremony: without it the peer address is missing from the request, and `/ws`'s pre-upgrade
    /// work is the shape this rig is about to put N of through at once.
    ///
    /// `TcpListener::bind` is what `src/main.rs:418` uses, so the accept queue this rig fills is
    /// the one production has (§1) — which is what lets box 5 report a wave latency clustered at
    /// TCP's retransmission intervals as the accept queue rather than as the pool.
    ///
    /// The fanout is kept on the returned [`Instance`] as well as handed to the state, and it is
    /// **one value**: the steady push's local path (§6) drives this instance through the same
    /// seam its own handlers would.
    ///
    /// # Panics
    /// Panics if the router cannot be built or the port cannot be bound.
    async fn instance(&self, cache: RedisHandle) -> Instance {
        let mut state =
            common::app_state(self.settings.clone(), self.conn.clone(), cache.clone()).await;

        let registry = Arc::clone(&state.registry);
        let fanout = Arc::new(
            RedisFanout::new(Arc::clone(&registry), cache)
                .expect("the instance id is drawn from the OS CSPRNG"),
        );
        let subscriber = tokio::spawn(Arc::clone(&fanout).run_subscriber());
        // The router's state and the returned handle hold the same `Arc`, which is the whole
        // point: a second fanout over the same registry would deliver locally and publish under
        // a different origin id, and the local path would stop being the path the server takes.
        state.realtime = Arc::clone(&fanout) as Arc<dyn IRealtimePush>;

        let router = startup::build(state).expect("router builds");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind an ephemeral loopback port");
        let addr = listener.local_addr().expect("resolve the bound address");
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .expect("serve");
        });

        Instance {
            addr,
            registry,
            fanout,
            server,
            subscriber,
        }
    }

    /// Drops this run's schema and everything in it.
    ///
    /// Called on the way out whether or not the run passed (§5) — which is why it takes `&self`
    /// and why the assertions come after it. A run that *panicked* never reaches here, and that is
    /// what [`drop_stale_schemas`] exists for.
    ///
    /// Best effort by design: a failure to drop is debris the next sweep collects, not a second
    /// failure stacked on top of whatever the run was already reporting.
    async fn teardown(&self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
    }

    /// Whether this run's schema is still in the catalogue.
    ///
    /// Asked after [`World::teardown`], and it does not need the search path — `pg_catalog` is
    /// always resolvable, including from a connection whose configured schema has just ceased to
    /// exist. Parameterised rather than interpolated: the name goes to the server as a value.
    async fn schema_exists(&self) -> bool {
        let statement = Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT 1 AS present FROM pg_namespace WHERE nspname = $1",
            vec![Value::from(self.schema.clone())],
        );

        self.conn
            .query_one_raw(statement)
            .await
            .expect("the catalogue query runs")
            .is_some()
    }
}

/// The account ids one run owns, by the job each was seeded for.
///
/// Ids rather than rows: an id is the token's subject, the key a registry delivers on, and this
/// rig's unit of isolation. Nothing later needs a column of these rows.
struct Seeded {
    /// The accounts N connections are spread over, `per_account` each.
    accounts: Vec<i64>,
    /// The canaries: a declared probe on long tokens, not counted in N (§4).
    canaries: Vec<i64>,
    /// The burst ladder's, whose provoked `4003` closes must sit outside criterion 4 (§7).
    ladder: Vec<i64>,
}

impl Seeded {
    /// Every account this run created, whatever it was created for.
    ///
    /// Criterion 9's population: "the server holds zero connections for **every account the run
    /// created**". The canaries and the ladder are in it even before anything dials them — an
    /// account that was never connected holding a connection would be the most interesting
    /// finding this check could produce, and leaving it out would be the one way to miss it.
    fn every_account(&self) -> Vec<i64> {
        let mut all =
            Vec::with_capacity(self.accounts.len() + self.canaries.len() + self.ladder.len());
        all.extend_from_slice(&self.accounts);
        all.extend_from_slice(&self.canaries);
        all.extend_from_slice(&self.ladder);

        all
    }
}

/// Inserts `count` accounts through the repository, in batches of [`SEED_BATCH`], and returns the
/// ids the database assigned in the order they were allocated.
///
/// Nothing here sets a primary key, an audit column or `is_deleted`: `Repository::add` stamps
/// `created_on` / `created_by` from the session — anonymous, so the author is the empty string a
/// self-registration gets — and the sequence assigns the key (CLAUDE rules 5–7).
///
/// **`add_range` rather than `bulk_insert`**, which §5 names and which is also the slower choice
/// read narrowly: `add_range` issues one statement per row, so a capacity run pays about 1,300
/// round trips here, while `bulk_insert` is one statement. It stamps the same audit columns — but
/// it execs *without returning*, so it hands back a count and not the ids. The ids are the whole
/// point of this function (§5: an id is what decides which registry a payload reaches), and a seed
/// that took seconds longer before the clock starts costs the run nothing.
///
/// # Panics
/// Panics if any insert fails. A partial seed would make every count below meaningless.
async fn seed_accounts(
    repository: &Repository<user::Entity, DatabaseConnection>,
    label: &str,
    count: usize,
) -> Vec<i64> {
    let mut ids = Vec::with_capacity(count);

    for batch_start in (0..count).step_by(SEED_BATCH) {
        let batch_end = count.min(batch_start.saturating_add(SEED_BATCH));
        let models = (batch_start..batch_end)
            .map(|ordinal| user::ActiveModel {
                // Unique within this run's private schema, which is the only place it has to be:
                // the partial unique index is per schema, and the rig never touches the rate
                // limiter, whose per-recipient counter is the one thing that would outlive the
                // process (§15).
                email: Set(format!("load-{label}-{ordinal}@example.invalid")),
                password_hash: Set(SEED_PASSWORD.to_owned()),
                full_name: Set(format!("load {label} {ordinal}")),
                user_type: Set(UserRole::User),
                ..Default::default()
            })
            .collect();

        let inserted = repository
            .add_range(models)
            .await
            .unwrap_or_else(|error| panic!("seeding the {label} accounts succeeds: {error}"));
        ids.extend(inserted.into_iter().map(|row| row.user_id));
    }

    ids
}

// === The instance and its readiness probe (§2) =================================

/// One instance: a registry, a fanout with its own instance id, a subscriber, and a server.
struct Instance {
    /// Where this instance is listening. Every handshake the generator makes goes here, and there
    /// is no other way to reach it — the rig dials what it bound (§15).
    addr: SocketAddr,
    /// This instance's connection map: where a delivery either lands or does not, and what box 2's
    /// leak assertion reads through `local_connection_count`.
    registry: Arc<ConnectionRegistry>,
    /// This instance's push seam — **the same `Arc` the router's state holds**, not a second
    /// fanout over the same registry.
    ///
    /// It is what the local path pushes through (§6), and holding it here rather than pushing
    /// through `registry` directly is the difference between the two paths being what §6 says
    /// they are and one of them being a shortcut. A push through the bare registry would deliver
    /// to the sockets and stop; a push through this one delivers locally *and* publishes, and
    /// this instance's own subscriber then receives that payload and discards it by origin —
    /// which is exactly what production does on every local push, and is work the local path's
    /// latencies are supposed to include.
    ///
    /// The identity matters for the same reason `World::instance` spawns the subscriber on a
    /// clone of this value: a second fanout would have a second instance id, would not recognise
    /// its own payloads, and would deliver every local push twice.
    fanout: Arc<RedisFanout>,
    server: JoinHandle<()>,
    subscriber: JoinHandle<()>,
}

impl Instance {
    /// A throwaway connection registered straight into this instance's registry, under a spare id
    /// no account holds.
    ///
    /// Registry-level rather than socket-level for `tests/realtime_fanout.rs`'s reason: a socket
    /// would add a handshake, an account row and a write to the wire to a question none of them
    /// bear on. See [`wait_until_subscribed`] for what it is for.
    ///
    /// # Panics
    /// Panics if the registry refuses the registration, which for an id with no other connection
    /// would mean the cap had been miscomputed.
    fn probe(&self, user_id: i64) -> Probe {
        let handle = self
            .registry
            .register(user_id)
            .expect("a probe connection is admitted");

        Probe { user_id, handle }
    }
}

impl Drop for Instance {
    /// Stops the server and the subscriber.
    ///
    /// Both tasks are detached and neither has an exit path of its own — `run_subscriber` never
    /// returns by design — so without this the instance would go on holding a Redis connection and
    /// decoding every payload published for the life of the process, which in this binary means
    /// through the teardown the run is trying to measure nothing during.
    fn drop(&mut self) {
        self.server.abort();
        self.subscriber.abort();
    }
}

/// A publisher standing in for another instance: a fanout over an empty registry, with no
/// subscriber and no server.
///
/// It has two jobs, and they are the same shape. The first is being a **foreign origin** for the
/// readiness probe: an instance discards payloads it published itself, so an instance cannot prove
/// its own subscriber is listening and the probe has to come from somewhere else. The second is
/// being **instance B** — the publisher for the steady push's cross-instance path (§6), which is
/// the whole of what "another instance" has to mean for that measurement: a registry that holds
/// nobody, a fanout with its own instance id, and no subscriber and no server of its own, so every
/// message it publishes can only reach a client by way of instance A's single subscriber.
///
/// One value does both, because a second would differ from it in nothing a measurement can see.
///
/// # Panics
/// Panics if the instance id cannot be drawn.
fn lone_publisher(settings: &Settings, cache: RedisHandle) -> Arc<RedisFanout> {
    let registry = Arc::new(ConnectionRegistry::new(&settings.realtime));

    Arc::new(
        RedisFanout::new(registry, cache).expect("the instance id is drawn from the OS CSPRNG"),
    )
}

/// A registered connection on an instance's registry, and the id it answers to.
struct Probe {
    user_id: i64,
    handle: ConnectionHandle,
}

impl Probe {
    /// Whether anything reached this probe within `within`.
    ///
    /// A bounded read rather than an immediate poll: the delivery crosses a channel and a Redis
    /// round trip, so asking at once would report "nothing" for a push that is merely in flight.
    async fn heard(&mut self, within: Duration) -> bool {
        matches!(
            tokio::time::timeout(within, self.handle.recv()).await,
            Ok(Some(_))
        )
    }
}

/// Waits until `probe`'s instance is demonstrably receiving what `from` publishes.
///
/// **Why it is needed** (§11.3 of the realtime spec, inherited here): the subscriber is spawned at
/// boot and establishes its subscription asynchronously, and a message published before the
/// `SUBSCRIBE` lands is lost with no replay and no buffer. Every cross-instance delivery this rig
/// measures would otherwise be racing that gap — and a race lost on a loaded machine at minute
/// twenty of a capacity run is the most expensive flake this repository could buy.
///
/// **Why it is proof.** The probe is registered on the *receiving* instance's registry and the
/// pushes come from a *different* instance, so a payload that reaches it has been published to
/// Redis, delivered to that instance's subscriber and applied through its registry — the exact
/// path the run depends on, established by walking it rather than by asking a state nothing
/// exposes.
///
/// # Panics
/// Panics after [`SUBSCRIBE_WINDOW`], naming what did not happen. This runs before anything else
/// and a rig whose fanout is not live measures nothing.
async fn wait_until_subscribed(from: &dyn IRealtimePush, probe: &mut Probe) {
    let started = Instant::now();

    loop {
        from.send_to_user(probe.user_id, &RealtimeMessage::session_revoked())
            .await;

        if probe.heard(PROBE_INTERVAL).await {
            return;
        }
        assert!(
            started.elapsed() < SUBSCRIBE_WINDOW,
            "instance A's subscriber never delivered a probe push within {SUBSCRIBE_WINDOW:?}; \
             nothing measured after this point would have meant anything"
        );
    }
}

// === Where the run is, so a close can name its phase (§16) =====================

/// The phases of the schedule (§4), as far as this box builds them.
///
/// A close frame arrives on a connection task that knows nothing about the schedule, so the phase
/// it arrived *in* has to be readable from somewhere shared — that is [`RunState`], and this is
/// what it carries. Criterion 4 is a statement about phases, so a close with no phase on it would
/// be a finding nobody could act on.
///
/// Nothing here is ordered by the discriminant and nothing matches exhaustively on the set for
/// its own sake, so an insertion is a local change — as the two push phases, the three box 5
/// added and the two ladders' were.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The world, the seed, the readiness probe and the mint: everything before t₀.
    BeforeRamp,
    /// Handshakes in flight, up to [`HANDSHAKES_IN_FLIGHT`] at a time. The canaries are opened
    /// here too (§4), ahead of the population.
    Ramp,
    /// The whole population open and nothing being pushed to it (§4).
    IdleHold,
    /// The steady push on the **local** path: instance A pushing to connections instance A holds
    /// (§6, §7).
    PushLocal,
    /// The steady push on the **cross-instance** path: instance B publishes, Redis carries it,
    /// and instance A's single subscriber delivers it to the same connections (§6, §7).
    PushCrossInstance,
    /// The population open and untouched, with only the canary probe stream running (§4). This is
    /// the **quiet baseline** the same canaries' latencies in the storm are compared against
    /// (§11.1).
    Quiet,
    /// The token deadline and the reconnect storm: every population socket closed `4002` within a
    /// second of every other, a second-generation token minted immediately before each reconnect,
    /// and at most `LOAD_TEST_STORM_WINDOW` handshakes in flight (§4, §10).
    Wave,
    /// The second generation held at capacity, with criterion 4 applying to it exactly as it did
    /// to the first (§4). Its resource sample beside the pre-wave one is §4's soak condition.
    PostWaveHold,
    /// The burst ladder: one dedicated account, one reading connection, bursts doubling from
    /// [`LADDER_FIRST_BURST`] on each delivery path in turn (§7). **The one phase in which the
    /// server closing a connection is the point** — which is why the ladder has an account of its
    /// own and why [`owned_by_the_burst_ladder`] keeps its `4003`s out of criterion 4.
    BurstLadder,
    /// The traffic ladder: instance B offering a doubling rate to ids connected nowhere, with a
    /// thin probe to the canaries riding the same serial subscriber (§7, §11.4). **The one phase
    /// that asserts nothing at all** (§9) — every figure it produces is criterion 21's record.
    /// It runs last of the measuring phases because Redis may have cut the subscriber off by the
    /// end of it (§19 risk 3), and a subscription that has to come back on a 1–30 s backoff would
    /// ruin any measurement scheduled after it.
    TrafficLadder,
    /// The rig closing its own sockets, and everything after.
    Teardown,
}

impl Phase {
    /// The label the report and every finding print. Prose, because a report is read by a person.
    fn label(self) -> &'static str {
        match self {
            Self::BeforeRamp => "before the ramp",
            Self::Ramp => "ramp",
            Self::IdleHold => "idle hold",
            // Short enough for the phase table's column, and the path is the only thing that
            // distinguishes the two windows — the rate, the message and the population are one.
            Self::PushLocal => "push · local",
            Self::PushCrossInstance => "push · cross-instance",
            Self::Quiet => "quiet",
            Self::Wave => "expiry wave",
            Self::PostWaveHold => "post-wave hold",
            Self::BurstLadder => "burst ladder",
            Self::TrafficLadder => "traffic ladder",
            Self::Teardown => "teardown",
        }
    }
}

/// What every connection task needs to know about the run as a whole.
///
/// Carried on a [`watch`] channel rather than in atomics because both fields are read *together*
/// — a close is only a finding if the rig was not the one asking for it, and "which phase" and
/// "is the rig shutting down" have to be answered from the same instant or the last connection to
/// close would be reported as a server close during teardown.
#[derive(Clone, Copy)]
struct RunState {
    /// Where the schedule is.
    phase: Phase,
    /// Whether the rig has asked its own sockets to close. Set once, never unset.
    stopping: bool,
}

impl RunState {
    /// The state everything starts in.
    fn initial() -> Self {
        Self {
            phase: Phase::BeforeRamp,
            stopping: false,
        }
    }
}

/// Moves the schedule into `phase`, for every connection task at once.
fn enter(state: &watch::Sender<RunState>, phase: Phase) {
    state.send_modify(|current| current.phase = phase);
}

// === The findings spine (criterion 11) =========================================

/// One thing the run saw that it was not supposed to see.
///
/// **Collected, never panicked on** (§9). Three fields because a finding a person cannot act on
/// is a line of noise: *where* in the schedule, *which* promise it breaks, and *what was seen*
/// with the numbers in it.
struct Finding {
    /// The phase it was seen in.
    phase: Phase,
    /// The criterion it belongs to, spelled as the report prints it — "criterion 4" — or the
    /// arrangement it belongs to, for the checks that are nobody's criterion.
    criterion: &'static str,
    /// What was seen, in one sentence, with the numbers in it.
    seen: String,
}

/// One phase's measured series and the answers it was refused with (§16).
///
/// A row is registered by a phase that **measures a latency series**. A phase whose record is
/// something else — the idle hold's resource samples, which are box 3's — registers no row and
/// shows up in [`Report::observations`] instead. That distinction is what keeps criterion 2's
/// guard ([`Report::every_row_has_samples`]) meaningful: an empty row means a phase that was
/// supposed to measure something and measured nothing.
struct PhaseRow {
    /// Which phase the row belongs to. What a finding about the row names, and — for the canary
    /// series — the phase whose window the row's latencies were measured in rather than the
    /// phase that registered it.
    phase: Phase,
    /// What the table prints in the left column. Usually [`Phase::label`]; the canary series are
    /// two rows cut out of one continuous stream (§4) and neither is a phase of its own.
    label: &'static str,
    /// Which [`NamedWindow`] the processor cell reads. Separate from `label` for the same reason:
    /// a canary row's window is the phase it ran inside, and two rows may point at one window —
    /// which is why saturation is counted over [`Report::windows`] and never over the rows.
    window_label: &'static str,
    /// The series, **sorted on the way in** so that the percentile index arithmetic below has one
    /// precondition and it is established in one place.
    samples: Vec<Duration>,
    /// Non-101 answers, counted by status (§10) — `"503"`, `"429"` — or by the transport failure
    /// that stood in for one.
    refusals: BTreeMap<String, usize>,
}

/// One measurement window's processor figures, under the name the report prints (criterion 15).
///
/// A phase that measures a latency series registers its window here through [`Report::measured`];
/// a phase whose window has no row — the idle hold — registers it through [`Report::window`].
/// **One list, so "every measurement window is marked" is a property of one place**, and so the
/// verdict can count the saturated ones without double-counting a window that also has a row.
struct NamedWindow {
    /// The phase label, or the name of a window with no phase row.
    label: &'static str,
    /// What the processor did across it.
    window: Window,
}

/// Everything the run gathered, and the one place it decides whether it passed (§16).
struct Report {
    /// When the run started. The total duration is printed from it and **never asserted** (§9).
    started: Instant,
    /// One row per measuring phase, in schedule order.
    rows: Vec<PhaseRow>,
    /// Every measurement window, in schedule order (criterion 15).
    windows: Vec<NamedWindow>,
    /// The resource samples, in the order they were taken (criterion 18).
    resources: Vec<ResourceSample>,
    /// One per delivery path (criterion 20). **Recorded, never asserted** — the only claim made
    /// about a burst is criterion 6's, and [`check_criterion_six`] makes it as a finding.
    ladders: Vec<Ladder>,
    /// The traffic ladder (criterion 21), or `None` on a run that never reached it. **One, not
    /// one per path**: §11.4's question is the cross-instance channel, and there is no local path
    /// through it to compare against.
    traffic: Option<TrafficLadder>,
    /// Per-phase facts that are not a latency series: what the hold held, what the leak check
    /// found, what the teardown did.
    observations: Vec<(&'static str, String)>,
    /// Every check that did not hold. The run fails once, at the end, listing all of them.
    findings: Vec<Finding>,
}

impl Report {
    /// An empty report, started now.
    fn new() -> Self {
        Self {
            started: Instant::now(),
            rows: Vec::new(),
            windows: Vec::new(),
            resources: Vec::new(),
            ladders: Vec::new(),
            traffic: None,
            observations: Vec::new(),
            findings: Vec::new(),
        }
    }

    /// Registers one phase's measured series, its refusals and the window it ran in.
    fn measured(
        &mut self,
        phase: Phase,
        samples: Vec<Duration>,
        refusals: BTreeMap<String, usize>,
        window: Option<Window>,
    ) {
        self.window(phase.label(), window);
        self.push_row(phase, phase.label(), phase.label(), samples, refusals);
    }

    /// Registers a series that is **not** a phase of its own, under `label`, in `window_label`.
    ///
    /// The canary stream is one continuous series cut in two at the first `4002` (§4), so neither
    /// half is a phase and neither registers a window: both point at a window some phase already
    /// registered. Keeping the window registration out of here is what stops the same processor
    /// window being counted twice in [`Report::saturated_windows`] and so twice in the verdict.
    fn series(
        &mut self,
        phase: Phase,
        label: &'static str,
        window_label: &'static str,
        samples: Vec<Duration>,
    ) {
        self.push_row(phase, label, window_label, samples, BTreeMap::new());
    }

    /// The one place a row is added, so that "samples are sorted on the way in" has one site.
    fn push_row(
        &mut self,
        phase: Phase,
        label: &'static str,
        window_label: &'static str,
        mut samples: Vec<Duration>,
        refusals: BTreeMap<String, usize>,
    ) {
        samples.sort_unstable();

        self.rows.push(PhaseRow {
            phase,
            label,
            window_label,
            samples,
            refusals,
        });
    }

    /// Registers a measurement window under its own name (criterion 15).
    ///
    /// For a window with no phase row — the idle hold, whose record is the resource samples at
    /// its two ends rather than a latency series. A window the machine could not be read for is
    /// not registered at all, which is what makes an unregistered window print as nothing rather
    /// than as zero.
    fn window(&mut self, label: &'static str, window: Option<Window>) {
        if let Some(window) = window {
            self.windows.push(NamedWindow { label, window });
        }
    }

    /// The window one phase ran in, for the phase table's processor cell.
    fn window_of(&self, label: &str) -> Option<Window> {
        self.windows
            .iter()
            .find(|named| named.label == label)
            .map(|named| named.window)
    }

    /// Every window that was processor-saturated, by name (criterion 15).
    ///
    /// What the verdict line reads: a saturated window is one whose latencies are mostly a wait
    /// for a core, so the bottleneck in it is **not shown to be the server**.
    fn saturated_windows(&self) -> Vec<&'static str> {
        self.windows
            .iter()
            .filter(|named| named.window.saturated())
            .map(|named| named.label)
            .collect()
    }

    /// Records the resource samples the run took (criterion 18).
    fn resources(&mut self, samples: Vec<ResourceSample>) {
        self.resources = samples;
    }

    /// Records one delivery path's burst ladder (criterion 20).
    fn ladder(&mut self, ladder: Ladder) {
        self.ladders.push(ladder);
    }

    /// Records the traffic ladder (criterion 21).
    fn traffic_ladder(&mut self, ladder: TrafficLadder) {
        self.traffic = Some(ladder);
    }

    /// Records a fact about a phase that is not a latency.
    fn observe(&mut self, label: &'static str, detail: String) {
        self.observations.push((label, detail));
    }

    /// Collects a failed check. **The only way this file reports a broken promise.**
    fn find(&mut self, phase: Phase, criterion: &'static str, seen: String) {
        self.findings.push(Finding {
            phase,
            criterion,
            seen,
        });
    }

    /// Criterion 2's guard: in a small run, a registered row with no samples is a finding.
    ///
    /// The point is boxes 4–7. Each adds a phase and a row; if one of them is ever skipped, or
    /// silently measures nothing because its window collapsed at the small run's scale, this says
    /// so without anybody remembering to check — which is what "the small run executes every
    /// phase the capacity run executes" has to mean to be worth asserting.
    ///
    /// Not applied to a capacity run: an empty row there is already visible in the report, and a
    /// capacity run's job is to produce numbers, not to police the rig.
    fn every_row_has_samples(&mut self, profile: &Profile) {
        if profile.capacity {
            return;
        }

        let empty: Vec<(Phase, &'static str)> = self
            .rows
            .iter()
            .filter(|row| row.samples.is_empty())
            .map(|row| (row.phase, row.label))
            .collect();

        for (phase, label) in empty {
            self.find(
                phase,
                "criterion 2",
                format!(
                    "the {label} row was registered and measured nothing. Either the phase did \
                     not run at the small run's scale, or its series is not being recorded — \
                     both mean the ordinary suite has stopped covering it."
                ),
            );
        }
    }

    /// The findings as the one failure message the run ends with, or `None` if there are none.
    fn failure(&self) -> Option<String> {
        if self.findings.is_empty() {
            return None;
        }

        let mut message = format!(
            "the run finished with {} finding(s); the report above has the full picture:",
            self.findings.len()
        );
        for (ordinal, finding) in self.findings.iter().enumerate() {
            message.push_str(&format!(
                "\n  {}. [{} · {}] {}",
                ordinal + 1,
                finding.phase.label(),
                finding.criterion,
                finding.seen
            ));
        }

        Some(message)
    }
}

/// The `percent`-th percentile of an **already sorted** series, by nearest rank.
///
/// A sorted vector and an index, as §9 requires — no histogram crate, and no interpolation
/// either: every value printed is a value that was actually measured, which is what makes a
/// maximum and a p99 comparable in the same row.
///
/// Nearest rank is `⌈percent × n ÷ 100⌉`, clamped into `1..=n`, and the index is one less. The
/// clamp is not decoration: a floor would hand back rank 0 for every percentile of a one-sample
/// series, and `n × percent ÷ 100` rounded down misreports the 99th of a hundred samples as the
/// 99th-largest **plus one**. [`the_percentile_index_is_the_nearest_rank_on_a_known_series`] pins
/// exactly that, because an off-by-one here is silent in every report it touches.
fn percentile(sorted: &[Duration], percent: usize) -> Option<Duration> {
    if sorted.is_empty() {
        return None;
    }

    let rank = percent
        .saturating_mul(sorted.len())
        .div_ceil(100)
        .clamp(1, sorted.len());

    sorted.get(rank - 1).copied()
}

/// One duration as milliseconds, for a table cell.
fn as_millis(value: Duration) -> String {
    format!("{:.2} ms", value.as_secs_f64() * 1_000.0)
}

/// One duration as seconds, for prose.
fn as_seconds(value: Duration) -> String {
    format!("{:.2} s", value.as_secs_f64())
}

// === Tokens: minted offline, in one pass, before the ramp (§4) =================

/// One connection's credential.
struct Credential {
    /// The account the token's `sub` names — the key a registry delivers on, and this rig's unit
    /// of isolation (§5).
    account: i64,
    /// The signed access token, carried in the **subprotocol offer** (D58). There is no
    /// URL-token mode to invent one from, and this value never reaches the report (§15).
    token: String,
    /// The token's own `exp`, in whole Unix seconds — **read back out of the signed token**, not
    /// computed alongside it (§4, criterion 7).
    ///
    /// Read back because criterion 7 is a claim about the value the *server* will act on: the
    /// server verifies the token and takes `exp` from the claims, and a rig that compared against
    /// its own arithmetic would be asserting that two copies of the same sum agree. `jwt::verify`
    /// is the same function the route calls, and `Claims::expires_at` and
    /// `TokenExpiry::as_unix_seconds` (`src/web/extensions/jwt.rs:130`, `:159`) were already `pub` — this
    /// adds nothing to `src/` (§6).
    expires_at: i64,
}

/// Mints one token per connection, in one pass, before the ramp (§4).
///
/// **Offline**: nothing registers, logs in or refreshes, so the auth limiter is never touched and
/// no Argon2 is computed (§4's rejected alternative). One pass, so `exp` — which has one-second
/// resolution — lands within a second of the whole population's. That synchrony is the point: it
/// is the worst case, and it is the shape of the one organic event that does synchronise clients.
///
/// Connections are dealt round-robin over the accounts, so no account is handed more than
/// `⌈N ÷ accounts⌉` connections and the per-account cap cannot be tripped by the dealing itself.
///
/// # Panics
/// Panics if there are no accounts to mint for, or if signing fails — both arrangement faults.
fn mint_population(profile: &Profile, settings: &Settings, accounts: &[i64]) -> Vec<Credential> {
    assert!(
        !accounts.is_empty(),
        "the population has no accounts to mint tokens for"
    );

    let ttl = ChronoDuration::seconds(i64::try_from(profile.token_ttl_secs).unwrap_or(i64::MAX));

    (0..profile.population)
        .map(|ordinal| {
            let account = accounts[ordinal % accounts.len()];

            mint(
                account,
                &settings.auth.jwt_issuer,
                &settings.auth.jwt_audience,
                ttl,
            )
        })
        .collect()
}

/// One connection per canary account, on a six-hour token (§4).
///
/// The canaries are **not counted in N**: they are a declared probe whose only job is to be the
/// same connections in quiet and in the storm, so that §11.1's comparison is between two windows
/// and not between two populations. One connection each, because the comparison wants the
/// canaries to be cheap enough that the stream to them is not itself part of what the wave costs.
fn mint_canaries(settings: &Settings, canaries: &[i64]) -> Vec<Credential> {
    let ttl = ChronoDuration::seconds(i64::try_from(CANARY_TTL_SECS).unwrap_or(i64::MAX));

    canaries
        .iter()
        .map(|account| {
            mint(
                *account,
                &settings.auth.jwt_issuer,
                &settings.auth.jwt_audience,
                ttl,
            )
        })
        .collect()
}

/// One access token for `account`, signed with the committed **test-only** key.
///
/// The issuer and the audience arrive as strings rather than on a `Settings`, because the wave's
/// reconnect tasks mint one each **immediately before their own handshake** (§4, §10 prediction
/// 3) and the two names are all they need — sharing the whole settings instance across ten
/// thousand tasks would be carrying a database URL into a task that has no business with one.
///
/// `common::TEST_JWT_SECRET` is named here rather than reached for through `settings.auth`, so
/// that a reader can see in one line that no real signing key can ever be in play (§15) — it is
/// the same value `common::mock_settings()` puts on the settings instance A verifies with, which
/// is what makes the token it mints acceptable to the server the rig built.
///
/// # Panics
/// Panics if signing fails, or if the token it just signed does not verify — which for a sane
/// lifetime is an arrangement fault either way, and a token the rig cannot read is one the server
/// would refuse.
fn mint(account: i64, issuer: &str, audience: &str, ttl: ChronoDuration) -> Credential {
    let token = jwt::sign(
        account,
        UserRole::User,
        0,
        common::TEST_JWT_SECRET.as_bytes(),
        issuer,
        audience,
        ttl,
    )
    .expect("signing a rig token succeeds");

    // Verified with the same function and the same leeway the route uses, so `exp` here is the
    // number the server's own socket deadline is derived from (`src/utilities/realtime/socket.rs:256`).
    let expires_at = jwt::verify(&token, common::TEST_JWT_SECRET.as_bytes(), issuer, audience)
        .expect("a token this rig just signed verifies against the same key")
        .expires_at()
        .as_unix_seconds();

    Credential {
        account,
        token,
        expires_at,
    }
}

/// Now, as whole Unix seconds and the fraction past them — the clock `exp` is written on.
///
/// Criterion 7 is "not before its token's `exp` **in whole seconds**", and `exp` is a wall-clock
/// number: no monotonic instant can be compared with it. `SystemTime` can jump, which is exactly
/// why this is used only for that one comparison and never for a latency — every duration in this
/// file is measured on [`Instant`] (§6).
///
/// `None` if the clock is before the epoch, which is not a case this rig has an opinion about.
fn wall_clock_now() -> Option<Duration> {
    SystemTime::now().duration_since(UNIX_EPOCH).ok()
}

// === The population's connections (§19 risk 1) =================================

/// One client's end of an upgraded connection.
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// One population connection, as the run sees it from outside its task.
///
/// Every field is written by the connection's own task and read by the run, which is why they are
/// atomics and a mutex rather than a returned value: the task outlives the ramp by design — it
/// has to, or the socket stops being read (§19 risk 1).
struct Conn {
    /// Which connection this is, for a finding that has to name one.
    ordinal: usize,
    /// The account it authenticated as.
    account: i64,
    /// Which of the run's four sets it belongs to. A finding names it because "connection #7"
    /// means several different things across the run, and a close during the post-wave hold is a
    /// different fact depending on which generation it happened to.
    generation: Generation,
    /// Its token's `exp`, in whole Unix seconds. **Criterion 7's lower bound** — the instant
    /// before which the server may not close this connection for expiry.
    expires_at: i64,
    /// Whether the socket is open right now. This is what criterion 3 counts.
    open: AtomicBool,
    /// How many non-control frames have arrived, ever. The idle holds want a number they can read
    /// without taking a lock per connection, and criterion 5's "no more" wants a total it can
    /// check the two push phases' counts against — a frame that arrived between the windows is
    /// counted here and in no phase.
    arrivals: AtomicUsize,
    /// Every one of those frames, with the phase it landed in, when it landed and whether it was
    /// the envelope (§6, criterion 5). Written only by this connection's own task.
    ///
    /// A `Vec` behind a mutex rather than a channel because the run reads it exactly twice, after
    /// the window it is about has already closed. At capacity the whole population's logs come to
    /// some 48,000 entries — 6,000 sends over two windows, each landing on the eight connections
    /// its account holds — which is nothing beside the sockets themselves.
    arrived: Mutex<Vec<Arrival>>,
    /// How the **server** ended it, if it did. `None` for a socket still open, and for one the
    /// rig itself closed — the rig's own closes are not findings.
    closed: Mutex<Option<Closed>>,
}

/// One frame's arrival on one connection.
///
/// The message is a constant, so an arrival carries no identity of its own: §6's timing is by
/// **ordinal**, and the only thing that makes this entry the k-th delivery to this account is its
/// position in the connection's log for the phase.
#[derive(Clone, Copy)]
struct Arrival {
    /// The phase the connection's task was in when the frame landed, read from [`RunState`] at
    /// that instant. This is what puts the arrival in one window or the other.
    phase: Phase,
    /// When it landed, on the run's one monotonic clock (§6) — the same clock the sends are
    /// stamped on, which is the whole of what makes the difference a latency.
    at: Instant,
    /// Whether the frame was byte-equal to [`SESSION_REVOKED`] (criterion 5).
    exact: bool,
}

/// Which of the run's four sets a connection belongs to.
///
/// Four, because they are four different promises. The population crosses its deadline and is
/// expected to be closed `4002` (criterion 7); the canaries are on six-hour tokens and are
/// expected to be closed by nothing at all (§4); the second generation is what criterion 8 counts
/// and what criterion 4 applies to through the post-wave hold; and the ladder's connection is the
/// only one in the run the server is **meant** to close (§7).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Generation {
    /// The population as it was minted before t₀, at the committed lifetime.
    First,
    /// A canary: a declared probe on a six-hour token, not counted in N.
    Canary,
    /// A population connection re-established in the wave, on a token minted immediately before
    /// its own reconnect.
    Second,
    /// The burst ladder's connection, on a dedicated account and a six-hour token. Its `4003`s
    /// are provoked on purpose and are excluded from criterion 4 by
    /// [`owned_by_the_burst_ladder`].
    Ladder,
}

impl Generation {
    /// What a finding calls it.
    fn label(self) -> &'static str {
        match self {
            Self::First => "first generation",
            Self::Canary => "canary",
            Self::Second => "second generation",
            Self::Ladder => "burst ladder",
        }
    }
}

impl Conn {
    /// A connection that has not been opened yet.
    fn new(ordinal: usize, credential: &Credential, generation: Generation) -> Self {
        Self {
            ordinal,
            account: credential.account,
            generation,
            expires_at: credential.expires_at,
            open: AtomicBool::new(false),
            arrivals: AtomicUsize::new(0),
            arrived: Mutex::new(Vec::new()),
            closed: Mutex::new(None),
        }
    }

    /// How a finding names this connection: the ordinal, the account and which set it is in.
    fn name(&self) -> String {
        format!(
            "#{} (account {}, {})",
            self.ordinal,
            self.account,
            self.generation.label()
        )
    }

    /// Records one delivered frame, at the instant it was taken off the socket.
    ///
    /// The clock is read **first**, before the comparison and before the lock, so that neither
    /// the byte comparison nor another connection's contention on its own mutex is charged to
    /// this delivery's latency. The lock is this connection's alone and is held for a push.
    ///
    /// A poisoned mutex means this connection's task panicked while holding it, which cannot
    /// happen — nothing between the lock and the unlock can panic — but recovering the guard
    /// rather than dropping the entry keeps a defect in the rig from silently removing arrivals
    /// from the series it is measured by.
    fn note_arrival(&self, phase: Phase, frame: &WsMessage) {
        let at = Instant::now();

        self.arrivals.fetch_add(1, Ordering::Relaxed);
        let arrival = Arrival {
            phase,
            at,
            exact: is_envelope(frame),
        };

        self.arrived
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(arrival);
    }

    /// This connection's arrivals during `phase`, in the order they landed.
    ///
    /// A copy rather than a borrow: the log is behind a mutex the connection's own task is still
    /// writing to for the *next* phase, and a guard held across the tally would block it.
    fn arrivals_in(&self, phase: Phase) -> Vec<Arrival> {
        self.arrived
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|arrival| arrival.phase == phase)
            .copied()
            .collect()
    }

    /// Records how the server ended this connection, keeping the **first** such record.
    ///
    /// First rather than last because the first one is the one that says why: everything after a
    /// close is a consequence of it.
    fn note_close(&self, closed: Closed) {
        if let Ok(mut slot) = self.closed.lock() {
            slot.get_or_insert(closed);
        }
    }

    /// How the server ended it, as a report line, or `None` if it did not.
    fn close_report(&self) -> Option<(Phase, String)> {
        let slot = self.closed.lock().ok()?;
        let closed = slot.as_ref()?;

        Some((closed.phase, closed.detail.clone()))
    }

    /// The close as criterion 7 reads it: the code, the wall clock it landed on, and the prose.
    ///
    /// A copy rather than a borrow for [`Conn::arrivals_in`]'s reason — the guard would be held
    /// across the whole check, on a mutex the connection's own task may still be writing to.
    fn close_facts(&self) -> Option<CloseFacts> {
        let slot = self.closed.lock().ok()?;
        let closed = slot.as_ref()?;

        Some(CloseFacts {
            phase: closed.phase,
            code: closed.code,
            wall: closed.wall,
            at: closed.at,
            detail: closed.detail.clone(),
        })
    }

    /// Every frame that ever landed on this connection, in the order it landed.
    ///
    /// For the canary stream, which is **one continuous series across three phases** (§4): a
    /// probe message sent a moment before a phase change lands a moment after it, so matching the
    /// stream to its sends per phase would misalign every ordinal past the boundary. Across the
    /// whole log the k-th arrival is the k-th send to the account, which is §6's rule applied to
    /// a series that outlives a phase.
    fn every_arrival(&self) -> Vec<Arrival> {
        self.arrived
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// One connection's close, copied out from behind its mutex for the criterion 7 check.
struct CloseFacts {
    /// The phase it happened in.
    phase: Phase,
    /// The close code, if there was one.
    code: Option<u16>,
    /// The wall clock it landed on, for the comparison against `exp`.
    wall: Option<Duration>,
    /// The monotonic instant it landed on, for the recovery time.
    at: Instant,
    /// The prose a finding prints.
    detail: String,
}

/// How the server ended one connection.
struct Closed {
    /// The phase it happened in, read from [`RunState`] at the moment it happened.
    phase: Phase,
    /// The close code, when the server sent one. `None` for an empty close frame, a transport
    /// failure and a bare drop — the three endings that carry no code at all
    /// (`src/utilities/realtime/socket.rs:482-490`: `ClientClosed`, `Transport`, `QueueClosed` and
    /// `HeartbeatMissed` all map to `None`), and each of which is itself a criterion 7 finding.
    code: Option<u16>,
    /// The close code and what it means, or the transport failure that stood in for one —
    /// criterion 4 requires the code, and a bare drop has none, which is itself the finding.
    detail: String,
    /// The wall clock the close landed on, for the one comparison that cannot be made on a
    /// monotonic clock: criterion 7's "not before its token's `exp` in whole seconds".
    ///
    /// Read at the moment the frame came off the socket, so it is *after* the server's own
    /// decision — which is the direction the bound needs. `None` only if the system clock is
    /// before the epoch.
    wall: Option<Duration>,
    /// The same instant on the run's one monotonic clock, which is what the recovery time is
    /// measured from: criterion 17's "the time from the first expiry close to the full
    /// population being back" is a duration, and a duration is never taken off a wall clock here.
    at: Instant,
}

impl Closed {
    /// One close, stamped on both clocks at once.
    fn now(phase: Phase, code: Option<u16>, detail: String) -> Self {
        Self {
            phase,
            code,
            detail,
            wall: wall_clock_now(),
            at: Instant::now(),
        }
    }
}

/// What one handshake settled as. Sent once per connection, the instant the attempt resolves.
enum Attempt {
    /// A `101`, and how long it took.
    Admitted(Duration),
    /// Anything else, labelled by status (§10).
    Refused(String),
}

/// Everything one connection's task needs.
///
/// A struct rather than eight arguments: the list is long because a connection task is the one
/// place the whole rig meets — the address, the credential, the shared record, the in-flight
/// bound, the settle channel and the run's state.
struct ConnectionTask {
    /// Instance A, which is the only address this rig has (§15).
    addr: SocketAddr,
    /// This connection's account and token.
    credential: Credential,
    /// The record the run reads this connection through.
    conn: Arc<Conn>,
    /// The ramp's in-flight bound. Held only across the handshake, never into the read loop.
    permits: Arc<Semaphore>,
    /// Where the attempt's outcome is reported, once.
    settled: mpsc::UnboundedSender<Attempt>,
    /// The phase, and whether the rig is shutting down.
    state: watch::Receiver<RunState>,
    /// The rig's own bound on this handshake (§10, D60).
    bound: Duration,
}

/// The handshake request: the subprotocol carrier, and nothing else (D58).
///
/// The same shape `tests/realtime_fanout.rs` and `tests/realtime.rs` use, and the browser's:
/// `Sec-WebSocket-Protocol: <subprotocol>, <token>`. There is no URL-token mode in the server and
/// this rig does not invent one.
fn handshake_request(addr: SocketAddr, token: &str) -> HandshakeRequest<()> {
    HandshakeRequest::builder()
        .uri(format!("ws://{addr}/ws"))
        .header("Host", addr.to_string())
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", generate_key())
        .header(
            SEC_WEBSOCKET_PROTOCOL,
            format!("{REALTIME_SUBPROTOCOL}, {token}"),
        )
        .body(())
        .expect("a valid handshake request")
}

/// One connection, from the handshake to the close: the whole life of one population member.
///
/// The permit is dropped **before** the read loop starts. Holding it would mean the ramp's
/// in-flight bound became a population bound, and the 257th connection would wait for the first
/// one to close — which, this being the rig, is the end of the run.
async fn run_connection(task: ConnectionTask) {
    let ConnectionTask {
        addr,
        credential,
        conn,
        permits,
        settled,
        mut state,
        bound,
    } = task;

    let Ok(permit) = permits.acquire_owned().await else {
        return;
    };

    let started = Instant::now();
    let answered = tokio::time::timeout(
        bound,
        connect_async(handshake_request(addr, &credential.token)),
    )
    .await;
    let latency = started.elapsed();
    drop(permit);

    let mut socket = match answered {
        Ok(Ok((socket, response))) if response.status() == StatusCode::SWITCHING_PROTOCOLS => {
            socket
        }
        // `connect_async` reports a non-101 as an error, so this arm is the impossible one — kept
        // because "the handshake succeeded" and "the server switched protocols" are two claims,
        // and only the second one admits a connection.
        Ok(Ok((_, response))) => {
            let _ = settled.send(Attempt::Refused(response.status().as_u16().to_string()));
            return;
        }
        Ok(Err(error)) => {
            let _ = settled.send(Attempt::Refused(refusal_label(&error)));
            return;
        }
        Err(_) => {
            let _ = settled.send(Attempt::Refused(format!(
                "no answer within {}",
                as_seconds(bound)
            )));
            return;
        }
    };

    // Open before settled, so that a run which has received N admissions is a run whose N
    // connections are all visible as open — criterion 3 counts these, not the channel.
    conn.open.store(true, Ordering::SeqCst);
    let _ = settled.send(Attempt::Admitted(latency));

    read_until_closed(&mut socket, &conn, &mut state).await;
    conn.open.store(false, Ordering::SeqCst);
}

/// Reads this socket continuously until the server ends it or the rig asks it to close.
///
/// **This loop is the mitigation for §19 risk 1.** A connection that is not polled cannot answer
/// a ping, and the server reaps a connection that has missed [`REAP_MISSES`] of them — so a
/// generator that stops reading at any point produces a report full of healthy clients being
/// reaped, and the defect is the rig's.
///
/// **A reader that only reads still gets its pong onto the wire.** Verified against the vendored
/// source rather than recalled: `tungstenite-0.29.0/src/protocol/mod.rs:457-466` flushes
/// `additional_send` — where the pong is queued on receipt of a ping — at the **top of the next
/// `read()`**, and `tokio-tungstenite-0.29.0/src/lib.rs:303` is `Stream::poll_next` calling that
/// same `read()`. So a loop that returns to `socket.next()` promptly needs no explicit flush, and
/// this one does nothing between frames. The small run's four-second hold over its three-second
/// reap window is what proves it on every push, rather than leaving it as a claim about a
/// dependency.
///
/// The two branches cannot both borrow `state`, which is why the phase is read through a clone:
/// `changed()` holds the receiver mutably for as long as the select arm exists.
async fn read_until_closed(
    socket: &mut Socket,
    conn: &Conn,
    state: &mut watch::Receiver<RunState>,
) {
    let view = state.clone();

    loop {
        tokio::select! {
            changed = state.changed() => {
                // A dropped sender means the run is over and nobody is left to ask; treat it as
                // the stop it is. Any other wake is a phase change, and the loop goes back to
                // reading — which is the only thing keeping the pongs flowing.
                if changed.is_err() || view.borrow().stopping {
                    let _ = tokio::time::timeout(CLOSE_FRAME_BOUND, socket.close(None)).await;
                    return;
                }
            }
            frame = socket.next() => {
                let RunState { phase, stopping } = *view.borrow();

                match frame {
                    Some(Ok(frame @ (WsMessage::Text(_) | WsMessage::Binary(_)))) => {
                        conn.note_arrival(phase, &frame);
                    }
                    // Control frames are the heartbeat, and the pong for a ping has already been
                    // queued by the read that produced it (see above). Nothing to do but come
                    // back for the next frame, promptly.
                    Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_))) => {}
                    Some(Ok(WsMessage::Close(close))) => {
                        if !stopping {
                            let code = close.as_ref().map(|frame| u16::from(frame.code));
                            conn.note_close(Closed::now(
                                phase,
                                code,
                                close_detail(close.as_ref()),
                            ));
                        }
                        return;
                    }
                    Some(Err(error)) => {
                        if !stopping {
                            conn.note_close(Closed::now(
                                phase,
                                None,
                                format!("no close code — the transport failed: {error}"),
                            ));
                        }
                        return;
                    }
                    None => {
                        if !stopping {
                            conn.note_close(Closed::now(
                                phase,
                                None,
                                "no close code — the socket ended with no close frame".to_owned(),
                            ));
                        }
                        return;
                    }
                }
            }
        }
    }
}

/// Whether a delivered frame is the `session.revoked` envelope, **byte for byte** (criterion 5).
///
/// A binary frame is never the envelope, whatever bytes it carries: the server writes this
/// message as `Message::Text(Utf8Bytes::from(serde_json::to_string(message)))` at
/// `src/utilities/realtime/socket.rs:653-660`, so a delivery arriving as binary is a different frame from
/// the one the contract promises even when it decodes to the same JSON. Saying so here rather
/// than accepting either kind is what keeps criterion 5 a statement about the wire.
fn is_envelope(frame: &WsMessage) -> bool {
    match frame {
        WsMessage::Text(text) => text.as_str() == SESSION_REVOKED,
        _ => false,
    }
}

/// A close frame as criterion 4 asks for it: the code, always.
///
/// A close with no frame at all is a distinct fact from one carrying `4002`, and saying so is the
/// whole of what makes a close finding actionable.
fn close_detail(close: Option<&tokio_tungstenite::tungstenite::protocol::CloseFrame>) -> String {
    match close {
        Some(frame) => format!("close code {}", u16::from(frame.code)),
        None => "an empty close frame, carrying no code".to_owned(),
    }
}

/// The label one refusal is counted under (§10: "by status, not just totalled").
///
/// A status number when the server answered, the I/O *kind* when the transport failed — never the
/// per-connection error text, which would turn the refusal table into one row per connection and
/// stop it being a count of anything.
fn refusal_label(error: &WsError) -> String {
    match error {
        WsError::Http(response) => response.status().as_u16().to_string(),
        WsError::Io(io) => format!("io: {}", io.kind()),
        other => format!("transport: {other}"),
    }
}

// === The ramp (§4, §10) ========================================================

/// What the ramp did, and everything it left running.
struct Ramp {
    /// One record per attempted connection, in the order they were dealt.
    conns: Vec<Arc<Conn>>,
    /// One task per connection, still reading. Ended by [`close_population`], never dropped —
    /// dropping a `JoinHandle` detaches the task rather than stopping it.
    readers: Vec<JoinHandle<()>>,
    /// Handshake latencies for the connections that were admitted (criterion 17, ramp half).
    handshakes: Vec<Duration>,
    /// Non-101 answers by status.
    refusals: BTreeMap<String, usize>,
    /// How many attempts resolved either way before the ramp stopped waiting.
    settled: usize,
    /// How long the ramp took.
    elapsed: Duration,
    /// Whether it stopped because it ran out of time rather than because every attempt settled.
    hit_deadline: bool,
}

/// Opens the whole population, at most [`HANDSHAKES_IN_FLIGHT`] handshakes at a time.
///
/// Every task is spawned up front and gated on a semaphore, rather than dealt in batches of 256:
/// a batch waits for its slowest member, which would make the ramp's own pacing — not the
/// server's admission — the thing the handshake percentiles describe.
///
/// The wait ends when every attempt has settled **or** at `deadline`, which §4 puts at
/// t₀ + lifetime ÷ 3. Past it the run has not reached N, and that is one of the two early exits:
/// generous by two orders of magnitude, so reaching it means something is wrong rather than slow.
async fn ramp_to_population(
    addr: SocketAddr,
    credentials: Vec<Credential>,
    generation: Generation,
    state: &watch::Sender<RunState>,
    bound: Duration,
    deadline: Instant,
) -> Ramp {
    let attempts = credentials.len();
    let permits = Arc::new(Semaphore::new(HANDSHAKES_IN_FLIGHT));
    let (settle, mut settlements) = mpsc::unbounded_channel();
    let started = Instant::now();

    let mut conns = Vec::with_capacity(attempts);
    let mut readers = Vec::with_capacity(attempts);
    for (ordinal, credential) in credentials.into_iter().enumerate() {
        let conn = Arc::new(Conn::new(ordinal, &credential, generation));
        conns.push(Arc::clone(&conn));

        readers.push(tokio::spawn(run_connection(ConnectionTask {
            addr,
            credential,
            conn,
            permits: Arc::clone(&permits),
            settled: settle.clone(),
            state: state.subscribe(),
            bound,
        })));
    }
    // The last sender the run itself holds. Without this the channel never closes and a ramp
    // whose tasks all ended would wait for its deadline instead of noticing.
    drop(settle);

    let mut handshakes = Vec::with_capacity(attempts);
    let mut refusals: BTreeMap<String, usize> = BTreeMap::new();
    let mut settled = 0;
    let mut hit_deadline = false;

    while settled < attempts {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            hit_deadline = true;
            break;
        }

        match tokio::time::timeout(remaining, settlements.recv()).await {
            Ok(Some(Attempt::Admitted(latency))) => {
                handshakes.push(latency);
                settled += 1;
            }
            Ok(Some(Attempt::Refused(status))) => {
                *refusals.entry(status).or_default() += 1;
                settled += 1;
            }
            // Every task has ended and the channel is closed: nothing further can settle.
            Ok(None) => break,
            Err(_) => {
                hit_deadline = true;
                break;
            }
        }
    }

    Ramp {
        conns,
        readers,
        handshakes,
        refusals,
        settled,
        elapsed: started.elapsed(),
        hit_deadline,
    }
}

/// The rig's bound on one handshake, by profile (§10, D60).
fn handshake_bound(profile: &Profile) -> Duration {
    if profile.capacity {
        CAPACITY_HANDSHAKE_BOUND
    } else {
        SMALL_HANDSHAKE_BOUND
    }
}

/// How long the ramp has to reach N: a third of the token lifetime (§4).
///
/// A floor of one second, for the lifetimes [`ENV_TOKEN_TTL_SECS`] permits that would otherwise
/// divide to nothing — a rig developing against a two-second token would have a deadline in the
/// past before the first handshake, which is a confusing way to report a working ramp.
fn ramp_deadline(profile: &Profile) -> Duration {
    Duration::from_secs((profile.token_ttl_secs / 3).max(1))
}

/// How many of these connections are open right now. **This is criterion 3's count.**
fn open_count(conns: &[Arc<Conn>]) -> usize {
    conns
        .iter()
        .filter(|conn| conn.open.load(Ordering::SeqCst))
        .count()
}

/// How many frames the whole population has received.
fn total_arrivals(conns: &[Arc<Conn>]) -> usize {
    conns
        .iter()
        .map(|conn| conn.arrivals.load(Ordering::Relaxed))
        .sum()
}

// === The idle hold (§4, §19 risk 1) ============================================

/// `interval × (misses + 1)`: how long a connection that stops answering pings lives.
///
/// The server's own arithmetic, from `src/utilities/realtime/socket.rs:159` and its doc comment — the first
/// tick pings and counts a miss, the second counts the second, and the third finds the budget
/// spent and ends the connection.
fn reap_window(heartbeat_secs: u64) -> Duration {
    Duration::from_secs(heartbeat_secs.saturating_mul(u64::from(REAP_MISSES) + 1))
}

/// How long the population is held open and idle (§4).
///
/// Two reap windows at capacity, so that a reap of an answering client has two chances to happen
/// and criterion 4 is a statement about a settled population rather than about one window's luck.
/// [`SMALL_IDLE_HOLD`] in the small run, which is one window plus a second.
fn idle_hold(profile: &Profile) -> Duration {
    if profile.capacity {
        reap_window(profile.heartbeat_secs) * CAPACITY_HOLD_WINDOWS
    } else {
        SMALL_IDLE_HOLD
    }
}

// === The steady push, on both paths (§6, §7) ===================================

/// The rate a window really offered, as a string the report prints.
///
/// **Recorded, never asserted** (§9). The nominal rate is [`PUSH_RATE_PER_SECOND`]; this is what
/// the seam actually took, and the two differ exactly when a send took longer than the interval —
/// which is the one thing the pacing below deliberately does not hide by bursting.
fn offered_rate(offered: usize, elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return "—".to_owned();
    }

    format!("{:.0}", offered as f64 / seconds)
}

/// How long one path's push window lasts.
fn push_window(profile: &Profile) -> Duration {
    if profile.capacity {
        CAPACITY_PUSH_WINDOW
    } else {
        SMALL_PUSH_WINDOW
    }
}

/// How long the run waits for a window's last delivery before it counts what arrived.
fn settle_bound(profile: &Profile) -> Duration {
    if profile.capacity {
        CAPACITY_SETTLE_BOUND
    } else {
        SMALL_SETTLE_BOUND
    }
}

/// What one push window offered, and when.
///
/// The send instants are the **other half of §6's timing by ordinal**: the message is a constant
/// with no identity in it, so the only thing that makes an arrival the k-th delivery to an
/// account is that it is the k-th frame that account's connections saw in this window. The k-th
/// instant here is what it is subtracted from.
struct Pushed {
    /// Per account, in order, the instant each message to it was handed to the push seam.
    sends: BTreeMap<i64, Vec<Instant>>,
    /// How many messages were offered in all.
    offered: usize,
    /// How long the window really took, which is what the achieved rate is read from. **Recorded,
    /// never asserted** (§9): a window that offered fewer than it meant to says so in the report.
    elapsed: Duration,
}

/// Pushes the envelope steadily through one seam for `window`, round-robin over `accounts`.
///
/// `push` is the whole of what makes this the local path or the cross-instance one (§6). Given
/// instance A's own fanout, the message reaches the connections through the registry and the
/// socket tasks, and the `PUBLISH` that follows comes back to A's subscriber and is discarded by
/// origin. Given instance B's, B finds nobody locally, publishes, and A's single subscriber
/// decodes it and hands it to the same registry. The population, the rate and the message are
/// identical; the seam is not.
///
/// **One path at a time per account** (§6): the two windows run in sequence over the same
/// accounts, never at once, so a connection's k-th arrival in a phase has exactly one send it
/// could have come from.
///
/// The send instant is taken **immediately before** the await, so that what the latency measures
/// is the seam and everything past it, and never the rig's own turn at the scheduler while it
/// waited for the tick.
///
/// **Pacing does not catch up**, and this is read out of the vendored source rather than
/// recalled. `MissedTickBehavior`'s default is `Burst`
/// (`tokio-1.53.1/src/time/interval.rs:360-361`, `impl Default`), and a tick more than five
/// milliseconds late goes through it (`interval.rs:473-479`) — so under `Burst` one slow send
/// fires the ticks it missed back to back, which is a burst against an outbound queue 32 deep in
/// a phase that also asserts criterion 4. `Delay` schedules the next tick at `now + period`
/// instead (`interval.rs:335-338`, `next_timeout`), so a slow seam lowers the achieved rate
/// rather than storing up a burst, and [`offered_rate`] prints what was really offered. The
/// first tick completes immediately — `interval(period)` starts the timer at `Instant::now()`
/// (`interval.rs:73-76`) — which is why a window's first send is at its start and not one
/// interval into it.
async fn steady_push(push: &dyn IRealtimePush, accounts: &[i64], window: Duration) -> Pushed {
    let message = RealtimeMessage::session_revoked();
    let mut sends: BTreeMap<i64, Vec<Instant>> = BTreeMap::new();
    let mut offered = 0_usize;

    let mut ticker = tokio::time::interval(PUSH_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut round_robin = accounts.iter().copied().cycle();

    let started = Instant::now();
    let until = started + window;

    loop {
        ticker.tick().await;
        if Instant::now() >= until {
            break;
        }

        // Empty only if the run seeded no population account, in which case there is nothing to
        // push to and the phase's empty row is criterion 2's guard's business, not a hang here.
        let Some(account) = round_robin.next() else {
            break;
        };

        let at = Instant::now();
        push.send_to_user(account, &message).await;
        sends.entry(account).or_default().push(at);
        offered += 1;
    }

    Pushed {
        sends,
        offered,
        elapsed: started.elapsed(),
    }
}

/// How many frames the open population should see from one window's sends.
fn expected_deliveries(conns: &[Arc<Conn>], sends: &BTreeMap<i64, Vec<Instant>>) -> usize {
    conns
        .iter()
        .filter(|conn| conn.open.load(Ordering::SeqCst))
        .map(|conn| sends.get(&conn.account).map_or(0, Vec::len))
        .sum()
}

/// Waits for the window's deliveries to land, and then one quiet beat longer.
///
/// **The beat is the "no more" half of criterion 5.** A settle that stopped the moment the
/// expected count was reached could not see a duplicate still in flight: it would land after the
/// count was taken, in the *next* phase, where its ordinal would mean nothing and where it would
/// be read as that phase's surplus. [`SURPLUS_BEAT`] is held with the phase unchanged, so a
/// duplicate lands in the window it belongs to and is counted against it.
///
/// The bound is not a latency assertion and nothing is measured against it (§9): it is the limit
/// on waiting for a message that may never come, so that a lost delivery becomes a finding with
/// a number beside it instead of a run that never ends.
///
/// Counted through the population's atomic totals rather than its per-connection logs: the logs
/// are being written by ten thousand tasks while this polls, and a poll that took every lock
/// forty times a second would be charging the measurement for the act of measuring.
async fn settle_deliveries(
    conns: &[Arc<Conn>],
    before: usize,
    expected: usize,
    bound: Duration,
) -> Duration {
    let started = Instant::now();
    let deadline = started + bound;

    while total_arrivals(conns).saturating_sub(before) < expected {
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(SETTLE_POLL_INTERVAL).await;
    }

    let arrived_in = started.elapsed();
    tokio::time::sleep(SURPLUS_BEAT).await;

    arrived_in
}

/// What one window's deliveries came to.
struct Tally {
    /// The delivery latencies, from the connections whose counts were exact — **recorded, never
    /// asserted** (§9).
    latencies: Vec<Duration>,
    /// Frames that landed in this phase across the whole population, open or not.
    delivered: usize,
    /// Connections open when the window was counted.
    open: usize,
    /// How many of those had exactly the count their account was sent.
    exact_counts: usize,
}

/// Counts one window's deliveries, times them by ordinal, and files what did not hold.
///
/// **Criterion 5, in both directions.** Every open connection is expected to have seen exactly as
/// many frames as its account was sent — no fewer and no more — and every frame is expected to be
/// byte-equal to the envelope. A connection whose count is wrong is a finding, and **its
/// latencies leave the series** (§6): its k-th arrival is not its account's k-th send once one is
/// missing, so every difference after the gap would be a fiction, and the percentiles printed
/// from them would be a plausible fiction.
///
/// **A connection the server closed is not counted here.** Its short count is the consequence of
/// a close that criterion 4 has already filed with its code and its phase, and filing it a second
/// time under criterion 5 would print two findings about one event and suggest two defects.
///
/// Findings are grouped, with [`DELIVERY_EXAMPLES`] connections named: a capacity run whose
/// subscriber died mid-window would otherwise print one line per connection (§16).
fn tally_deliveries(
    report: &mut Report,
    phase: Phase,
    conns: &[Arc<Conn>],
    sends: &BTreeMap<i64, Vec<Instant>>,
) -> Tally {
    let mut latencies = Vec::new();
    let mut delivered = 0;
    let mut open = 0;
    let mut exact_counts = 0;

    let mut short: (usize, usize, Vec<String>) = (0, 0, Vec::new());
    let mut surplus: (usize, usize, Vec<String>) = (0, 0, Vec::new());
    let mut wrong_bytes: (usize, usize, Vec<String>) = (0, 0, Vec::new());

    for conn in conns {
        let arrivals = conn.arrivals_in(phase);
        delivered += arrivals.len();

        if !conn.open.load(Ordering::SeqCst) {
            continue;
        }
        open += 1;

        let sent = sends.get(&conn.account).map_or(&[][..], Vec::as_slice);
        let example = conn.name();

        let off_envelope = arrivals.iter().filter(|arrival| !arrival.exact).count();
        if off_envelope > 0 {
            wrong_bytes.0 += 1;
            wrong_bytes.1 += off_envelope;
            if wrong_bytes.2.len() < DELIVERY_EXAMPLES {
                wrong_bytes.2.push(example.clone());
            }
        }

        if arrivals.len() == sent.len() {
            exact_counts += 1;
            // Timing by ordinal (§6), and only where the ordinals are known to line up.
            latencies.extend(
                arrivals
                    .iter()
                    .zip(sent)
                    .map(|(arrival, sent_at)| arrival.at.saturating_duration_since(*sent_at)),
            );
        } else if arrivals.len() < sent.len() {
            short.0 += 1;
            short.1 += sent.len() - arrivals.len();
            if short.2.len() < DELIVERY_EXAMPLES {
                short.2.push(example);
            }
        } else {
            surplus.0 += 1;
            surplus.1 += arrivals.len() - sent.len();
            if surplus.2.len() < DELIVERY_EXAMPLES {
                surplus.2.push(example);
            }
        }
    }

    if short.0 > 0 {
        report.find(
            phase,
            "criterion 5",
            format!(
                "{} open connection(s) were short by {} message(s) in all during the {}; for \
                 example {}. Their latencies are not in the series below: past a missing \
                 delivery the k-th arrival is no longer the k-th send, so every difference \
                 after it would be fiction.",
                short.0,
                short.1,
                phase.label(),
                short.2.join(", ")
            ),
        );
    }
    if surplus.0 > 0 {
        report.find(
            phase,
            "criterion 5",
            format!(
                "{} open connection(s) received {} message(s) more than their account was sent \
                 during the {}; for example {}. A duplicate is as much a failure of exactness as \
                 a loss, and one of each on the same connection would have cancelled out unseen \
                 (§6). Their latencies are not in the series below.",
                surplus.0,
                surplus.1,
                phase.label(),
                surplus.2.join(", ")
            ),
        );
    }
    if wrong_bytes.0 > 0 {
        report.find(
            phase,
            "criterion 5",
            format!(
                "{} frame(s) across {} connection(s) were not byte-equal to the session.revoked \
                 envelope during the {}; for example {}. The envelope is the only message that \
                 exists, so a frame that is not it is either a message contract that moved \
                 without this rig being told or a delivery that was corrupted on the way.",
                wrong_bytes.1,
                wrong_bytes.0,
                phase.label(),
                wrong_bytes.2.join(", ")
            ),
        );
    }

    Tally {
        latencies,
        delivered,
        open,
        exact_counts,
    }
}

// === The quiet, the deadline and the wave (§4, §10, §11.1, §11.5) =============

/// How long the run waits for the population's `4002` before calling it missing.
fn expiry_grace(profile: &Profile) -> Duration {
    if profile.capacity {
        CAPACITY_EXPIRY_GRACE
    } else {
        SMALL_EXPIRY_GRACE
    }
}

/// Criterion 8's bound: how long the population has to be back to exactly N.
fn recovery_bound(profile: &Profile) -> Duration {
    if profile.capacity {
        CAPACITY_RECOVERY_BOUND
    } else {
        SMALL_RECOVERY_BOUND
    }
}

/// The hold after the wave (§4). The small run reuses [`SMALL_IDLE_HOLD`], which is already a
/// second longer than its reap window — the same test of §19 risk 1, applied to the second
/// generation.
fn post_wave_hold(profile: &Profile) -> Duration {
    if profile.capacity {
        CAPACITY_POST_WAVE_HOLD
    } else {
        SMALL_IDLE_HOLD
    }
}

/// How far into the post-wave hold the canary probe stream runs (§4).
fn probe_tail(profile: &Profile) -> Duration {
    if profile.capacity {
        CAPACITY_PROBE_TAIL
    } else {
        SMALL_PROBE_TAIL
    }
}

/// The canary probe stream: ten messages a second to the canaries, on the **local** path (§4).
///
/// It runs from the quiet phase, through the wave, to [`probe_tail`] into the post-wave hold —
/// **one series**, and the two halves §11.1 compares are cut out of it at the first `4002` rather
/// than measured separately. That is the whole point of the canaries: the same connections, the
/// same seam, the same rate, measured in quiet and in the storm, so that a difference between the
/// halves is a difference in the server and not in the arrangement.
///
/// The local path, because §11.1's question is the **registry lock** — the thing a push contends
/// on when ten thousand sockets are registering and deregistering at once. The cross-instance
/// path would add Redis and the subscriber to the measurement, which is §11.4's question.
struct ProbeStream {
    /// Set once, to stop the loop. Checked after each tick and before each send, so no message is
    /// offered after the stream has been asked to stop.
    flag: Arc<AtomicBool>,
    /// The loop itself, which hands back what it offered.
    task: JoinHandle<Pushed>,
}

impl ProbeStream {
    /// Starts the stream. Nothing is pushed to a canary account by anything else in the run, so
    /// what this offered and what the canaries received are the same series (§6's timing by
    /// ordinal, applied across the whole stream rather than within one phase).
    fn start(push: Arc<RedisFanout>, canaries: Vec<i64>) -> Self {
        let flag = Arc::new(AtomicBool::new(false));

        Self {
            flag: Arc::clone(&flag),
            task: tokio::spawn(run_probe_stream(push, canaries, flag)),
        }
    }

    /// Stops the stream and takes what it offered.
    ///
    /// # Panics
    /// Panics if the stream's task panicked, which would mean the canary series is a fiction and
    /// nothing below it could be read.
    async fn stop(self) -> Pushed {
        self.flag.store(true, Ordering::SeqCst);

        self.task
            .await
            .expect("the canary probe stream does not panic")
    }
}

/// The stream's loop. Paced exactly as [`steady_push`] is, and for the same reasons.
async fn run_probe_stream(
    push: Arc<RedisFanout>,
    canaries: Vec<i64>,
    flag: Arc<AtomicBool>,
) -> Pushed {
    let message = RealtimeMessage::session_revoked();
    let mut sends: BTreeMap<i64, Vec<Instant>> = BTreeMap::new();
    let mut offered = 0_usize;

    let mut ticker = tokio::time::interval(CANARY_PROBE_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut round_robin = canaries.iter().copied().cycle();

    let started = Instant::now();

    loop {
        ticker.tick().await;
        // Checked here rather than at the top of the loop so that the stop is observed *before*
        // a send rather than after one: a message offered after the stream stopped would land
        // after the settle that counts the series and be read as a surplus.
        if flag.load(Ordering::SeqCst) {
            break;
        }

        let Some(account) = round_robin.next() else {
            break;
        };

        let at = Instant::now();
        push.send_to_user(account, &message).await;
        sends.entry(account).or_default().push(at);
        offered += 1;
    }

    Pushed {
        sends,
        offered,
        elapsed: started.elapsed(),
    }
}

/// The canary stream, cut into the halves §11.1 compares.
struct CanarySeries {
    /// Latencies whose message was offered **before** the first `4002`.
    quiet: Vec<Duration>,
    /// Latencies whose message was offered **at or after** it: the storm, and the tail into the
    /// post-wave hold that §4 schedules.
    storm: Vec<Duration>,
    /// The sub-range of `storm` offered while the population was actually coming back — from the
    /// first `4002` to the instant the full population was open again. **This is §11.1's "wave
    /// p99"**: the tail after recovery is quiet again, and blending it in would dilute exactly
    /// the number the registry-lock question turns on.
    in_the_wave: Vec<Duration>,
    /// Canaries whose count matched their account's sends, and whose latencies are above.
    matched: usize,
    /// Canaries whose count did not, whose series was dropped for [`tally_deliveries`]'s reason.
    dropped: usize,
    /// Frames the canaries received in all.
    delivered: usize,
}

/// Matches the canary stream to its sends by ordinal and splits it at the first `4002` (§4).
///
/// **A dropped canary is an observation, not a finding.** Criterion 5's exactness is scoped to
/// the steady-push phase, and the canary stream is criterion 19's *record*; turning a short count
/// here into a failure would be asserting on the thing §9 puts furthest out of reach. What it
/// does instead is take that canary's latencies out of both halves — past a missing delivery the
/// k-th arrival is not the k-th send — and say so in the report, so a comparison made on three
/// canaries out of four is read as one.
fn canary_series(
    canaries: &[Arc<Conn>],
    sends: &BTreeMap<i64, Vec<Instant>>,
    first_close: Option<Instant>,
    back_at: Option<Instant>,
) -> CanarySeries {
    let mut series = CanarySeries {
        quiet: Vec::new(),
        storm: Vec::new(),
        in_the_wave: Vec::new(),
        matched: 0,
        dropped: 0,
        delivered: 0,
    };

    for conn in canaries {
        let arrivals = conn.every_arrival();
        series.delivered += arrivals.len();

        let sent = sends.get(&conn.account).map_or(&[][..], Vec::as_slice);
        if arrivals.len() != sent.len() {
            series.dropped += 1;
            continue;
        }
        series.matched += 1;

        for (arrival, sent_at) in arrivals.iter().zip(sent) {
            let latency = arrival.at.saturating_duration_since(*sent_at);

            // Split on the **send** instant, not the arrival: a message offered in quiet that
            // arrives in the storm is exactly the delivery the storm slowed down, and filing it
            // under quiet would hide the one effect §11.1 is looking for.
            match first_close {
                Some(close) if *sent_at >= close => {
                    series.storm.push(latency);
                    if back_at.is_none_or(|back| *sent_at < back) {
                        series.in_the_wave.push(latency);
                    }
                }
                _ => series.quiet.push(latency),
            }
        }
    }

    series
}

/// What the deadline did to the population (criterion 7).
struct DeadlineFacts {
    /// The **first** expiry close, on the monotonic clock. Criterion 17's recovery time is
    /// measured from it.
    first_close: Option<Instant>,
    /// How many of the crossing connections the server closed at all.
    closed: usize,
    /// How many of those carried `4002`.
    with_expiry_code: usize,
    /// How many landed in [`Phase::Quiet`] rather than [`Phase::Wave`] — a lead that was too
    /// short, which is a fact about the rig and worth seeing before it is worth worrying about.
    in_quiet: usize,
    /// The smallest and largest margin between a close and its token's `exp`, in seconds.
    /// **Recorded, never asserted** (§9); only the sign of the smallest is checked.
    margins: (Option<f64>, Option<f64>),
}

/// Criterion 7: every population socket closed `4002`, and none of them before its token's `exp`.
///
/// **The lower bound is structural, and reading the server is how that was established rather
/// than assumed.** `SocketLimits::token_deadline` (`src/utilities/realtime/socket.rs:255-258`) turns the
/// token's `exp` into a monotonic deadline through `token_lifetime`
/// (`src/utilities/realtime/socket.rs:711-719`), which computes `exp - now_unix` where `now_unix` is
/// `Utc::now().timestamp()` — the wall clock **floored to whole seconds**. Flooring makes the
/// remaining lifetime no smaller than the true remainder, so the deadline the server sleeps to
/// is at or after `exp` and never before it. That is why this check is worth writing as an
/// assertion: it is a lower bound the code makes true by construction, so a violation is a
/// changed design and not a slow machine.
///
/// The code is checked against `4002` and nothing else, which is criterion 7's other half. The
/// server maps `Ending::TokenExpired` to `CLOSE_TOKEN_EXPIRED` at `src/utilities/realtime/socket.rs:487`,
/// and the four endings that map to `None` (`:484-490`) send no close frame at all — so a bare
/// drop here is not a missing code, it is a *different ending*, and the finding says which
/// endings those are so that whoever reads it knows where to look.
///
/// Only connections that were **open when the quiet began** are checked — the last instant
/// criterion 4 was still asserting nothing closes. One the server had already closed during a
/// hold or a push is criterion 4's, already filed with its own code and phase, and reporting it
/// again here would print two findings about one event. From the quiet onward the ownership is
/// the other way round: `report_closes` stands down for this set, so one that dies here is
/// reported by this check and by nothing else.
fn check_the_deadline(
    report: &mut Report,
    profile: &Profile,
    crossing: &[Arc<Conn>],
) -> DeadlineFacts {
    let mut facts = DeadlineFacts {
        first_close: None,
        closed: 0,
        with_expiry_code: 0,
        in_quiet: 0,
        margins: (None, None),
    };

    let mut never: (usize, Vec<String>) = (0, Vec::new());
    let mut wrong: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();
    let mut early: (usize, Vec<String>) = (0, Vec::new());

    for conn in crossing {
        let Some(close) = conn.close_facts() else {
            never.0 += 1;
            if never.1.len() < CLOSE_EXAMPLES {
                never.1.push(conn.name());
            }
            continue;
        };

        facts.closed += 1;
        facts.first_close = Some(
            facts
                .first_close
                .map_or(close.at, |first| first.min(close.at)),
        );
        if close.phase == Phase::Quiet {
            facts.in_quiet += 1;
        }

        if close.code == Some(CLOSE_TOKEN_EXPIRED) {
            facts.with_expiry_code += 1;
        } else {
            let group = wrong.entry(close.detail).or_default();
            group.0 += 1;
            if group.1.len() < CLOSE_EXAMPLES {
                group.1.push(conn.name());
            }
        }

        // The wall-clock half of criterion 7, "in whole seconds" as it is worded: `exp` is an
        // integer second and the close is compared against it by its own whole second.
        let (Some(wall), Ok(expires_at)) = (close.wall, u64::try_from(conn.expires_at)) else {
            continue;
        };
        if wall.as_secs() < expires_at {
            early.0 += 1;
            if early.1.len() < CLOSE_EXAMPLES {
                early.1.push(conn.name());
            }
        }

        let margin = wall.as_secs_f64() - expires_at as f64;
        facts.margins.0 = Some(facts.margins.0.map_or(margin, |low: f64| low.min(margin)));
        facts.margins.1 = Some(facts.margins.1.map_or(margin, |high: f64| high.max(margin)));
    }

    if never.0 > 0 {
        report.find(
            Phase::Wave,
            "criterion 7",
            format!(
                "{} of {} connection(s) that crossed the deadline were never closed by the \
                 server, {} after the wave began; for example {}. A socket that outlives its \
                 token's exp is the one thing D59's whole design rests on not happening.",
                never.0,
                crossing.len(),
                as_seconds(expiry_grace(profile)),
                never.1.join(", "),
            ),
        );
    }
    for (detail, (count, examples)) in wrong {
        report.find(
            Phase::Wave,
            "criterion 7",
            format!(
                "{count} connection(s) crossing the deadline were closed with {detail}, not \
                 close code {CLOSE_TOKEN_EXPIRED}; for example {}. Four of the server's nine \
                 endings send no close frame at all (src/utilities/realtime/socket.rs:482-490) — a client \
                 closing, a transport failure, the outbound queue closing and a heartbeat reap — \
                 so a close with no code here is one of those endings winning the select against \
                 the token deadline, not the expiry arriving without its code.",
                examples.join(", "),
            ),
        );
    }
    if early.0 > 0 {
        report.find(
            Phase::Wave,
            "criterion 7",
            format!(
                "{} connection(s) were closed before their token's exp; for example {}. The \
                 server floors the wall clock when it computes the remaining lifetime \
                 (src/utilities/realtime/socket.rs:711-719), so its deadline is at or after exp by \
                 construction — an early close means that arithmetic has changed.",
                early.0,
                early.1.join(", "),
            ),
        );
    }

    facts
}

/// The close code the server sends when a token's `exp` passes.
///
/// `4002`, from the nine-endings table at `src/utilities/realtime/socket.rs:40-50` and from
/// `Ending::close_code`'s `Self::TokenExpired => Some(CLOSE_TOKEN_EXPIRED)` at
/// `src/utilities/realtime/socket.rs:487`. Duplicated here rather than imported because `CLOSE_TOKEN_EXPIRED`
/// is private to that module and no task in this slice may add a `pub` to `src/` (§6) — the same
/// arrangement, and the same reason, as [`REAP_MISSES`].
const CLOSE_TOKEN_EXPIRED: u16 = 4002;

/// What the reconnect storm did (§4, §10, criteria 8 and 17).
struct Wave {
    /// One record per connection that came back, in the order the answers arrived.
    conns: Vec<Arc<Conn>>,
    /// One task per connection the wave expected back, each still reading whatever it opened.
    readers: Vec<JoinHandle<()>>,
    /// Handshake latencies for the reconnects that were admitted — criterion 17's **wave** half,
    /// kept separate from the ramp's as §10 requires.
    handshakes: Vec<Duration>,
    /// Non-101 answers by status (§10). Every one of them was retried.
    refusals: BTreeMap<String, usize>,
    /// The instant the population was back to what the wave expected, if it got there.
    back_at: Option<Instant>,
    /// How long the wave took from the phase opening to that instant, or to the bound.
    elapsed: Duration,
}

/// Everything one reconnect task needs.
struct ReconnectTask {
    /// Instance A, the only address this rig has (§15).
    addr: SocketAddr,
    /// The ordinal of the first-generation connection this replaces, so the two can be told apart
    /// in a finding by generation and matched by number.
    ordinal: usize,
    /// The account to mint for and reconnect as.
    account: i64,
    /// The issuer and audience the fresh token is signed with.
    issuer: Arc<str>,
    audience: Arc<str>,
    /// The first-generation connection whose close this one waits for.
    first: Arc<Conn>,
    /// `LOAD_TEST_STORM_WINDOW`: how many of these may be in flight at once (§4).
    permits: Arc<Semaphore>,
    /// Where the answer goes, once per attempt.
    settled: mpsc::UnboundedSender<Reconnected>,
    /// The phase, and whether the rig is shutting down.
    state: watch::Receiver<RunState>,
    /// The rig's own bound on one handshake (§10, D60).
    bound: Duration,
    /// When to stop waiting and stop retrying.
    deadline: Instant,
}

/// One reconnect attempt's outcome.
enum Reconnected {
    /// A `101`: the new connection, and how long the handshake took.
    Admitted(Arc<Conn>, Duration),
    /// Anything else, by status (§10). The task waits [`RECONNECT_RETRY_DELAY`] and tries again.
    Refused(String),
}

/// Re-establishes one connection: waits for its `4002`, mints, reconnects, and reads.
///
/// **The token is minted immediately before the handshake** (§4), which is what makes §10's third
/// prediction — no 401s — a statement about the rig rather than a hope. It is minted at the canary
/// lifetime, so nothing after the wave races a second deadline: the post-wave hold, the ladders
/// and the teardown all sit inside it whatever the committed `access_ttl_secs` is.
///
/// **It waits for its own socket to go, not for a signal from the run.** A client that reconnects
/// the instant it reads `4002` is what §10's second prediction is about — its old connection may
/// not have deregistered yet, and `ConnectionRegistry::register` prunes only entries whose
/// receiver is gone (`src/utilities/realtime/registry.rs:336-357`), so the account can still be at its cap.
/// Waiting for a run-wide signal instead would stagger the reconnects by however long the whole
/// population took to close and make that race unreachable.
///
/// A refusal is counted and retried after a short fixed delay, until `deadline`. The task returns
/// without a connection if it never gets one, which closes its end of the channel — that is how
/// the driver below learns that nobody else is coming.
async fn reconnect(task: ReconnectTask) {
    let ReconnectTask {
        addr,
        ordinal,
        account,
        issuer,
        audience,
        first,
        permits,
        settled,
        mut state,
        bound,
        deadline,
    } = task;

    // `open` is stored false by `run_connection` only after `read_until_closed` has returned, and
    // the close was recorded inside it — so by the time this sees false, the close this reconnect
    // answers is already filed and criterion 7 can read it.
    while first.open.load(Ordering::SeqCst) {
        if Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(RECONNECT_POLL_INTERVAL).await;
    }

    let ttl = ChronoDuration::seconds(i64::try_from(CANARY_TTL_SECS).unwrap_or(i64::MAX));

    let (credential, mut socket, latency) = loop {
        if Instant::now() >= deadline {
            return;
        }

        let Ok(permit) = permits.clone().acquire_owned().await else {
            return;
        };
        let credential = mint(account, &issuer, &audience, ttl);

        let started = Instant::now();
        let answered = tokio::time::timeout(
            bound,
            connect_async(handshake_request(addr, &credential.token)),
        )
        .await;
        let latency = started.elapsed();
        drop(permit);

        let refusal = match answered {
            Ok(Ok((socket, response))) if response.status() == StatusCode::SWITCHING_PROTOCOLS => {
                break (credential, socket, latency);
            }
            Ok(Ok((_, response))) => response.status().as_u16().to_string(),
            Ok(Err(error)) => refusal_label(&error),
            Err(_) => format!("no answer within {}", as_seconds(bound)),
        };

        if settled.send(Reconnected::Refused(refusal)).is_err() {
            return;
        }
        tokio::time::sleep(RECONNECT_RETRY_DELAY).await;
    };

    let conn = Arc::new(Conn::new(ordinal, &credential, Generation::Second));
    conn.open.store(true, Ordering::SeqCst);
    let _ = settled.send(Reconnected::Admitted(Arc::clone(&conn), latency));

    read_until_closed(&mut socket, &conn, &mut state).await;
    conn.open.store(false, Ordering::SeqCst);
}

/// Drives the whole wave, and stops when the population is back or the bound is reached.
///
/// One task per connection the wave expects back, all spawned before any of them can fire, gated
/// on a semaphore of `LOAD_TEST_STORM_WINDOW` permits (§4). Spawned up front for [`ramp_to_population`]'s
/// reason: a wave dealt in batches would have the rig's own pacing, not the server's admission,
/// in the percentiles criterion 17 asks for.
///
/// The bound is `expiry_grace + recovery_bound` from the phase opening: the first part is how long
/// the closes are waited for, the second is criterion 8's. Neither is a latency assertion (§9) —
/// what is asserted is the **count** at the end.
async fn reconnect_wave(
    addr: SocketAddr,
    issuer: &str,
    audience: &str,
    crossing: &[Arc<Conn>],
    profile: &Profile,
    state: &watch::Sender<RunState>,
    bound: Duration,
) -> Wave {
    let expecting = crossing.len();
    let permits = Arc::new(Semaphore::new(profile.storm_window.max(1)));
    let (settle, mut settlements) = mpsc::unbounded_channel();
    let started = Instant::now();
    let deadline = started + expiry_grace(profile) + recovery_bound(profile);

    let issuer: Arc<str> = Arc::from(issuer);
    let audience: Arc<str> = Arc::from(audience);

    let mut readers = Vec::with_capacity(expecting);
    for first in crossing {
        readers.push(tokio::spawn(reconnect(ReconnectTask {
            addr,
            ordinal: first.ordinal,
            account: first.account,
            issuer: Arc::clone(&issuer),
            audience: Arc::clone(&audience),
            first: Arc::clone(first),
            permits: Arc::clone(&permits),
            settled: settle.clone(),
            state: state.subscribe(),
            bound,
            deadline,
        })));
    }
    // The last sender the run itself holds, for [`ramp_to_population`]'s reason: without it a
    // wave whose tasks had all given up would wait out its bound instead of noticing.
    drop(settle);

    let mut conns = Vec::with_capacity(expecting);
    let mut handshakes = Vec::with_capacity(expecting);
    let mut refusals: BTreeMap<String, usize> = BTreeMap::new();
    let mut back_at = None;

    while conns.len() < expecting {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }

        match tokio::time::timeout(remaining, settlements.recv()).await {
            Ok(Some(Reconnected::Admitted(conn, latency))) => {
                conns.push(conn);
                handshakes.push(latency);
                if conns.len() == expecting {
                    back_at = Some(Instant::now());
                }
            }
            Ok(Some(Reconnected::Refused(status))) => {
                *refusals.entry(status).or_default() += 1;
            }
            // Every task has ended and nobody else is coming.
            Ok(None) => break,
            Err(_) => break,
        }
    }

    Wave {
        conns,
        readers,
        handshakes,
        refusals,
        back_at,
        elapsed: started.elapsed(),
    }
}

/// What one handshake series' **shape** says about where the wait was (§8, §10).
///
/// Two questions, both recorded and neither asserted (§9):
///
/// - **Did any handshake outlast the pool's wait limit?** Every handshake is one account read
///   (D28) on a pool of `max_connections` with an `acquire_timeout_secs` wait, and §10's first
///   prediction is that exceeding it turns into a 500. A handshake longer than the limit is
///   therefore either a waiter that got its connection at the last moment or one that is about to
///   be counted as a refusal — both worth seeing.
/// - **Do the latencies cluster at TCP's retransmission intervals?** If they do, the wait was in
///   the kernel's accept queue and not in the pool at all. §8 is explicit that this "is not the
///   pool and must not be reported as the pool", so the sentence names `somaxconn` and says so.
fn handshake_shape(sorted: &[Duration], measured: &Measured, machine: &Machine) -> String {
    if sorted.is_empty() {
        return "no handshake was admitted, so there is no shape to read".to_owned();
    }

    let wait = Duration::from_secs(measured.pool_acquire_timeout_secs);
    let over = sorted.iter().filter(|latency| **latency > wait).count();

    let counts: Vec<usize> = SYN_BANDS
        .iter()
        .map(|band| {
            sorted
                .iter()
                .filter(|latency| latency.abs_diff(*band) <= SYN_TOLERANCE)
                .count()
        })
        .collect();
    let clustered: usize = counts.iter().sum();
    let bands: Vec<String> = SYN_BANDS
        .iter()
        .zip(&counts)
        .map(|(band, count)| {
            format!(
                "{count} within {} of {}",
                as_millis(SYN_TOLERANCE),
                as_seconds(*band)
            )
        })
        .collect();

    let verdict = if clustered == 0 {
        "no cluster at TCP's retransmission intervals, so no evidence of the accept queue"
    } else {
        "these are TCP SYN retransmission intervals: that wait was in the KERNEL'S ACCEPT QUEUE, \
         not in the database pool (§8)"
    };

    format!(
        "{over} of {} handshake(s) outlasted the pool's {} wait limit · {} — {verdict} · \
         somaxconn: {}",
        sorted.len(),
        as_seconds(wait),
        bands.join(", "),
        machine
            .somaxconn
            .map_or_else(|| UNAVAILABLE.to_owned(), |backlog| backlog.to_string()),
    )
}

// === The burst ladder (§7, §11.2, criteria 6 and 20) ==========================

/// How one rung of the ladder ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LadderOutcome {
    /// Every message of the burst arrived, and the connection was still open a quiet beat later.
    Absorbed,
    /// The server closed the connection, with the code it sent — `None` for a close frame that
    /// carried none, which is itself worth seeing in the table.
    Closed(Option<u16>),
    /// The connection stayed open and fewer messages arrived than were offered, within the bound.
    /// Nothing in the server is known to produce this — a refused `offer` closes rather than
    /// drops (`src/utilities/realtime/registry.rs:213`, `:455`) — which is precisely why it stops the
    /// ladder rather than doubling past it.
    Incomplete,
}

/// One rung: the burst that was offered and what came back.
struct LadderStep {
    /// How many messages were started together.
    size: usize,
    /// How many arrived, counted from the connection's own total immediately before the burst.
    arrived: usize,
    /// How long the settle took. **Recorded, never asserted** (§9).
    settled_in: Duration,
    /// What it came to.
    outcome: LadderOutcome,
}

/// One delivery path's ladder — the whole of criterion 20's per-path record.
struct Ladder {
    /// `"local"` or `"cross-instance"`, the two seams of §6.
    path: &'static str,
    /// The size the ladder would have stopped at had nothing closed.
    ceiling: usize,
    /// Every rung, in the order they were offered.
    steps: Vec<LadderStep>,
    /// Criterion 20's first figure: the largest burst that arrived in full with the connection
    /// still open.
    largest_absorbed: Option<usize>,
    /// Criterion 20's second figure: the first size that closed the connection, or `None` when
    /// the ladder reached its ceiling without finding one.
    first_that_closed: Option<usize>,
    /// How many times the connection had to be re-established mid-ladder.
    reconnects: usize,
}

impl Ladder {
    /// Criterion 20's two figures, **in words**, so that the two very different things they can
    /// mean cannot be confused by anyone reading the record (§16).
    ///
    /// A ladder that found a closing size measured a limit. A ladder that ran out of rungs
    /// measured a **lower bound** and nothing more — and on the small run, whose ceiling is only
    /// twice the asserted depth, which of the two a path produces is a coin toss: the rung of 64
    /// races the reader's draining and came out both ways about a third of the time on the
    /// development machine ([`burst`]). Printing "64" for both would let a small run's floor be
    /// read as a capacity run's ceiling, and would make two honest runs of the same code look
    /// like a regression.
    fn verdict(&self) -> String {
        match (self.first_that_closed, self.largest_absorbed) {
            (Some(closed), absorbed) => format!(
                "MEASURED LIMIT · the first burst that closed the connection was {closed}; the \
                 largest absorbed was {}. The ladder doubles, so the true boundary lies somewhere \
                 in ({}, {closed}].",
                absorbed.map_or_else(|| "none".to_owned(), |size| size.to_string()),
                absorbed.map_or_else(|| "0".to_owned(), |size| size.to_string()),
            ),
            (None, Some(absorbed)) if absorbed >= self.ceiling => format!(
                "ABSORBED AT LEAST {absorbed} · this is the ladder's ceiling on this profile, not \
                 a limit. No burst closed the connection, so the closing size was NEVER FOUND. \
                 Read this as a LOWER BOUND and nothing else."
            ),
            (None, Some(absorbed)) => format!(
                "ABSORBED AT LEAST {absorbed} · the ladder stopped below its ceiling of {} \
                 without a close, so the closing size was NEVER FOUND. A LOWER BOUND, and the \
                 rung that stopped it is in the table above.",
                self.ceiling
            ),
            (None, None) => "no burst was absorbed and none closed the connection: there is no \
                             figure here to read."
                .to_owned(),
        }
    }
}

/// What the ladder needs to open a connection, bundled so it can be built once and lent twice.
struct LadderRig<'a> {
    /// Where instance A is listening.
    addr: SocketAddr,
    /// For the issuer and the audience the mint needs.
    settings: &'a Settings,
    /// So the connection's task can read the phase a close landed in.
    state: &'a watch::Sender<RunState>,
    /// For the ceiling and every bound.
    profile: &'a Profile,
    /// The dedicated account (§7). Never a population account, never a canary.
    account: i64,
}

impl LadderRig<'_> {
    /// Opens one reading connection on the ladder's account, on a six-hour token.
    ///
    /// [`CANARY_TTL_SECS`] rather than the population's lifetime, for the canaries' reason turned
    /// around: the ladder runs *after* the wave, so a connection on the committed lifetime would
    /// be born already expired and its `4002` would arrive in the middle of a burst.
    ///
    /// Built on [`ramp_to_population`] with a population of one rather than a second dial-and-read
    /// path, so that the ladder's socket is read by exactly the same task as every other socket in
    /// the run (§19 risk 1) and its closes are filed by the same code.
    ///
    /// The outer deadline is twice the per-attempt bound, so it can never be the thing that
    /// expires first: a refused or slow handshake should be reported by `run_connection`'s own
    /// bound, with its status, and not as a ramp that ran out of time.
    async fn open(&self) -> Ramp {
        let ttl = ChronoDuration::seconds(i64::try_from(CANARY_TTL_SECS).unwrap_or(i64::MAX));
        let credential = mint(
            self.account,
            &self.settings.auth.jwt_issuer,
            &self.settings.auth.jwt_audience,
            ttl,
        );
        let bound = handshake_bound(self.profile);

        ramp_to_population(
            self.addr,
            vec![credential],
            Generation::Ladder,
            self.state,
            bound,
            Instant::now() + bound * 2,
        )
        .await
    }
}

/// The ladder's **one** reading connection, carried across both paths (§7).
///
/// One rather than one per path, and the distinction is not bookkeeping. A burst is addressed to
/// an *account*, and `deliver_locally` offers it to every connection that account holds
/// (`src/utilities/realtime/registry.rs:451-453`) — so a local ladder whose socket survived its last rung
/// would still be receiving the cross-instance ladder's bursts while it ran, on a second queue,
/// drained by a second task. The figure the second path recorded would then be about two
/// connections and would not be comparable with the first path's, which is the one comparison
/// criterion 20 exists to support.
///
/// The rig has no way to close a single socket — [`close_population`] ends the whole run's — so
/// carrying the connection is also the only way to have exactly one.
struct LadderClient<'a> {
    /// How a connection is opened, and on which account.
    rig: LadderRig<'a>,
    /// The connection the next burst goes to: open, closed by the last rung, or `None` before the
    /// first rung of the run.
    current: Option<Arc<Conn>>,
    /// Every connection the ladder opened, closed or not — they go into [`report_closes`] with
    /// the rest, where the ladder's own `4003`s are the ones that get excluded.
    conns: Vec<Arc<Conn>>,
    /// Their reader tasks, for [`close_population`].
    readers: Vec<JoinHandle<()>>,
}

impl LadderClient<'_> {
    /// The open connection the next burst goes to, reopening after a close.
    ///
    /// `reconnects` is the *path's* counter and is incremented only when a connection that
    /// already existed had to be replaced — so the first rung of the run costs nothing, and a
    /// path that inherits a connection the previous path's last rung closed is charged the one
    /// reconnect it really had to make.
    ///
    /// `Err` carries the refusals, because a ladder that cannot open a socket has a finding to
    /// write and the statuses are the whole of what it can say.
    async fn connection(
        &mut self,
        reconnects: &mut usize,
    ) -> Result<Arc<Conn>, BTreeMap<String, usize>> {
        if let Some(conn) = self.current.as_ref() {
            if conn.open.load(Ordering::SeqCst) {
                return Ok(Arc::clone(conn));
            }
            *reconnects += 1;
        }

        let opened = self.rig.open().await;
        self.conns.extend(opened.conns.iter().map(Arc::clone));
        self.readers.extend(opened.readers);

        let open = opened
            .conns
            .into_iter()
            .find(|conn| conn.open.load(Ordering::SeqCst));
        self.current = open.as_ref().map(Arc::clone);

        open.ok_or(opened.refusals)
    }
}

/// Where this profile's ladder stops if nothing closes first (§7).
fn ladder_ceiling(profile: &Profile) -> usize {
    if profile.capacity {
        CAPACITY_LADDER_CEILING
    } else {
        SMALL_LADDER_CEILING
    }
}

/// The rungs: [`LADDER_FIRST_BURST`], doubling, up to and including `ceiling`.
fn ladder_sizes(ceiling: usize) -> Vec<usize> {
    let mut sizes = Vec::new();
    let mut size = LADDER_FIRST_BURST;

    while size <= ceiling {
        sizes.push(size);
        size *= 2;
    }

    sizes
}

/// Offers `size` messages to `account` **started together**, and waits for them all.
///
/// This is the whole point of the phase, and the reason it is not a loop with an `await` in it.
/// An awaited send is paced by its own seam — on the cross-instance path by a `PUBLISH` round
/// trip — so a loop would offer a message every few hundred microseconds and measure Redis
/// rather than the outbound queue. Every connection drains its queue continuously, so a ladder
/// paced that way would absorb any size at all and report a number about the generator.
///
/// [`join_all`] is what makes them simultaneous, and **it is two different mechanisms either
/// side of a rung**, which is read out of the vendored source rather than recalled. Up to `SMALL`
/// — 30 futures (`futures-util-0.3.33/src/future/join_all.rs:35`, `:120`) — the small arm polls
/// **every** element in one `for` loop before it returns `Pending` (`join_all.rs:141-145`), so
/// the rungs of 8 and 16 reach the seam in a single uninterrupted pass. Above 30 the join is a
/// `FuturesOrdered` (`join_all.rs:123`) — *not* a bare `FuturesUnordered`, though it is one
/// inside — and the rungs of 32 and up go through `FuturesUnordered::poll_next`, which keeps
/// polling until `polled == len` but **also stops early once two of its futures have woken
/// themselves during their own poll** (`yielded >= 2`,
/// `futures-util-0.3.33/src/stream/futures_unordered/mod.rs:556-558`).
///
/// So "started together" is exact below 32 and is "one pass, or a few passes with nothing but a
/// scheduler hop between them" at 32 and above. That is the weaker guarantee, and it is the one
/// the asserted rung rests on — which is safe in the only direction that matters: a burst split
/// across passes gives the socket task **more** room to drain, never less, so it can only make
/// criterion 6 easier to keep, never harder.
///
/// On the local path the pass reaches the outbound queue with almost nothing having drained:
/// the registry's `send_to_user` is `deliver_locally` with no await in it
/// (`src/utilities/realtime/registry.rs:529-532`), so the whole burst is handed to the queue inside one
/// poll of the join, and the only await in a local `RedisFanout::send_to_user` is the `PUBLISH`
/// that follows it (`src/utilities/realtime/fanout.rs:598-607`).
///
/// **Almost, and not entirely** — measured, not assumed. The run is a multi-thread test, so the
/// connection's socket task drains on another worker while the pass is still going, and how much
/// it drains is a race no rig inside one process can settle. Over nine small runs on the
/// development machine the rung of 64 came out **both ways on both paths**: absorbed whole in a
/// third of the eighteen, and otherwise closed `4003` after delivering between 32 and 56 of the
/// 64 — most often exactly 32, which is the undrained arithmetic in [`LADDER_ASSERTED_BURST`]
/// landing on the nose, and **never fewer**. That is why the arithmetic is written as a **floor**,
/// why criterion 20's figures on this profile differ from run to run, and why [`Ladder::verdict`]
/// says in words which of the two a given run produced. The rung of 32 was absorbed in full, on
/// both paths, in all nine.
async fn burst(push: &dyn IRealtimePush, account: i64, size: usize) {
    let message = RealtimeMessage::session_revoked();

    join_all((0..size).map(|_| push.send_to_user(account, &message))).await;
}

/// Waits for one burst to settle into "all arrived" or "closed", and then one quiet beat longer.
///
/// The beat is [`settle_deliveries`]'s, for a sharper reason here: criterion 6 asserts that the
/// burst arrives in full **and the connection stays open**, and the close that a slow consumer
/// provokes is queued behind the messages already in the queue
/// (`src/utilities/realtime/socket.rs:608`, `:360-364`). A settle that stopped on the last arrival would
/// call a connection open that was about to be closed by the very burst it just counted. So the
/// outcome is re-read after the beat, and only then can it be `Absorbed`.
///
/// The bound is not a latency assertion and nothing is measured against it (§9): it is the limit
/// on waiting for a message that may never come.
async fn settle_burst(conn: &Conn, before: usize, size: usize, bound: Duration) -> LadderStep {
    let arrived_since = || conn.arrivals.load(Ordering::SeqCst).saturating_sub(before);
    let closed_with = || conn.close_facts().and_then(|facts| facts.code);

    let started = Instant::now();
    let deadline = started + bound;

    let settled = loop {
        if !conn.open.load(Ordering::SeqCst) {
            break LadderOutcome::Closed(closed_with());
        }
        if arrived_since() >= size {
            break LadderOutcome::Absorbed;
        }
        if Instant::now() >= deadline {
            break LadderOutcome::Incomplete;
        }

        tokio::time::sleep(SETTLE_POLL_INTERVAL).await;
    };

    let settled_in = started.elapsed();
    tokio::time::sleep(SURPLUS_BEAT).await;

    let outcome = match settled {
        LadderOutcome::Absorbed if !conn.open.load(Ordering::SeqCst) => {
            LadderOutcome::Closed(closed_with())
        }
        other => other,
    };

    LadderStep {
        size,
        arrived: arrived_since(),
        settled_in,
        outcome,
    }
}

/// Climbs one path's ladder: bursts doubling from [`LADDER_FIRST_BURST`] until one closes the
/// connection or the ceiling is reached (§7, criteria 6 and 20).
///
/// Stops at the first close, at the ceiling, or at the first rung that arrived short — see
/// [`LadderOutcome::Incomplete`]. Reconnecting therefore never happens *within* a path: it is
/// what the **second** path does before its first rung when the first path's last burst closed
/// the connection, and without it the second path would have no figure at all rather than a
/// figure of its own.
///
/// The client is shared with the other path and is reopened here only when it is needed, so that
/// exactly one ladder socket is open at any instant — see [`LadderClient`] for why that is a
/// measurement decision and not tidiness.
async fn burst_ladder(
    report: &mut Report,
    push: &dyn IRealtimePush,
    path: &'static str,
    client: &mut LadderClient<'_>,
) -> Ladder {
    let ceiling = ladder_ceiling(client.rig.profile);
    let bound = settle_bound(client.rig.profile);
    let account = client.rig.account;

    let mut ladder = Ladder {
        path,
        ceiling,
        steps: Vec::new(),
        largest_absorbed: None,
        first_that_closed: None,
        reconnects: 0,
    };

    for size in ladder_sizes(ceiling) {
        let conn = match client.connection(&mut ladder.reconnects).await {
            Ok(conn) => conn,
            Err(refusals) => {
                report.find(
                    Phase::BurstLadder,
                    "the burst ladder",
                    format!(
                        "the {path} ladder could not open a connection on its dedicated account \
                         before the burst of {size}, so it stopped there. Refusals by status: {}. \
                         Criterion 20's figures for this path are about the rungs below {size} \
                         only, and criterion 6 has a finding of its own if it never got to run.",
                        refusal_summary(&refusals),
                    ),
                );
                break;
            }
        };

        let before = conn.arrivals.load(Ordering::SeqCst);
        burst(push, account, size).await;
        let step = settle_burst(&conn, before, size, bound).await;
        let outcome = step.outcome;
        ladder.steps.push(step);

        match outcome {
            LadderOutcome::Absorbed => ladder.largest_absorbed = Some(size),
            LadderOutcome::Closed(_) => {
                ladder.first_that_closed = Some(size);
                break;
            }
            LadderOutcome::Incomplete => break,
        }
    }

    ladder
}

/// **Criterion 6**, and the only thing this phase asserts (§9).
///
/// Two ways it fails: the rung of exactly [`LADDER_ASSERTED_BURST`] did not hold, or the ladder
/// never got to offer it. The second is a finding too — a criterion nothing exercised has not
/// been met, it has been skipped, and a report that said nothing about it would read as a pass.
fn check_criterion_six(report: &mut Report, ladder: &Ladder) {
    let Some(step) = ladder
        .steps
        .iter()
        .find(|step| step.size == LADDER_ASSERTED_BURST)
    else {
        report.find(
            Phase::BurstLadder,
            "criterion 6",
            format!(
                "the {} ladder never offered a burst of {LADDER_ASSERTED_BURST}; it stopped after \
                 {}. Criterion 6 is the one claim this phase makes, and a ladder that stops below \
                 the published queue depth has not made it either way.",
                ladder.path,
                ladder.steps.last().map_or_else(
                    || "no rung at all".to_owned(),
                    |step| format!("the rung of {}", step.size)
                ),
            ),
        );
        return;
    };

    if step.outcome == LadderOutcome::Absorbed && step.arrived >= LADDER_ASSERTED_BURST {
        return;
    }

    let what_happened = match step.outcome {
        LadderOutcome::Absorbed => "the connection stayed open".to_owned(),
        LadderOutcome::Closed(Some(code)) => {
            format!("the server closed the connection with {code}")
        }
        LadderOutcome::Closed(None) => "the connection ended with no close code at all".to_owned(),
        LadderOutcome::Incomplete => format!(
            "the connection stayed open with {} message(s) still missing after {}",
            LADDER_ASSERTED_BURST.saturating_sub(step.arrived),
            as_seconds(step.settled_in),
        ),
    };

    report.find(
        Phase::BurstLadder,
        "criterion 6",
        format!(
            "a back-to-back burst of {LADDER_ASSERTED_BURST} on the {} path delivered {} \
             message(s) and {what_happened}. The depth is published as {LADDER_ASSERTED_BURST} \
             (src/utilities/realtime/registry.rs:98) over a channel of depth + 1 (:112, :360) that refuses \
             before sending once free capacity is at or below 1 (:213), so exactly \
             {LADDER_ASSERTED_BURST} fit a queue nothing has drained — and this connection is \
             being read, which can only help. Either the depth moved and this rig's copy of the \
             number did not, or a burst the published contract says fits no longer does.",
            ladder.path, step.arrived,
        ),
    );
}

// === The traffic ladder (§7, §11.4, §12, §19 risk 3, criterion 21) =============

/// How many rungs this profile's traffic ladder climbs before it runs out of them.
fn traffic_steps(profile: &Profile) -> usize {
    if profile.capacity {
        CAPACITY_TRAFFIC_STEPS
    } else {
        SMALL_TRAFFIC_STEPS
    }
}

/// How long one rung offers its rate for.
fn traffic_step(profile: &Profile) -> Duration {
    if profile.capacity {
        CAPACITY_TRAFFIC_STEP
    } else {
        SMALL_TRAFFIC_STEP
    }
}

/// The ids the traffic is addressed to: [`TRAFFIC_TARGETS`] spare ids of the run's own band.
///
/// Spare, so **inside the run's owned range and connected nowhere** (§5): they are past the last
/// seeded row, so no `users` row exists for them and no handshake in the run could have
/// authenticated as one, and nothing but this function ever asks for an ordinal in their block.
/// A push to one of them is decoded by instance A's subscriber, handed to its registry and
/// missed — which is the whole of the work §11.4 is measuring, without a socket anywhere in it.
fn traffic_targets(owned: &OwnedIds) -> Vec<i64> {
    (0..TRAFFIC_TARGETS)
        .map(|ordinal| owned.spare(TRAFFIC_FIRST_TARGET_ID + ordinal))
        .collect()
}

/// What one rung of the traffic ladder offered and what came back.
struct TrafficStep {
    /// The rate the rung set out to offer, in messages a second.
    offered_rate: u64,
    /// How many messages instance B really handed to its fanout during it.
    offered: usize,
    /// How long the rung really took, which is what the achieved rate is read from.
    elapsed: Duration,
    /// Probe messages offered to the canaries **through instance B** during the rung.
    probes_offered: usize,
    /// Probe frames the canaries really received.
    probes_delivered: usize,
    /// The probe latencies, sorted, from the canaries whose count matched their sends by ordinal.
    probe_latencies: Vec<Duration>,
    /// Canaries whose count did not match, and whose latencies are therefore not above — past a
    /// missing delivery the k-th arrival is not the k-th send (§6).
    probes_dropped: usize,
}

impl TrafficStep {
    /// What the rung really offered, per second. **Recorded, never asserted** (§9).
    fn achieved_rate(&self) -> f64 {
        let seconds = self.elapsed.as_secs_f64();
        if seconds <= 0.0 {
            return 0.0;
        }

        self.offered as f64 / seconds
    }

    /// Whether the achieved rate still follows the offered one, at [`TRAFFIC_FOLLOW_RATIO`].
    fn follows(&self) -> bool {
        self.achieved_rate() >= self.offered_rate as f64 * TRAFFIC_FOLLOW_RATIO
    }

    /// Probes that were offered and never arrived.
    fn probes_lost(&self) -> usize {
        self.probes_offered.saturating_sub(self.probes_delivered)
    }

    /// The rung's probe p99, or `None` when every canary was dropped.
    fn probe_p99(&self) -> Option<Duration> {
        percentile(&self.probe_latencies, 99)
    }
}

/// Why the traffic ladder stopped — the whole of what criterion 21 asks for, as a value rather
/// than as prose, so that [`TrafficLadder::verdict`] is the only place it is put into words.
#[derive(Clone, Copy)]
enum TrafficStop {
    /// Probes offered through instance B never arrived. §19 risk 3's finding: Redis cut the
    /// subscriber off, and everything published while it was away is lost with no replay.
    ProbesLost { rate: u64, lost: usize },
    /// Probe p99 passed [`TRAFFIC_P99_MULTIPLE`] times the first rung's. **A rig heuristic.**
    ProbeLatency {
        rate: u64,
        p99: Duration,
        first: Duration,
    },
    /// The achieved rate stopped following the offered one. **The rig's ceiling, a lower bound.**
    RigCeiling { rate: u64, achieved: f64 },
    /// The ladder ran out of rungs with none of the three having fired.
    OutOfRungs,
    /// There was nothing to probe with, so no rung could have been read.
    NoCanaries,
}

/// The traffic ladder's whole record (criterion 21, §11.4).
struct TrafficLadder {
    /// Every rung, in the order they were offered.
    steps: Vec<TrafficStep>,
    /// How many rungs the profile allowed.
    rungs: usize,
    /// How long each rung offered for.
    step: Duration,
    /// How many ids the traffic was spread over.
    targets: usize,
    /// Why it stopped.
    stop: TrafficStop,
    /// How long the closing readiness probe took to be answered, or `None` if it never was.
    subscriber_back_in: Option<Duration>,
}

impl TrafficLadder {
    /// The highest rate a rung offered without any of the three conditions firing on it.
    fn highest_clean(&self) -> Option<u64> {
        match self.stop {
            TrafficStop::OutOfRungs => self.steps.last().map(|step| step.offered_rate),
            _ => self
                .steps
                .len()
                .checked_sub(2)
                .and_then(|index| self.steps.get(index))
                .map(|step| step.offered_rate),
        }
    }

    /// Criterion 21's figure **in words**, because the two things it can mean are not the same
    /// kind of statement and §8 forbids one being read as the other.
    ///
    /// A rung that lost probes, or whose probe p99 ran away, measured **the subscriber**: one
    /// instance decodes every message in the cluster, so that rate is a ceiling on the
    /// cluster-wide push rate whatever the instance count (§11.4). A rung whose achieved rate
    /// stopped following its offered one measured **this rig's publisher**, which is a lower
    /// bound on the server and nothing else — the number could be this process's scheduling, the
    /// `redis` crate's multiplexed connection, or the cache server, and nothing here can separate
    /// them.
    fn verdict(&self) -> String {
        let clean = self
            .highest_clean()
            .map_or_else(|| "none at all".to_owned(), |rate| format!("{rate}/s"));

        match self.stop {
            TrafficStop::ProbesLost { rate, lost } => format!(
                "SATURATION OBSERVED AT {rate}/s · {lost} probe(s) offered through instance B \
                 never reached a canary. The highest rate that lost none was {clean}. Nothing in \
                 the delivery path drops a message quietly, so the candidate is Redis cutting the \
                 subscriber off at the pubsub output-buffer limit printed in the rig block above \
                 (§19 risk 3) — and if that is what happened, §11.4's answer is that the failure \
                 mode of one shared channel is LOSS FOR EVERYONE and not slowness. The readiness \
                 line below says whether the subscriber had to come back."
            ),
            TrafficStop::ProbeLatency { rate, p99, first } => format!(
                "DIVERGENCE AT {rate}/s · probe p99 was {} against {} on the first rung, past the \
                 ×{TRAFFIC_P99_MULTIPLE} this rig stops at. THAT MULTIPLE IS A RIG HEURISTIC AND \
                 NOT A PROPERTY OF THE SERVER: nothing in the subscriber changes at ten times \
                 anything, and the number exists only so the ladder has somewhere to stop short \
                 of losing messages. The highest rate it did not fire on was {clean}. Read it as \
                 the rate at which one serial subscriber began to queue, not as a limit.",
                as_millis(p99),
                as_millis(first),
            ),
            TrafficStop::RigCeiling { rate, achieved } => format!(
                "THE RIG'S CEILING AT {rate}/s, A LOWER BOUND ON THE SERVER · the generator \
                 achieved {achieved:.0}/s of the {rate}/s it offered, under the \
                 {TRAFFIC_FOLLOW_RATIO}× of it this rig calls following. THIS IS A FACT ABOUT \
                 THE PUBLISHER, NOT ABOUT THE \
                 INSTANCE UNDER TEST (§8): the generator, instance B's fanout, the `redis` \
                 crate's multiplexed connection and the cache server all sit between the rig and \
                 the number, and this rig cannot tell which of them gave out. The subscriber \
                 absorbed at least {clean} without losing a probe, and where it would have \
                 stopped was NEVER FOUND."
            ),
            TrafficStop::OutOfRungs => format!(
                "ABSORBED AT LEAST {clean} · the ladder ran out of its {} rung(s) with no probe \
                 lost, no probe-latency divergence and the achieved rate still following the \
                 offered one. A LOWER BOUND and nothing else: the subscriber's saturation rate \
                 was NEVER FOUND, and on this profile the rungs are what ran out first.",
                self.rungs,
            ),
            TrafficStop::NoCanaries => "no canary connection was open, so no probe could ride the \
                                        subscriber and no rung could be read. There is no figure \
                                        here."
                .to_owned(),
        }
    }
}

/// What one rung's offering loop handed to instance B, and how long it took.
struct Offered {
    /// Messages started.
    offered: usize,
    /// Wall clock from the first slot to the last one completing.
    elapsed: Duration,
}

/// Offers `rate` messages a second to `targets` for `window`, through `push`.
///
/// **Paced per slot, not per message** ([`TRAFFIC_SLOT`]): each slot's worth of sends is started
/// together with [`join_all`] and awaited, so the loop's own arithmetic can never be the thing
/// that limits the rate. Below about a hundred a second a per-message ticker would do; this
/// ladder's top rung is a message every 7.8 µs, which no timer in the runtime can pace.
///
/// **The tick behaviour is `Burst`, and it is the opposite choice from [`steady_push`]'s** — read
/// out of the vendored source rather than recalled, because the two phases want opposite things
/// from the same type. `Burst` schedules a missed tick at `timeout + period`
/// (`tokio-1.53.1/src/time/interval.rs:337`), reached when a tick is more than five milliseconds
/// late (`:473`), so a slot that overran is followed by ticks that are already due and the loop
/// runs flat out until it has caught up. That is exactly what a ladder looking for a ceiling
/// wants: the offered rate stays the schedule's, and any shortfall shows up in `elapsed` as a
/// lower achieved rate rather than being quietly given back. `steady_push` wants `Delay` for the
/// mirror-image reason — there a caught-up burst would be a burst against a 32-deep queue in a
/// phase that asserts criterion 4.
///
/// The offering is stopped early if the rung has taken [`TRAFFIC_STEP_OVERRUN`] times its own
/// length, which changes no figure: the achieved rate is `offered ÷ elapsed` either way.
async fn offer_traffic(
    push: &dyn IRealtimePush,
    targets: &[i64],
    rate: u64,
    window: Duration,
) -> Offered {
    let message = RealtimeMessage::session_revoked();

    // Per slot, rounded up, and at least one — a rate slower than one message a slot would
    // otherwise offer nothing at all. In nanoseconds and `u128` throughout, so the arithmetic
    // neither truncates nor depends on the slot staying a whole number of milliseconds.
    let per_slot = usize::try_from(
        u128::from(rate)
            .saturating_mul(TRAFFIC_SLOT.as_nanos())
            .div_ceil(1_000_000_000),
    )
    .unwrap_or(usize::MAX)
    .max(1);
    let slots = (window.as_nanos() / TRAFFIC_SLOT.as_nanos().max(1)).max(1);

    let mut ticker = tokio::time::interval(TRAFFIC_SLOT);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Burst);

    let started = Instant::now();
    let give_up = started + window.saturating_mul(TRAFFIC_STEP_OVERRUN);
    let mut offered = 0_usize;
    let mut cursor = 0_usize;

    for _ in 0..slots {
        ticker.tick().await;
        if Instant::now() >= give_up || targets.is_empty() {
            break;
        }

        let batch: Vec<i64> = (0..per_slot)
            .map(|_| {
                let target = targets[cursor % targets.len()];
                cursor = cursor.wrapping_add(1);
                target
            })
            .collect();

        join_all(batch.iter().map(|id| push.send_to_user(*id, &message))).await;
        offered = offered.saturating_add(per_slot);
    }

    Offered {
        offered,
        elapsed: started.elapsed(),
    }
}

/// Matches one rung's probe stream to its sends by ordinal, from a per-canary cursor.
///
/// The cursor is an index into each canary's whole arrival log rather than a per-phase filter,
/// for the reason [`Conn::every_arrival`] gives: a probe offered a moment before a rung ends
/// lands a moment after it, and a split by phase or by rung boundary would misalign every ordinal
/// past it. The cursor is advanced to whatever the canary had received by the time the rung was
/// counted, so the next rung starts from a clean edge whether or not this one lost anything.
fn traffic_probe_series(
    canaries: &[Arc<Conn>],
    cursors: &mut [usize],
    sends: &BTreeMap<i64, Vec<Instant>>,
) -> (Vec<Duration>, usize, usize) {
    let mut latencies = Vec::new();
    let mut delivered = 0_usize;
    let mut dropped = 0_usize;

    for (conn, cursor) in canaries.iter().zip(cursors.iter_mut()) {
        let arrivals = conn.every_arrival();
        let since = arrivals.get(*cursor..).unwrap_or(&[]);
        let sent = sends.get(&conn.account).map_or(&[][..], Vec::as_slice);

        delivered = delivered.saturating_add(since.len());
        *cursor = arrivals.len();

        if since.len() != sent.len() {
            dropped += 1;
            continue;
        }
        for (arrival, sent_at) in since.iter().zip(sent) {
            latencies.push(arrival.at.saturating_duration_since(*sent_at));
        }
    }

    latencies.sort_unstable();

    (latencies, delivered, dropped)
}

/// Climbs the traffic ladder: instance B offers a doubling rate to ids connected nowhere, with a
/// thin probe to the canaries riding the same subscriber (§7, §11.4, criterion 21).
///
/// **Nothing here is asserted** (§9). Criterion 21 sits in the recorded group, and this phase's
/// only route into the findings spine is something that *breaks* — a subscriber that never comes
/// back — which is the caller's check and not this function's.
///
/// **Why a probe through B and not through A.** §11.4's question is the shared channel, and the
/// mechanism box 6 measured is that instance A's subscriber handles one message per
/// `stream.next().await` (`src/utilities/realtime/fanout.rs:474`, whose body is a single `receive` at
/// `:475`): a burst on the channel is serialised before it reaches the registry. A probe
/// published through instance A's own fanout would be delivered locally first
/// (`src/utilities/realtime/fanout.rs:598-607`) and would never touch that queue, so it could not see the
/// thing being loaded. Through B it is one more message on `ws:v1:push`, behind whatever the
/// rung has already put there.
///
/// Three stop conditions, in the order §7 gives them and checked in that order on each rung:
/// probes lost, then probe p99 past [`TRAFFIC_P99_MULTIPLE`] times the first rung's, then the
/// achieved rate no longer following the offered one. The order matters because a rung can meet
/// more than one at once, and the first is a fact about the server's path while the last is a
/// fact about this rig.
async fn traffic_ladder(
    push: Arc<RedisFanout>,
    canaries: &[Arc<Conn>],
    targets: &[i64],
    profile: &Profile,
) -> TrafficLadder {
    let rungs = traffic_steps(profile);
    let window = traffic_step(profile);

    let mut ladder = TrafficLadder {
        steps: Vec::new(),
        rungs,
        step: window,
        targets: targets.len(),
        stop: TrafficStop::OutOfRungs,
        subscriber_back_in: None,
    };

    if canaries.is_empty() {
        ladder.stop = TrafficStop::NoCanaries;
        return ladder;
    }

    let mut cursors: Vec<usize> = canaries
        .iter()
        .map(|conn| conn.every_arrival().len())
        .collect();
    let canary_accounts: Vec<i64> = canaries.iter().map(|conn| conn.account).collect();
    let mut first_p99: Option<Duration> = None;
    let mut rate = TRAFFIC_FIRST_RATE;

    for _ in 0..rungs {
        // The probe rides the same channel as the traffic and is started first, so that the rung
        // is loaded for the whole of the series rather than for the middle of it.
        let probe_stream = ProbeStream::start(Arc::clone(&push), canary_accounts.clone());
        let before = total_arrivals(canaries);

        let offered = offer_traffic(push.as_ref(), targets, rate, window).await;

        let probed = probe_stream.stop().await;
        settle_deliveries(canaries, before, probed.offered, settle_bound(profile)).await;
        let (probe_latencies, probes_delivered, probes_dropped) =
            traffic_probe_series(canaries, &mut cursors, &probed.sends);

        let step = TrafficStep {
            offered_rate: rate,
            offered: offered.offered,
            elapsed: offered.elapsed,
            probes_offered: probed.offered,
            probes_delivered,
            probe_latencies,
            probes_dropped,
        };
        let p99 = step.probe_p99();
        let lost = step.probes_lost();
        let follows = step.follows();
        let achieved = step.achieved_rate();
        ladder.steps.push(step);

        if lost > 0 {
            ladder.stop = TrafficStop::ProbesLost { rate, lost };
            break;
        }
        match (first_p99, p99) {
            (None, Some(p99)) => first_p99 = Some(p99),
            (Some(first), Some(p99)) if p99 > first.saturating_mul(TRAFFIC_P99_MULTIPLE) => {
                ladder.stop = TrafficStop::ProbeLatency { rate, p99, first };
                break;
            }
            _ => {}
        }
        if !follows {
            ladder.stop = TrafficStop::RigCeiling { rate, achieved };
            break;
        }

        rate = rate.saturating_mul(2);
    }

    ladder
}

/// Re-establishes that instance A's subscriber is still delivering, and says how long it took
/// (§7, §19 risk 3).
///
/// [`wait_until_subscribed`]'s check, run a second time and **without the panic**: after the
/// traffic ladder a subscriber that Redis cut off is a result rather than a rig defect, and the
/// number criterion 21 wants is how long it was away. `None` means it never answered within
/// [`SUBSCRIBE_WINDOW`], which is the one thing this phase can put in the findings spine.
///
/// **How to read the duration.** The first publish goes out immediately, so an answer inside
/// [`PROBE_INTERVAL`] means the subscription was live the whole time and nothing was cut off.
/// Anything at or past a second is the shape of `run_subscriber`'s own backoff, which starts at
/// `SUBSCRIBE_BACKOFF_MIN` = 1 s and doubles to 30 s (`src/utilities/realtime/fanout.rs:117`, `:130`,
/// `:426-427`) — so a delay in that band is the subscription having been re-established rather
/// than merely slow.
async fn subscriber_returned(from: &dyn IRealtimePush, probe: &mut Probe) -> Option<Duration> {
    let started = Instant::now();

    loop {
        from.send_to_user(probe.user_id, &RealtimeMessage::session_revoked())
            .await;

        if probe.heard(PROBE_INTERVAL).await {
            return Some(started.elapsed());
        }
        if started.elapsed() >= SUBSCRIBE_WINDOW {
            return None;
        }
    }
}

// === Closing, and the leak check (criterion 9) =================================

/// Asks every connection to close, and waits for its task to end.
///
/// The phase and the stop flag move together, in one modification of the shared state: a task
/// that sees `stopping` records no close, so the rig's own shutdown cannot manufacture criterion
/// 4 findings out of the close frames it asked for.
///
/// Whatever has not ended within [`CLOSE_WINDOW`] is aborted. That is a fact about the rig and it
/// is reported as one — and its consequence, if it has one, shows up in the leak check below
/// rather than being asserted away here.
async fn close_population(
    state: &watch::Sender<RunState>,
    readers: Vec<JoinHandle<()>>,
) -> Closing {
    state.send_modify(|current| {
        current.phase = Phase::Teardown;
        current.stopping = true;
    });

    let started = Instant::now();
    let deadline = started + CLOSE_WINDOW;
    let mut abandoned = 0;
    let mut panicked = 0;

    for mut reader in readers {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, &mut reader).await {
            Ok(Ok(())) => {}
            // A reader that ended by panic stopped reading its socket, which is the defect §19
            // risk 1 names. It is counted here because the task itself recorded nothing.
            Ok(Err(_)) => panicked += 1,
            Err(_) => {
                reader.abort();
                abandoned += 1;
            }
        }
    }

    Closing {
        elapsed: started.elapsed(),
        abandoned,
        panicked,
    }
}

/// What closing the population cost, and what it left behind.
struct Closing {
    /// How long every socket took to go.
    elapsed: Duration,
    /// Connection tasks that had not ended within [`CLOSE_WINDOW`], and were aborted.
    abandoned: usize,
    /// Connection tasks that ended by panic, and so had stopped reading their socket.
    panicked: usize,
}

/// Polls until the instance holds no connection for any account the run created (criterion 9).
///
/// Every account, not only the ones that were connected: "the server holds zero connections for
/// every account the run created" is the claim, and an account that was never dialled holding a
/// connection would be the most interesting possible finding.
///
/// Polled rather than read once, because deregistration happens in the server's own task after
/// the transport ends — a single read would be racing the cleanup it is asking about.
async fn wait_for_empty_registry(instance: &Instance, accounts: &[i64]) -> (usize, Duration) {
    let started = Instant::now();

    loop {
        let held: usize = accounts
            .iter()
            .map(|account| instance.registry.local_connection_count(*account))
            .sum();

        if held == 0 || started.elapsed() >= LEAK_WINDOW {
            return (held, started.elapsed());
        }

        tokio::time::sleep(LEAK_POLL_INTERVAL).await;
    }
}

// === Closes, as findings (criteria 3 and 4) ====================================

/// Turns every close the **server** made into findings, grouped by phase and code.
///
/// Grouped because a capacity run that reaped its population would otherwise print ten thousand
/// lines and stop being something anyone could paste into the record (§16). The group keeps both
/// of criterion 4's requirements — the code and the phase — and adds the count and up to
/// [`CLOSE_EXAMPLES`] connections by ordinal and account, which is what a person needs to go
/// looking in the server's log.
///
/// **The deadline closes are not reported here.** A first-generation connection closed during
/// [`Phase::Quiet`] or [`Phase::Wave`] is the `4002` the whole schedule is built around, and
/// [`check_the_deadline`] already checks it against criterion 7 — which is the stronger claim,
/// because it demands the code *and* the instant *and* that the close happened at all. Filing it
/// here as well would print two findings about one event and suggest two defects.
///
/// **Nor are the burst ladder's.** A `4003` on the ladder's own account during
/// [`Phase::BurstLadder`] is the measurement (§7), not a failure, and criterion 4's window does
/// not reach the ladder in any case — the exclusion is the same seam, applied a second time, so
/// that there is one place a deliberate close is excused from.
///
/// Called **once**, after the burst ladder, over all four generations, on both the ordinary
/// path and the early exit.
fn report_closes(report: &mut Report, conns: &[Arc<Conn>]) {
    let mut grouped: BTreeMap<(&'static str, &'static str, String), (usize, Vec<String>)> =
        BTreeMap::new();

    for conn in conns {
        let Some((phase, detail)) = conn.close_report() else {
            continue;
        };
        if owned_by_criterion_seven(conn.generation, phase)
            || owned_by_the_burst_ladder(conn.generation, phase)
        {
            continue;
        }

        let group = grouped
            .entry((phase.label(), conn.generation.label(), detail))
            .or_default();
        group.0 += 1;
        if group.1.len() < CLOSE_EXAMPLES {
            group.1.push(conn.name());
        }
    }

    for ((phase, generation, detail), (count, examples)) in grouped {
        let criterion = close_criterion(phase);
        report.find(
            phase_from_label(phase),
            criterion,
            format!(
                "{count} {generation} connection(s) were closed by the server during the {phase} \
                 with {detail}; for example {}. {}",
                examples.join(", "),
                why_nothing_closes(phase),
            ),
        );
    }
}

/// Whether this close is one criterion 7 owns, and so one [`report_closes`] must leave alone.
///
/// The population's closes from the quiet onward, and only those: a canary or a second-generation
/// connection closing in the same phases has no deadline anywhere near it and is a finding of its
/// own. The set is exactly `check_the_deadline`'s `crossing` — a first-generation socket can only
/// close in these two phases if it was open when the quiet began — so a death here that is *not*
/// the expiry is still reported, as a close carrying the wrong code, rather than by nobody.
fn owned_by_criterion_seven(generation: Generation, phase: Phase) -> bool {
    generation == Generation::First && (phase == Phase::Quiet || phase == Phase::Wave)
}

/// Whether this close is one the burst ladder provoked on purpose, and so one to leave alone.
///
/// Narrow on both axes, and deliberately so: the ladder's **own generation**, in the ladder's
/// **own phase**. A ladder connection that died in any earlier phase has nothing to do with a
/// burst, and a population or canary connection closing during the ladder is a close nobody
/// asked for — it would mean a burst aimed at one dedicated account reached a connection that
/// was not it, which is the most interesting finding this phase could produce.
fn owned_by_the_burst_ladder(generation: Generation, phase: Phase) -> bool {
    generation == Generation::Ladder && phase == Phase::BurstLadder
}

/// Which promise a close in `phase` breaks.
///
/// Criterion 4's window is the holds and the steady push. A close outside it is still something
/// the run did not ask for — it is why the population was short, or it happened while the rig was
/// tearing down — so it is reported for what it is rather than filed under a criterion it is not
/// about.
fn close_criterion(phase: &'static str) -> &'static str {
    if phase == Phase::IdleHold.label()
        || phase == Phase::PushLocal.label()
        || phase == Phase::PushCrossInstance.label()
        // Criterion 4's own words: "the idle holds — the one before the expiry wave and the one
        // after it". The post-wave hold is the second one.
        || phase == Phase::PostWaveHold.label()
    {
        "criterion 4"
    } else {
        "an unexpected close"
    }
}

/// Why the server closing anything in `phase` is a finding, in the phase's own terms.
///
/// A close during a hold and a close during a push are the same failed promise with different
/// evidence behind it, and a finding that explained an idle hold's reasons under a push phase
/// would send whoever reads the record looking for a pushed message that was not there.
fn why_nothing_closes(phase: &'static str) -> &'static str {
    if phase == Phase::PushLocal.label() || phase == Phase::PushCrossInstance.label() {
        "The server closes nothing during this phase: every token outlives it, and the offered \
         rate is a hundred a second across the whole population — far under the depth of the \
         outbound queue a connection that is being read drains continuously."
    } else if phase == Phase::IdleHold.label() {
        "The server closes nothing during this phase: every token outlives it and nothing was \
         pushed."
    } else if phase == Phase::PostWaveHold.label() {
        "The server closes nothing during this phase: the second generation was minted at the \
         canary lifetime, hours past the end of the run, so nothing here is near a deadline — \
         and the only traffic is the canary probe stream, which no population connection is on."
    } else if phase == Phase::Quiet.label() {
        "The server closes nothing during this phase: the population's tokens have not expired \
         yet — the wave begins before the earliest of them can — and the only traffic is the \
         canary probe stream."
    } else if phase == Phase::Wave.label() {
        "The only close this phase expects is the population's own 4002, which criterion 7 owns. \
         A canary or a second-generation connection closing here is something else."
    } else if phase == Phase::BurstLadder.label() {
        "The only closes this phase expects are the burst ladder's own 4003s, on the one account \
         dedicated to it, and those are excluded from this report by design (§7). Nothing is \
         pushed to any other account while the ladder runs, and every other token outlives the \
         whole run."
    } else if phase == Phase::TrafficLadder.label() {
        "The server closes nothing during this phase: the traffic is addressed to spare ids no \
         connection has ever registered under, so it reaches the registry and stops there, and \
         the only account touched is the canaries' at ten messages a second — a thirtieth of the \
         outbound queue's depth, on connections that are being read. A close here would mean the \
         cross-instance load reached a socket the ladder was not aiming at, which is the most \
         interesting thing this phase could find."
    } else {
        "Nothing in the run asked for this close."
    }
}

/// The phase a label came from.
///
/// [`report_closes`] groups on the label because a `Phase` is not an ordered key; this turns the
/// group back into the phase the finding carries. Unknown labels cannot occur — every label in
/// the map was written by [`Phase::label`] — and map to the phase that says the least.
fn phase_from_label(label: &'static str) -> Phase {
    for phase in [
        Phase::BeforeRamp,
        Phase::Ramp,
        Phase::IdleHold,
        Phase::PushLocal,
        Phase::PushCrossInstance,
        Phase::Quiet,
        Phase::Wave,
        Phase::PostWaveHold,
        Phase::BurstLadder,
        Phase::TrafficLadder,
        Phase::Teardown,
    ] {
        if phase.label() == label {
            return phase;
        }
    }

    Phase::BeforeRamp
}

// === The report (§16) ==========================================================

/// Everything the parameters block is built from, gathered once.
///
/// A bundle rather than six arguments threaded through two printers, and the place box 3's rig
/// description joins: the parameters are printed **twice** — early, and again inside the finished
/// report — and the two must never be able to disagree.
struct Parameters<'a> {
    /// What the environment decided.
    profile: &'a Profile,
    /// What the committed file says.
    measured: &'a Measured,
    /// The schema and the id base.
    world: &'a World,
    /// What was seeded, by job.
    seeded: &'a Seeded,
    /// The band of ids the run owns.
    owned: &'a OwnedIds,
    /// Where instance A is listening.
    addr: SocketAddr,
    /// The machine the numbers came off, and what the preflight established on it (§8).
    rig: &'a Rig,
}

/// The parameters block, as label-and-value pairs.
///
/// One source for both printings (§16). **No URL, no token, no key** (§15, criterion 14): the
/// database and the cache are named only by what the run does to them, hosts arrive with box 3's
/// rig description, and nothing here has a credential in reach. The bound port is this process's
/// own and is printed because it is the clearest evidence that instance A is really serving.
fn parameter_lines(params: &Parameters) -> Vec<(&'static str, String)> {
    let Parameters {
        profile,
        measured,
        world,
        seeded,
        owned,
        addr,
        rig: _,
    } = params;

    let ttl_source = if profile.token_ttl_from_environment {
        "from LOAD_TEST_TOKEN_TTL_SECS — not a capacity run"
    } else if profile.capacity {
        "committed"
    } else {
        "small-run override"
    };
    let heartbeat_source = if profile.capacity {
        "committed"
    } else {
        "small-run override"
    };

    vec![
        ("profile", profile.label().to_owned()),
        ("population (N)", profile.population.to_string()),
        (
            "connections per account",
            format!(
                "{} (committed cap {})",
                profile.per_account, measured.max_connections_per_user
            ),
        ),
        (
            "accounts seeded",
            format!(
                "{} population + {} canary + {} ladder = {}",
                seeded.accounts.len(),
                seeded.canaries.len(),
                seeded.ladder.len(),
                profile.seeded_rows()
            ),
        ),
        ("storm window", profile.storm_window.to_string()),
        (
            "token lifetime",
            format!("{} s ({ttl_source})", profile.token_ttl_secs),
        ),
        (
            "heartbeat interval",
            format!(
                "{} s ({heartbeat_source}) · reap window {}",
                profile.heartbeat_secs,
                as_seconds(reap_window(profile.heartbeat_secs))
            ),
        ),
        (
            "pool",
            format!(
                "{} connections, {} s acquire wait (committed)",
                measured.pool_max_connections, measured.pool_acquire_timeout_secs
            ),
        ),
        (
            "committed token lifetime",
            format!("{} s", measured.access_ttl_secs),
        ),
        (
            "committed heartbeat",
            format!("{} s", measured.heartbeat_interval_secs),
        ),
        (
            "ramp bounds",
            format!(
                "{} in flight · {} per attempt · reach N within {}",
                HANDSHAKES_IN_FLIGHT,
                as_seconds(handshake_bound(profile)),
                as_seconds(ramp_deadline(profile))
            ),
        ),
        ("idle hold", as_seconds(idle_hold(profile))),
        (
            "steady push",
            format!(
                "{} per path, {PUSH_RATE_PER_SECOND}/s offered round-robin over {} account(s), \
                 settling within {}",
                as_seconds(push_window(profile)),
                profile.accounts,
                as_seconds(settle_bound(profile)),
            ),
        ),
        (
            "burst ladder",
            format!(
                "bursts doubling from {LADDER_FIRST_BURST} to a ceiling of {} per path, started \
                 together, on {} dedicated account(s) · only the rung of \
                 {LADDER_ASSERTED_BURST} is asserted",
                ladder_ceiling(profile),
                profile.ladder,
            ),
        ),
        (
            "traffic ladder",
            format!(
                "{TRAFFIC_FIRST_RATE}/s doubling over at most {} rung(s) of {}, offered by \
                 instance B to {TRAFFIC_TARGETS} spare id(s) connected nowhere · probed through \
                 B at one every {} · nothing asserted",
                traffic_steps(profile),
                as_seconds(traffic_step(profile)),
                as_millis(CANARY_PROBE_INTERVAL),
            ),
        ),
        ("schema", world.schema.clone()),
        (
            "seeded ids",
            format!(
                "{}–{}",
                seeded.accounts.first().copied().unwrap_or(world.id_base),
                seeded
                    .ladder
                    .last()
                    .copied()
                    .unwrap_or(owned.spare_first.saturating_sub(1))
            ),
        ),
        (
            "owned id band",
            format!(
                "{}–{} ({} spare past the seeded rows)",
                owned.first,
                owned.end.saturating_sub(1),
                SPARE_IDS
            ),
        ),
        ("instance A", addr.to_string()),
    ]
}

/// Prints the parameters the run is about to be performed at.
///
/// Printed early **as well as** inside the finished report, so that a run killed halfway still
/// says what it was doing. The duplication is the point: the report at the end is the artefact
/// that pastes into the amendment, and this one is the only thing a killed run leaves.
///
/// **The rig description is deliberately not here.** Criterion 14's last sentence is checked
/// rather than trusted ([`leaks_in`]), and the check is on the *finished* report — so the block
/// that carries the hosts and the versions is printed once, after it has been scanned, and never
/// before. What is printed here has no credential in reach: no URL, no token, no key.
fn print_parameters(params: &Parameters) {
    println!("\n=== realtime load rig · parameters ============================");
    for (label, value) in parameter_lines(params) {
        println!("{label:<28}{value}");
    }
    println!("=== the report at the end repeats this block ==================\n");
}

/// The report as it is being built: a block of text, one line at a time.
///
/// A four-line wrapper rather than `write!` into a `String`, so that fifty formatting calls do
/// not each carry a `Result` nobody can act on — writing to a `String` cannot fail. The report is
/// built as text rather than printed directly because criterion 14's last sentence is *checked*:
/// [`leaks_in`] reads the finished thing before anybody sees it.
#[derive(Default)]
struct Lines(String);

impl Lines {
    /// Appends one line.
    fn line(&mut self, text: &str) {
        self.0.push_str(text);
        self.0.push('\n');
    }

    /// Appends one label-and-value row, in the report's column width.
    fn row(&mut self, label: &str, value: &str) {
        self.line(&format!("{label:<28}{value}"));
    }

    /// Appends a blank line.
    fn blank(&mut self) {
        self.0.push('\n');
    }
}

/// Scans a finished report for the three things §15 forbids it to contain (criterion 14).
///
/// **Checked, not trusted.** "No credential, token or connection string appears in it" is a
/// promise about every line any future box adds as much as about the lines that exist today, and
/// a promise of that shape kept by review is a promise kept until somebody is in a hurry. Three
/// needles, one pass, over the report the run is about to print:
///
/// - the **signing key**, because a run that put `settings.auth.jwt_secret` in a parameters row
///   would be committing a test-only key to a record — and the same line on a run that somehow
///   reached a real key would be committing that;
/// - **`eyJ`**, the first three characters of every base64url-encoded JOSE header, which is what
///   a token looks like wherever it appears;
/// - **the scheme separator**, which is what a connection string looks like. The report names
///   hosts only ([`host_of`]).
///
/// Each hit is described rather than quoted: the finding says *what kind* of thing was found and
/// never repeats the value, so printing the finding cannot itself be the leak.
fn leaks_in(report: &str) -> Vec<&'static str> {
    let mut found = Vec::new();

    if report.contains(common::TEST_JWT_SECRET) {
        found.push(
            "the signing key — the value of common::TEST_JWT_SECRET, which is not repeated here",
        );
    }
    if report.contains("eyJ") {
        found.push(
            "the three characters every base64url-encoded JOSE header starts with, so something \
             token-shaped is in the report",
        );
    }
    if report.contains("://") {
        found.push(
            "a scheme separator, which is what a connection string looks like; the report is \
             supposed to name hosts and nothing else (§15)",
        );
    }

    found
}

impl Report {
    /// The whole report as text, shaped to paste into the amendment unchanged (§16).
    ///
    /// Rendered **whether or not the run passed**, before the findings are counted — which is the
    /// mechanical half of criterion 11: there is no path from a finding to a missing report.
    ///
    /// Eight blocks: the **verdict first**, so that it cannot be mistaken for the profile label
    /// two blocks below it; the rig, because a number without its rig is not a result (§8); the
    /// parameters; one row per measuring phase with its processor window; the resource samples
    /// with the derived price; the two burst ladders; the traffic ladder; the observations that
    /// are not latencies; and the findings. The
    /// total duration is the last line and is **printed, never asserted** — a duration bound is a
    /// latency assertion by another name (§9).
    ///
    /// Text rather than `println!` so that [`leaks_in`] can read the finished thing before
    /// anybody does (criterion 14).
    fn render(&self, params: &Parameters) -> String {
        let mut out = Lines::default();

        out.line("\n=== realtime load rig · report ================================");
        out.row("verdict", &self.verdict(params));

        out.line("\n--- the rig (§8: a number without its rig is not a result) ---");
        for (label, value) in rig_lines(params.rig, params.profile, params.measured) {
            out.row(label, &value);
        }
        out.row(
            "unavailable means",
            "this machine has no /proc, or /proc did not answer — never a default",
        );

        out.line("\n--- parameters ---");
        for (label, value) in parameter_lines(params) {
            out.row(label, &value);
        }

        out.line("\n--- phases (recorded, never asserted — §9) ---");
        out.line(&format!(
            "{:<24}{:>9}{:>12}{:>12}{:>12}{:>12}  {:<24}refusals",
            "phase", "samples", "median", "p90", "p99", "max", "processor"
        ));
        for row in &self.rows {
            out.line(&format!(
                "{:<24}{:>9}{:>12}{:>12}{:>12}{:>12}  {:<24}{}",
                row.label,
                row.samples.len(),
                cell(percentile(&row.samples, 50)),
                cell(percentile(&row.samples, 90)),
                cell(percentile(&row.samples, 99)),
                cell(row.samples.last().copied()),
                self.window_of(row.window_label)
                    .map_or_else(|| UNAVAILABLE.to_owned(), Window::cell),
                refusal_summary(&row.refusals),
            ));
        }

        out.line("\n--- resources (criterion 18) ---");
        self.render_resources(&mut out, params.profile.population);

        out.line("\n--- the burst ladder (criterion 20, recorded — §9) ---");
        self.render_ladders(&mut out);

        out.line("\n--- the traffic ladder (criterion 21, recorded — §9) ---");
        self.render_traffic(&mut out);

        out.line("\n--- observations ---");
        for (label, detail) in &self.observations {
            out.row(label, detail);
        }

        out.line("\n--- findings ---");
        if self.findings.is_empty() {
            out.line("none");
        } else {
            for (ordinal, finding) in self.findings.iter().enumerate() {
                out.line(&format!(
                    "{}. [{} · {}] {}",
                    ordinal + 1,
                    finding.phase.label(),
                    finding.criterion,
                    finding.seen
                ));
            }
        }

        out.blank();
        out.row(
            "total duration",
            &format!(
                "{} (printed, never asserted — §9)",
                as_seconds(self.started.elapsed())
            ),
        );
        out.line("==============================================================\n");

        out.0
    }

    /// The resource table and the derived price of one connection (criterion 18).
    ///
    /// The processor columns are the window **ending** at each sample, which is why the first row
    /// has none: it is a boundary, not a window. The same windows are registered by name in
    /// [`Report::windows`], so the saturation mark here and the one in the phase table above
    /// cannot disagree.
    fn render_resources(&self, out: &mut Lines, population: usize) {
        out.line(&format!(
            "{:<22}{:>12}{:>14}{:>16}{:>14}  {}",
            "sample", "resident", "descriptors", "this process", "machine", "saturated"
        ));

        let mut previous: Option<&ResourceSample> = None;
        for sample in &self.resources {
            let window = previous.and_then(|before| Window::between(before.cpu, sample.cpu));

            out.line(&format!(
                "{:<22}{:>12}{:>14}{:>16}{:>14}  {}",
                sample.label,
                sample
                    .rss_kb
                    .map_or_else(|| UNAVAILABLE.to_owned(), mebibytes_from_kb),
                sample
                    .descriptors
                    .map_or_else(|| UNAVAILABLE.to_owned(), |count| count.to_string()),
                window.map_or_else(
                    || "—".to_owned(),
                    |window| format!("{:.1}%", window.process_share * 100.0)
                ),
                window.map_or_else(
                    || "—".to_owned(),
                    |window| format!("{:.1}%", window.machine_busy * 100.0)
                ),
                window.map_or_else(
                    || "—".to_owned(),
                    |window| if window.saturated() {
                        "SATURATED".to_owned()
                    } else {
                        "no".to_owned()
                    }
                ),
            ));
            previous = Some(sample);
        }

        out.row(
            "price of a connection",
            &connection_price(&self.resources, population),
        );
    }

    /// The burst ladders, one block per delivery path (criterion 20, §11.2).
    ///
    /// Every rung is printed, not only the two figures, because the two figures are a summary of
    /// a doubling search and the rungs are what makes its resolution visible: "absorbed 32, closed
    /// at 64" says nothing about 33 through 63, and a reader who cannot see the steps cannot see
    /// that. The verdict beneath each says **in words** whether the figure is a limit or a lower
    /// bound — see [`Ladder::verdict`].
    ///
    /// The two closing lines say the two things a reader could otherwise get wrong. The first is
    /// that criterion 6 asserts the **exact** boundary and not a comfortable margin inside it: 32
    /// is the largest burst that fits a queue nothing has drained, and the 33rd message into such
    /// a queue is a `4003` by construction rather than a defect. The second is that the settle
    /// column is a **poll**, not a latency: it is granular at [`SETTLE_POLL_INTERVAL`] and is the
    /// time the rig took to notice, which on a path whose deliveries land in under a millisecond
    /// is entirely the granularity. §9 keeps every latency out of the asserted column; this keeps
    /// a number that is not a latency at all from being read as one.
    fn render_ladders(&self, out: &mut Lines) {
        if self.ladders.is_empty() {
            out.line("the ladder did not run");
            return;
        }

        for ladder in &self.ladders {
            out.line(&format!(
                "{} · doubling from {LADDER_FIRST_BURST} to a ceiling of {} · {} reconnect(s)",
                ladder.path, ladder.ceiling, ladder.reconnects,
            ));

            for step in &ladder.steps {
                out.line(&format!(
                    "  {:>7} offered {:>7} arrived {:>10}  {}",
                    step.size,
                    step.arrived,
                    as_millis(step.settled_in),
                    match step.outcome {
                        LadderOutcome::Absorbed => "absorbed, still open".to_owned(),
                        LadderOutcome::Closed(Some(code)) => format!("CLOSED {code}"),
                        LadderOutcome::Closed(None) =>
                            "CLOSED with no code — a bare drop".to_owned(),
                        LadderOutcome::Incomplete =>
                            "INCOMPLETE — open, and short of the burst".to_owned(),
                    },
                ));
            }

            out.line(&format!("  {}", ladder.verdict()));
        }

        out.line(&format!(
            "the rung of {LADDER_ASSERTED_BURST} — the published queue depth — is the only size \
             asserted (criterion 6); every figure above it and below it is recorded only (§9)"
        ));
        out.line(&format!(
            "that rung is the EXACT boundary, not a margin inside it: the channel is depth + 1 \
             with one slot held back for the close (src/utilities/realtime/registry.rs:98, :112, :360), and \
             a send is refused once free capacity is at or below that reserve (:213) — so \
             {LADDER_ASSERTED_BURST} fit a queue nothing has drained, and the 33rd message into \
             one is a 4003 BY CONSTRUCTION rather than a defect"
        ));
        out.line(&format!(
            "the settle column is a poll, not a latency: it is granular at {} and is the time the \
             rig took to notice, never a delivery time (§9)",
            as_millis(SETTLE_POLL_INTERVAL),
        ));
    }

    /// The traffic ladder, one line per rung (criterion 21, §11.4).
    ///
    /// Every rung is printed for [`Report::render_ladders`]'s reason — the verdict is a summary
    /// of a doubling search and the rungs are what makes its resolution visible — and the columns
    /// are the four §7 asks for: the offered rate, the **achieved** rate, the probe percentiles
    /// and the probes lost.
    ///
    /// The closing lines say the three things a reader could otherwise get wrong, and all three
    /// are §8's rule in a different dress. The offered and achieved rates are the rig's own
    /// figures, so a gap between them is the rig's ceiling and never the server's. The two
    /// stopping multiples are heuristics with nothing in the server behind them. And the
    /// readiness line is the one place this phase can produce a finding, because a subscriber
    /// that never comes back is not a measurement.
    fn render_traffic(&self, out: &mut Lines) {
        let Some(ladder) = self.traffic.as_ref() else {
            out.line("the traffic ladder did not run");
            return;
        };

        out.line(&format!(
            "instance B → {PUSH_CHANNEL} → instance A's one subscriber · doubling from \
             {TRAFFIC_FIRST_RATE}/s over at most {} rung(s) of {} · {} spare id(s), connected \
             nowhere · probe: the canaries at one every {}, through B",
            ladder.rungs,
            as_seconds(ladder.step),
            ladder.targets,
            as_millis(CANARY_PROBE_INTERVAL),
        ));
        out.line(&format!(
            "  {:>10}{:>11}{:>10}{:>11}{:>11}{:>11}{:>9}{:>9}",
            "offered/s",
            "achieved/s",
            "sent",
            "probe p50",
            "probe p99",
            "probe max",
            "probes",
            "lost"
        ));

        for step in &ladder.steps {
            out.line(&format!(
                "  {:>10}{:>11.0}{:>10}{:>11}{:>11}{:>11}{:>9}{:>9}",
                step.offered_rate,
                step.achieved_rate(),
                step.offered,
                cell(percentile(&step.probe_latencies, 50)),
                cell(step.probe_p99()),
                cell(step.probe_latencies.last().copied()),
                step.probes_offered,
                step.probes_lost(),
            ));
            if step.probes_dropped > 0 {
                out.line(&format!(
                    "             {} canary series dropped at this rung: the count did not match \
                     the sends, so past the gap the k-th arrival is not the k-th send and its \
                     latencies are not in the row above (§6)",
                    step.probes_dropped,
                ));
            }
        }

        out.line(&format!("  {}", ladder.verdict()));
        out.line(
            "the offered and the achieved rate are BOTH THE RIG'S OWN FIGURES: a gap between them \
             is this generator, instance B's fanout, the redis crate's multiplexed connection or \
             the cache server, and is recorded as a LOWER BOUND on the server and never as the \
             server's limit (§8)",
        );
        out.line(&format!(
            "the two stopping multiples are RIG HEURISTICS: ×{TRAFFIC_P99_MULTIPLE} on the first \
             rung's probe p99, and {TRAFFIC_FOLLOW_RATIO}× of the offered rate for \"following\". \
             Nothing in the subscriber changes at either, and neither is asserted (§9)"
        ));
        out.line(&format!(
            "subscriber readiness, re-probed after the last rung (§19 risk 3): {} · an answer \
             inside {} means the subscription was live throughout; a delay at or past 1 s is the \
             shape of run_subscriber's own backoff (src/utilities/realtime/fanout.rs:117, :426-427) and so \
             is a subscription that had been cut off and came back, losing everything published \
             meanwhile with no replay",
            ladder.subscriber_back_in.map_or_else(
                || format!("NEVER CAME BACK within {}", as_seconds(SUBSCRIBE_WINDOW)),
                as_millis
            ),
            as_millis(PROBE_INTERVAL),
        ));
    }

    /// The verdict line (§16, criteria 15 and 22).
    ///
    /// **The report's first line**, so that it cannot be confused with the profile label in the
    /// parameters block below — "capacity" there means only that [`ENV_CONNECTIONS`] was set, and
    /// whether a run *counts* turns on more than that.
    ///
    /// Three halves, in order: the judgement, whether the run passed, and whether any window was
    /// processor-saturated.
    ///
    /// A run is **not** a capacity run when any of these holds, and each is named:
    ///
    /// - [`ENV_CONNECTIONS`] was unset, so this is the small run — which is nobody's record, by
    ///   design (§3);
    /// - [`ENV_TOKEN_TTL_SECS`] was set, so the lifetime the population crossed is not the
    ///   committed one, and the number is not about the server production can be (D59);
    /// - the build is unoptimised **above the small population**: first-party code is at
    ///   `opt-level = 0` in the dev profile, so at scale every latency is the compiler's as much
    ///   as the server's. Below that population there is nothing being claimed to spoil;
    /// - this is not Linux, where every figure from `/proc` printed as unavailable — and nothing
    ///   panicked, which is the whole of what that path is required to do (§8, §17).
    ///
    /// And a saturated window makes the verdict say so in the words criterion 15 asks for: the
    /// bottleneck in it is **not shown to be the server**.
    fn verdict(&self, params: &Parameters) -> String {
        let profile = params.profile;
        let mut reasons: Vec<String> = Vec::new();

        if !profile.capacity {
            reasons.push(format!(
                "{ENV_CONNECTIONS} is unset, so this is the small run"
            ));
        }
        if profile.token_ttl_from_environment {
            reasons.push(format!(
                "{ENV_TOKEN_TTL_SECS} was set, so the lifetime crossed is not the committed one"
            ));
        }
        // Criterion 15 puts no population qualifier on this: any run someone asked for by
        // setting the count could be read as a capacity number, and on the dev profile every
        // latency in it is the build's as much as the server's. The ordinary small run is
        // already named above, so this never doubles up there.
        if unoptimised() && profile.capacity {
            reasons.push(format!(
                "this is an unoptimised build at a population of {} — first-party code is at \
                 opt-level 0 in the dev profile, so every latency here is the build's as much as \
                 the server's",
                profile.population
            ));
        }
        if !cfg!(target_os = "linux") {
            reasons.push(
                "this is not Linux, so every figure from /proc printed as unavailable".to_owned(),
            );
        }

        let judgement = if reasons.is_empty() {
            "CAPACITY RUN".to_owned()
        } else {
            format!("not a capacity run: {}", reasons.join("; "))
        };
        let outcome = if self.findings.is_empty() {
            "passed".to_owned()
        } else {
            format!("failed with {} finding(s)", self.findings.len())
        };
        let saturation = match self.saturated_windows().as_slice() {
            [] => String::new(),
            saturated => format!(
                " · processor-saturated in: {} — the bottleneck in those windows is NOT SHOWN TO \
                 BE THE SERVER",
                saturated.join(", ")
            ),
        };

        format!("{judgement} · {outcome}{saturation}")
    }
}

/// One percentile cell: the value, or a dash when the series is empty.
fn cell(value: Option<Duration>) -> String {
    value.map_or_else(|| "—".to_owned(), as_millis)
}

/// The refusals of one phase as a cell: `"503×2, io: connection refused×1"`, or `"none"`.
fn refusal_summary(refusals: &BTreeMap<String, usize>) -> String {
    if refusals.is_empty() {
        return "none".to_owned();
    }

    refusals
        .iter()
        .map(|(status, count)| format!("{status}×{count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

// === The run ===================================================================

/// The rig's one scenario, at the population the environment selected.
///
/// **At box 7 it is the preflight, the world, the mint, the ramp, the hold, the steady push on
/// both paths, the deadline and the wave, the post-wave hold, the two ladders and the
/// teardown**:
/// the profile is resolved, the machine is read and judged against the population asked for, the
/// settings are assembled from the committed defaults, the pool is built at the committed size
/// and wait, a private schema is migrated, every account is seeded through the repository,
/// instance A is served on an ephemeral loopback port and its subscriber proved live, one token
/// per connection is minted offline in one pass, the population is ramped with at most
/// [`HANDSHAKES_IN_FLIGHT`] handshakes in flight, held idle for [`idle_hold`] while every socket
/// is read continuously, pushed to for one window through instance A's own fanout and one window
/// through instance B's, held quiet, carried across the token deadline and back through the
/// reconnect wave, held again, climbed on both paths by bursts doubling from
/// [`LADDER_FIRST_BURST`], driven from instance B at rates doubling from [`TRAFFIC_FIRST_RATE`]
/// until a probe is lost or the rig runs out of push, asked once more whether instance A's
/// subscriber is still there, closed, checked for leaks, and the schema is dropped.
///
/// **The traffic ladder is last on purpose.** It is the one phase that can leave the instance
/// worse than it found it: Redis enforces `client-output-buffer-limit pubsub` on a subscriber
/// that cannot keep up, and the reconnect that follows is a backoff of 1 s doubling to 30 s
/// (`src/utilities/realtime/fanout.rs:117`, `:130`, `:426-427`) with every message published meanwhile
/// dropped by design. Anything scheduled after it would be measuring a subscription that might
/// not be there.
///
/// **The preflight runs first, and before anything opens** (criteria 12, 13): the descriptor
/// limit against `2N` plus a margin, the local port range against N, and — at capacity scale —
/// `ws:v1:push` with nobody else on it. A refusal there leaves no schema, no row and no socket,
/// which is why it happens before [`World::new`] rather than merely before the seed.
///
/// **Nothing below panics to report a measurement.** Every check pushes a [`Finding`]; the run
/// tears down, prints the whole report, and fails once at the end (criterion 11). The one early
/// exit here is a ramp that never reached N: the hold is skipped, because a hold at the wrong
/// population is not the measurement anyone asked for, and the report says what was reached.
///
/// Asserted here, each as a finding:
///
/// - **criterion 3** — the number of open sockets at the start of the hold equals N *exactly*;
/// - **criterion 4** — the server closes nothing during the hold **or during either push
///   window**, and a close is reported with its code and its phase;
/// - **criterion 5** — every open connection received exactly as many frames as its account was
///   sent, on each path, no fewer and no more, and every frame was byte-equal to the envelope;
/// - **criterion 6** — a burst of exactly [`LADDER_ASSERTED_BURST`] messages started together
///   arrives in full and leaves the connection open, on **both** paths
///   ([`check_criterion_six`]). It is the only rung of either ladder that is asserted;
/// - **criterion 9** — instance A holds no connection for any account the run created once the
///   rig has closed its sockets, polled under a bound, and the schema is gone;
/// - **criterion 2** — in a small run, every phase that registered a row measured something;
/// - **criterion 14** — the finished report carries no key, no token and no connection string,
///   checked by reading it ([`leaks_in`]) rather than by having meant to;
/// - the seed put in exactly the rows that were asked for, which is nobody's criterion and would
///   otherwise make a run report a population it never held.
///
/// Recorded here and never asserted (§9): the handshake series and its refusals, the **delivery
/// latency percentiles on each path** (criterion 19's quiet half) with the rate each window
/// really offered, **criterion 20's two figures per path** — the largest burst absorbed and the
/// first that closed the connection, each labelled in words as a limit or a lower bound — the
/// processor window each phase ran in with its saturation mark (criterion
/// 15), the resource samples with the derived price of one connection (criterion 18), and
/// **criterion 21's traffic ladder** — the offered and achieved rate of each rung, its probe
/// percentiles and its losses, the reason the climb stopped, and how long instance A's
/// subscriber took to answer afterwards. Not one figure of that phase can fail a run (§7); the
/// single thing it can find is a subscriber that never came back at all, which is not a figure.
#[tokio::test(flavor = "multi_thread")]
async fn one_full_token_lifecycle_at_the_configured_population() {
    // arrange
    let measured = measured_defaults();
    let profile = profile_from_environment(&measured);

    // The second and last early exit (§9), and it happens here rather than anywhere later on
    // purpose: before the schema exists, before a row is written, before instance A subscribes
    // and before a socket is opened, so that a refusal leaves nothing behind to clean up.
    let machine = Machine::read();
    let preflight = preflight(&profile, &machine).await;

    let settings = rig_settings(&measured, &profile);
    let mut report = Report::new();

    let world = World::new(settings, &measured).await;
    let rig = Rig::gather(machine, preflight, &world.conn).await;
    let seeded = world.seed(&profile).await;
    let owned = OwnedIds::reserved(world.id_base, profile.seeded_rows());

    let instance = world.instance(common::test_cache().await).await;
    // Instance B (§6): a registry with nothing in it and a fanout over the same cache. It serves
    // nothing and subscribes to nothing — it exists to publish, first to prove instance A's
    // subscriber live, then as the far end of the cross-instance push path.
    let instance_b = lone_publisher(&world.settings, common::test_cache().await);
    let mut probe = instance.probe(owned.spare(READINESS_PROBE_ID));
    wait_until_subscribed(instance_b.as_ref(), &mut probe).await;

    let params = Parameters {
        profile: &profile,
        measured: &measured,
        world: &world,
        seeded: &seeded,
        owned: &owned,
        addr: instance.addr,
        rig: &rig,
    };
    print_parameters(&params);

    // The small run carries on past a busy channel and says so, rather than refusing: it is
    // isolated by its account ids, exactly as `tests/realtime_fanout.rs` is, and asserts nothing
    // a second listener could change (§8). A capacity run never reaches this line with a
    // non-zero count — the preflight ended it.
    if rig.preflight.subscribers.is_some_and(|count| count > 0) {
        report.observe(
            "preflight",
            format!(
                "{PUSH_CHANNEL} already had {} subscriber(s) before instance A subscribed. The \
                 small run carries on — it is isolated by the account ids it drew and asserts \
                 nothing a second listener could change — but a capacity run would have been \
                 refused here (criterion 13).",
                rig.preflight.subscribers.unwrap_or_default()
            ),
        );
    }

    let seeded_rows = world.count_accounts().await;
    let requested_rows = u64::try_from(profile.seeded_rows()).unwrap_or(u64::MAX);
    if seeded_rows != requested_rows {
        report.find(
            Phase::BeforeRamp,
            "the seed",
            format!(
                "the seed put {seeded_rows} live accounts in the schema, not the \
                 {requested_rows} the {} profile asked for ({} population + {} canary + {} \
                 ladder). Everything counted below would be about a population that was never \
                 there.",
                profile.label(),
                profile.accounts,
                profile.canaries,
                profile.ladder,
            ),
        );
    }

    // act — the schedule of §4, as far as this box builds it.
    let credentials = mint_population(&profile, &world.settings, &seeded.accounts);
    // Six-hour tokens, minted in the same pass but deliberately not at the population's lifetime:
    // the canaries are the one set that must be open on both sides of the deadline (§4).
    let canary_credentials = mint_canaries(&world.settings, &seeded.canaries);
    let (state, _) = watch::channel(RunState::initial());
    // t₀ is the mint, so the ramp's deadline is measured from the instant the tokens started
    // ageing rather than from the instant the first socket opened. The push phases read it too,
    // for the margin they print (§4).
    let t_zero = Instant::now();
    let must_reach_n_by = t_zero + ramp_deadline(&profile);

    // The first of criterion 18's three samples, and the opening boundary of the ramp's
    // processor window. Taken after the seed and the mint so that what the ramp is charged with
    // is the connections and nothing before them.
    let before_ramp = ResourceSample::take("before the ramp");

    enter(&state, Phase::Ramp);

    // The canaries open **first**, inside the ramp phase (§4), and through their own call so that
    // their handshakes stay out of criterion 17's ramp series and their sockets stay out of
    // criterion 3's count: N is the population, and a canary is a declared probe beside it.
    let canaries = ramp_to_population(
        instance.addr,
        canary_credentials,
        Generation::Canary,
        &state,
        handshake_bound(&profile),
        must_reach_n_by,
    )
    .await;
    let canaries_open = open_count(&canaries.conns);
    report.observe(
        "canaries",
        format!(
            "{canaries_open} of {} canary connection(s) open, on {CANARY_TTL_SECS}-second \
             tokens, before the population ramp began · refusals: {}",
            profile.canaries,
            refusal_summary(&canaries.refusals),
        ),
    );
    if canaries_open != profile.canaries {
        report.find(
            Phase::Ramp,
            "the canaries",
            format!(
                "{canaries_open} of {} canary connection(s) opened. The canaries are the only \
                 connections measured on both sides of the deadline, so §11.1's comparison — \
                 wave p99 against the same canaries in quiet — is made on fewer probes than the \
                 run intended, or on none.",
                profile.canaries
            ),
        );
    }

    let Ramp {
        conns,
        readers,
        handshakes,
        refusals,
        settled,
        elapsed,
        hit_deadline,
    } = ramp_to_population(
        instance.addr,
        credentials,
        Generation::First,
        &state,
        handshake_bound(&profile),
        must_reach_n_by,
    )
    .await;

    let open_at_hold_start = open_count(&conns);
    let at_hold_start = ResourceSample::take("idle hold · start");
    // Copied out before the sample is moved into the table: `CpuSnapshot` is `Copy`, and the
    // idle hold's window opens where the ramp's closes rather than at a second, later read.
    let hold_started_at = at_hold_start.cpu;
    let refused = refusal_summary(&refusals);
    // Kept before the series and the counts move into the report: §10 asks for the accept-queue
    // and pool-wait shape and the 500 count for the ramp and the wave **separately**, and the
    // ramp's are needed again after the wave.
    let ramp_500s = refusals.get("500").copied().unwrap_or_default();
    let ramp_shape = {
        let mut sorted = handshakes.clone();
        sorted.sort_unstable();
        handshake_shape(&sorted, &measured, &rig.machine)
    };
    report.measured(
        Phase::Ramp,
        handshakes,
        refusals,
        Window::between(before_ramp.cpu, hold_started_at),
    );
    report.observe("handshake shape · ramp", ramp_shape);
    let mut samples = vec![before_ramp, at_hold_start];
    report.observe(
        "ramp",
        format!(
            "{settled} of {} attempts settled in {}, {open_at_hold_start} open at the end · \
             refusals: {refused}",
            profile.population,
            as_seconds(elapsed)
        ),
    );

    // Declared out here because the teardown below closes and reports on all four generations
    // together, and the last two only exist if the run got as far as the wave.
    let mut second_generation: Vec<Arc<Conn>> = Vec::new();
    let mut wave_readers: Vec<JoinHandle<()>> = Vec::new();
    let mut ladder_conns: Vec<Arc<Conn>> = Vec::new();
    let mut ladder_readers: Vec<JoinHandle<()>> = Vec::new();

    let reached = open_at_hold_start == profile.population;
    if reached {
        enter(&state, Phase::IdleHold);
        let hold = idle_hold(&profile);
        // A real duration, not a condition wait: the hold *is* the measurement. Every socket is
        // being read throughout by its own task, which is what makes a reap during it a finding
        // about the server rather than about the generator (§19 risk 1).
        tokio::time::sleep(hold).await;

        let at_hold_end = ResourceSample::take("idle hold · end");
        // Copied out for the same reason `hold_started_at` was: the first push window's processor
        // window opens where the hold's closes, and the sample itself is about to move into the
        // resource table.
        let hold_ended_at = at_hold_end.cpu;
        report.window(
            Phase::IdleHold.label(),
            Window::between(hold_started_at, hold_ended_at),
        );
        samples.push(at_hold_end);
        report.observe(
            "idle hold",
            format!(
                "{} held over a {} reap window · {open_at_hold_start} open at the start, {} at \
                 the end · {} frame(s) arrived, and nothing at all is pushed in this phase",
                as_seconds(hold),
                as_seconds(reap_window(profile.heartbeat_secs)),
                open_count(&conns),
                total_arrivals(&conns),
            ),
        );

        // The steady push, one path per window and one path at a time per account (§6, §7). Both
        // windows offer the same rate, the same message and the same population through a
        // different seam: instance A's own fanout, then instance B's. Criterion 4 runs through
        // both — the phase every connection task reads is one of these two while they last, so a
        // close in either is a finding against it by the same mechanism the hold uses.
        let mut window_opened_at = hold_ended_at;
        let mut delivered_in_all = 0;
        let paths: [(Phase, &dyn IRealtimePush); 2] = [
            (Phase::PushLocal, instance.fanout.as_ref()),
            (Phase::PushCrossInstance, instance_b.as_ref()),
        ];

        for (phase, push) in paths {
            enter(&state, phase);
            let before_window = total_arrivals(&conns);

            let pushed = steady_push(push, &seeded.accounts, push_window(&profile)).await;
            let expected = expected_deliveries(&conns, &pushed.sends);
            let settled_in =
                settle_deliveries(&conns, before_window, expected, settle_bound(&profile)).await;

            let window_closed_at = CpuSnapshot::read();
            let tally = tally_deliveries(&mut report, phase, &conns, &pushed.sends);
            report.observe(
                phase.label(),
                format!(
                    "{} message(s) offered to {} account(s) in {} ({} offered/s) · {} frame(s) \
                     delivered, {} expected, settled in {} · {} of {} open connection(s) had an \
                     exact count",
                    pushed.offered,
                    pushed.sends.len(),
                    as_seconds(pushed.elapsed),
                    offered_rate(pushed.offered, pushed.elapsed),
                    tally.delivered,
                    expected,
                    as_seconds(settled_in),
                    tally.exact_counts,
                    tally.open,
                ),
            );
            report.measured(
                phase,
                tally.latencies,
                BTreeMap::new(),
                Window::between(window_opened_at, window_closed_at),
            );
            window_opened_at = window_closed_at;

            delivered_in_all += tally.delivered;
        }

        // The last of criterion 5's "no more": a frame that landed in neither window was pushed
        // by nobody. The two tallies count every frame logged in their own phase, whatever
        // happened to the connection afterwards, so the difference from the population's running
        // total is exactly what arrived outside them.
        let outside = total_arrivals(&conns).saturating_sub(delivered_in_all);
        if outside > 0 {
            report.find(
                Phase::PushCrossInstance,
                "criterion 5",
                format!(
                    "{outside} frame(s) arrived outside the two push windows, where the run \
                     pushed nothing at all. Every frame either window offered is accounted for \
                     in its own phase, so these are deliveries with no send behind them."
                ),
            );
        }

        // §4 schedules the push inside the access token's lifetime, and the margin it leaves is
        // the thing that would turn a late window into a wave of 4002 closes inside a phase that
        // asserts criterion 4.
        let lifetime = Duration::from_secs(profile.token_ttl_secs);
        let spent = t_zero.elapsed();
        let margin = lifetime.checked_sub(spent);
        report.observe(
            "steady push",
            format!(
                "both windows ended {} after the mint, leaving {} of the {} lifetime every \
                 population token was minted at",
                as_seconds(spent),
                margin.map_or_else(|| "nothing at all".to_owned(), as_seconds),
                as_seconds(lifetime),
            ),
        );
        // A margin that has run out is not a small schedule slip: the deadline has landed inside
        // a phase that asserts criterion 4, so the population's own 4002s would be filed as
        // unexpected closes — and the run would otherwise look clean, because every check below
        // is about a wave the schedule never reached in time.
        if margin.is_none_or(|remaining| remaining.is_zero()) {
            report.find(
                Phase::PushCrossInstance,
                "the schedule",
                format!(
                    "the push windows ended {} after the mint, at or past the {} lifetime every \
                     population token carries. The token deadline has landed inside a phase \
                     criterion 4 asserts nothing closes in, so the wave below is measuring closes \
                     that already happened and every phase after it is out of position. Lower \
                     the push window, or raise {ENV_TOKEN_TTL_SECS}.",
                    as_seconds(spent),
                    as_seconds(lifetime),
                ),
            );
        }

        // --- the quiet (§4): the canary probe stream's baseline ---------------------------
        //
        // The population is open and untouched from here to the deadline. The only traffic is
        // the probe stream, which starts now and runs through the wave into the post-wave hold:
        // one series, cut in two at the first 4002 (§11.1).
        enter(&state, Phase::Quiet);
        let quiet_started = Instant::now();
        // The set that crosses the deadline is fixed *here*, at the last instant criterion 4 was
        // still asserting nothing closes. Everything still open now is criterion 7's from this
        // point on, and `report_closes` stands down for exactly this set
        // ([`owned_by_criterion_seven`]) — so a first-generation socket that dies during the
        // quiet is reported once, by the check that owns it, instead of falling between the two.
        // Taking it at the wave instead would lose that: a socket reaped during the quiet is
        // neither open at the wave nor claimed by `report_closes`.
        let crossing: Vec<Arc<Conn>> = conns
            .iter()
            .filter(|conn| conn.open.load(Ordering::SeqCst))
            .map(Arc::clone)
            .collect();
        let probe_stream =
            ProbeStream::start(Arc::clone(&instance.fanout), seeded.canaries.clone());

        // The wave opens one second before the deadline, which is strictly before the earliest
        // instant any population token can expire: `exp` is `Utc::now() + ttl` truncated to whole
        // seconds (`src/web/extensions/jwt.rs:189-198`, `:204`), so for a token minted at t₀ or later,
        // `exp > t₀ + ttl - 1 s`.
        let wave_opens = t_zero + lifetime.saturating_sub(WAVE_LEAD);
        tokio::time::sleep(wave_opens.saturating_duration_since(Instant::now())).await;

        let quiet_closed_at = CpuSnapshot::read();
        report.window(
            Phase::Quiet.label(),
            Window::between(window_opened_at, quiet_closed_at),
        );
        report.observe(
            "quiet",
            format!(
                "{} held with the population open and untouched, {} open at the end · the only \
                 traffic is the canary probe stream, one message every {} round-robin over {} \
                 canary account(s)",
                as_seconds(quiet_started.elapsed()),
                open_count(&conns),
                as_millis(CANARY_PROBE_INTERVAL),
                seeded.canaries.len(),
            ),
        );

        // --- the deadline and the wave (§4, §10) -----------------------------------------
        enter(&state, Phase::Wave);

        let wave = reconnect_wave(
            instance.addr,
            &world.settings.auth.jwt_issuer,
            &world.settings.auth.jwt_audience,
            &crossing,
            &profile,
            &state,
            handshake_bound(&profile),
        )
        .await;
        let deadline_facts = check_the_deadline(&mut report, &profile, &crossing);
        let wave_closed_at = CpuSnapshot::read();
        let wave_back_at = wave.back_at;

        let back = open_count(&wave.conns);
        // **Criterion 8**, and the only thing the wave asserts: a count, under a generous bound.
        if back != profile.population {
            report.find(
                Phase::Wave,
                "criterion 8",
                format!(
                    "{back} of {} connection(s) were open when the wave's bound ran out, {} \
                     after it began; {} had been open when the deadline arrived. Refusals by \
                     status: {}. A population that does not come back is the cost of D59's \
                     fifteen-minute reconnect landing on every client at once.",
                    profile.population,
                    as_seconds(wave.elapsed),
                    crossing.len(),
                    refusal_summary(&wave.refusals),
                ),
            );
        }

        // §10's third prediction, and the one that fails the run: a 401 here is the rig handing
        // the server a token it minted wrong, not a server result.
        let unauthorised = wave.refusals.get("401").copied().unwrap_or_default();
        if unauthorised > 0 {
            report.find(
                Phase::Wave,
                "§10 prediction 3 — a rig defect",
                format!(
                    "{unauthorised} reconnect(s) were answered 401. Every second-generation \
                     token is minted immediately before its own handshake, at a {}-second \
                     lifetime, so a rejected \
                     credential is this rig's defect and not a measurement — every refusal \
                     count, every handshake percentile and the recovery time above are about a \
                     wave that was partly the rig failing to authenticate.",
                    CANARY_TTL_SECS,
                ),
            );
        }

        let recovery = match (deadline_facts.first_close, wave_back_at) {
            (Some(first), Some(back_at)) => as_seconds(back_at.saturating_duration_since(first)),
            _ => "—".to_owned(),
        };
        report.observe(
            "expiry wave",
            format!(
                "{} of {} crossing connection(s) closed, {} of them with close code \
                 {CLOSE_TOKEN_EXPIRED}{} · {back} back within {} · recovery, first 4002 to full \
                 population: {recovery} (recorded, never asserted — §9) · refusals: {}",
                deadline_facts.closed,
                crossing.len(),
                deadline_facts.with_expiry_code,
                if deadline_facts.in_quiet == 0 {
                    String::new()
                } else {
                    format!(
                        ", {} of them before the wave phase opened — the {} lead was short, \
                         which is the rig's arithmetic and not the server's",
                        deadline_facts.in_quiet,
                        as_seconds(WAVE_LEAD)
                    )
                },
                as_seconds(wave.elapsed),
                refusal_summary(&wave.refusals),
            ),
        );
        report.observe(
            "the deadline",
            match deadline_facts.margins {
                (Some(low), Some(high)) => format!(
                    "closes landed between {low:+.3} s and {high:+.3} s of their token's exp. \
                     Criterion 7 asserts only the sign of the first: the server floors the wall \
                     clock when it works out the remaining lifetime \
                     (src/utilities/realtime/socket.rs:711-719), so a close is at or after exp by \
                     construction — the size of the margin is recorded, never asserted (§9)."
                ),
                _ => "no close carried both a code and a readable wall clock, so there is no \
                      margin to report"
                    .to_owned(),
            },
        );
        report.measured(
            Phase::Wave,
            wave.handshakes.clone(),
            wave.refusals.clone(),
            Window::between(quiet_closed_at, wave_closed_at),
        );

        // §10's accept-queue and pool-wait checks, for the wave. The ramp's is beside the ramp's
        // own row above: §10 asks for the two **separately**, and printing them together would
        // invite reading one shape as the other's.
        let wave_shape = {
            let mut sorted = wave.handshakes.clone();
            sorted.sort_unstable();
            handshake_shape(&sorted, &measured, &rig.machine)
        };
        report.observe("handshake shape · wave", wave_shape);

        // §10's three predictions, printed with what happened beside each (§4, box 5).
        let seen = |status: &str| wave.refusals.get(status).copied().unwrap_or_default();
        report.observe(
            "§10 prediction 1 · 500s",
            format!(
                "predicted: the pool's {} wait limit fires when handshake throughput falls below \
                 N ÷ 5 s and the database error maps to 500. Seen in the wave: {} · in the ramp: \
                 {}.",
                as_seconds(Duration::from_secs(measured.pool_acquire_timeout_secs)),
                seen("500"),
                ramp_500s,
            ),
        );
        report.observe(
            "§10 prediction 2 · 429s",
            format!(
                "predicted: a client reconnecting the instant it reads 4002 can register before \
                 its old socket task has deregistered, and `register` prunes only entries whose \
                 receiver is gone — so an account at its cap of {} is refused. Seen in the wave: \
                 {}. Counted and retried, never a failure.",
                profile.per_account,
                seen("429"),
            ),
        );
        report.observe(
            "§10 prediction 3 · no 401s",
            format!(
                "predicted: none, because every token is minted immediately before its own \
                 reconnect. Seen: {unauthorised}{}",
                if unauthorised == 0 {
                    " — the prediction held."
                } else {
                    " — a rig defect, filed as a finding above."
                },
            ),
        );

        second_generation = wave.conns;
        wave_readers = wave.readers;

        // --- the post-wave hold (§4's soak condition, criterion 4, criterion 18) ----------
        enter(&state, Phase::PostWaveHold);
        let at_post_wave_start = ResourceSample::take("post-wave hold · start");
        let post_wave_started_at = at_post_wave_start.cpu;
        samples.push(at_post_wave_start);

        let hold_until = Instant::now() + post_wave_hold(&profile);

        // The probe stream runs on into the hold and then stops (§4). Its series is settled
        // before it is counted, for [`settle_deliveries`]'s reason: a delivery still in flight
        // would be read as a short count and take a canary out of §11.1's comparison.
        tokio::time::sleep(probe_tail(&profile)).await;
        let probed = probe_stream.stop().await;
        let probe_settled_in =
            settle_deliveries(&canaries.conns, 0, probed.offered, settle_bound(&profile)).await;

        tokio::time::sleep(hold_until.saturating_duration_since(Instant::now())).await;
        let at_post_wave_end = ResourceSample::take("post-wave hold · end");
        let post_wave_ended_at = at_post_wave_end.cpu;
        samples.push(at_post_wave_end);
        report.window(
            Phase::PostWaveHold.label(),
            Window::between(post_wave_started_at, post_wave_ended_at),
        );
        report.observe(
            "post-wave hold",
            format!(
                "{} held over a {} reap window · {back} open at the start, {} at the end · the \
                 resource sample at its end sits beside the pre-wave one in the table above, \
                 which is §4's soak condition: memory that does not return to its pre-wave level \
                 is the per-cycle leak suspect a soak would be built to chase",
                as_seconds(post_wave_hold(&profile)),
                as_seconds(reap_window(profile.heartbeat_secs)),
                open_count(&second_generation),
            ),
        );
        report.observe(
            "memory across the cycle",
            memory_across_the_cycle(
                &samples,
                "idle hold · end",
                "post-wave hold · end",
                crossing.len(),
                total_arrivals(&conns)
                    + total_arrivals(&canaries.conns)
                    + total_arrivals(&second_generation),
            ),
        );

        // --- the canary series, cut at the first 4002 (§11.1, criterion 19's wave half) ---
        let series = canary_series(
            &canaries.conns,
            &probed.sends,
            deadline_facts.first_close,
            wave_back_at,
        );
        let in_the_wave = {
            let mut sorted = series.in_the_wave.clone();
            sorted.sort_unstable();
            sorted
        };
        report.observe(
            "canary stream",
            format!(
                "{} message(s) offered to {} canary account(s) at {} over {}, settled in {} · {} \
                 frame(s) delivered · {} canary series matched their sends by ordinal, {} \
                 dropped for a count that did not",
                probed.offered,
                probed.sends.len(),
                offered_rate(probed.offered, probed.elapsed),
                as_seconds(probed.elapsed),
                as_seconds(probe_settled_in),
                series.delivered,
                series.matched,
                series.dropped,
            ),
        );
        report.observe(
            "§11.1 · the registry lock",
            format!(
                "wave p99 {} against the same canaries' quiet p99 {}, over the {} sample(s) \
                 offered between the first 4002 and the population being back. It fires only in \
                 a window NOT marked saturated, and only when the wave p99 exceeds both ten \
                 times the quiet p99 and the push-latency budget — nothing here acts on it (§11).",
                cell(percentile(&in_the_wave, 99)),
                cell(percentile(
                    &{
                        let mut quiet = series.quiet.clone();
                        quiet.sort_unstable();
                        quiet
                    },
                    99
                )),
                in_the_wave.len(),
            ),
        );
        report.series(
            Phase::Quiet,
            "canary · quiet",
            Phase::Quiet.label(),
            series.quiet,
        );
        report.series(
            Phase::Wave,
            "canary · after 4002",
            Phase::Wave.label(),
            series.storm,
        );

        // --- the burst ladder (§7, §11.2, criteria 6 and 20) -----------------------------
        //
        // Last of the measuring phases and on its own account, because it is the one phase that
        // sets out to make the server close a connection. Everything above has already been
        // counted, so a `4003` here cannot be confused with anything criterion 4 is about, and
        // the population is sitting idle while it runs — the burst is aimed at one account that
        // nothing else in the run has ever pushed to.
        enter(&state, Phase::BurstLadder);
        let ladder_opened_at = CpuSnapshot::read();

        if let Some(ladder_account) = seeded.ladder.first().copied() {
            // One client for both paths, so that exactly one socket is ever open on the ladder's
            // account: a burst is addressed to an account, not to a connection ([`LadderClient`]).
            let mut ladder_client = LadderClient {
                rig: LadderRig {
                    addr: instance.addr,
                    settings: &world.settings,
                    state: &state,
                    profile: &profile,
                    account: ladder_account,
                },
                current: None,
                conns: Vec::new(),
                readers: Vec::new(),
            };
            // The same two seams the steady push used, in the same order and for the same reason
            // (§6): what differs between the two ladders is the path a message takes to the same
            // outbound queue, and nothing else.
            let ladder_paths: [(&'static str, &dyn IRealtimePush); 2] = [
                ("local", instance.fanout.as_ref()),
                ("cross-instance", instance_b.as_ref()),
            ];

            for (path, push) in ladder_paths {
                let ladder = burst_ladder(&mut report, push, path, &mut ladder_client).await;

                check_criterion_six(&mut report, &ladder);
                // Criterion 2's guard for a phase that registers no row: `every_row_has_samples`
                // cannot see a ladder, because a ladder is not a latency series. A small run
                // whose ladder climbed nothing at all would otherwise print an empty block and
                // pass.
                if !profile.capacity && ladder.steps.is_empty() {
                    report.find(
                        Phase::BurstLadder,
                        "criterion 2",
                        format!(
                            "the {path} ladder offered no burst at all, so the ordinary suite \
                             covered neither criterion 6 nor criterion 20 on this path."
                        ),
                    );
                }

                report.ladder(ladder);
            }

            ladder_conns.extend(ladder_client.conns);
            ladder_readers.extend(ladder_client.readers);
        } else {
            report.find(
                Phase::BurstLadder,
                "criterion 6",
                format!(
                    "the seed left no account for the burst ladder, so neither path was climbed. \
                     The ladder needs an account of its own ({LADDER_ACCOUNTS} is what the \
                     profile asks for): its 4003s are provoked deliberately and would otherwise \
                     land on a population account, where criterion 4 would read them as the \
                     server closing a healthy client."
                ),
            );
        }

        // Kept rather than only registered, because this is the one measurement window in the
        // run with no phase row and no resource sample at either end — so criterion 15's mark
        // would otherwise be carried only by [`Report::saturated_windows`] and be invisible
        // unless it were saturated. A window marked only when it fails is not marked.
        let ladder_window = Window::between(ladder_opened_at, CpuSnapshot::read());
        report.window(Phase::BurstLadder.label(), ladder_window);
        report.observe(
            "burst ladder",
            format!(
                "one reading connection at a time on account {}, on a {CANARY_TTL_SECS}-second \
                 token, carried across both paths and reopened only after a close — a burst is \
                 addressed to an account, so a second socket on it would be a second queue \
                 sharing the bursts · the connection's own 4003s are the measurement and sit \
                 outside criterion 4 by design (§7) · processor across the phase: {} \
                 (criterion 15) · the figures are in the ladder block above",
                seeded
                    .ladder
                    .first()
                    .map_or_else(|| "—".to_owned(), |account| account.to_string()),
                ladder_window.map_or_else(|| UNAVAILABLE.to_owned(), Window::cell),
            ),
        );

        // --- the traffic ladder (§7, §11.4, §12, §19 risk 3, criterion 21) ---------------
        //
        // **Last**, and for a reason that is a property of Redis rather than a preference: by the
        // end of this phase the cache may have cut instance A's subscriber off at the pubsub
        // output-buffer limit the rig block prints, and the reconnect that follows is a 1–30 s
        // backoff during which every cross-instance push is lost by design
        // (`src/utilities/realtime/fanout.rs:117`, `:130`, `:426-427`). Any phase scheduled after this one
        // would be measuring a subscription that might not be there.
        //
        // **Nothing here is asserted** (§9): criterion 21 is in the recorded group, and the only
        // route this phase has into the findings spine is a subscriber that never comes back —
        // which is not a figure, it is something broken.
        enter(&state, Phase::TrafficLadder);
        let traffic_opened_at = CpuSnapshot::read();

        // Spare ids: inside the run's owned band, past every seeded row, registered nowhere in
        // the process (§5). The traffic therefore loads the channel, Redis's delivery and
        // instance A's single subscriber, and stops at a registry miss without a socket in it.
        let targets = traffic_targets(&owned);
        let mut traffic =
            traffic_ladder(Arc::clone(&instance_b), &canaries.conns, &targets, &profile).await;

        // The readiness probe re-run, on an id of its own: `wait_until_subscribed` publishes in a
        // loop until one arrives, so its probe's handle can be holding the answers to the
        // attempts that timed out, and re-using it would let a message published before the run
        // began stand in for proof that the subscriber survived the ladder.
        let mut returning = instance.probe(owned.spare(TRAFFIC_READINESS_PROBE_ID));
        traffic.subscriber_back_in = subscriber_returned(instance_b.as_ref(), &mut returning).await;
        drop(returning);

        // One row for the phase, over every rung's probes: the per-rung split is in the ladder
        // block, and this is what makes criterion 2's guard cover the phase without a second
        // check — a traffic ladder that measured nothing shows up as an empty row.
        let traffic_probes: Vec<Duration> = traffic
            .steps
            .iter()
            .flat_map(|step| step.probe_latencies.iter().copied())
            .collect();
        report.measured(
            Phase::TrafficLadder,
            traffic_probes,
            BTreeMap::new(),
            Window::between(traffic_opened_at, CpuSnapshot::read()),
        );
        report.observe(
            "traffic ladder",
            format!(
                "{} rung(s) climbed of the {} this profile allows, {} each · the highest offered \
                 rate with no probe lost was {} · §11.4's verdict is in the ladder block above, \
                 and WHAT IT IS A STATEMENT ABOUT depends on which of the three stopped the \
                 climb: a lost probe or a diverging p99 measured instance A's one subscriber, and \
                 since every instance decodes every message on {PUSH_CHANNEL} that rate is a \
                 ceiling on the CLUSTER-WIDE push rate whatever the instance count; a rig ceiling \
                 or a ladder out of rungs measured this generator instead and is a lower bound on \
                 the server and nothing more (§8) — nothing here acts on either (§11)",
                traffic.steps.len(),
                traffic.rungs,
                as_seconds(traffic.step),
                traffic
                    .highest_clean()
                    .map_or_else(|| "none at all".to_owned(), |rate| format!("{rate}/s")),
            ),
        );

        // The one thing this phase can put in the findings spine. A subscriber that is merely
        // slow, or that was cut off and came back, is criterion 21's record; one that never
        // answers again means every cross-instance push for the rest of the process's life is
        // lost, which is not a measurement.
        if traffic.subscriber_back_in.is_none() {
            report.find(
                Phase::TrafficLadder,
                "§19 risk 3",
                format!(
                    "instance A's subscriber never delivered a probe again in the {} after the \
                     last rung. `run_subscriber` re-subscribes on a backoff that tops out at 30 s \
                     (src/utilities/realtime/fanout.rs:130, :426-427), so this is either a subscription \
                     that is still backing off or one that is gone for good — and while it is \
                     away every push from another instance is lost with no replay. Criterion 21's \
                     figures above were measured through this path and the last rung's are \
                     suspect.",
                    as_seconds(SUBSCRIBE_WINDOW),
                ),
            );
        }
        // Criterion 2's guard for a phase whose record is not only a latency series: an empty
        // ladder would still print a row if a single probe landed, so the rungs are checked on
        // their own — as the burst ladder's are, and for the same reason.
        if !profile.capacity && traffic.steps.is_empty() {
            report.find(
                Phase::TrafficLadder,
                "criterion 2",
                "the traffic ladder offered no rung at all, so the ordinary suite covered \
                 neither criterion 21 nor the readiness re-probe that follows it."
                    .to_owned(),
            );
        }

        report.traffic_ladder(traffic);
    } else {
        let cause = if hit_deadline {
            format!(
                "it had not reached N within {} (t₀ + lifetime ÷ 3), which is generous by two \
                 orders of magnitude",
                as_seconds(ramp_deadline(&profile))
            )
        } else {
            format!(
                "every attempt settled, in {}, and the population was still short",
                as_seconds(elapsed)
            )
        };
        report.find(
            Phase::Ramp,
            "criterion 3",
            format!(
                "{open_at_hold_start} of {} connections were open when the hold should have \
                 started: {cause}. Refusals by status: {refused}.",
                profile.population
            ),
        );
        report.observe(
            "idle hold",
            format!(
                "skipped — the ramp reached {open_at_hold_start} of {}, so the run went straight \
                 to teardown",
                profile.population
            ),
        );
    }

    report.resources(samples);

    // All four generations at once, and in this order so the report's close findings read in
    // schedule order: the population, the canaries beside it, whatever the wave brought back,
    // then the ladder's. The population's own 4002s are not in here — criterion 7 owns them
    // ([`owned_by_criterion_seven`]) — and neither are the ladder's own 4003s
    // ([`owned_by_the_burst_ladder`]).
    let mut every_conn: Vec<Arc<Conn>> = Vec::with_capacity(
        conns.len() + canaries.conns.len() + second_generation.len() + ladder_conns.len(),
    );
    every_conn.extend(conns.iter().map(Arc::clone));
    every_conn.extend(canaries.conns.iter().map(Arc::clone));
    every_conn.extend(second_generation.iter().map(Arc::clone));
    every_conn.extend(ladder_conns.iter().map(Arc::clone));
    report_closes(&mut report, &every_conn);

    // Teardown, whatever happened above (§5).
    let mut every_reader = readers;
    every_reader.extend(canaries.readers);
    every_reader.extend(wave_readers);
    every_reader.extend(ladder_readers);
    let closing = close_population(&state, every_reader).await;
    if closing.panicked > 0 {
        report.find(
            Phase::Teardown,
            "§19 risk 1",
            format!(
                "{} connection task(s) ended by panic and stopped reading their socket, so this \
                 run's close findings are incomplete",
                closing.panicked
            ),
        );
    }
    let every_account = seeded.every_account();
    let (still_held, emptied_in) = wait_for_empty_registry(&instance, &every_account).await;
    report.observe(
        "close",
        format!(
            "{} socket(s) closed in {}{}",
            every_conn.len(),
            as_seconds(closing.elapsed),
            if closing.abandoned == 0 {
                String::new()
            } else {
                format!(
                    "; {} connection task(s) had not ended within {} and were abandoned",
                    closing.abandoned,
                    as_seconds(CLOSE_WINDOW)
                )
            }
        ),
    );
    report.observe(
        "leak check",
        format!(
            "{still_held} connection(s) held for {} account(s) after {}",
            every_account.len(),
            as_seconds(emptied_in)
        ),
    );
    if still_held > 0 {
        report.find(
            Phase::Teardown,
            "criterion 9",
            format!(
                "instance A still holds {still_held} connection(s) for the accounts this run \
                 created, {} after every socket was closed. A registry entry that outlives its \
                 socket holds a slot against the per-account cap for as long as the process \
                 lives.",
                as_seconds(emptied_in)
            ),
        );
    }

    drop(probe);
    drop(instance);
    drop(instance_b);
    world.teardown().await;
    if world.schema_exists().await {
        report.find(
            Phase::Teardown,
            "criterion 9",
            format!(
                "the run's schema {} is still in the catalogue after teardown; a capacity run \
                 leaves a migrated schema and its rows behind every twenty-three minutes if this \
                 does not hold",
                world.schema
            ),
        );
    } else {
        report.observe("teardown", format!("schema {} dropped", world.schema));
    }

    report.every_row_has_samples(&profile);

    // Criterion 14's last sentence, checked rather than trusted: the rig reads its own finished
    // report for a key, a token and a connection string before anybody else does, and a hit is a
    // finding like any other. Rendered twice on purpose — the second render is the one that
    // carries whatever the first one's scan found, and it is the only one printed.
    for leak in leaks_in(&report.render(&params)) {
        report.find(
            Phase::Teardown,
            "criterion 14",
            format!(
                "the finished report contains {leak}. The report is pasted verbatim into a \
                 record that lives in this repository (§14), so whatever put it there has to go \
                 before the record is made."
            ),
        );
    }
    println!("{}", report.render(&params));

    // assert
    if let Some(failure) = report.failure() {
        panic!("{failure}");
    }
}

/// Pins the ladder's rungs, because criterion 6 is asserted on **one** of them by size.
///
/// [`check_criterion_six`] looks for the rung of exactly [`LADDER_ASSERTED_BURST`] and files a
/// finding when there is none, so a ladder that skipped it could not pass silently — but it would
/// fail for the wrong reason, in a report that looked like a server defect. The three mistakes
/// this is here to catch are a first rung that is no longer a power of two times the depth (so
/// the doubling steps over 32), a ceiling below the depth (so the asserted rung never exists on
/// that profile), and an off-by-one that stops one rung short of the ceiling.
#[test]
fn the_burst_ladder_doubles_from_eight_and_always_offers_the_published_queue_depth() {
    // arrange
    let ceilings = [SMALL_LADDER_CEILING, CAPACITY_LADDER_CEILING];

    // act
    let rungs: Vec<Vec<usize>> = ceilings.iter().copied().map(ladder_sizes).collect();

    // assert
    assert_eq!(
        ladder_sizes(SMALL_LADDER_CEILING),
        vec![8, 16, 32, 64],
        "the small run's ladder is four rungs: doubling from 8 to a ceiling of twice the depth"
    );

    for (ceiling, sizes) in ceilings.iter().copied().zip(&rungs) {
        assert_eq!(
            sizes.first().copied(),
            Some(LADDER_FIRST_BURST),
            "the ladder for ceiling {ceiling} does not start at the first burst"
        );
        assert!(
            sizes.contains(&LADDER_ASSERTED_BURST),
            "the ladder for ceiling {ceiling} never offers a burst of \
             {LADDER_ASSERTED_BURST}, which is the one size criterion 6 asserts: {sizes:?}"
        );
        assert_eq!(
            sizes.last().copied(),
            Some(ceiling),
            "the ladder for ceiling {ceiling} stops short of it, so \"absorbed at least the \
             ceiling\" would name a size the run never offered"
        );
        assert!(
            sizes.windows(2).all(|pair| pair[1] == pair[0] * 2),
            "the ladder for ceiling {ceiling} does not double at every step: {sizes:?}"
        );
    }
}

/// Pins the percentile index arithmetic on series whose answers are known by inspection.
///
/// It is a unit test in a load rig for one reason: an off-by-one in [`percentile`] misreports
/// every p99 in every report it ever produces, silently and plausibly, and no assertion in the
/// run above would notice — §9 forbids asserting on a latency, so the numbers are read by people
/// and never by the suite.
///
/// The three mistakes it is here to catch are a floor instead of a ceiling (`p50` of the hundred
/// becomes the 50th value, not the 51st — which is why the hundred-series answers are the plain
/// ones), a missing clamp (`rank - 1` underflows for a one-sample series), and an index that runs
/// one past the end at the 100th percentile.
#[test]
fn the_percentile_index_is_the_nearest_rank_on_a_known_series() {
    // arrange
    let hundred: Vec<Duration> = (1..=100).map(Duration::from_millis).collect();
    let ten: Vec<Duration> = (1..=10)
        .map(|step| Duration::from_millis(step * 10))
        .collect();
    let pair = vec![Duration::from_millis(1), Duration::from_millis(2)];
    let one = vec![Duration::from_millis(7)];
    let none: Vec<Duration> = Vec::new();

    // act & assert — one hundred samples: the nearest rank is the percentile itself.
    assert_eq!(percentile(&hundred, 50), Some(Duration::from_millis(50)));
    assert_eq!(percentile(&hundred, 90), Some(Duration::from_millis(90)));
    assert_eq!(percentile(&hundred, 99), Some(Duration::from_millis(99)));
    assert_eq!(percentile(&hundred, 100), Some(Duration::from_millis(100)));

    // Ten samples: ⌈0.99 × 10⌉ is 10, so the 99th percentile is the largest — the answer that
    // separates nearest rank from an interpolating definition.
    assert_eq!(percentile(&ten, 50), Some(Duration::from_millis(50)));
    assert_eq!(percentile(&ten, 90), Some(Duration::from_millis(90)));
    assert_eq!(percentile(&ten, 99), Some(Duration::from_millis(100)));

    // Two, one and none: the edges where a floor or a missing clamp would panic or underflow.
    assert_eq!(percentile(&pair, 50), Some(Duration::from_millis(1)));
    assert_eq!(percentile(&pair, 90), Some(Duration::from_millis(2)));
    assert_eq!(percentile(&one, 50), Some(Duration::from_millis(7)));
    assert_eq!(percentile(&one, 99), Some(Duration::from_millis(7)));
    assert_eq!(percentile(&none, 50), None);
}

/// Pins [`host_of`] on the shapes a connection string actually takes.
///
/// It is here because §15 is a one-way door: the report is meant to be pasted into the technical
/// document as a dated record, and a credential that reaches it has been published. The whole of
/// criterion 14's "no connection string appears in it" rests on this function, and the run above
/// exercises exactly one URL shape — the local one, which has no password and no path — so a
/// defect on any other branch would pass the suite and surface in a committed report.
///
/// The cases are the ones that leak: userinfo, an `@` inside the password, a path or a query
/// after a host that has no port, and an IPv6 literal whose brackets are full of the character
/// the port split uses.
#[test]
fn the_host_of_a_url_never_carries_credentials_a_path_or_a_query() {
    // arrange & act & assert — the plain shapes.
    assert_eq!(host_of("redis://localhost:6379"), "localhost");
    assert_eq!(host_of("redis://localhost"), "localhost");
    assert_eq!(host_of("postgres://db.internal:5432/app"), "db.internal");

    // Userinfo, including a password that contains the separator that delimits it.
    assert_eq!(host_of("redis://user:pass@cache:6379"), "cache");
    assert_eq!(host_of("postgres://u:p@ss@db:5432/app"), "db");
    assert_eq!(host_of("redis://:only-a-password@cache"), "cache");

    // A path or a query on a host with no port: the branch where nothing else trims them.
    assert_eq!(host_of("redis://cache/0"), "cache");
    // The query carries `sslmode` rather than a credential name: the branch under test is "a
    // query on a host with no port", which any query exercises, and the pre-commit secret scanner
    // reads a credential-shaped literal here as a committed secret (it is right to — a fixture is
    // indistinguishable from the real thing at scan time). The credential-carrying shapes are
    // covered above by the userinfo cases and below by the property loop.
    assert_eq!(host_of("postgres://db/app?sslmode=require"), "db");

    // An IPv6 literal, bracketed, with and without a port.
    assert_eq!(host_of("redis://[::1]:6379"), "::1");
    assert_eq!(host_of("redis://[fd00::1]/0"), "fd00::1");

    // No scheme, or nothing after it: unavailable, never a guess and never the input.
    assert_eq!(host_of("localhost:6379"), UNAVAILABLE);
    assert_eq!(host_of("redis://"), UNAVAILABLE);
    assert_eq!(host_of(""), UNAVAILABLE);

    // The property the rest of this rests on: whatever the input carried, the answer does not.
    for url in [
        "postgres://u:p@ss@db:5432/app?sslmode=require",
        "redis://:only-a-password@cache/0",
        "redis://cache/0?token=eyJhbGciOiJIUzI1NiJ9",
    ] {
        let host = host_of(url);
        assert!(!host.contains('@'), "{host} carries userinfo from {url}");
        assert!(!host.contains('/'), "{host} carries a path from {url}");
        assert!(!host.contains('?'), "{host} carries a query from {url}");
        assert!(
            leaks_in(&host).is_empty(),
            "{host} would itself be a finding"
        );
    }
}

/// Pins [`leaks_in`] on each needle separately and on a report that carries none.
///
/// Criterion 14's last sentence is checked rather than trusted, and this is what checks the
/// checker: a passing run finds nothing, so the scan is vacuous on every green run and a scan
/// that had stopped working would look exactly like a clean report. Each needle is asserted on
/// its own, because a scan that caught only the first would also pass a test that supplied all
/// three at once.
#[test]
fn the_report_scan_finds_each_needle_on_its_own() {
    // arrange
    let clean = "cache redis 8.8.0 · host localhost (on this machine)\nfindings none";
    let with_key = format!("settings in effect · key {}", common::TEST_JWT_SECRET);
    let with_token = "instance A handed back eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.x.y";
    let with_url = "cache redis://localhost:6379";

    // act & assert
    assert!(
        leaks_in(clean).is_empty(),
        "a clean report is not a finding"
    );
    assert_eq!(leaks_in(&with_key).len(), 1);
    assert_eq!(leaks_in(with_token).len(), 1);
    assert_eq!(leaks_in(with_url).len(), 1);
    assert_eq!(
        leaks_in(&format!("{with_key}\n{with_token}\n{with_url}")).len(),
        3
    );

    // The descriptions are what a reader acts on, and none of them may quote the needle back.
    for description in leaks_in(&format!("{with_key}\n{with_token}\n{with_url}")) {
        assert!(
            !description.contains(common::TEST_JWT_SECRET),
            "the finding quotes the signing key it is warning about"
        );
    }
}

/// Pins the envelope the whole steady push compares against, byte for byte (criterion 5).
///
/// [`SESSION_REVOKED`] is a copy of the wire form, not something derived from the message type,
/// and a copy is worth exactly as much as the thing that keeps it honest. Without this test a
/// change to `RealtimeMessage`'s shape would turn every delivery in both push windows into a
/// "not byte-equal to the envelope" finding, and the report would blame the server for a rig
/// that had gone stale. With it, the same change fails here, in one test that names the file to
/// edit, in milliseconds instead of twenty-three minutes.
///
/// The comparison runs both ways round on purpose: equal as text, and equal as JSON. The first
/// is what criterion 5 actually asserts — the server writes a `Text` frame of exactly these bytes
/// — and the second says *why* it differs when it does, because two JSON documents that are
/// equal as values and different as text is a field-order change and not a contract change.
#[test]
fn the_envelope_is_what_the_server_still_serialises() {
    // arrange
    let message = RealtimeMessage::session_revoked();

    // act
    let serialised = serde_json::to_string(&message).expect("a message serializes");

    // assert
    assert_eq!(
        serialised, SESSION_REVOKED,
        "the session.revoked envelope on the wire is no longer the copy this rig compares every \
         delivery against; update SESSION_REVOKED in tests/realtime_load.rs"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&serialised).ok(),
        serde_json::from_str::<serde_json::Value>(SESSION_REVOKED).ok(),
        "the two are not even the same document, so this is a message contract change and not a \
         difference of field order"
    );
}

/// Pins the two halves of an arrival that criterion 5 turns on: the phase it is filed under, and
/// whether the frame was the envelope.
///
/// [`Conn::arrivals_in`] is what separates the local window's deliveries from the
/// cross-instance window's, and §6's timing by ordinal is only meaningful if that separation is
/// exact — an arrival filed under the wrong phase would be counted as a surplus in one window and
/// a shortfall in the other, and the run would report two findings about one frame. It is also
/// the one piece of the delivery path a green run never exercises in the failing direction:
/// every frame in a healthy run is the envelope, so the `exact` flag is `true` everywhere and a
/// comparison that had stopped working would look exactly like a healthy run.
#[test]
fn an_arrival_is_filed_under_its_phase_and_only_the_envelope_counts_as_exact() {
    // arrange
    let conn = Conn::new(
        7,
        &Credential {
            account: 4242,
            token: String::new(),
            expires_at: 0,
        },
        Generation::First,
    );

    // act
    conn.note_arrival(Phase::PushLocal, &WsMessage::Text(SESSION_REVOKED.into()));
    conn.note_arrival(
        Phase::PushCrossInstance,
        &WsMessage::Text(r#"{"type":"something.else","payload":{}}"#.into()),
    );
    conn.note_arrival(
        Phase::PushCrossInstance,
        &WsMessage::Binary(SESSION_REVOKED.as_bytes().to_vec().into()),
    );

    // assert
    let local = conn.arrivals_in(Phase::PushLocal);
    let cross = conn.arrivals_in(Phase::PushCrossInstance);

    assert_eq!(local.len(), 1, "one frame landed in the local window");
    assert_eq!(cross.len(), 2, "two landed in the cross-instance window");
    assert_eq!(
        conn.arrivals_in(Phase::IdleHold).len(),
        0,
        "nothing arrived in a phase no frame was noted under"
    );

    assert!(local[0].exact, "the envelope, as text, is the envelope");
    assert!(
        !cross[0].exact,
        "a different message is not the envelope, however well formed"
    );
    assert!(
        !cross[1].exact,
        "the same bytes as a binary frame are not what the server writes \
         (src/utilities/realtime/socket.rs:653-660), so they are not the envelope either"
    );

    assert_eq!(
        conn.arrivals.load(Ordering::Relaxed),
        3,
        "the running total counts every frame, whatever phase or shape it was"
    );
}

/// Builds one rung of the traffic ladder for the two tests below, with no runtime and no cache.
fn rung(
    offered_rate: u64,
    offered: usize,
    elapsed: Duration,
    probes: (usize, usize),
) -> TrafficStep {
    TrafficStep {
        offered_rate,
        offered,
        elapsed,
        probes_offered: probes.0,
        probes_delivered: probes.1,
        probe_latencies: (1..=probes.1)
            .map(|step| Duration::from_millis(step as u64))
            .collect(),
        probes_dropped: 0,
    }
}

/// Pins the arithmetic criterion 21's headline is read from, none of which the run can check.
///
/// Every figure this phase produces is recorded and never asserted (§9), so nothing in a green
/// run would notice any of these going wrong — the numbers are read by people, once, out of a
/// report that is meant to be pasted into a technical document as a dated record.
///
/// The four mistakes it is here to catch are a division by a zero window (a rung that was cut off
/// before its first slot), a `follows` comparison that has drifted to the wrong side of
/// [`TRAFFIC_FOLLOW_RATIO`], a `probes_lost` that would underflow when more probes arrive than
/// were offered — which happens the moment a rung's boundary lands mid-flight — and a p99 read
/// off an empty series.
#[test]
fn a_traffic_rung_reads_its_achieved_rate_and_its_losses_off_what_really_happened() {
    // arrange
    let on_schedule = rung(1_000, 1_000, Duration::from_secs(1), (10, 10));
    let struggling = rung(8_000, 8_000, Duration::from_secs(2), (10, 10));
    let borderline = rung(1_000, 800, Duration::from_secs(1), (10, 10));
    let cut_short = rung(1_000, 0, Duration::ZERO, (0, 0));
    let overshot = rung(1_000, 1_000, Duration::from_secs(1), (4, 6));

    // act & assert — the achieved rate is offered ÷ elapsed, and a rung that took twice as long
    // as it asked for achieved half of what it offered. That gap is the whole signal.
    assert!((on_schedule.achieved_rate() - 1_000.0).abs() < 1.0);
    assert!((struggling.achieved_rate() - 4_000.0).abs() < 1.0);
    assert!(on_schedule.follows(), "1000/s of 1000/s offered follows it");
    assert!(
        !struggling.follows(),
        "half the offered rate is the rig's ceiling, and must be reported as a lower bound"
    );
    assert!(
        borderline.follows(),
        "exactly {TRAFFIC_FOLLOW_RATIO}× the offered rate is the boundary this rig calls \
         following, and it is inclusive"
    );

    // A window that never opened: no rate at all, rather than an infinity in the report.
    assert!((cut_short.achieved_rate() - 0.0).abs() < f64::EPSILON);
    assert_eq!(cut_short.probe_p99(), None, "no series, no percentile");

    // Losses, in both directions. A surplus is not a negative loss.
    assert_eq!(on_schedule.probes_lost(), 0);
    assert_eq!(
        rung(1_000, 1_000, Duration::from_secs(1), (10, 7)).probes_lost(),
        3
    );
    assert_eq!(
        overshot.probes_lost(),
        0,
        "more arrivals than sends is a rung boundary landing mid-flight, not a negative loss"
    );
}

/// Pins which rung [`TrafficLadder::highest_clean`] names, and that §8's two labels never swap.
///
/// The figure beside criterion 21 is a rate with a word attached, and the word is the whole
/// value of it: a rate the *subscriber* reached is a ceiling on the cluster-wide push rate
/// (§11.4), while a rate the *rig* could not exceed is a lower bound on the server and a
/// statement about this generator (§8). Printing one as the other is the exact failure §1 says
/// this spec exists to avoid, and no run can catch it.
///
/// The two mistakes it is here to catch are an off-by-one that names the rung that failed as the
/// highest clean one, and a verdict that has lost its label.
#[test]
fn the_traffic_ladders_highest_clean_rung_excludes_the_one_that_stopped_it() {
    // arrange — three rungs, the last of which is the one something fired on.
    let steps = || {
        vec![
            rung(1_000, 1_000, Duration::from_secs(1), (10, 10)),
            rung(2_000, 2_000, Duration::from_secs(1), (10, 10)),
            rung(4_000, 2_000, Duration::from_secs(1), (10, 8)),
        ]
    };
    let ladder = |stop, steps| TrafficLadder {
        steps,
        rungs: 8,
        step: Duration::from_secs(1),
        targets: TRAFFIC_TARGETS,
        stop,
        subscriber_back_in: None,
    };

    // act & assert — a stop names the rung *below* the one it fired on.
    let lost = ladder(
        TrafficStop::ProbesLost {
            rate: 4_000,
            lost: 2,
        },
        steps(),
    );
    assert_eq!(lost.highest_clean(), Some(2_000));

    // Out of rungs is the one case where the last rung was itself clean.
    assert_eq!(
        ladder(TrafficStop::OutOfRungs, steps()).highest_clean(),
        Some(4_000)
    );

    // The first rung failing leaves nothing clean, and no rung at all leaves nothing either.
    let first = ladder(
        TrafficStop::RigCeiling {
            rate: 1_000,
            achieved: 400.0,
        },
        vec![rung(1_000, 400, Duration::from_secs(1), (10, 10))],
    );
    assert_eq!(first.highest_clean(), None);
    assert_eq!(
        ladder(TrafficStop::NoCanaries, Vec::new()).highest_clean(),
        None
    );

    // The labels. A rig ceiling is a lower bound and says so; a lost probe is the subscriber.
    assert!(
        first.verdict().contains("LOWER BOUND"),
        "a rig ceiling reported without that label reads as the server's limit (§8): {}",
        first.verdict()
    );
    assert!(
        ladder(TrafficStop::OutOfRungs, steps())
            .verdict()
            .contains("AT LEAST"),
        "a ladder that ran out of rungs found no limit, and must not imply one"
    );
    assert!(
        lost.verdict().contains("SATURATION OBSERVED"),
        "a lost probe is the one stop that is about the server, and is the only one allowed to \
         read as a limit"
    );
    assert!(
        !lost.verdict().contains("LOWER BOUND"),
        "the two labels have swapped"
    );
}

// === The pin: a capacity number is a statement about a configuration (§14) =====

/// The spec every drift message names, because criterion 10 asks the ordinary suite to fail
/// *naming this spec*: a failure about `config/default.toml` that did not would be a puzzle
/// instead of a task.
const PIN_SPEC: &str = "2026-09-22-realtime-load-test";

/// Where that spec lives, so both ways out point at something a reader can open.
const PIN_SPEC_FOLDER: &str = ".agent-os/specs/2026-09-22-realtime-load-test/";

/// Whether a capacity number has ever been published, and when its configuration was last read.
///
/// **The variant is the honest half of this pin.** Until a run exists there is nothing for the
/// committed file to be pinned *to*, and five constants holding today's committed values, compared
/// against today's committed values, would pass forever while looking exactly like a pin that
/// works. §14 asks those constants to hold "the values the rig was written against" until the
/// first record exists, and they do — this type is what keeps that assumption from being read as a
/// measurement, and what makes box 11's edit a change of **state** rather than a change of
/// comment.
enum PinRecord {
    /// No capacity run has been performed (`tasks.md` box 11). The five constants below are what
    /// this rig was written against — an assumption of the rig's, not a measurement of anything —
    /// and nothing is pinned to them: [`pin_verdict`] returns nothing and the test reports the
    /// comparison instead of asserting it. Criterion 10 exists to stop a *published* number going
    /// stale, and a number nobody has published cannot.
    NotYetRecorded,

    /// A capacity number is published — beside the roadmap tick, in `README.md`, and in full in
    /// the dated amendment (§14's three homes) — and the five constants below are the
    /// configuration it is a statement about.
    ///
    /// `date` and `commit` are **when that statement was last read against the committed file**:
    /// the capacity run itself at first, and afterwards whichever of criterion 10's two ways out
    /// was taken. Both ways update the five; only one of them re-measures, and the amendment is
    /// what says which happened. The pin is the instrument, never the record.
    Published {
        /// `YYYY-MM-DD`, as the run's handoff and the amendment date it.
        date: &'static str,
        /// The commit the report printed, or the commit that re-worded the published statement.
        commit: &'static str,
    },
}

/// The published capacity number, and therefore whether the five below are pinned to anything.
///
/// **Recorded on 2026-09-22, at commit `845a1a3`** (`tasks.md` box 11): 10,000 concurrent
/// connections on one instance, held across one committed token lifecycle, verdict `CAPACITY RUN ·
/// passed` with no findings. The report in full is in
/// `.agent-os/handoffs/2026-09-22-test-agent-realtime-load-run.md`, and box 12 copies it into this
/// spec folder's dated record.
///
/// The five constants below are the configuration that number is a statement about, taken from
/// that run's own "settings in effect" line rather than from this file. None of the five had moved
/// between the rig being written and the run, so none of them changed when this line did — a fact
/// about this run, not an invariant.
///
/// **A later stamp replaces `date` and `commit` together with the five.** Either of criterion 10's
/// two ways out updates them: re-measure on the moved configuration, or re-word the published
/// statement to say it predates the move. Only one of the two re-measures, and the amendment is
/// what says which happened.
const PUBLISHED_CAPACITY_NUMBER: PinRecord = PinRecord::Published {
    date: "2026-09-22",
    commit: "845a1a3",
};

/// `database.max_connections` (`config/default.toml:47`) — the pool every handshake's account
/// read waits on, and the whole subject of §10's three predictions.
const RECORDED_POOL_MAX_CONNECTIONS: u64 = 10;

/// `database.acquire_timeout_secs` (`config/default.toml:52`) — how long that wait may be before
/// it becomes a 500, which is the difference between a slow ramp and a failed one.
const RECORDED_POOL_ACQUIRE_TIMEOUT_SECS: u64 = 5;

/// `realtime.heartbeat_interval_secs` (`config/default.toml:292`) — the ping cadence, a third of
/// the reap window, and what decides whether a healthy client is ever reaped (criterion 4).
const RECORDED_HEARTBEAT_INTERVAL_SECS: u64 = 30;

/// `realtime.max_connections_per_user` (`config/default.toml:305`) — the cap, which is both the
/// registry's shape and the number of accounts a population of N needs.
const RECORDED_MAX_CONNECTIONS_PER_USER: u64 = 8;

/// `auth.access_ttl_secs` (`config/default.toml:166`) — the lifetime the whole population crosses
/// together, and therefore how much of a recorded run is the reconnect wave.
const RECORDED_ACCESS_TTL_SECS: u64 = 900;

/// One of the five, as the pin has it and as the committed file now has it.
struct Drift {
    /// The dotted key, exactly as [`measured_defaults`] asks the `config` crate for it: the
    /// section and the name `config/default.toml` lays out, so a reader can find both halves.
    key: &'static str,
    /// What the published number is a statement about.
    recorded: u64,
    /// What `config/default.toml` commits today.
    committed: u64,
}

/// The five recorded constants against the five [`measured_defaults`] just read.
///
/// `u64` throughout: two of the five are `u32` on [`Measured`] because [`Settings`] types them
/// that way, and widening is lossless, so one type buys one comparison and one formatter instead
/// of two of each.
fn drift_from_the_record(committed: &Measured) -> Vec<Drift> {
    [
        (
            "database.max_connections",
            RECORDED_POOL_MAX_CONNECTIONS,
            u64::from(committed.pool_max_connections),
        ),
        (
            "database.acquire_timeout_secs",
            RECORDED_POOL_ACQUIRE_TIMEOUT_SECS,
            committed.pool_acquire_timeout_secs,
        ),
        (
            "realtime.heartbeat_interval_secs",
            RECORDED_HEARTBEAT_INTERVAL_SECS,
            committed.heartbeat_interval_secs,
        ),
        (
            "realtime.max_connections_per_user",
            RECORDED_MAX_CONNECTIONS_PER_USER,
            u64::from(committed.max_connections_per_user),
        ),
        (
            "auth.access_ttl_secs",
            RECORDED_ACCESS_TTL_SECS,
            committed.access_ttl_secs,
        ),
    ]
    .into_iter()
    .filter(|(_, recorded, committed)| recorded != committed)
    .map(|(key, recorded, committed)| Drift {
        key,
        recorded,
        committed,
    })
    .collect()
}

/// The failure text, or `None` when there is nothing to fail about.
///
/// Two different things produce `None`, and keeping them one function is deliberate: no number is
/// published, so nothing is pinned; or a number is published and the committed file still matches
/// the configuration it describes. Only the second is a passing pin. The first is a dormant one,
/// and the caller says so out loud rather than letting a green test imply the other.
fn pin_verdict(record: &PinRecord, drifts: &[Drift]) -> Option<String> {
    let PinRecord::Published { date, commit } = record else {
        return None;
    };
    if drifts.is_empty() {
        return None;
    }

    // Written for somebody who has never seen this test, is not looking for it, and has just
    // changed one line of configuration. Nothing here assumes they know what a load test is.
    let moved = if drifts.len() == 1 {
        "One of the five has moved since".to_string()
    } else {
        format!("{} of the five have moved since", drifts.len())
    };
    let mut message = format!(
        "config/default.toml is no longer the configuration the published capacity number was \
         measured on (spec {PIN_SPEC}, criterion 10).\n\
         \n\
         If you have not met this before: a number is published in this repository — how many \
         concurrent realtime connections one instance sustained — beside the roadmap tick, in \
         README.md under \"The limits, published rather than discovered\", and in full in the \
         dated record in {PIN_SPEC_FOLDER}technical-spec.md. That number is a statement about a \
         configuration and not about this code, and the five settings below are the \
         configuration it is a statement about. They were last read against the committed file \
         on {date}, at commit {commit}. {moved}, so the published number now describes a \
         configuration nobody runs. Nothing else in this repository re-reads a published \
         measurement, which is why a test about config/default.toml is the thing telling you.\n"
    );

    for drift in drifts {
        let Drift {
            key,
            recorded,
            committed,
        } = drift;
        message.push_str(&format!(
            "\n  {key}\n\
             \x20     the published number stands on  {recorded}\n\
             \x20     config/default.toml now commits {committed}\n\
             \n\
             \x20     Two ways out, and this test does not know which is right:\n\
             \n\
             \x20     1. Re-measure. Run the capacity run again with {key} = {committed} and \
             record it,\n\
             \x20        then stamp this pin — PUBLISHED_CAPACITY_NUMBER and the five \
             RECORDED_* constants\n\
             \x20        in tests/realtime_load.rs — with the new date, commit and values \
             ({PIN_SPEC_FOLDER}tasks.md,\n\
             \x20        box 11). Two lines, from §3 of that folder's technical-spec.md:\n\
             \n\
             \x20            ulimit -n 65536\n\
             \x20            LOAD_TEST_CONNECTIONS=10000 cargo test --release --test \
             realtime_load -- --nocapture\n\
             \n\
             \x20        This test never blocks that: it compares nothing at all when \
             LOAD_TEST_CONNECTIONS\n\
             \x20        is set, because re-running is one of the two ways out of it \
             (criterion 10).\n\
             \n\
             \x20     2. Or re-word. Keep the published number and correct README.md's \
             statement to say it\n\
             \x20        predates {key} moving from {recorded} to {committed} — then stamp this \
             pin with the\n\
             \x20        date and commit of that correction, and the same new values. A \
             measurement whose\n\
             \x20        configuration is named is still useful; one that silently describes a \
             configuration\n\
             \x20        nobody runs is not.\n"
        ));
    }

    Some(message)
}

/// What the pin prints while no capacity run has been recorded.
///
/// It is printed and not asserted, and the distinction is the point: there is no published number
/// to protect yet, so a drift here is information for box 11 rather than a failure. It still says
/// the five out loud, because a configuration that moved before the first run is exactly what box
/// 11 must not record the old values for.
fn pin_dormant_note(committed: &Measured, drifts: &[Drift]) -> String {
    let mut note = format!(
        "the pin in tests/realtime_load.rs is dormant: no capacity run has been recorded \
         (spec {PIN_SPEC}, {PIN_SPEC_FOLDER}tasks.md box 11). The five RECORDED_* constants are \
         what the rig was written against, not a measurement, and nothing is pinned to them — \
         criterion 10 protects a published capacity number, and there is no published capacity \
         number yet.\n"
    );

    if drifts.is_empty() {
        note.push_str("config/default.toml still commits every one of them.\n");
    } else {
        note.push_str(
            "These moved after the rig was written, which is not a failure and is worth knowing \
             before a run is recorded:\n",
        );
        for drift in drifts {
            let Drift {
                key,
                recorded,
                committed,
            } = drift;
            note.push_str(&format!(
                "  {key} — the rig was written against {recorded}, config/default.toml now \
                 commits {committed}\n"
            ));
        }
    }

    note.push_str(&format!(
        "Box 11 records what the run it recorded actually ran under. As of this file, that is:\n\
         {}",
        pin_stamp(committed)
    ));

    note
}

/// What the pin prints instead of comparing, when a capacity run asked for it.
///
/// §3's capacity command is `cargo test --release --test realtime_load -- --nocapture` — the whole
/// binary, with no filter — so this test runs beside the run itself, and a pin that failed there
/// would fail the capacity run that was about to clear it. Criterion 10 forbids exactly that:
/// "A capacity run itself is never blocked by it: running again on the new configuration is one
/// of the two ways to clear it." So the opt-out lives here rather than in whoever types the
/// command, and it pays for itself by printing the block box 11 has to paste.
fn pin_capacity_note(committed: &Measured) -> String {
    format!(
        "the pin compares nothing: {ENV_CONNECTIONS} is set, and a capacity run is one of the two \
         ways out of a drift, so it is never blocked by one (spec {PIN_SPEC}, criterion 10).\n\
         If this run is recorded ({PIN_SPEC_FOLDER}tasks.md box 11 — and it is not a record at \
         all if its verdict line says \"not a capacity run\"), stamp the pin in \
         tests/realtime_load.rs with the date, the commit the report printed, and the five \
         settings it ran under, which as this run read them are:\n\
         {}",
        pin_stamp(committed)
    )
}

/// The five, and the line above them, in the shape box 11 pastes.
///
/// Generated from what [`measured_defaults`] just read rather than written out by hand, so that
/// the values offered to box 11 are the ones the run it is recording actually used — the same
/// by-construction-not-by-copy rule the rig itself is built on (§14).
fn pin_stamp(committed: &Measured) -> String {
    format!(
        "\n    const PUBLISHED_CAPACITY_NUMBER: PinRecord =\n\
         \x20       PinRecord::Published {{ date: \"YYYY-MM-DD\", commit: \"<the report's \
         commit>\" }};\n\
         \x20   const RECORDED_POOL_MAX_CONNECTIONS: u64 = {};\n\
         \x20   const RECORDED_POOL_ACQUIRE_TIMEOUT_SECS: u64 = {};\n\
         \x20   const RECORDED_HEARTBEAT_INTERVAL_SECS: u64 = {};\n\
         \x20   const RECORDED_MAX_CONNECTIONS_PER_USER: u64 = {};\n\
         \x20   const RECORDED_ACCESS_TTL_SECS: u64 = {};\n",
        committed.pool_max_connections,
        committed.pool_acquire_timeout_secs,
        committed.heartbeat_interval_secs,
        committed.max_connections_per_user,
        committed.access_ttl_secs,
    )
}

/// Fails the ordinary suite, naming this spec, when the configuration the published capacity
/// number describes is no longer the one `config/default.toml` commits (criterion 10).
///
/// No database, no server, no runtime and no fixture: it reads the same committed file the run
/// reads, through the same [`measured_defaults`] seam, and compares five numbers. It is the whole
/// of D62 applied to a number CI cannot re-measure — the capacity run takes twenty-three minutes
/// on a machine CI does not have, so nothing else will ever notice that the number has stopped
/// describing anything.
///
/// **It does not compare during a capacity run**, and that is not a convenience: re-running is
/// one of criterion 10's two ways out, and an instrument that blocked its own repair would be
/// worse than none.
///
/// **It does not fail while the pin is dormant.** No run has been recorded, so the five constants
/// are an assumption rather than a measurement; the comparison is printed and nothing is asserted
/// on it. A dormant pin that failed would be this test asserting that nobody may edit
/// `config/default.toml` — which is a different, and much worse, rule than the one criterion 10
/// asks for.
#[test]
fn the_committed_defaults_still_match_the_last_recorded_capacity_run() {
    // arrange
    let committed = measured_defaults();

    if std::env::var_os(ENV_CONNECTIONS).is_some() {
        println!("{}", pin_capacity_note(&committed));
        return;
    }

    // act
    let drifts = drift_from_the_record(&committed);

    // assert
    if let Some(failure) = pin_verdict(&PUBLISHED_CAPACITY_NUMBER, &drifts) {
        panic!("{failure}");
    }

    if matches!(PUBLISHED_CAPACITY_NUMBER, PinRecord::NotYetRecorded) {
        println!("{}", pin_dormant_note(&committed, &drifts));
    }
}

/// Pins what the drift message says, on a record and a moved key the committed tree cannot
/// produce.
///
/// The message is the entire value of criterion 10 — the pin's job is to make somebody *read* a
/// published limit at the moment it stops holding — and until box 11 stamps a record, no tier of
/// this repository executes a single line of it. Written and never executed is the state box 16
/// asks to be named; this is what keeps it off that list.
///
/// The three mistakes it is here to catch are a message that names one of the two values and not
/// the other (the reader cannot tell which way the setting moved), a message that offers only the
/// re-measure way out (the honest answer for a change nobody wants to spend twenty-three minutes
/// on is the re-wording), and a pin that has quietly started biting while it is dormant — which
/// would make every edit to `config/default.toml` fail a test about a number nobody has published.
#[test]
fn the_pin_bites_only_on_a_published_number_and_names_both_values_and_both_ways_out() {
    // arrange
    let published = PinRecord::Published {
        date: "2026-09-24",
        commit: "1a2b3c4",
    };
    let moved = vec![Drift {
        key: "realtime.heartbeat_interval_secs",
        recorded: 30,
        committed: 45,
    }];

    // act
    let failure =
        pin_verdict(&published, &moved).expect("a published number and a moved key is a failure");

    // assert — the spec, so the failure leads somewhere; the key, so it says which setting.
    assert!(
        failure.contains(PIN_SPEC),
        "a failure about config/default.toml that does not name the spec is a puzzle: {failure}"
    );
    assert!(
        failure.contains("realtime.heartbeat_interval_secs"),
        "the message does not name the key that moved: {failure}"
    );

    // Both values, and the record they were last read against.
    assert!(
        failure.contains("stands on  30"),
        "the message does not say what the published number stands on: {failure}"
    );
    assert!(
        failure.contains("commits 45"),
        "the message does not say what the file commits now: {failure}"
    );
    assert!(
        failure.contains("2026-09-24") && failure.contains("1a2b3c4"),
        "the message does not date the statement it is defending: {failure}"
    );

    // Both ways out, and the promise that the first of them is never blocked by this test.
    assert!(
        failure.contains("LOAD_TEST_CONNECTIONS=10000 cargo test --release"),
        "the message does not say how to re-measure: {failure}"
    );
    assert!(
        failure.contains("README.md") && failure.contains("predates"),
        "the message offers only the twenty-three-minute way out: {failure}"
    );
    assert!(
        failure.contains("compares nothing at all when LOAD_TEST_CONNECTIONS"),
        "the message does not say that a capacity run is never blocked by this pin: {failure}"
    );

    // The two ways to have nothing to say. A dormant pin never fails, whatever the file commits.
    assert!(
        pin_verdict(&PinRecord::NotYetRecorded, &moved).is_none(),
        "the pin bites with no capacity number published, so every edit to config/default.toml \
         now fails a test about a number that does not exist"
    );
    assert!(
        pin_verdict(&published, &[]).is_none(),
        "the pin fails on a configuration that has not moved"
    );
}
