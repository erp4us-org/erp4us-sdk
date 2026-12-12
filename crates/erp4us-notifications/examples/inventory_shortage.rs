//! Synthetic publish/pull demonstration. Run only on the disposable fixture broker.

use erp4us_identity::Scope;
use erp4us_messaging::{ConnectOptions, Connection, JetStream, Version, consumer, stream};
use erp4us_notifications::{
    Binding, Category, Channel, Correlation, Details, EntityRef, Parameter, ParameterValue,
    Producer, Severity,
};
use futures_util::StreamExt;
use std::{net::SocketAddrV4, time::Duration};
use time::OffsetDateTime;
use uuid::{Uuid, uuid};

struct Inventory;

impl Producer for Inventory {
    const DOMAIN: &'static str = "inventory";
    const CHANNEL: Channel = Channel::Business;

    fn accepts(details: &Details) -> bool {
        details.code == "inventory.material-shortage"
            && details.category == Category::BusinessAlert
            && details.severity == Severity::Warning
            && details.entity.kind == "material-plan"
            && details.entity.ids.len() == 3
            && matches!(&details.parameters[..], [parameter]
                if parameter.name == "uncovered-materials"
                    && matches!(parameter.value, ParameterValue::Count(1..)))
    }
}

const IDENTITY: Scope = Scope {
    tenant: uuid!("ddcae139-c1e8-47d2-8b48-349cb6f30ce5"),
    organization: uuid!("25445340-07de-4036-87dc-ff164604dcd2"),
    actor: uuid!("93a267e8-11df-4273-881d-53fe3296d491"),
};
const PLAN: Uuid = uuid!("7f96b840-b4d6-4db4-b16d-445bbdb11af2");
const STREAM: &str = "ERP4US_BUSINESS_EVENTS_V1";
const DURABLE: &str = "shortage-example";
const TIMEOUT: Duration = Duration::from_secs(3);

fn shortage() -> Details {
    Details {
        code: "inventory.material-shortage".into(),
        category: Category::BusinessAlert,
        severity: Severity::Warning,
        entity: EntityRef {
            kind: "material-plan".into(),
            ids: vec![
                uuid!("2464b1f1-8114-4dca-8f05-d069b991a01d"),
                uuid!("f789c93a-7031-4c54-ba45-857826af0816"),
                PLAN,
            ],
        },
        parameters: vec![Parameter {
            name: "uncovered-materials".into(),
            value: ParameterValue::Count(2),
        }],
        deduplication_key: PLAN,
    }
}

async fn fixture_role(role: &str, password_var: &str) -> Result<JetStream, &'static str> {
    let url = std::env::var("NATS_TEST_URL").map_err(|_| "fixture address missing")?;
    let address = url
        .strip_prefix("nats://")
        .and_then(|value| value.parse::<SocketAddrV4>().ok())
        .filter(|value| value.ip().is_loopback() && value.port() > 0)
        .ok_or("expected an isolated IPv4 loopback broker")?;
    let password = std::env::var(password_var).map_err(|_| "fixture role password missing")?;
    let options = ConnectOptions::with_user_and_password(role.into(), password)
        .custom_inbox_prefix(format!("_INBOX.{role}"))
        .connection_timeout(TIMEOUT);
    let connection = Connection::connect(&format!("nats://{address}"), options)
        .await
        .map_err(|_| "fixture connection failed")?;
    Ok(connection.jetstream(TIMEOUT))
}

async fn provision(admin: &JetStream, subject: &str) -> Result<stream::Stream, &'static str> {
    let stream = admin
        .operations()
        .create_stream(stream::Config {
            name: STREAM.into(),
            subjects: vec![subject.into()],
            storage: stream::StorageType::Memory,
            max_age: Duration::from_secs(120),
            max_messages: 64,
            max_message_size: 8192,
            duplicate_window: Duration::from_secs(30),
            ..Default::default()
        })
        .await
        .map_err(|_| "fixture stream creation failed")?;
    stream
        .create_consumer(consumer::pull::Config {
            durable_name: Some(DURABLE.into()),
            filter_subject: subject.into(),
            ack_policy: consumer::AckPolicy::Explicit,
            ack_wait: Duration::from_secs(1),
            max_deliver: 3,
            max_ack_pending: 1,
            ..Default::default()
        })
        .await
        .map_err(|_| "fixture consumer creation failed")?;
    Ok(stream)
}

async fn bind_reader(reader: &JetStream) -> Result<consumer::PullConsumer, &'static str> {
    reader
        .operations()
        .get_consumer_from_stream(DURABLE, STREAM)
        .await
        .map_err(|_| "fixture consumer lookup failed")
}

async fn pull(receiver: &consumer::PullConsumer) -> Result<consumer::pull::Batch, &'static str> {
    receiver
        .batch()
        .max_messages(1)
        .expires(TIMEOUT)
        .messages()
        .await
        .map_err(|_| "fixture pull failed")
}

#[tokio::main]
async fn main() -> Result<(), &'static str> {
    let binding = Binding::<Inventory>::new(IDENTITY).map_err(|_| "invalid binding")?;
    let admin = fixture_role("fixture-admin", "NOTIFICATION_TEST_ADMIN_PASSWORD").await?;
    provision(&admin, binding.subject()).await?;
    let publisher =
        fixture_role("fixture-publisher", "NOTIFICATION_TEST_PUBLISHER_PASSWORD").await?;
    let reader = fixture_role("fixture-reader", "NOTIFICATION_TEST_READER_PASSWORD").await?;
    let receiver = bind_reader(&reader).await?;

    // Replace the synthetic occurrence with a committed owner's transactional outbox.
    let pending = binding
        .prepare(
            shortage(),
            OffsetDateTime::now_utc(),
            Version::new(0, 1, 0),
            Correlation::Root,
        )
        .map_err(|_| "fixture notification construction failed")?;
    binding
        .publish(&publisher, &pending)
        .await
        .map_err(|_| "fixture publish not confirmed")?;

    let delivery = pull(&receiver)
        .await?
        .next()
        .await
        .ok_or("fixture delivery missing")?
        .map_err(|_| "fixture delivery failed")?;
    let received = binding
        .decode(
            delivery.subject.as_str(),
            delivery.headers.as_ref().ok_or("fixture headers missing")?,
            &delivery.payload,
        )
        .map_err(|_| "fixture notification rejected")?;
    // In production, commit the effect and inbox together before confirming the ACK.
    if received.message_id != pending.message_id
        || received.payload.details().deduplication_key != PLAN
    {
        return Err("unexpected fixture delivery");
    }
    delivery
        .double_ack()
        .await
        .map_err(|_| "fixture ACK not confirmed")?;
    println!("Inventory shortage notification verified and acknowledged");
    Ok(())
}

#[cfg(test)]
#[path = "support/notification_tests.rs"]
mod tests;
