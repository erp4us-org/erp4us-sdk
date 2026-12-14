use erp4us_diagnostics::configured::{
    Candidate, CandidateRelation, CatalogId, Gap, LogPage, LogState, Measurement,
    ReplicaObservation, ReplicaState, RuntimeState, ServiceState, VersionsState,
};
use erp4us_diagnostics::{Client, Error, HeaderValue, LogLimit, ServiceReadiness};

use super::now_ms;

pub async fn denials(client: &Client<'_>, bearer: &[HeaderValue]) {
    let [
        _,
        runtime,
        logs,
        _,
        _,
        tenant,
        expired,
        _,
        services,
        _,
        configured,
        demo,
    ] = bearer
    else {
        panic!("expected configured Diagnostics principals");
    };
    let worker = CatalogId::try_from("worker".to_owned()).unwrap();
    assert!(client.runtime(demo).await.is_ok());
    for (actor, expected) in [
        (runtime, Error::Forbidden),
        (services, Error::Forbidden),
        (logs, Error::Forbidden),
        (tenant, Error::Forbidden),
        (demo, Error::Forbidden),
        (expired, Error::Unauthenticated),
    ] {
        assert_eq!(client.configured_runtime(actor).await.err(), Some(expected));
    }
    for (actor, expected) in [
        (configured, Error::Forbidden),
        (tenant, Error::Forbidden),
        (demo, Error::Forbidden),
        (expired, Error::Unauthenticated),
    ] {
        assert_eq!(
            client
                .configured_logs(actor, &worker, LogLimit::MAX, None)
                .await
                .err(),
            Some(expected)
        );
    }
}

fn page(state: LogState<'_>) -> &LogPage {
    let LogState::Available { page, .. } = state else {
        panic!("expected an available configured event page");
    };
    page
}

pub async fn step(
    name: &str,
    client: &Client<'_>,
    bearer: &[HeaderValue],
    prior: &mut Option<erp4us_diagnostics::configured::LogReport>,
) {
    let [
        _,
        _,
        logs,
        _,
        other_logs,
        _,
        _,
        _,
        _,
        databases,
        configured,
        _,
    ] = bearer
    else {
        panic!("expected configured Diagnostics principals");
    };
    let worker = CatalogId::try_from("worker".to_owned()).unwrap();
    let mongo = CatalogId::try_from("mongo".to_owned()).unwrap();
    let stopped = CatalogId::try_from("stopped".to_owned()).unwrap();
    let unknown = CatalogId::try_from("worker-process".to_owned()).unwrap();
    let one = LogLimit::new(1).unwrap();
    let inventory = client.configured_runtime(configured).await.unwrap();
    let report = client
        .configured_logs(logs, &worker, one, None)
        .await
        .unwrap();
    let now = now_ms();
    match name {
        "initial" => {
            denials(client, bearer).await;
            assert!(matches!(inventory.state_at(now), RuntimeState::Unsupported));
            assert!(matches!(report.state_at(now), LogState::Unsupported));
            assert_eq!(report.expires_at_unix_ms(), None);
        }
        "v2-missing" | "v2-foreign" => {
            assert!(matches!(inventory.state_at(now), RuntimeState::Unavailable));
            assert!(matches!(
                report.state_at(now),
                LogState::Unavailable { gap: None }
            ));
        }
        "v2-pending" => {
            assert!(matches!(
                report.state_at(now),
                LogState::Pending(window) if window.gap == Gap::ObserverStarted
                    && window.started_at_unix_ms == window.through_unix_ms
            ));
        }
        "v2-fresh" => {
            let RuntimeState::Fresh { window, services } = inventory.state_at(now) else {
                panic!("expected fresh configured inventory");
            };
            let [diagnostics, mongo_row, stopped_row, worker_row] = services else {
                panic!("expected only catalog IDs");
            };
            assert_eq!(diagnostics.id.as_str(), "diagnostics");
            assert_eq!(mongo_row.id, mongo);
            assert_eq!(mongo_row.state, ServiceState::Unsupported);
            assert_eq!(stopped_row.id, stopped);
            assert_eq!(stopped_row.state, ServiceState::Absent);
            assert_eq!(worker_row.id, worker);
            assert_eq!(worker_row.state, ServiceState::Present);
            let [
                ReplicaObservation::Observed(running),
                ReplicaObservation::Observed(exited),
            ] = worker_row.instances.as_slice()
            else {
                panic!("expected two observed replicas");
            };
            assert_eq!((running.replica, exited.replica), (1, 2));
            assert_eq!(running.state, ReplicaState::Running);
            assert_eq!(running.uptime_ms, Some(60_000));
            assert_eq!(running.restart_count, Measurement::Available { value: 0 });
            assert_eq!(running.cpu_percent, Measurement::Available { value: 0.0 });
            assert_eq!(running.memory_bytes, Measurement::Available { value: 1024 });
            assert_eq!(
                running.memory_limit_bytes,
                Measurement::Available { value: 8192 }
            );
            assert_eq!(
                running.writable_layer_bytes,
                Measurement::Available { value: 4096 }
            );
            assert_eq!(running.volume_mount_count, 1);
            assert_eq!(
                running.volume_used_bytes,
                Measurement::Unsupported { value: () }
            );
            assert_eq!(running.configured_image_tag.as_deref(), Some("9.9.9"));
            assert_eq!(
                running.image_config_digest.as_deref(),
                Some(format!("sha256:{}", "e".repeat(64)).as_str())
            );
            assert_eq!(exited.state, ReplicaState::Exited);
            assert_eq!(exited.uptime_ms, None);
            assert_eq!(exited.cpu_percent, Measurement::Exited { value: () });
            assert!(matches!(
                inventory.state_at(window.expires_at_unix_ms()),
                RuntimeState::Stale(_)
            ));
            assert!(matches!(
                inventory.versions_at(now),
                VersionsState::NotConfigured
            ));

            let catalog = client.services(configured).await.unwrap();
            let readiness = catalog
                .snapshot_at(now_ms())
                .unwrap()
                .iter()
                .find(|row| row.id == worker_row.id.as_str())
                .unwrap();
            assert_eq!(readiness.readiness, ServiceReadiness::Unknown);
            assert_eq!(readiness.version, None);
            let usage = client.databases(databases).await.unwrap();
            let [db] = usage.snapshot_at(now_ms()).unwrap().databases.as_slice() else {
                panic!("expected the allowlisted database");
            };
            assert_eq!(db.owner_service, worker_row.id.as_str());

            let newest = page(report.state_at(now));
            assert_eq!(newest.records.len(), 1);
            assert_eq!(newest.records[0].replica, 2);
            assert!(!newest.gap_before);
            let before = client
                .configured_logs(logs, &worker, one, newest.before_cursor.as_ref())
                .await
                .unwrap();
            let older = page(before.state_at(now_ms()));
            assert!(older.gap_before && older.before_cursor.is_none());
            assert_eq!(older.records.len(), 1);
            let record = &older.records[0];
            assert_eq!(record.replica, 1);
            assert_eq!(record.code, "job_ready");
            assert_eq!(
                record.correlation_id.unwrap().to_string(),
                "4e80d550-66c3-46cf-a3af-befa04b7dc40"
            );
            let next = client
                .configured_logs(logs, &worker, one, Some(&older.after_cursor))
                .await
                .unwrap();
            assert_eq!(page(next.state_at(now_ms())).records, newest.records);
            let empty = client
                .configured_logs(logs, &worker, one, Some(&newest.after_cursor))
                .await
                .unwrap();
            assert!(page(empty.state_at(now_ms())).records.is_empty());
            for (actor, service) in [(other_logs, &worker), (logs, &mongo)] {
                assert_eq!(
                    client
                        .configured_logs(actor, service, one, Some(&newest.after_cursor))
                        .await
                        .err(),
                    Some(Error::CursorGone)
                );
            }
            assert_eq!(
                client
                    .configured_logs(logs, &unknown, one, None)
                    .await
                    .err(),
                Some(Error::UnknownCatalogService)
            );
            let unsupported = client
                .configured_logs(logs, &mongo, one, None)
                .await
                .unwrap();
            assert!(matches!(
                unsupported.state_at(now_ms()),
                LogState::Unsupported
            ));
            let absent = client
                .configured_logs(logs, &stopped, one, None)
                .await
                .unwrap();
            assert!(matches!(absent.state_at(now_ms()), LogState::Absent(_)));
            assert!(matches!(
                report.state_at(report.expires_at_unix_ms().unwrap()),
                LogState::Stale
            ));
            *prior = Some(report);
        }
        "v2-reset" => assert!(matches!(
            report.state_at(now),
            LogState::Pending(window) if window.gap == Gap::SourceChanged
        )),
        "v2-recovered" => {
            assert!(matches!(
                report.state_at(now), LogState::Available { window, .. } if window.gap == Gap::SourceChanged
            ));
        }
        "v2-stale" => {
            assert!(matches!(inventory.state_at(now), RuntimeState::Stale(_)));
            assert!(matches!(report.state_at(now), LogState::Stale));
            let VersionsState::Available {
                observed_at_unix_ms,
                installed,
                candidate,
            } = inventory.versions_at(now)
            else {
                panic!("expected independent Platform release evidence");
            };
            assert_eq!(installed.platform_version, "0.1.0-alpha.1");
            assert!(matches!(
                candidate,
                Candidate::Verified {
                    relation: CandidateRelation::Newer,
                    ..
                }
            ));
            assert!(matches!(
                inventory.versions_at(observed_at_unix_ms + 30_000),
                VersionsState::Stale
            ));
        }
        _ => panic!("unknown configured runtime rehearsal step"),
    }
    if matches!(
        name,
        "v2-foreign" | "v2-reset" | "v2-recovered" | "v2-stale"
    ) {
        // These steps run immediately after the newest page, before its local expiry.
        let cursor = &page(prior.as_ref().unwrap().state_at(now)).after_cursor;
        assert_eq!(
            client
                .configured_logs(logs, &worker, one, Some(cursor))
                .await
                .err(),
            Some(Error::CursorGone)
        );
    }
}
