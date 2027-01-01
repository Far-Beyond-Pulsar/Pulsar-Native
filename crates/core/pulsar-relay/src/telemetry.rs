use anyhow::Result;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry::{global, KeyValue};
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::{
    trace::{SdkTracer, SdkTracerProvider},
    Resource,
};
use parking_lot::Mutex; // cannot poison: a panic while holding the slot never wedges shutdown
use std::sync::OnceLock;
use tracing::Subscriber;
use tracing_subscriber::{filter::filter_fn, registry::LookupSpan, Layer};

use crate::config::Config;

static TRACER_PROVIDER: OnceLock<Mutex<Option<SdkTracerProvider>>> = OnceLock::new();

fn tracer_provider_slot() -> &'static Mutex<Option<SdkTracerProvider>> {
    TRACER_PROVIDER.get_or_init(|| Mutex::new(None))
}

/// The layer that hands the relay's spans to `tracer`. Only spans: the log
/// lines inside them name peers' addresses, which must not leave the server.
pub fn layer<S>(tracer: SdkTracer) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    tracing_opentelemetry::layer()
        .with_tracer(tracer)
        .with_location(false)
        .with_threads(false)
        .with_filter(filter_fn(|metadata| {
            metadata.is_span() && metadata.target().starts_with("pulsar_relay")
        }))
}

/// Initialize the OTLP exporter. Returns the tracer to hand to [`layer`], or
/// `None` without an endpoint.
pub fn init_telemetry(config: &Config) -> Result<Option<SdkTracer>> {
    let mut tracer = None;
    if let Some(otlp_endpoint) = &config.otlp_endpoint {
        tracing::debug!(
            endpoint = %otlp_endpoint,
            "Initializing OpenTelemetry OTLP exporter"
        );

        let exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_tonic()
            .with_endpoint(otlp_endpoint)
            .build()?;
        let provider = SdkTracerProvider::builder()
            .with_resource(
                Resource::builder()
                    .with_attributes(vec![
                        KeyValue::new("service.name", "pulsar-relay"),
                        KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
                    ])
                    .build(),
            )
            .with_batch_exporter(exporter)
            .build();

        global::set_tracer_provider(provider.clone());
        tracer = Some(provider.tracer("pulsar-relay"));
        *tracer_provider_slot().lock() = Some(provider);

        tracing::debug!("OpenTelemetry initialized successfully");
    } else {
        tracing::debug!("OpenTelemetry disabled (no OTLP endpoint configured)");
    }

    Ok(tracer)
}

/// Shutdown telemetry gracefully
pub async fn shutdown() {
    tracing::debug!("Shutting down telemetry");
    if let Some(provider) = tracer_provider_slot().lock().take() {
        if let Err(error) = provider.shutdown() {
            tracing::warn!(%error, "Failed to shut down OpenTelemetry tracer provider cleanly");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_telemetry_without_endpoint() {
        let config = Config::default();
        // Should not fail when OTLP endpoint is not configured
        let result = init_telemetry(&config);
        assert!(result.is_ok());
    }
}
