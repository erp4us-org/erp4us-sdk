use super::{ACTOR, TEST_KEY, auth_with, headers};
use crate::{Denial, Grant, ORGANIZATION_HEADER, Principal, TENANT_HEADER};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

const FIXTURE: &str = include_str!("../../../../contracts/examples/platform-observation.json");

#[test]
fn tenant_admin_and_platform_readers_have_independent_grants() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let permissions = fixture["permissions"].as_object().unwrap();
    assert_eq!(permissions.len(), 3);
    let permissions: Vec<_> = permissions
        .values()
        .map(|value| value.as_str().unwrap())
        .collect();
    let tenant = Uuid::from_u128(1);
    let organization = Uuid::from_u128(2);
    let mut tenant_permissions = vec!["tenant.admin".into()];
    tenant_permissions.extend(
        permissions
            .iter()
            .map(|permission| (*permission).to_owned()),
    );
    let mut principals = HashMap::from([(
        "tenant-admin".into(),
        Principal {
            actor_id: Uuid::from_u128(43),
            grants: vec![Grant {
                tenant_id: tenant,
                organization_id: organization,
                permissions: tenant_permissions,
            }],
            platform_permissions: vec![],
        },
    )]);
    for permission in &permissions {
        principals.insert(
            (*permission).into(),
            Principal {
                actor_id: ACTOR,
                grants: vec![],
                platform_permissions: vec![(*permission).into()],
            },
        );
    }
    let auth = auth_with(principals);
    let mut admin = headers("tenant-admin", TEST_KEY);
    admin.insert(TENANT_HEADER, tenant.to_string().parse().unwrap());
    admin.insert(
        ORGANIZATION_HEADER,
        organization.to_string().parse().unwrap(),
    );
    assert!(auth.authorize(&admin, "tenant.admin").is_ok());
    for header in [TENANT_HEADER, ORGANIZATION_HEADER] {
        let mut foreign = admin.clone();
        foreign.insert(header, Uuid::from_u128(3).to_string().parse().unwrap());
        assert!(matches!(
            auth.authorize(&foreign, "tenant.admin"),
            Err(Denial::Forbidden)
        ));
    }
    for permission in &permissions {
        assert!(matches!(
            auth.authorize_platform(&admin, permission),
            Err(Denial::Forbidden)
        ));
        let reader = headers(permission, TEST_KEY);
        let mut scoped_reader = reader.clone();
        scoped_reader.insert(TENANT_HEADER, admin[TENANT_HEADER].clone());
        scoped_reader.insert(ORGANIZATION_HEADER, admin[ORGANIZATION_HEADER].clone());
        assert!(matches!(
            auth.authorize(&scoped_reader, "tenant.admin"),
            Err(Denial::Forbidden)
        ));
        for requested in &permissions {
            match auth.platform_actor(&reader, requested) {
                Ok(actor) => {
                    assert_eq!(permission, requested);
                    assert_eq!(actor, ACTOR);
                }
                Err(Denial::Forbidden) => assert_ne!(permission, requested),
                Err(_) => panic!("synthetic reader must authenticate"),
            }
        }
    }
}
