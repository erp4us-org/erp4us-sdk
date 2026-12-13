//! Disposable Git consumer for Registry's real policy HTTP routes.
use erp4us_registry_models::{
    Client, EditableRole, Error, HeaderValue, Peer, PolicyRevision, PolicyRoutes, PolicySelection,
    PolicyState, ReplacePolicy, Scope,
};
use serde_json::Value;
use std::{io, time::Duration};

fn selection(enabled: bool, assistant: &str, reasoning: Option<&str>) -> PolicySelection {
    PolicySelection::new(
        enabled,
        PolicyRoutes {
            assistant: Some(assistant.parse().unwrap()),
            reasoning: reasoning.map(|id| id.parse().unwrap()),
        },
    )
    .unwrap()
}

fn request(revision: &PolicyRevision, assistant: &str) -> ReplacePolicy {
    ReplacePolicy::new(
        revision.clone(),
        selection(true, assistant, Some("local-reasoning")),
    )
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // The test runner supplies only its generated credentials, via stdin.
    let input: Value = serde_json::from_reader(io::stdin().lock()).expect("invalid proof input");
    let credentials = |key: &str| {
        HeaderValue::from_str(input[key].as_str().expect("missing fixture identity"))
            .expect("invalid fixture identity")
    };
    let writer = credentials("writer");
    let reader = credentials("reader");
    let write_only = credentials("write_only");
    let invalid = HeaderValue::from_static("Bearer synthetic-invalid");
    let scope: Scope = serde_json::from_value(input["scope"].clone()).unwrap();

    let peer = |port| {
        Peer::new(
            &format!("127.0.0.1:{port}"),
            "fixture-registry",
            Duration::from_secs(8),
        )
        .unwrap()
    };
    let legacy = peer(8080);
    let legacy = Client::new(&legacy, &writer, scope);
    assert!(legacy.status().await.unwrap().effective.is_none());
    assert_eq!(legacy.policy().await, Err(Error::PolicyNotEnabled));

    let registry = peer(8081);
    let client = Client::new(&registry, &writer, scope);
    let read_only = Client::new(&registry, &reader, scope);
    let initial = client.policy().await.unwrap();
    assert_eq!(initial, read_only.policy().await.unwrap());
    assert_eq!(initial.state, PolicyState::Disabled);
    assert!(initial.saved.is_none());
    assert_eq!(initial.active, PolicyRoutes::default());
    assert_eq!(initial.available_profiles.len(), 4);
    assert_eq!(
        initial.available_profiles[0].profile_id.as_str(),
        "embedding-only"
    );
    assert!(initial.available_profiles[0].eligible_roles.is_empty());
    assert_eq!(
        initial.available_profiles[1].eligible_roles,
        [EditableRole::Assistant, EditableRole::Reasoning]
    );
    let budget = client.status().await.unwrap().effective.unwrap().budget;
    let command = request(&initial.revision, "local-assistant");
    assert_eq!(
        legacy.replace_policy(&command).await,
        Err(Error::PolicyConflict)
    );
    assert_eq!(
        read_only.replace_policy(&command).await,
        Err(Error::Forbidden)
    );
    for (bearer, selected, expected) in [
        (&invalid, scope, Error::Unauthorized),
        (&write_only, scope, Error::Forbidden),
        (
            &writer,
            serde_json::from_value(input["other_tenant"].clone()).unwrap(),
            Error::Forbidden,
        ),
        (
            &writer,
            serde_json::from_value(input["other_organization"].clone()).unwrap(),
            Error::Forbidden,
        ),
    ] {
        let denied = Client::new(&registry, bearer, selected);
        assert_eq!(denied.policy().await, Err(expected));
        assert_eq!(denied.replace_policy(&command).await, Err(expected));
    }

    let invalid_selection = request(&initial.revision, "embedding-only");
    assert_eq!(
        client.replace_policy(&invalid_selection).await,
        Err(Error::InvalidPolicySelection)
    );
    assert_eq!(client.policy().await.unwrap(), initial);

    let committed = client.replace_policy(&command).await.unwrap();
    assert_eq!(committed.state, PolicyState::Active);
    assert_ne!(committed.revision, initial.revision);
    assert_eq!(
        committed.active,
        *selection(true, "local-assistant", Some("local-reasoning")).routes()
    );
    assert_eq!(
        client.replace_policy(&command).await,
        Err(Error::PolicyConflict)
    );
    assert_eq!(client.policy().await.unwrap(), committed);

    let rejected = request(&committed.revision, "storage-rejected");
    assert_eq!(
        client.replace_policy(&rejected).await,
        Err(Error::WriteUnconfirmed)
    );
    assert_eq!(client.policy().await.unwrap(), committed);

    let disable = ReplacePolicy::new(
        committed.revision,
        selection(false, "local-assistant", Some("local-reasoning")),
    );
    let disabled = client.replace_policy(&disable).await.unwrap();
    assert_eq!(disabled.state, PolicyState::Disabled);
    assert_eq!(disabled.active, PolicyRoutes::default());
    assert_eq!(disabled.saved.as_ref().unwrap().routes(), &committed.active);
    assert_eq!(client.policy().await.unwrap(), disabled);
    assert_eq!(
        client.status().await.unwrap().effective.unwrap().budget,
        budget
    );
    println!(
        "Verified real Registry policy replacement, readback, denials, conflict and storage rejection."
    );
}
