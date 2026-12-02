# `src/utilities/logging/telemetry.rs`

**Export runs only when `observability.otlp_endpoint` is set.** Empty installs the subscriber
this module has always installed, the global filter and one formatting layer, and returns
before any export code runs. Set, it adds one layer that turns each closed span into an
OpenTelemetry span and sends it as OTLP/HTTP protobuf to `<endpoint>/v1/traces`
(observability-stack technical-spec §3).

**That layer has its own filter, and it is an allowlist**: INFO and above from `rust_backend`
and `tower_http`, which admits the `request` span and the access line. A denylist would fail
open for every dependency added later. With the allowlist, the export path's own crates
(`hyper`, `reqwest`, `rustls`, `opentelemetry*`), ORM statements with their parameter values
and transport detail never reach the export, at any global level. The global filter still
applies first, so the export never carries more than stdout.

**Nothing is spawned on this process's runtime.** The SDK's batch processor exports from an
OS thread of its own, through `reqwest`'s blocking client, which keeps one more thread with a
private single-threaded runtime. Both threads end when the batch thread does.
[`Telemetry::shutdown`] flushes and stops them, bounded at **5 s** (`SHUTDOWN_TIMEOUT`,
§4.3). A collector that is down costs dropped spans and the SDK's own error line on stdout,
never a request.

## `pub struct Telemetry`

[`Telemetry::shutdown`] is the one place it stops. Dropping this value does not flush: the
tracer inside the installed subscriber holds its own clone of the provider, and the
subscriber lives until the process exits.

## `pub enum TelemetryError`

`Build` and `Flush` carry their cause in the message rather than as `source()`, because a
flush failure is written as one WARN line (§4.2), which prints the message only.

## `pub async fn init(`

`RUST_LOG` wins when set, so an operator can raise the level on a running deploy
without a config change. Otherwise the configured level applies.

`async` only because of `spawn_blocking` (rule 11). Building the exporter spawns and joins a
thread for its blocking client, and the batch processor spawns its own. If the blocking task
itself cannot be joined, the join error is converted with `std::io::Error::from` before it is
boxed, so `Build` carries one of tokio's two fixed texts, `task panicked` or
`task was cancelled`, and never the join error's own text, which quotes a panic's message
(D107; spec 2026-11-22-resource-bounds, technical-spec §9).

> `match settings.log_format {`

Two arms rather than a boxed layer: the formatters have different types, and
this is decided once at startup.

> `let traces = reqwest::Url::parse(&endpoint)`

The exporter takes a programmatic endpoint as the full signal URL, used as given and
ahead of both `OTEL_EXPORTER_OTLP_*ENDPOINT` variables, so the path is added here. It
is joined onto the parsed URL, because appending to the string would double a
trailing `/` and keep the whitespace `Url::parse` trims. Validation has already
parsed this value; a failure here is still a build failure, fatal before bind.

> `let resource = Resource::builder_empty()`

From code alone. `builder_empty` runs no detectors, so `OTEL_SERVICE_NAME` and
`OTEL_RESOURCE_ATTRIBUTES` cannot rename the service under the dashboard (§3.5).

> `.with_sampler(Sampler::AlwaysOn)`

Set in code, so `OTEL_TRACES_SAMPLER` cannot sample requests away.

> `let tracer = provider.tracer(env!("CARGO_PKG_NAME"));`

Named, because the SDK writes an INFO line for an unnamed tracer. The provider is not
made the process-global one (§3.5): the bridge holds this tracer, and nothing asks the
global.

> `let allow = Targets::new()`

The bridge's own filter (§3.1). The request span is at `rust_backend::web::startup` and the access
line at `tower_http::trace::on_response`, both INFO.

> `let installed = match settings.log_format {`

The same two arms as the off path, each with the bridge added on top. The formatting
layer is unchanged, so every line the service writes is the line it writes with export
off.

> `let _ = telemetry.shutdown().await;`

The batch thread is already running, and the rejected subscriber took its tracer
with it, so dropping `telemetry` here would stop the provider on this runtime thread.
Stop it the way every other path does.

## `impl Telemetry`

### `pub async fn shutdown(&mut self) -> Result<(), TelemetryError>`

The SDK's shutdown hands the batch thread its last export and joins it, so it runs under
`spawn_blocking` (rule 11). It returns within `SHUTDOWN_TIMEOUT`, with an error if the
thread had not finished by then. If the blocking task itself cannot be joined, `Flush` carries
`task panicked` or `task was cancelled` and nothing of a panic's message, by the same conversion
as in `init` (D107), and of the two joins this is the one whose error is logged, in a flush
failure's WARN line.
