//! An mpsc channel that sends the sender's span with each message.
//!
//! The worker tasks receive their messages on these channels, so their work
//! can be part of the trace of the code that sent the message.

use tokio::sync::mpsc;
use tokio::sync::mpsc::error::SendError;
use tracing::Span;

/// How the receiver's span relates to the sender's span.
#[derive(Debug)]
pub(crate) enum Origin {
    /// The sender waits for the receiver to do the work.
    /// The receiver's span is a child of the sender's span.
    Parent(Span),

    /// The sender does not wait for the receiver to do the work.
    /// A child would keep the sender's span open after the sender is done,
    /// so the receiver's span is a root that links to the sender's span.
    Link(Span),
}

impl Origin {
    /// The parent of the receiver's span.
    pub(crate) fn parent(&self) -> Option<tracing::Id> {
        match self {
            Origin::Parent(span) => span.id(),
            Origin::Link(_) => None,
        }
    }

    /// Link the receiver's span to the sender's span, if the sender does not wait.
    pub(crate) fn link(&self, span: &Span) {
        if let Origin::Link(sender) = self {
            span.follows_from(sender);
        }
    }

    /// The sender's span.
    pub(crate) fn span(&self) -> &Span {
        match self {
            Origin::Parent(span) | Origin::Link(span) => span,
        }
    }
}

pub(crate) fn channel<T>(buffer: usize) -> (TracedSender<T>, TracedReceiver<T>) {
    let (tx, rx) = mpsc::channel(buffer);
    (TracedSender(tx), TracedReceiver(rx))
}

#[derive(Debug)]
pub(crate) struct TracedSender<T>(mpsc::Sender<(T, Origin)>);

impl<T> Clone for TracedSender<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> TracedSender<T> {
    /// Send a message that the caller waits on.
    ///
    /// This is not an async fn, so the span is the current span when the caller
    /// calls `send`, and not a span that the caller instruments the future with.
    pub(crate) fn send(&self, message: T) -> impl Future<Output = Result<(), SendError<T>>> {
        self.send_with_origin(message, Origin::Parent(Span::current()))
    }

    /// Send a message that the caller does not wait on.
    pub(crate) fn send_linked(&self, message: T) -> impl Future<Output = Result<(), SendError<T>>> {
        self.send_with_origin(message, Origin::Link(Span::current()))
    }

    /// Send a message with the origin of a message that this task received.
    pub(crate) async fn send_with_origin(
        &self,
        message: T,
        origin: Origin,
    ) -> Result<(), SendError<T>> {
        self.0
            .send((message, origin))
            .await
            .map_err(|SendError((message, _))| SendError(message))
    }
}

#[derive(Debug)]
pub(crate) struct TracedReceiver<T>(mpsc::Receiver<(T, Origin)>);

impl<T> TracedReceiver<T> {
    pub(crate) async fn recv(&mut self) -> Option<(T, Origin)> {
        self.0.recv().await
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
