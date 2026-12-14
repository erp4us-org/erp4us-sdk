use erp4us_manufacturing::{
    AsyncClient, AsyncScopedTransport, BomStatus, CreateDraft, DraftProperties, DraftStart, Error,
    LineChange, Problem, ProblemCode, PropertyChange, Request, Scope, VersionToken,
};
use erp4us_owner_http::hyper_transport::{HeaderValue, Peer};
use serde::Deserialize;
use std::{env, fs::File, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
struct Fixture {
    port: u16,
    tenant: Uuid,
    organization: Uuid,
    foreign_tenant: Uuid,
    foreign_organization: Uuid,
    releaser: String,
    author: String,
}

fn version(expected_version: u64) -> VersionToken {
    VersionToken {
        expected_version: expected_version.try_into().unwrap(),
    }
}

#[tokio::test]
async fn scoped_bom_authoring() {
    let file = File::open(env::var_os("MANUFACTURING_BOM_SDK_FIXTURE").unwrap()).unwrap();
    let fixture: Fixture = serde_json::from_reader(file).unwrap();
    let peer = Peer::new(
        &format!("127.0.0.1:{}", fixture.port),
        "manufacturing",
        Duration::from_secs(12),
    )
    .unwrap();
    let client = |scope, token: &str| {
        let mut bearer = HeaderValue::from_str(&format!("Bearer {token}")).unwrap();
        bearer.set_sensitive(true);
        let peer = &peer;
        AsyncClient::with_transport(AsyncScopedTransport::with_requests(
            scope,
            move |scope, request: Request, cap| {
                let bearer = bearer.clone();
                async move {
                    peer.send_scoped(&bearer, scope, request, cap, &[200, 201, 400, 409, 422])
                        .await
                }
            },
        ))
    };
    let scope = Scope {
        tenant_id: fixture.tenant,
        organization_id: fixture.organization,
    };
    let author = client(scope, &fixture.author);
    let releaser = client(scope, &fixture.releaser);
    let sku = "SDK-KIT";
    let component = "SDK-CLIP";
    let mut command = CreateDraft {
        sku: sku.into(),
        revision: "A".into(),
        start: DraftStart::Empty {},
        valid_from: None,
        valid_to: None,
        note: None,
    };
    let created = author.create_draft(&command).await.unwrap();
    assert_eq!(created.summary.version, 1);
    assert!(created.lines.is_empty());
    let invalid = author.validate_draft(sku, "A").await.unwrap();
    assert!(!invalid.valid);
    assert_eq!(invalid.version.get(), 1);
    let Err(Error::Rejected(Some(problem))) = releaser.release(sku, "A", version(1)).await else {
        panic!("expected structured rejection for an empty draft");
    };
    assert_eq!(problem.code, ProblemCode::ReleaseBlocked);
    assert!(
        problem
            .issues
            .iter()
            .any(|issue| issue.code == ProblemCode::NoLines)
    );

    let mut line = LineChange {
        expected_version: version(1).expected_version,
        pieces: 4.try_into().unwrap(),
        revision: None,
        unit: None,
    };
    let changed = author.set_line(sku, "A", component, &line).await.unwrap();
    assert_eq!(changed.summary.version, 2);
    line.pieces = 9.try_into().unwrap();
    assert!(matches!(
        author.set_line(sku, "A", component, &line).await,
        Err(Error::Conflict(Some(Problem {
            code: ProblemCode::StaleRevision,
            ..
        })))
    ));

    let properties = DraftProperties {
        expected_version: version(2).expected_version,
        valid_from: PropertyChange::Keep,
        valid_to: PropertyChange::Keep,
        note: PropertyChange::Set("Reviewed synthetic kit".into()),
    };
    for denied_scope in [
        Scope {
            tenant_id: fixture.foreign_tenant,
            ..scope
        },
        Scope {
            organization_id: fixture.foreign_organization,
            ..scope
        },
    ] {
        assert!(matches!(
            client(denied_scope, &fixture.releaser)
                .update_properties(sku, "A", &properties)
                .await,
            Err(Error::Forbidden)
        ));
    }
    let unchanged = author.detail(sku, "A", None).await.unwrap();
    assert_eq!(unchanged.summary.version, 2);
    assert_eq!(unchanged.lines[0].pieces.get(), 4);
    assert!(unchanged.note.is_none());

    let edited = author
        .update_properties(sku, "A", &properties)
        .await
        .unwrap();
    let checked = author.validate_draft(sku, "A").await.unwrap();
    assert!(checked.valid);
    assert_eq!(checked.version.get(), edited.summary.version);
    let release_token = VersionToken {
        expected_version: checked.version,
    };
    assert!(matches!(
        author.release(sku, "A", release_token).await,
        Err(Error::Forbidden)
    ));
    let released = releaser.release(sku, "A", release_token).await.unwrap();
    assert_eq!(released.summary.status, BomStatus::Released);
    let saved = author.detail(sku, "A", None).await.unwrap();
    assert_eq!(saved.summary.status, BomStatus::Released);
    assert_eq!(saved.summary.version, checked.version.get() + 1);
    assert_eq!(saved.note.as_deref(), Some("Reviewed synthetic kit"));
    assert_eq!(saved.lines[0].pieces.get(), 4);

    command.revision = "B".into();
    command.start = DraftStart::BasedOn {
        based_on: "A".into(),
    };
    let copied = author.create_draft(&command).await.unwrap();
    assert_eq!(copied.based_on_revision.as_deref(), Some("A"));
    assert_eq!(copied.lines[0].sku, component);
    assert_eq!(copied.lines[0].pieces.get(), 4);
    let removed = author
        .remove_line(sku, "B", component, version(1))
        .await
        .unwrap();
    assert!(removed.lines.is_empty());
    author
        .discard_draft(sku, "B", version(removed.summary.version))
        .await
        .unwrap();
    assert!(matches!(
        author.detail(sku, "B", None).await,
        Err(Error::NotFound)
    ));
    assert_eq!(
        author.detail(sku, "A", None).await.unwrap().lines[0]
            .pieces
            .get(),
        4
    );
}
