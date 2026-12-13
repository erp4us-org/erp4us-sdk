// Included in the pinned owner's HTTP tests only in the disposable rehearsal.
use super::*;
use erp4us_manufacturing::{
    AsyncClient, AsyncScopedTransport, Error, MeasuredPieces, ProductionRunError,
    ProductionRunInput, ProductionRunKey, RecordProductionRunCompletion, ReleaseProductionRun,
    RunConflict, RunWriteOutcome, Scope as SdkScope, Unit as SdkUnit,
};
use erp4us_owner_http::{Request as OwnerRequest, hyper_transport::Peer};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

async fn listen(app: Router) -> (Peer, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        Peer::new(
            &address.to_string(),
            "manufacturing.test",
            Duration::from_secs(8),
        )
        .unwrap(),
        server,
    )
}

#[tokio::test]
#[ignore = "requires the isolated Manufacturing MongoDB fixture"]
async fn exact_sdk_recovers_writes_over_http() {
    let db = Client::with_options(fixture_options().await)
        .unwrap()
        .default_database()
        .unwrap();
    let outage = Arc::new(AtomicBool::new(false));
    let release_app = router(
        completed::Store::open(db.clone()).await.unwrap(),
        auth(SCOPE, &[RUN_READ, RUN_RELEASE, RUN_COMPLETE]),
        (SCOPE.tenant, SCOPE.organization),
        {
            let outage = Arc::clone(&outage);
            move |_| {
                assert!(
                    !outage.load(Ordering::SeqCst),
                    "replay and readback must not recheck readiness"
                );
                async {
                    let mut observation = fixture().1;
                    observation.ready = true;
                    observation.inputs[0].held = 20;
                    observation.inputs[0].missing = 0;
                    Ok(observation)
                }
            }
        },
        vec![binding(SCOPE, ActorKind::User)],
    );
    let completion_app = router(
        completed::Store::open(db).await.unwrap(),
        auth(COMPLETER, &[RUN_READ, RUN_COMPLETE]),
        (SCOPE.tenant, SCOPE.organization),
        |_| async { panic!("completion must not check readiness") },
        vec![binding(COMPLETER, ActorKind::User)],
    );
    let (release_peer, release_server) = listen(release_app).await;
    let (completion_peer, completion_server) = listen(completion_app).await;
    let scope = SdkScope {
        tenant_id: SCOPE.tenant,
        organization_id: SCOPE.organization,
    };
    let wire = RefCell::new(Vec::new());
    let connect = |peer: Rc<Peer>, scope, lose_created| {
        let wire = &wire;
        AsyncClient::with_transport(AsyncScopedTransport::new(
            scope,
            move |scope, request: OwnerRequest, max_bytes| {
                let peer = Rc::clone(&peer);
                async move {
                    let method = request.method;
                    let path = request.path.clone();
                    let body = request.body.clone();
                    let response = peer
                        .send(
                            &HeaderValue::from_static(BEARER),
                            scope,
                            request,
                            max_bytes,
                            &[200, 201, 202, 409],
                        )
                        .await
                        .map_err(|_| ())?;
                    let status = response.response.status;
                    wire.borrow_mut().push(json!({
                        "method": method,
                        "resource": path.rsplit('/').next().unwrap(),
                        "request": body,
                        "status": status,
                        "response": serde_json::from_slice::<Value>(&response.response.body).ok(),
                        "lost": lose_created && matches!(status, 201 | 202),
                    }));
                    if lose_created && matches!(status, 201 | 202) {
                        // The real router committed and returned success; the caller loses that reply.
                        return Err(());
                    }
                    Ok(response)
                }
            },
        ))
    };
    let key = ProductionRunKey {
        order_id: Uuid::from_u128(4),
        line_id: Uuid::from_u128(5),
        sku: "NM-1100".into(),
        revision: "A".into(),
    };
    let release = ReleaseProductionRun {
        command_id: Uuid::from_u128(6),
        expected_plan_id: PLAN,
    };
    let release_peer = Rc::new(release_peer);
    let releaser = connect(Rc::clone(&release_peer), scope, true);
    let completer = connect(Rc::new(completion_peer), scope, true);
    assert!(matches!(
        releaser.production_run_release(&key).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        completer.release_production_run(&key, &release).await,
        Err(ProductionRunError::Request(Error::Forbidden))
    ));
    for foreign in [
        SdkScope {
            tenant_id: Uuid::from_u128(11),
            ..scope
        },
        SdkScope {
            organization_id: Uuid::from_u128(12),
            ..scope
        },
    ] {
        let client = connect(Rc::clone(&release_peer), foreign, false);
        assert!(matches!(
            client.release_production_run(&key, &release).await,
            Err(ProductionRunError::Request(Error::Forbidden))
        ));
        assert!(matches!(
            client.production_run_completion(&key).await,
            Err(Error::Forbidden)
        ));
    }
    let stale = ReleaseProductionRun {
        expected_plan_id: Uuid::from_u128(13),
        ..release
    };
    assert!(matches!(
        releaser.release_production_run(&key, &stale).await,
        Err(ProductionRunError::Conflict(Some(RunConflict::PlanChanged)))
    ));
    assert!(matches!(
        releaser.release_production_run(&key, &release).await,
        Err(ProductionRunError::Uncertain(Error::Transport(())))
    ));

    outage.store(true, Ordering::SeqCst);
    let instructions = releaser.production_run_release(&key).await.unwrap();
    assert_eq!(instructions.run.plan_id, PLAN);
    assert_eq!(instructions.run.output_pieces.get(), 10);
    assert_eq!(instructions.run.inputs[0].pieces.get(), 20);
    assert_eq!(
        releaser
            .release_production_run(&key, &release)
            .await
            .unwrap(),
        RunWriteOutcome::Replayed(instructions.clone())
    );
    assert!(matches!(
        releaser.release_production_run(&key, &stale).await,
        Err(ProductionRunError::Conflict(Some(
            RunConflict::CommandConflict
        )))
    ));

    let actuals = RecordProductionRunCompletion {
        command_id: Uuid::from_u128(9),
        run_id: instructions.run.run_id,
        unit: SdkUnit::Each,
        output_pieces: MeasuredPieces::new(10).unwrap(),
        inputs: vec![ProductionRunInput {
            sku: "NM-ENDPLATE".into(),
            revision: None,
            pieces: MeasuredPieces::new(20).unwrap(),
        }],
    };
    assert!(matches!(
        releaser
            .record_production_run_completion(&key, &actuals)
            .await,
        Err(ProductionRunError::Request(Error::Forbidden))
    ));
    let wrong_run = RecordProductionRunCompletion {
        run_id: Uuid::from_u128(8),
        ..actuals.clone()
    };
    assert!(matches!(
        completer
            .record_production_run_completion(&key, &wrong_run)
            .await,
        Err(ProductionRunError::Conflict(Some(RunConflict::RunChanged)))
    ));
    let variance = RecordProductionRunCompletion {
        output_pieces: MeasuredPieces::new(0).unwrap(),
        ..actuals.clone()
    };
    assert!(matches!(
        completer
            .record_production_run_completion(&key, &variance)
            .await,
        Err(ProductionRunError::Conflict(Some(
            RunConflict::QuantityVariance
        )))
    ));
    assert!(matches!(
        completer.production_run_completion(&key).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        completer
            .record_production_run_completion(&key, &actuals)
            .await,
        Err(ProductionRunError::Uncertain(Error::Transport(())))
    ));
    let saved = completer.production_run_completion(&key).await.unwrap();
    assert_eq!(saved.run, instructions.run);
    assert_eq!(
        completer
            .record_production_run_completion(&key, &actuals)
            .await
            .unwrap(),
        RunWriteOutcome::Replayed(saved)
    );
    release_server.abort();
    completion_server.abort();
    fs::write(
        std::env::var("SDK_MANUFACTURING_WIRE").unwrap(),
        serde_json::to_vec(&wire.into_inner()).unwrap(),
    )
    .unwrap();
}
