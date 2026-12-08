//! Test-only attachment to the pinned Procurement HTTP module in a disposable archive.

use super::*;
use crate::purchase_store::{BATCHES, tests::receipt_fixture};
use mongodb::{
    Client,
    bson::{Document, doc},
};
use serde_json::json;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

#[tokio::test]
#[ignore = "requires the SDK runner's disposable Mongo and client fixture"]
async fn pinned_supplier_confirmation_retry() {
    let uri = env::var("SDK_RETRY_MONGO_URI").unwrap();
    let db = Client::with_uri_str(uri)
        .await
        .unwrap()
        .default_database()
        .unwrap();
    let directory = env::var("ERP4US_TEST_IDENTITY_DIR").unwrap();
    let directory = Path::new(&directory);
    let auth = Auth::load(
        directory.join("identity-policy.json").to_str().unwrap(),
        directory.join("issuer-jwks.json").to_str().unwrap(),
    )
    .unwrap();
    let store = Store::new(db.clone());
    let terms = store.open_terms().await.unwrap();
    let (scope, plan, issued) = receipt_fixture();
    let batches = db.collection::<Document>(BATCHES);
    let key = doc! { "_id": issued.get_document("_id").unwrap().clone() };
    batches.insert_one(&issued).await.unwrap();
    let batch = terms.purchases().get(scope, plan).await.unwrap();
    let source = serde_json::to_value(batch.receipt_source().unwrap()).unwrap();
    let issuance = serde_json::to_value(&issued).unwrap();
    let saved = &issuance["approvedTerms"];
    let expected_request = json!({
        "date": "2027-03-14",
        "terms_revision": 1,
        "actor_id": "00000000-0000-0000-0000-000000000005",
    });
    let target = |revision, expected_request: Option<&serde_json::Value>| {
        let entry = source["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["sku"] == "NM-ENDPLATE" && row["revision"] == revision)
            .expect("exact issued SKU/material revision");
        let order_id = serde_json::from_value(entry["purchase_order_id"].clone()).unwrap();
        let line_id = serde_json::from_value(entry["purchase_line_id"].clone()).unwrap();
        let line = batch.issued_line(order_id, line_id).unwrap().unwrap();
        let stored_line = |lines: &serde_json::Value| {
            lines
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["sku"] == "NM-ENDPLATE" && row["revision"] == revision)
                .unwrap()
                .clone()
        };
        let order = issuance["batch"]["orders"]
            .as_array()
            .unwrap()
            .iter()
            .find(|order| order["order_id"] == entry["purchase_order_id"])
            .unwrap();
        let issued_line = stored_line(&order["lines"]);
        assert_eq!(issued_line["line_id"], entry["purchase_line_id"]);
        assert_eq!(issued_line.get("requested_delivery"), expected_request);
        assert_eq!(
            stored_line(&saved["terms"]["lines"]).get("requested_delivery"),
            expected_request
        );
        json!({
            "tenant_id": scope.tenant_id,
            "organization_id": scope.organization_id,
            "plan_id": plan,
            "purchase_order_id": order_id,
            "purchase_line_id": line_id,
            "supplier_id": line.supplier.id,
            "supplier_code": line.supplier.code,
            "confirmed_pieces": line.ordered_pieces,
            "line": line,
            "batch_id": batch.batch_id(),
            "issued_at": batch.issued_at().try_to_rfc3339_string().unwrap(),
            "requested_delivery": expected_request,
        })
    };
    let seed = json!({
        "dated": target("A", Some(&expected_request)),
        "legacy": target("B", None),
    });

    let router = supplier_confirmation_http::routes().with_state(Api {
        approvals: store.open_approvals().await.unwrap(),
        manual_drafts: store.open_manual_drafts().await.unwrap(),
        store,
        terms,
        budget_policy: None,
        auth,
        operations: Arc::new(Semaphore::new(MAX_OPERATIONS)),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let passed = tokio::task::spawn_blocking(move || {
        let mut client = Command::new(env::var_os("SDK_RETRY_PYTHON").unwrap())
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .arg("-B")
            .arg(env::var_os("SDK_RETRY_CLIENT").unwrap())
            .arg(address.to_string())
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        client
            .stdin
            .take()
            .unwrap()
            .write_all(seed.to_string().as_bytes())
            .unwrap();
        client.wait().unwrap().success()
    })
    .await
    .unwrap();
    server.abort();
    assert!(passed, "standalone Procurement fixture failed");
    // The full approved and issued snapshots (including provenance) survive
    // both lines' confirmation writes and all rejected or replayed commands.
    assert_eq!(batches.find_one(key).await.unwrap(), Some(issued));
}
