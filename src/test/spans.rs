//! Check that the work of the worker tasks is in the trace of the code that asked for it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tracing::Instrument;
use tracing::span::{Attributes, Id};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;

use crate::checkin::Checkin;
use crate::test::slow_transport::SlowTransport;

#[derive(Debug)]
struct SpanRecord {
    name: &'static str,
    parent: Option<usize>,
    follows: Vec<usize>,
}

/// Index of the span's record in the log, kept in the span's extensions.
struct LogIndex(usize);

#[derive(Clone, Default)]
struct SpanLog(Arc<Mutex<Vec<SpanRecord>>>);

impl<S> tracing_subscriber::Layer<S> for SpanLog
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, _attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let span = ctx.span(id).expect("a new span is in the registry");

        let parent = span
            .parent()
            .and_then(|parent| parent.extensions().get::<LogIndex>().map(|i| i.0));

        let mut log = self.0.lock().unwrap();
        log.push(SpanRecord {
            name: span.name(),
            parent,
            follows: vec![],
        });
        span.extensions_mut().insert(LogIndex(log.len() - 1));
    }

    fn on_follows_from(&self, id: &Id, follows: &Id, ctx: Context<'_, S>) {
        let index = |id| {
            ctx.span(id)
                .and_then(|span| span.extensions().get::<LogIndex>().map(|i| i.0))
        };

        if let (Some(span), Some(follows)) = (index(id), index(follows)) {
            self.0.lock().unwrap()[span].follows.push(follows);
        }
    }
}

impl SpanLog {
    fn find(&self, name: &str) -> Vec<usize> {
        let log = self.0.lock().unwrap();
        (0..log.len()).filter(|&i| log[i].name == name).collect()
    }

    fn one(&self, name: &str) -> usize {
        let found = self.find(name);
        assert_eq!(found.len(), 1, "one {name} span");
        found[0]
    }

    /// Whether the span is `ancestor` or one of its descendants.
    fn descends_from(&self, mut index: usize, ancestor: usize) -> bool {
        let log = self.0.lock().unwrap();
        loop {
            if index == ancestor {
                return true;
            }
            let Some(parent) = log[index].parent else {
                return false;
            };
            index = parent;
        }
    }

    fn parent(&self, index: usize) -> Option<usize> {
        self.0.lock().unwrap()[index].parent
    }

    fn follows(&self, index: usize) -> Vec<usize> {
        self.0.lock().unwrap()[index].follows.clone()
    }
}

#[tokio::test]
async fn worker_spans_follow_their_senders() {
    let log = SpanLog::default();
    let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(log.clone()));

    let transport = SlowTransport::new(Duration::ZERO);
    transport.set_checkin(Checkin::default()).await;

    let (recorder, worker) = crate::Builder::new()
        .build_with(
            transport,
            crate::system_snapshot::Generic::default(),
            crate::storage::Generic::default(),
        )
        .instrument(tracing::info_span!("build"))
        .await;

    recorder
        .identify(String::from("someone").into())
        .instrument(tracing::info_span!("identify caller"))
        .await;
    recorder
        .record("an event", None)
        .instrument(tracing::info_span!("record caller"))
        .await;
    recorder
        .flush_now()
        .instrument(tracing::info_span!("flush caller"))
        .await;

    drop(recorder);
    worker.wait().await;

    let identify_caller = log.one("identify caller");
    let record_caller = log.one("record caller");

    // The workers do not keep the builder's span open.
    let worker = log.one("spawned worker");
    assert_eq!(log.parent(worker), None);
    let [builder] = log.follows(worker)[..] else {
        panic!("the worker links to one span");
    };
    assert!(log.descends_from(builder, log.one("build")));

    // Work that the caller waits on is in the caller's trace.
    let identify = log.one("handle_message_identify");
    assert!(log.descends_from(identify, identify_caller));
    let check_ins: Vec<_> = log
        .find("handle_message_check_in_now")
        .into_iter()
        .filter(|&span| log.descends_from(span, identify_caller))
        .collect();
    assert_eq!(check_ins.len(), 1, "one check-in for identify");

    // Work that the caller does not wait on is in a root that links to the caller.
    let event = log.one("event");
    assert_eq!(log.parent(event), None);
    assert!(log.descends_from(log.one("handle_message_event"), event));
    assert!(
        log.follows(event)
            .iter()
            .any(|&sender| log.descends_from(sender, record_caller))
    );

    // A batch is a root that links to the collator's work for each of its events.
    let batches = log.find("batch");
    assert!(batches.iter().all(|&batch| log.parent(batch).is_none()));
    for handler in [
        "handle_message_identify",
        "handle_message_event",
        "handle_message_flush_now",
    ] {
        let handler_span = log.one(handler);
        assert!(
            batches.iter().any(|&batch| log
                .follows(batch)
                .iter()
                .any(|&span| log.descends_from(span, handler_span))),
            "a batch links to the {handler} span"
        );
    }
}
