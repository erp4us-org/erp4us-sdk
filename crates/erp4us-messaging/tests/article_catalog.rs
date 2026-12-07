//! Independent, test-only reader for the synthetic Master Data HTTP exchanges.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const FIXTURE: &str = include_str!("../../../contracts/examples/article-catalog.json");

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct ArticleRow {
    id: Uuid,
    sku: String,
    name: String,
    revision: u32,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged)]
enum Position {
    After(String),
    End,
}

#[derive(Debug, Deserialize, Serialize)]
struct Page {
    items: Vec<ArticleRow>,
    next_after: Position,
}

#[derive(Debug, Deserialize, Serialize)]
struct Detail {
    #[serde(flatten)]
    row: ArticleRow,
    tenant_id: Uuid,
    organization_id: Uuid,
    created_by: Uuid,
    schema_version: u32,
    created_at: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Problem {
    status: u16,
    detail: String,
}

fn read_page(exchange: &Value) -> Page {
    assert_eq!(exchange["status"], 200);
    assert_eq!(exchange["contentType"], "application/json");
    let page: Page = serde_json::from_value(exchange["body"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&page).unwrap(), exchange["body"]);
    page
}

#[test]
fn scoped_pages_continue_by_exclusive_sku_and_open_the_existing_article() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    assert_eq!(fixture["method"], "GET");
    assert_eq!(fixture["path"], "/v1/articles");
    let pages = &fixture["pages"];
    let first = read_page(&pages["first"]);
    let next = read_page(&pages["next"]);
    let skus: Vec<_> = first
        .items
        .iter()
        .chain(&next.items)
        .map(|row| row.sku.as_str())
        .collect();
    assert_eq!(skus, ["NM-1000", "NM-1100", "NM-1200"]);
    assert_eq!(first.items.len(), 2);
    assert_eq!(
        first.next_after,
        Position::After(first.items.last().unwrap().sku.clone())
    );
    let mut continuation = pages["first"]["query"].clone();
    continuation["after"] = serde_json::to_value(first.next_after).unwrap();
    assert_eq!(pages["next"]["query"], continuation);
    assert_eq!(next.next_after, Position::End);

    let exact = read_page(&pages["exact"]);
    assert_eq!(exact.items.as_slice(), &first.items[1..]);
    assert_eq!(exact.next_after, Position::End);
    assert_eq!(
        pages["exact"]["query"],
        json!({"sku_prefix": "NM-1", "name": exact.items[0].name})
    );

    let exchange = &fixture["detail"];
    assert_eq!(exchange["status"], 200);
    assert_eq!(exchange["contentType"], "application/json");
    let detail: Detail = serde_json::from_value(exchange["body"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&detail).unwrap(), exchange["body"]);
    assert_eq!(detail.row, exact.items[0]);
    assert_eq!(detail.schema_version, 1);
    assert_eq!(exchange["path"], format!("/v1/articles/{}", detail.row.id));
    for (header, expected) in [
        ("X-Erp4us-Tenant", detail.tenant_id),
        ("X-Erp4us-Organization", detail.organization_id),
    ] {
        let selector: Uuid = serde_json::from_value(fixture["headers"][header].clone()).unwrap();
        assert!(!selector.is_nil());
        assert_eq!(selector, expected);
    }
}

#[test]
fn empty_success_is_distinct_from_unavailable() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let pages = &fixture["pages"];
    for name in ["empty", "wrongPrefix"] {
        let empty = read_page(&pages[name]);
        assert!(empty.items.is_empty());
        assert_eq!(empty.next_after, Position::End);
    }
    let unavailable = &pages["unavailable"];
    assert_eq!(unavailable["query"], pages["empty"]["query"]);
    assert_eq!(unavailable["status"], 503);
    assert_eq!(unavailable["contentType"], "application/problem+json");
    let problem: Problem = serde_json::from_value(unavailable["body"].clone()).unwrap();
    assert_eq!(problem.status, 503);
    assert_eq!(serde_json::to_value(&problem).unwrap(), unavailable["body"]);
    assert!(serde_json::from_value::<Page>(unavailable["body"].clone()).is_err());
    assert!(serde_json::from_value::<Problem>(pages["empty"]["body"].clone()).is_err());
    assert!(serde_json::from_value::<Page>(json!({"items": []})).is_err());
}
