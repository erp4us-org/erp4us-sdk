fn decode_procurement(
    subject: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Envelope<super::PlanNetted>, Error> {
    // Use the fixed owner fixture as the worker's configured scope, independently
    // of the message being decoded.
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../contracts/examples/nats/inventory-material-plan-netted-v1.json"
    ))
    .unwrap();
    let scope = crate::Scope {
        tenant_id: serde_json::from_value(fixture["tenantId"].clone()).unwrap(),
        organization_id: serde_json::from_value(fixture["organizationId"].clone()).unwrap(),
    };
    let expected_subject = super::subject(scope).unwrap();
    let plan = super::decode(scope, &expected_subject, subject, Some(headers), body);
    // The worker returns Option. Also check the typed decoder so the two
    // unsupported version axes cannot be mistaken for an unrelated rejection.
    let envelope = Envelope::<super::PlanNetted>::decode(subject, headers, body);
    let Ok(decoded) = &envelope else {
        assert!(plan.is_none(), "Procurement accepted an invalid envelope");
        return envelope;
    };
    let plan = plan.expect("Procurement rejected a valid material plan");
    assert_eq!(plan.scope.tenant_id, scope.tenant_id);
    assert_eq!(plan.scope.organization_id, scope.organization_id);
    assert_eq!(plan.message_id, decoded.message_id);
    assert_eq!(plan.plan, decoded.payload);
    let actor = decoded.actor.as_ref().unwrap();
    assert_eq!(
        serde_json::to_value(plan.origin).unwrap(),
        serde_json::json!({
            "actorId": actor.id,
            "actorKind": actor.kind,
            "correlationId": decoded.correlation_id,
            "causationId": decoded.causation_id,
            "timestamp": decoded.timestamp,
            "serviceVersion": decoded.service_version,
        }),
    );
    envelope
}
