use tokio::sync::mpsc::Receiver;
use tracing::{Instrument, Span};

use crate::collator::{CollatedSignal, Event};

fn new_batch_span() -> Span {
    tracing::debug_span!(parent: None, "batch", events = tracing::field::Empty)
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct Batch<'a> {
    sent_at: String,
    batch: &'a [Event],
}

pub(crate) struct Submitter<T: crate::transport::Transport> {
    transport: T,
    incoming: Receiver<(Span, CollatedSignal)>,
    events: Vec<Event>,

    /// The span of the batch in `events`. It is open when `events` is not empty.
    /// A batch has the events of many callers, so its span is a root that
    /// links to the span of each event and flush request.
    batch_span: Option<Span>,
}

impl<T: crate::transport::Transport> Submitter<T> {
    pub(crate) fn new(transport: T, incoming: Receiver<(Span, CollatedSignal)>) -> Self {
        Self {
            transport,
            incoming,
            events: vec![],
            batch_span: None,
        }
    }

    /// Start a batch span if none is open, and return the open one.
    fn init_batch_span(&mut self) -> &Span {
        self.batch_span.get_or_insert_with(new_batch_span)
    }

    /// Take the open batch span, or a new one if none is open.
    fn take_batch_span(&mut self) -> Span {
        self.batch_span.take().unwrap_or_else(new_batch_span)
    }

    #[tracing::instrument(skip_all)]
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
                        Some((span, CollatedSignal::Event(event))) => {
                            self.init_batch_span().follows_from(&span);
                            self.events.push(*event);
                        }
                        Some((span, CollatedSignal::FlushNow)) => {
                            if let Some(batch) = &self.batch_span {
                                batch.follows_from(&span);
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

    #[tracing::instrument(skip_all)]
    async fn try_flush(&mut self) {
        if self.events.is_empty() {
            return;
        }

        // The span starts at the first event, so it includes the wait for the flush.
        let span = self.take_batch_span();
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
                // The events stay for a retry, in a new batch.
                self.init_batch_span();
            }
        }
    }
}
