//! Typed loop over a durable JetStream pull consumer: decode → handler → ack, nak or term.
//!
//! The caller provisions the stream and durable (explicit ACK, `max_deliver = -1` so that a
//! delivery whose quarantine write failed comes back). The loop pulls one message at a time.

use crate::{Contract, Envelope, Error, JetStream};
use async_nats::jetstream::{AckKind, consumer::PullConsumer};
use futures_util::StreamExt;
use std::time::Duration;

/// What the handler decided for one decoded delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Applied (or already applied): acknowledge.
    Ack,
    /// Transient failure: redeliver after the worker's backoff, until the delivery cap.
    Retry,
    /// Definite failure: record it with the quarantine hook, then terminate the delivery.
    Quarantine(&'static str),
}

/// What the worker does with a delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settlement {
    Ack,
    Nak(Duration),
    Quarantine(&'static str),
}

/// One decoded delivery.
#[derive(Debug)]
pub struct Received<T> {
    pub envelope: Envelope<T>,
    pub stream_sequence: u64,
    /// 1 on the first delivery.
    pub delivered: u64,
}

/// A delivery to quarantine. Store only this safe metadata, not the message body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quarantine<'a> {
    pub stream: &'a str,
    pub stream_sequence: u64,
    pub delivered: u64,
    pub reason: &'static str,
}

/// Settings of one durable pull consumer.
#[derive(Clone, Copy, Debug)]
pub struct Worker<'a> {
    stream: &'a str,
    durable: &'a str,
    backoff: &'a [Duration],
    invalid: &'static str,
    quarantine_retry: Duration,
    double_ack: bool,
}

impl<'a> Worker<'a> {
    /// Reason for a transient failure on the last allowed delivery.
    pub const RETRY_EXHAUSTED: &'static str = "retry-exhausted";
    /// Default reason for a message that does not decode as the contract.
    pub const INVALID_ENVELOPE: &'static str = "invalid-envelope";

    /// `backoff[n]` is the delay after the transient failure of delivery `n + 1`. The delivery
    /// cap is `backoff.len() + 1`: a transient failure on that delivery is quarantined as
    /// [`Self::RETRY_EXHAUSTED`].
    pub fn new(stream: &'a str, durable: &'a str, backoff: &'a [Duration]) -> Self {
        Self {
            stream,
            durable,
            backoff,
            invalid: Self::INVALID_ENVELOPE,
            quarantine_retry: Duration::from_secs(10),
            double_ack: false,
        }
    }

    /// Quarantine reason for messages that do not decode as the contract.
    pub fn invalid_reason(mut self, reason: &'static str) -> Self {
        self.invalid = reason;
        self
    }

    /// Redelivery delay when the quarantine hook fails (default 10 s).
    pub fn quarantine_retry(mut self, delay: Duration) -> Self {
        self.quarantine_retry = delay;
        self
    }

    /// Wait for the broker to confirm each ACK.
    pub fn double_ack(mut self) -> Self {
        self.double_ack = true;
        self
    }

    /// Settlement of an outcome on the `delivered`-th delivery.
    pub fn settle(&self, delivered: u64, outcome: Outcome) -> Settlement {
        match outcome {
            Outcome::Ack => Settlement::Ack,
            Outcome::Quarantine(reason) => Settlement::Quarantine(reason),
            Outcome::Retry => usize::try_from(delivered.saturating_sub(1))
                .ok()
                .and_then(|attempt| self.backoff.get(attempt))
                .map_or(Settlement::Quarantine(Self::RETRY_EXHAUSTED), |delay| {
                    Settlement::Nak(*delay)
                }),
        }
    }

    /// Pull from the durable until the broker fails or the stream ends, and return why.
    ///
    /// Each message is decoded with [`Envelope::decode`]; one that does not decode is
    /// quarantined with the invalid reason without calling `handle`. A quarantine is
    /// terminated (`TERM`) only after `quarantine` returned `true`; otherwise the delivery
    /// is redelivered after the quarantine retry delay. Unexpected delivery metadata stops
    /// the loop without settling the message.
    pub async fn run<T: Contract>(
        &self,
        jetstream: &JetStream,
        mut handle: impl AsyncFnMut(Received<T>) -> Outcome,
        mut quarantine: impl AsyncFnMut(Quarantine<'_>) -> bool,
    ) -> Error {
        let durable = match self.durable(jetstream).await {
            Ok(durable) => durable,
            Err(error) => return error,
        };
        let mut messages = match durable.stream().max_messages_per_batch(1).messages().await {
            Ok(messages) => messages,
            Err(error) => return Error::Consume("pull", error.into()),
        };
        while let Some(message) = messages.next().await {
            let message = match message {
                Ok(message) => message,
                Err(error) => return Error::Consume("pull", error.into()),
            };
            let (stream_sequence, delivered) = match message.info() {
                Ok(info)
                    if info.stream == self.stream
                        && info.consumer == self.durable
                        && info.stream_sequence > 0
                        && info.delivered > 0 =>
                {
                    (info.stream_sequence, info.delivered.unsigned_abs())
                }
                _ => return Error::UnexpectedDelivery,
            };
            let decoded = message.headers.as_ref().and_then(|headers| {
                Envelope::<T>::decode(message.subject.as_str(), headers, &message.payload).ok()
            });
            let settlement = match decoded {
                None => Settlement::Quarantine(self.invalid),
                Some(envelope) => self.settle(
                    delivered,
                    handle(Received {
                        envelope,
                        stream_sequence,
                        delivered,
                    })
                    .await,
                ),
            };
            let ack = match settlement {
                Settlement::Ack => AckKind::Ack,
                Settlement::Nak(delay) => AckKind::Nak(Some(delay)),
                Settlement::Quarantine(reason) => {
                    let record = Quarantine {
                        stream: self.stream,
                        stream_sequence,
                        delivered,
                        reason,
                    };
                    if quarantine(record).await {
                        AckKind::Term
                    } else {
                        AckKind::Nak(Some(self.quarantine_retry))
                    }
                }
            };
            let sent = match ack {
                AckKind::Ack if self.double_ack => message.double_ack().await,
                other => message.ack_with(other).await,
            };
            if let Err(error) = sent {
                return Error::Consume("acknowledge", error);
            }
        }
        Error::ConsumerEnded
    }

    async fn durable(&self, jetstream: &JetStream) -> Result<PullConsumer, Error> {
        let stream = jetstream
            .operations()
            .get_stream_no_info(self.stream)
            .await
            .map_err(|error| Error::Consume("stream", error.into()))?;
        stream
            .get_consumer(self.durable)
            .await
            .map_err(|error| Error::Consume("durable", error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BACKOFF: [Duration; 4] = [
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_secs(4),
        Duration::from_secs(8),
    ];

    #[test]
    fn retries_back_off_until_the_delivery_cap() {
        let worker = Worker::new("S", "d", &BACKOFF);
        assert_eq!(
            worker.settle(1, Outcome::Retry),
            Settlement::Nak(Duration::from_secs(1))
        );
        assert_eq!(
            worker.settle(4, Outcome::Retry),
            Settlement::Nak(Duration::from_secs(8))
        );
        for delivered in [5, 6, u64::MAX] {
            assert_eq!(
                worker.settle(delivered, Outcome::Retry),
                Settlement::Quarantine(Worker::RETRY_EXHAUSTED)
            );
        }
        assert_eq!(
            worker.settle(0, Outcome::Retry),
            Settlement::Nak(Duration::from_secs(1))
        );
    }

    #[test]
    fn ack_and_quarantine_ignore_the_delivery_count() {
        let worker = Worker::new("S", "d", &[]);
        assert_eq!(worker.settle(9, Outcome::Ack), Settlement::Ack);
        assert_eq!(
            worker.settle(1, Outcome::Quarantine("conflict")),
            Settlement::Quarantine("conflict")
        );
        assert_eq!(
            worker.settle(1, Outcome::Retry),
            Settlement::Quarantine(Worker::RETRY_EXHAUSTED)
        );
    }
}
