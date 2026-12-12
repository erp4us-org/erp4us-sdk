use erp4us_owner_http::{Method, Request, Response, Scope, ScopedTransport};
use erp4us_partner_catalog as partner;
use erp4us_warehouse as warehouse;
use uuid::Uuid;

const SCOPE: Scope = Scope {
    tenant_id: Uuid::from_u128(1),
    organization_id: Uuid::from_u128(2),
};

#[test]
fn owner_clients_share_one_scope_and_keep_their_error_categories() {
    let mut calls = 0;
    let mut transport = ScopedTransport::new(SCOPE, |scope, request: Request| {
        assert_eq!(scope, SCOPE);
        assert_eq!(request.method, Method::Get);
        assert!(request.body.is_none());
        calls += 1;
        let (path, status) = match calls {
            1 => (partner::BROWSE_PATH, 403),
            2 => ("/v1/inventory/warehouses", 503),
            3 => (partner::BROWSE_PATH, 200),
            4 => ("/v1/inventory/warehouses", 200),
            5 => return Err("synthetic adapter details"),
            _ => panic!("unexpected extra send"),
        };
        assert_eq!(request.path, path);
        Ok(Response {
            status,
            location: Some("synthetic owner location".into()),
            body: b"synthetic malformed body".to_vec(),
        })
    });
    let partners = partner::Browse::new(partner::BrowseOptions::default()).unwrap();
    let warehouses = warehouse::Browse::default();

    assert!(matches!(
        partner::Client::with_transport(&mut transport).browse(&partners),
        Err(partner::ClientError::Owner(partner::OwnerError::Forbidden))
    ));
    assert!(matches!(
        warehouse::Client::with_transport(&mut transport)
            .unwrap()
            .warehouses(&warehouses),
        Err(warehouse::ClientError::Owner(
            warehouse::OwnerError::Unavailable
        ))
    ));
    assert!(matches!(
        partner::Client::with_transport(&mut transport).browse(&partners),
        Err(partner::ClientError::InvalidResponse)
    ));
    assert!(matches!(
        warehouse::Client::with_transport(&mut transport)
            .unwrap()
            .warehouses(&warehouses),
        Err(warehouse::ClientError::InvalidResponse)
    ));
    let error = partner::Client::with_transport(&mut transport)
        .browse(&partners)
        .unwrap_err();
    assert!(matches!(error, partner::ClientError::Transport(_)));
    assert_eq!(format!("{error:?}"), "partner transport failed");
    assert!(std::error::Error::source(&error).is_none());
    assert_eq!(calls, 5);
}
