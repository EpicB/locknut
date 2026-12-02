use std::error::Error;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;

use super::*;

/// A password that appears nowhere else, so a leak assertion cannot pass by luck.
/// Same sentinel discipline as `persistence/context/pool.rs`'s `SECRET_PASSWORD`.
const SECRET_PASSWORD: &str = "hunter2";

/// A second, distinct credential sentinel, used by the two log-only extractors' tables below
/// — `host_of`'s and `namespace_of`'s — so a leak in either cannot be masked by the connect
/// sentinel happening to appear elsewhere. Both extractors exist to keep a subject out of a
/// log line, and this is the string whose absence proves it.
const CREDENTIAL: &str = "letmein";

/// Mirrors `persistence/context/pool.rs::settings_with_url`: a `RedisSettings` around a chosen URL and
/// a short connect timeout, so a boot attempt in a test does not wait on the ceiling.
fn redis_settings(url: &str, connect_timeout_secs: u64) -> RedisSettings {
    RedisSettings {
        url: url.to_owned(),
        connect_timeout_secs,
    }
}

/// Everything an operator would see from an `AppError`: its `Display`, its `Debug`, and
/// every error beneath it. `main` prints this chain through `anyhow` and `IntoResponse`
/// logs it, so a leak anywhere in it is a leak. Copied from `persistence/context/pool.rs` deliberately —
/// the two modules make the same sanitisation promise and check it the same way.
fn everything_rendered(error: &AppError) -> String {
    let mut rendered = format!("{error}\n{error:?}");
    let mut source = error.source();

    while let Some(current) = source {
        rendered.push_str(&format!("\n{current}\n{current:?}"));
        source = current.source();
    }

    rendered
}

#[tokio::test]
async fn connect_tolerates_an_unreachable_server_and_ping_surfaces_the_failure() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    let result = handle.ping().await;

    assert!(
        result.is_err(),
        "ping against a dead port must surface the failure, got: {result:?}"
    );
}

#[tokio::test]
async fn incr_in_window_surfaces_an_unreachable_cache_as_an_error() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    let result = handle
        .incr_in_window("rl:test:unreachable", Duration::from_secs(60))
        .await;

    assert!(
        result.is_err(),
        "an unreachable cache must be an error, never a count the caller would admit: \
         {result:?}"
    );
}

#[tokio::test]
async fn the_guarded_increment_surfaces_an_unreachable_cache_as_an_error() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    let result = handle
        .incr_in_window_unless_penalised(
            "rlp:test:unreachable",
            "rl:test:unreachable",
            Duration::from_secs(60),
        )
        .await;

    assert!(
        result.is_err(),
        "an unreachable cache must be an error, never a pair the caller would admit on: \
         {result:?}"
    );
}

/// Keys and numbers for a dead-port call. The values are never reached — every case below
/// fails at the connection — so they are shaped like real ones rather than tuned.
fn unreachable_keys() -> BackoffKeys<'static> {
    BackoffKeys {
        failures: "rlf:test:unreachable",
        step: "rlg:test:unreachable",
        penalty: "rlp:test:unreachable",
    }
}

fn unreachable_policy() -> BackoffPolicy {
    BackoffPolicy {
        failure_window: Duration::from_secs(900),
        failure_threshold: 10,
        generation_ttl: Duration::from_secs(86_400),
        base: Duration::from_secs(300),
        ceiling: Duration::from_secs(3_600),
    }
}

#[tokio::test]
async fn the_failure_report_surfaces_an_unreachable_cache_as_an_error() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    let result = handle
        .record_failure(unreachable_keys(), unreachable_policy())
        .await;

    assert!(
        result.is_err(),
        "an unreachable cache must be an error, never `Ok(0)` — which reads as 'recorded, \
         nothing escalated' and is indistinguishable from the mechanism working: {result:?}"
    );
}

#[tokio::test]
async fn the_clear_surfaces_an_unreachable_cache_as_an_error() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    let result = handle.clear_backoff(unreachable_keys()).await;

    assert!(
        result.is_err(),
        "an unreachable cache must be an error, never `Ok(())` — which reads as 'the \
         subject's penalty is gone' about a penalty that is still in force: {result:?}"
    );
}

/// The cache target when `TEST_REDIS_URL` names none: the `docker-compose.yml` value, exactly
/// as `tests/common/mod.rs` defaults to it. Duplicated rather than shared because
/// `tests/common/` belongs to the integration binaries and is not reachable from a unit test
/// in `src/`.
const DEFAULT_TEST_REDIS_URL: &str = "redis://localhost:6379";

/// Distinguishes concurrently-running tests within this binary; combined with the clock below
/// it makes every key unique per run, which matters because the cache outlives the process and
/// a leftover value would make a "miss" assertion pass or fail for the wrong reason.
static NONCE: AtomicU64 = AtomicU64::new(0);

/// A key nothing else will use, under a `test:` segment of the i18n key space so a stray
/// leftover is obvious to whoever finds it. Every one is written with a TTL, so nothing this
/// module stores outlives the minute after the run.
fn unique_key(kind: &str) -> String {
    let within_run = NONCE.fetch_add(1, Ordering::Relaxed);
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());

    format!("i18n:v1:test:{kind}-{since_epoch}-{within_run}")
}

/// The test cache URL: `TEST_REDIS_URL` from the process environment, else the same name read
/// out of `.env`, else the compose default.
fn test_redis_url() -> String {
    if let Ok(url) = std::env::var("TEST_REDIS_URL")
        && !url.is_empty()
    {
        return url;
    }

    let dotenv = concat!(env!("CARGO_MANIFEST_DIR"), "/.env");

    dotenvy::from_path_iter(dotenv)
        .into_iter()
        .flatten()
        .flatten()
        .find(|(name, value)| name == "TEST_REDIS_URL" && !value.is_empty())
        .map_or_else(|| DEFAULT_TEST_REDIS_URL.to_owned(), |(_name, url)| url)
}

/// A handle onto the running test cache, proven to answer.
async fn live_cache() -> RedisHandle {
    let url = test_redis_url();

    let handle = RedisHandle::connect(&redis_settings(&url, 5))
        .await
        .expect("build the test cache handle");

    handle.ping().await.unwrap_or_else(|error| {
        panic!(
            "could not reach the test cache: {error}\n\
             Is Redis running? Start it with `docker compose up -d`, or point \
             TEST_REDIS_URL at a reachable cache (see .env.example)."
        )
    });

    handle
}

#[tokio::test]
async fn the_read_through_round_trips_a_value_with_an_expiry() {
    let handle = live_cache().await;
    let key = unique_key("round-trip");

    handle
        .cached_put(&key, "{\"GENERAL_SAVE\":\"Save\"}", Duration::from_secs(60))
        .await;

    assert_eq!(
        handle.cached_get(&key).await.as_deref(),
        Some("{\"GENERAL_SAVE\":\"Save\"}"),
        "a value that was just put must read back byte-for-byte"
    );

    let manager = handle
        .connection()
        .await
        .expect("the live cache answers, so the manager builds");
    let ttl_secs = redis::cmd("TTL")
        .arg(&key)
        .query_async::<i64>(&mut manager.clone())
        .await
        .expect("TTL against a live cache");

    assert!(
        ttl_secs > 0 && ttl_secs <= 60,
        "the put must set the TTL it was handed; got {ttl_secs}"
    );
}

#[tokio::test]
async fn a_key_that_was_never_written_is_a_miss() {
    let handle = live_cache().await;

    let missing = handle.cached_get(&unique_key("never-written")).await;

    assert!(
        missing.is_none(),
        "an absent key must read as a miss, got: {missing:?}"
    );
}

#[tokio::test]
async fn a_wrong_type_reply_is_a_miss_and_not_a_failure() {
    let handle = live_cache().await;
    let key = unique_key("wrong-type");

    let manager = handle
        .connection()
        .await
        .expect("the live cache answers, so the manager builds");
    redis::cmd("RPUSH")
        .arg(&key)
        .arg("not-a-string")
        .query_async::<()>(&mut manager.clone())
        .await
        .expect("RPUSH against a live cache");
    redis::cmd("EXPIRE")
        .arg(&key)
        .arg(60)
        .query_async::<()>(&mut manager.clone())
        .await
        .expect("EXPIRE against a live cache");

    let read = handle.cached_get(&key).await;

    assert!(
        read.is_none(),
        "a WRONGTYPE reply must be indistinguishable from a miss, got: {read:?}"
    );
}

#[tokio::test]
async fn a_sub_second_ttl_is_floored_rather_than_storing_nothing() {
    let handle = live_cache().await;
    let key = unique_key("sub-second-ttl");

    handle
        .cached_put(&key, "floored", Duration::from_millis(500))
        .await;

    assert_eq!(
        handle.cached_get(&key).await.as_deref(),
        Some("floored"),
        "a sub-second TTL must be floored to one second, not truncated to a rejected zero"
    );
}

#[tokio::test]
async fn the_read_through_get_treats_an_unreachable_cache_as_a_miss() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    let read = handle.cached_get("i18n:v1:test:unreachable").await;

    assert!(
        read.is_none(),
        "an unreachable cache must read as a miss, not surface a failure: {read:?}"
    );
}

#[tokio::test]
async fn the_read_through_put_swallows_an_unreachable_cache() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    handle
        .cached_put("i18n:v1:test:unreachable", "body", Duration::from_secs(60))
        .await;

    let read = handle.cached_get("i18n:v1:test:unreachable").await;

    assert!(
        read.is_none(),
        "a put that could not land must leave the next read a miss: {read:?}"
    );
}

#[tokio::test]
async fn a_forgotten_key_is_a_miss_on_the_next_read() {
    let handle = live_cache().await;
    let key = unique_key("forget");

    handle
        .cached_put(&key, "{\"GENERAL_SAVE\":\"Save\"}", Duration::from_secs(60))
        .await;
    assert_eq!(
        handle.cached_get(&key).await.as_deref(),
        Some("{\"GENERAL_SAVE\":\"Save\"}"),
        "the value must be cached before the forget, or the assertion below is vacuous"
    );

    handle.cached_forget(&key).await;

    assert!(
        handle.cached_get(&key).await.is_none(),
        "a forgotten key must read as a miss well inside its TTL"
    );
}

#[tokio::test]
async fn forgetting_a_key_that_was_never_written_is_not_a_failure() {
    let handle = live_cache().await;
    let key = unique_key("forget-absent");

    handle.cached_forget(&key).await;

    assert!(
        handle.cached_get(&key).await.is_none(),
        "forgetting an absent key must leave it absent, not resurrect anything"
    );
}

#[tokio::test]
async fn forgetting_one_key_leaves_its_neighbour_alone() {
    let handle = live_cache().await;
    let forgotten = unique_key("neighbour-forgotten");
    let kept = unique_key("neighbour-kept");

    handle
        .cached_put(&forgotten, "gone", Duration::from_secs(60))
        .await;
    handle
        .cached_put(&kept, "still here", Duration::from_secs(60))
        .await;

    handle.cached_forget(&forgotten).await;

    assert!(handle.cached_get(&forgotten).await.is_none());
    assert_eq!(
        handle.cached_get(&kept).await.as_deref(),
        Some("still here"),
        "a single-key forget must not take a sibling with it"
    );
}

#[tokio::test]
async fn the_forget_swallows_an_unreachable_cache() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    handle.cached_forget("i18n:v1:test:unreachable").await;
}

#[tokio::test]
async fn a_published_payload_reaches_a_subscriber_on_the_same_channel() {
    let handle = live_cache().await;
    let channel = unique_key("fanout");

    let (_sink, mut stream) = handle
        .subscribe(&channel)
        .await
        .expect("subscribing to a live cache must succeed");

    handle.publish(&channel, r#"{"userId":7}"#).await;

    let received = timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("the published message must arrive well inside five seconds")
        .expect("the stream must yield the message rather than ending");

    assert_eq!(
        received.get_payload::<String>().as_deref().ok(),
        Some(r#"{"userId":7}"#),
        "the payload must survive the round trip byte for byte"
    );
}

#[tokio::test]
async fn a_publish_on_another_channel_reaches_nobody_here() {
    let handle = live_cache().await;
    let mine = unique_key("fanout-mine");
    let theirs = unique_key("fanout-theirs");

    let (_sink, mut stream) = handle
        .subscribe(&mine)
        .await
        .expect("subscribing to a live cache must succeed");

    handle.publish(&theirs, "not for me").await;

    let received = timeout(Duration::from_millis(250), stream.next()).await;

    assert!(
        received.is_err(),
        "a message published on another channel must not arrive: {:?}",
        received.map(|message| message.is_some())
    );
}

#[tokio::test]
async fn a_subscribed_connection_answers_a_ping_and_its_pong_is_not_a_message() {
    let handle = live_cache().await;
    let channel = unique_key("fanout-ping");

    let (mut sink, mut stream) = handle
        .subscribe(&channel)
        .await
        .expect("subscribing to a live cache must succeed");

    sink.ping::<redis::Value>()
        .await
        .expect("a subscribed connection must answer a ping");

    handle.publish(&channel, r#"{"userId":7}"#).await;

    let received = timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("the published message must arrive well inside five seconds")
        .expect("the stream must yield the message rather than ending");

    assert_eq!(
        received.get_payload::<String>().as_deref().ok(),
        Some(r#"{"userId":7}"#),
        "the first stream item after a ping must be the published message, not the pong"
    );
}

#[tokio::test]
async fn the_publish_swallows_an_unreachable_cache() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    handle.publish("ws:v1:push", r#"{"userId":7}"#).await;
}

#[tokio::test]
async fn subscribing_to_an_unreachable_cache_is_an_error_the_caller_can_retry() {
    let settings = redis_settings("redis://127.0.0.1:1/", 1);

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("connect must hand back a handle even when the server is unreachable");

    let result = handle.subscribe("ws:v1:push").await;

    assert!(
        result.is_err(),
        "an unreachable cache must surface as an error the subscriber can retry, not as a \
         stream that silently yields nothing"
    );
}

#[test]
fn the_subscribe_timeout_names_its_setting_and_carries_no_secret() {
    let rendered = format!("{}", subscribe_timed_out());

    assert!(
        rendered.contains("APP__REDIS__CONNECT_TIMEOUT_SECS"),
        "the timeout error must name the setting an operator should check: {rendered}"
    );
    assert!(
        !rendered.contains("redis://") && !rendered.contains(SECRET_PASSWORD),
        "the timeout error must not carry a URL or a credential: {rendered}"
    );
}

#[test]
fn namespace_of_drops_the_final_segment_and_never_a_subject() {
    let with_subject = format!("i18n:{CREDENTIAL}@example.com:res:en");

    let cases: [(&str, &str); 6] = [
        ("i18n:v1:res:en", "i18n:v1:res:"),
        ("i18n:v1:langs", "i18n:v1:"),
        ("rlf:acct:person@example.com", "rlf:acct:"),
        (&with_subject, "[unloggable]"),
        ("langs", "[unloggable]"),
        ("i18n:%0aINJECTED:res:en", "[unloggable]"),
    ];

    for (key, expected) in cases {
        let namespace = namespace_of(key);

        assert_eq!(
            namespace, expected,
            "namespace_of({key:?}) logged the wrong thing"
        );
        assert!(
            !namespace.contains(CREDENTIAL),
            "a subject reached namespace_of's output for {key:?}: {namespace}"
        );
    }
}

#[test]
fn namespace_of_never_returns_the_final_segment_of_any_key() {
    let keys = [
        "i18n:v1:res:en",
        "i18n:v1:res:pt-br",
        "i18n:v1:langs",
        "rl:acct:person@example.com",
    ];

    for key in keys {
        let namespace = namespace_of(key);
        let Some((_prefix, final_segment)) = key.rsplit_once(':') else {
            continue;
        };

        assert!(
            !namespace.contains(final_segment),
            "the final segment of {key:?} reached the log field: {namespace}"
        );
    }
}

#[tokio::test]
async fn connect_rejects_an_unparseable_url_without_repeating_it() {
    let url = format!("redis://user:{SECRET_PASSWORD}@localhost:notaport");
    let settings = redis_settings(&url, 1);

    let error = match RedisHandle::connect(&settings).await {
        Ok(_) => panic!("an invalid port must make the redis client reject the URL"),
        Err(error) => error,
    };

    let rendered = everything_rendered(&error);
    assert!(
        !rendered.contains(SECRET_PASSWORD) && !rendered.contains(&url),
        "the URL or its password reached the returned error: {rendered}"
    );
    assert!(
        rendered.contains("APP__REDIS__URL"),
        "the sanitized error must still direct an operator to the setting: {rendered}"
    );
}

#[test]
fn host_of_extracts_the_host_and_never_a_credential() {
    let with_credentials = format!("redis://user:{CREDENTIAL}@host:6379");

    let cases: [(&str, &str); 4] = [
        ("redis://host:6379", "host"),
        (&with_credentials, "host"),
        ("redis://[::1]:6379", "::1"),
        ("this is not a url", "unknown"),
    ];

    for (url, expected) in cases {
        let host = host_of(url);

        assert_eq!(host, expected, "host_of({url:?}) extracted the wrong host");
        assert!(
            !host.contains(CREDENTIAL),
            "a credential fragment reached host_of's output for {url:?}: {host}"
        );
    }
}

#[test]
fn url_rejected_names_the_setting_and_carries_no_secret() {
    let rendered = everything_rendered(&url_rejected());

    assert!(
        rendered.contains("APP__REDIS__URL"),
        "url_rejected must name the setting an operator should check: {rendered}"
    );
    assert!(
        !rendered.contains("redis://") && !rendered.contains(SECRET_PASSWORD),
        "url_rejected must not carry a URL or a credential: {rendered}"
    );
}
