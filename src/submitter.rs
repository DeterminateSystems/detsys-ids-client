use tracing::Instrument;

use crate::collator::{CollatedSignal, Event};
use crate::traced_channel::TracedReceiver;

#[derive(Debug, serde::Serialize)]
pub(crate) struct Batch<'a> {
    sent_at: String,
    batch: &'a [Event],
}

pub(crate) struct Submitter<T: crate::transport::Transport> {
    transport: T,
    incoming: TracedReceiver<CollatedSignal>,
    events: Vec<Event>,

    /// The span of the batch in `events`.
    /// A batch has the events of many callers, so its span is a root that
    /// links to the span of each event and flush request.
    batch_span: Option<tracing::Span>,
}

impl<T: crate::transport::Transport> Submitter<T> {
    pub(crate) fn new(transport: T, incoming: TracedReceiver<CollatedSignal>) -> Self {
        Self {
            transport,
            incoming,
            events: vec![],
            batch_span: None,
        }
    }

    fn batch_span(&mut self) -> &tracing::Span {
        self.batch_span.get_or_insert_with(
            || tracing::debug_span!(parent: None, "batch", events = tracing::field::Empty),
        )
    }

    #[cfg_attr(feature = "tracing-instrument", tracing::instrument(skip_all))]
    pub(crate) async fn execute(mut self) {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));

        loop {
            if self.incoming.is_closed() && self.incoming.is_empty() {
                break;
            }
            tokio::select! {
                biased;
                _ = interval.tick() => {
                    self.try_flush().await;
                }
                incoming_message = self.incoming.recv() => {
                    match incoming_message {
                        Some((CollatedSignal::Event(event), origin)) => {
                            self.batch_span().follows_from(origin.span());
                            self.events.push(*event);
                        }
                        Some((CollatedSignal::FlushNow, origin)) => {
                            if !self.events.is_empty() {
                                self.batch_span().follows_from(origin.span());
                            }
                            self.try_flush().await;
                            interval.reset();
                        }
                        None => {
                            self.try_flush().await;
                            return;
                        }
                    }
                },
            }
        }
    }

    #[cfg_attr(feature = "tracing-instrument", tracing::instrument(skip_all))]
    async fn try_flush(&mut self) {
        if self.events.is_empty() {
            return;
        }

        // The span starts at the first event, so it includes the wait for the flush.
        // A retry after a failure gets a new span.
        let span = self.batch_span().clone();
        self.batch_span = None;
        span.record("events", self.events.len());

        let batch = Batch {
            sent_at: {
                let now: chrono::DateTime<chrono::Utc> = std::time::SystemTime::now().into();
                now.to_rfc3339()
            },
            batch: &self.events,
        };

        tracing::trace!(parent: &span, ?batch, "Submitting batch");

        match self.transport.submit(batch).instrument(span.clone()).await {
            Ok(_) => {
                tracing::trace!(parent: &span, "submitted events");
                self.events.truncate(0);
            }
            Err(e) => {
                tracing::debug!(parent: &span, ?e, "submission error");
            }
        }
    }
}
