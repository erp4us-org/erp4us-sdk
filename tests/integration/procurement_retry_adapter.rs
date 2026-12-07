//! Test-only attachment to the pinned Procurement HTTP module in a disposable archive.

use super::*;
use crate::purchase_store::{BATCHES, tests::receipt_fixture};
use mongodb::{Client, bson::Document};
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
    db.collection::<Document>(BATCHES)
        .insert_one(issued)
        .await
        .unwrap();
    let batch = terms.purchases().get(scope, plan).await.unwrap();
    let source = batch.receipt_source().unwrap();
    let entry = &source.lines[0];
    let line = batch
        .issued_line(entry.purchase_order_id, entry.purchase_line_id)
        .unwrap()
        .unwrap();
    let seed = json!({
        "tenant_id": scope.tenant_id,
        "organization_id": scope.organization_id,
        "plan_id": plan,
        "purchase_order_id": line.purchase_order_id,
        "purchase_line_id": line.purchase_line_id,
        "supplier_id": line.supplier.id,
        "supplier_code": line.supplier.code,
        "confirmed_pieces": line.ordered_pieces,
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
    assert!(passed, "standalone retry fixture failed");
}
