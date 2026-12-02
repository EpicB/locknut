//! Tracing subscriber setup, and trace export when it is configured. Called once, before the
//! listener binds.

use std::time::Duration;

use opentelemetry::KeyValue;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{Protocol, SpanExporter, WithExportConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::{
    BatchConfigBuilder, BatchSpanProcessor, Sampler, SdkTracerProvider,
};
use tracing::Level;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::util::TryInitError;
use tracing_subscriber::{EnvFilter, Layer};

use crate::core::settings::config::{Environment, LogFormat, ObservabilitySettings};

/// One export request's timeout. Set in code, so `OTEL_EXPORTER_OTLP_TIMEOUT` and
/// `OTEL_EXPORTER_OTLP_TRACES_TIMEOUT` cannot move it.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(2);

/// How often the batch thread exports. Set in code, so `OTEL_BSP_SCHEDULE_DELAY` cannot move it.
const SCHEDULE_DELAY: Duration = Duration::from_secs(5);

/// Spans held for export. Past it the SDK drops spans and says so. Set in code, so
/// `OTEL_BSP_MAX_QUEUE_SIZE` cannot move it.
const MAX_QUEUE: usize = 2048;

/// Spans per export request. Set in code, so `OTEL_BSP_MAX_EXPORT_BATCH_SIZE` cannot move it.
const MAX_BATCH: usize = 512;

/// The flush's bound: the SDK's shutdown waits this long for the batch thread, then returns an
/// error without joining it. No variable reads it; it is set in code, rather than left to the
/// SDK's `shutdown()`, so that §4.3's number is written here.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Events one span keeps. Past it the SDK drops them. Set in code, so
/// `OTEL_SPAN_EVENT_COUNT_LIMIT` cannot move what a long-lived span holds (§4.4).
const MAX_EVENTS_PER_SPAN: u32 = 128;

/// The tracer provider while export is on.
#[derive(Debug)]
pub struct Telemetry {
    /// `Some` while export is on and `shutdown` has not run. `None` when export is off.
    provider: Option<SdkTracerProvider>,
}

/// Why telemetry could not start, or could not flush.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// A global subscriber was already installed.
    #[error(transparent)]
    Install(#[from] TryInitError),

    /// The exporter could not be built from the validated endpoint, or the blocking task
    /// building it died. Fatal before bind (§3.6).
    #[error("building the OTLP trace exporter: {0}")]
    Build(Box<dyn std::error::Error + Send + Sync>),

    /// The final export failed or did not finish within `SHUTDOWN_TIMEOUT`. The spans still
    /// queued are lost. Degraded, never fatal.
    #[error("flushing the OTLP trace exporter: {0}")]
    Flush(Box<dyn std::error::Error + Send + Sync>),
}

/// Install the global subscriber and, when an endpoint is configured, start export.
pub async fn init(
    settings: &ObservabilitySettings,
    environment: Environment,
) -> Result<Telemetry, TelemetryError> {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&settings.log_level));

    let registry = tracing_subscriber::registry().with(filter);

    if settings.otlp_endpoint.is_empty() {
        match settings.log_format {
            LogFormat::Json => registry
                .with(tracing_subscriber::fmt::layer().json().flatten_event(true))
                .try_init(),
            LogFormat::Pretty => registry
                .with(tracing_subscriber::fmt::layer().pretty())
                .try_init(),
        }?;
        return Ok(Telemetry { provider: None });
    }

    let endpoint = settings.otlp_endpoint.clone();
    let provider = tokio::task::spawn_blocking(move || {
        let traces = reqwest::Url::parse(&endpoint)
            .and_then(|base| base.join("v1/traces"))
            .map_err(|err| TelemetryError::Build(err.into()))?;
        let exporter = SpanExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_endpoint(traces.as_str())
            .with_timeout(EXPORT_TIMEOUT)
            .build()
            .map_err(|err| TelemetryError::Build(err.into()))?;
        let batch = BatchSpanProcessor::builder(exporter)
            .with_batch_config(
                BatchConfigBuilder::default()
                    .with_scheduled_delay(SCHEDULE_DELAY)
                    .with_max_queue_size(MAX_QUEUE)
                    .with_max_export_batch_size(MAX_BATCH)
                    .build(),
            )
            .build();
        let resource = Resource::builder_empty()
            .with_attributes([
                KeyValue::new("service.name", env!("CARGO_PKG_NAME")),
                KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
                KeyValue::new("deployment.environment.name", environment.to_string()),
            ])
            .build();
        Ok::<_, TelemetryError>(
            SdkTracerProvider::builder()
                .with_span_processor(batch)
                .with_sampler(Sampler::AlwaysOn)
                .with_max_events_per_span(MAX_EVENTS_PER_SPAN)
                .with_resource(resource)
                .build(),
        )
    })
    .await
    .map_err(|err| TelemetryError::Build(std::io::Error::from(err).into()))??;

    let tracer = provider.tracer(env!("CARGO_PKG_NAME"));
    let allow = Targets::new()
        .with_target("rust_backend", Level::INFO)
        .with_target("tower_http", Level::INFO);

    let installed = match settings.log_format {
        LogFormat::Json => registry
            .with(tracing_subscriber::fmt::layer().json().flatten_event(true))
            .with(
                tracing_opentelemetry::layer()
                    .with_tracer(tracer)
                    .with_filter(allow),
            )
            .try_init(),
        LogFormat::Pretty => registry
            .with(tracing_subscriber::fmt::layer().pretty())
            .with(
                tracing_opentelemetry::layer()
                    .with_tracer(tracer)
                    .with_filter(allow),
            )
            .try_init(),
    };

    let mut telemetry = Telemetry {
        provider: Some(provider),
    };
    if let Err(err) = installed {
        let _ = telemetry.shutdown().await;
        return Err(err.into());
    }
    Ok(telemetry)
}

impl Telemetry {
    /// Flushes and stops export. A second call does nothing.
    pub async fn shutdown(&mut self) -> Result<(), TelemetryError> {
        let Some(provider) = self.provider.take() else {
            return Ok(());
        };
        tokio::task::spawn_blocking(move || provider.shutdown_with_timeout(SHUTDOWN_TIMEOUT))
            .await
            .map_err(|err| TelemetryError::Flush(std::io::Error::from(err).into()))?
            .map_err(|err| TelemetryError::Flush(err.into()))
    }
}
