use erp4us_documents::{
    AuditQuery, Bytes, Client, DirectoryQuery, DocumentPatch, Error, HeaderValue, MailExtraction,
    MediaType, NewDocument, OwnerDecision, Peer, Reference, ReferenceOwner, Scope, Sha256,
    StageUpload, UploadState, UploadTarget, Write,
};
use serde_json::{Value, json};
use std::{num::NonZeroU64, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};
use uuid::Uuid;

const ROOT: &str = "/v1/documents";
const AUTH: &str = "Bearer synthetic-documents-caller";
const FILE: &[u8] = b"%PDF-1.4\0\xff\r\n%%EOF";
const NOW: &str = "2026-12-13T10:01:00Z";
const MAX_FILE: usize = 1024;
const GRANT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn native_mail_media_types_use_exact_wire_values() {
    for (media, wire) in [
        (MediaType::Eml, "message/rfc822"),
        (MediaType::Msg, "application/vnd.ms-outlook"),
        (MediaType::Pdf, "application/pdf"),
    ] {
        assert_eq!(media.as_str(), wire);
        assert_eq!(serde_json::to_value(media).unwrap(), json!(wire));
        assert_eq!(
            serde_json::from_value::<MediaType>(json!(wire)).unwrap(),
            media
        );
    }
    for unsupported in [
        "message/rfc822; charset=utf-8",
        "application/x-msg",
        "application/octet-stream",
    ] {
        assert!(serde_json::from_value::<MediaType>(json!(unsupported)).is_err());
    }
}

fn id(number: u128) -> Uuid {
    Uuid::from_u128(number)
}

fn scope() -> Scope {
    Scope {
        tenant_id: id(1),
        organization_id: id(2),
    }
}

fn reference() -> Reference {
    Reference {
        kind: "article".into(),
        id: id(3),
    }
}

fn upload_id() -> Uuid {
    id(4)
}
fn document_id() -> Uuid {
    id(5)
}
fn download_id() -> Uuid {
    id(6)
}

fn upload_path() -> String {
    format!("{ROOT}/uploads/{}", upload_id())
}
fn document_path() -> String {
    format!("{ROOT}/{}", document_id())
}

fn declaration() -> StageUpload {
    StageUpload {
        command_id: "motor-rev-a".into(),
        target: UploadTarget::NewDocument {
            document: NewDocument {
                title: "Test motor datasheet".into(),
                description: None,
                category: None,
                references: vec![reference()],
            },
        },
        file_name: "datasheet.pdf".into(),
        media_type: MediaType::Pdf,
        size_bytes: NonZeroU64::new(FILE.len() as u64).unwrap(),
        sha256: Sha256::digest(FILE),
    }
}

fn upload(state: &str) -> Value {
    json!({
        "upload_id": upload_id(), "document_id": document_id(), "state": state,
        "expected_version": 0, "file_name": "datasheet.pdf", "media_type": "application/pdf",
        "size_bytes": FILE.len(), "sha256": Sha256::digest(FILE).as_str(),
        "content_path": format!("{}/content", upload_path()), "expires_at": NOW,
        "version": (state == "released").then_some(1), "reason": null,
    })
}

fn version() -> Value {
    json!({
        "document_id": document_id(), "version": 1, "file_name": "datasheet.pdf",
        "media_type": "application/pdf", "size_bytes": FILE.len(),
        "sha256": Sha256::digest(FILE).as_str(), "released_at": NOW, "released_by": id(8),
    })
}

#[tokio::test]
async fn mail_evidence_binds_the_exact_version_order_and_scoped_hash() {
    let order = id(7);
    let number = NonZeroU64::new(1).unwrap();
    let version_path = format!("{}/versions/{number}", document_path());
    let mail_path = format!("{version_path}/purchase-orders/{order}/mail-evidence");
    let mut version_json = version();
    version_json["media_type"] = json!("message/rfc822");
    let wire = json!({
        "document_id": document_id(), "purchase_order_id": order, "version": 1,
        "sha256": version_json["sha256"], "media_type": "message/rfc822",
        "status": "text_available", "mime_part": 2, "text": "Supplier: FIXTURE\r\nDelivery date: 2028-02-29",
    });
    let mut steps = vec![Step {
        path: version_path,
        request: Request::Get,
        response: json_response(200, version_json),
    }];
    for (field, invalid) in [
        ("purchase_order_id", json!(id(9))),
        ("document_id", json!(id(9))),
        ("version", json!(2)),
        ("sha256", json!("0".repeat(64))),
        ("media_type", json!("application/vnd.ms-outlook")),
        ("mime_part", json!(33)),
        ("status", json!("ambiguous_plain_text")),
        ("text", json!("ä".repeat(2049))),
        ("text", json!("x\n".repeat(33))),
        ("text", json!("text\0")),
    ] {
        let mut malformed = wire.clone();
        malformed[field] = invalid;
        steps.push(Step {
            path: mail_path.clone(),
            request: Request::Get,
            response: json_response(200, malformed),
        });
    }
    let invalid_count = steps.len() - 1;
    steps.push(Step {
        path: mail_path.clone(),
        request: Request::Get,
        response: response(
            200,
            "Content-Type: application/json\r\n",
            &serde_json::to_vec(&wire).unwrap(),
        ),
    });
    steps.push(Step {
        path: mail_path.clone(),
        request: Request::Get,
        response: json_response(200, wire.clone()),
    });
    for status in ["ambiguous_plain_text", "unsupported_media_type"] {
        let mut unusable = wire.clone();
        unusable["status"] = json!(status);
        let members = unusable.as_object_mut().unwrap();
        members.remove("mime_part");
        members.remove("text");
        steps.push(Step {
            path: mail_path.clone(),
            request: Request::Get,
            response: json_response(200, unusable),
        });
    }
    let (peer, server) = server(steps).await;
    let bearer = HeaderValue::from_static(AUTH);
    let client = Client::new(&peer, &bearer, scope(), MAX_FILE).unwrap();
    let foreign = Client::new(
        &peer,
        &bearer,
        Scope {
            organization_id: id(42),
            ..scope()
        },
        MAX_FILE,
    )
    .unwrap();
    let version = client.version(document_id(), number).await.unwrap();
    assert_eq!(
        foreign.purchase_order_mail_evidence(&version, order).await,
        Err(Error::ScopeMismatch),
    );
    assert_eq!(
        client
            .purchase_order_mail_evidence(&version, Uuid::nil())
            .await,
        Err(Error::InvalidRequest),
    );
    for _ in 0..=invalid_count {
        assert_eq!(
            client.purchase_order_mail_evidence(&version, order).await,
            Err(Error::InvalidResponse),
        );
    }
    let evidence = client
        .purchase_order_mail_evidence(&version, order)
        .await
        .unwrap();
    let MailExtraction::TextAvailable(text) = &evidence.evidence().extraction else {
        panic!("expected unmodified text");
    };
    assert_eq!(text.mime_part.get(), 2);
    assert_eq!(
        text.as_str(),
        "Supplier: FIXTURE\r\nDelivery date: 2028-02-29"
    );
    assert!(!format!("{evidence:?}").contains("FIXTURE"));
    for expected in [
        MailExtraction::AmbiguousPlainText,
        MailExtraction::UnsupportedMediaType,
    ] {
        let unusable = client
            .purchase_order_mail_evidence(&version, order)
            .await
            .unwrap();
        assert_eq!(unusable.evidence().extraction, expected);
    }
    server.await.unwrap();
}

fn document() -> Value {
    json!({
        "document_id": document_id(), "title": "Motor datasheet", "description": null, "category": null,
        "revision": 8, "current": {
            "version": 1, "file_name": "datasheet.pdf", "media_type": "application/pdf", "size_bytes": FILE.len(),
        },
        "references": [{"kind": "article", "id": reference().id, "linked_at": NOW}],
        "created_at": NOW, "updated_at": NOW,
    })
}

fn grant() -> Value {
    json!({"grant": GRANT, "redeem_path": format!("{ROOT}/downloads/{}", download_id()), "expires_at": NOW})
}

enum Request {
    Get,
    EmptyPost,
    Json(Value),
    Patch(Value),
    Delete,
    Pdf,
}

struct Step {
    path: String,
    request: Request,
    response: Vec<u8>,
}

fn response(status: u16, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut wire = format!(
        "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
        body.len(),
    )
    .into_bytes();
    wire.extend_from_slice(body);
    wire
}

fn json_response(status: u16, body: Value) -> Vec<u8> {
    response(
        status,
        "Content-Type: application/json\r\nCache-Control: no-store\r\n",
        &serde_json::to_vec(&body).unwrap(),
    )
}

fn target_parts(target: &str) -> (&str, Vec<&str>) {
    let Some((path, query)) = target.split_once('?') else {
        return (target, Vec::new());
    };
    let mut parameters: Vec<_> = query.split('&').collect();
    parameters.sort_unstable();
    (path, parameters)
}

async fn server(steps: Vec<Step>) -> (Peer, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let peer = Peer::new(&address, &address, Duration::from_secs(3)).unwrap();
    let task = tokio::spawn(async move {
        for step in steps {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut input = Vec::new();
            let header_end = loop {
                let mut chunk = [0; 4096];
                let read = socket.read(&mut chunk).await.unwrap();
                assert!(read > 0);
                input.extend_from_slice(&chunk[..read]);
                if let Some(end) = input.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let (method, content_type) = match &step.request {
                Request::Get => ("GET", None),
                Request::EmptyPost => ("POST", None),
                Request::Json(_) => ("POST", Some("application/json")),
                Request::Patch(_) => ("PATCH", Some("application/json")),
                Request::Delete => ("DELETE", None),
                Request::Pdf => ("PUT", Some("application/pdf")),
            };
            let headers = std::str::from_utf8(&input[..header_end]).unwrap();
            let mut lines = headers.lines();
            let mut request_line = lines.next().unwrap().split_whitespace();
            assert_eq!(request_line.next(), Some(method));
            assert_eq!(
                target_parts(request_line.next().unwrap()),
                target_parts(&step.path)
            );
            assert_eq!(request_line.next(), Some("HTTP/1.1"));
            assert_eq!(request_line.next(), None);
            let values = |name| {
                lines
                    .clone()
                    .filter_map(|line| {
                        let (key, value) = line.split_once(": ")?;
                        key.eq_ignore_ascii_case(name).then_some(value)
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(values("authorization"), [AUTH]);
            assert_eq!(values("x-erp4us-tenant"), [scope().tenant_id.to_string()]);
            assert_eq!(
                values("x-erp4us-organization"),
                [scope().organization_id.to_string()]
            );
            assert_eq!(values("content-type").first().copied(), content_type);
            let length = values("content-length")
                .first()
                .map_or(0, |len| len.parse().unwrap());
            let mut rest = vec![0; (header_end + length).saturating_sub(input.len())];
            socket.read_exact(&mut rest).await.unwrap();
            input.extend(rest);
            let body = &input[header_end..];
            match step.request {
                Request::Get | Request::EmptyPost | Request::Delete => assert!(body.is_empty()),
                Request::Pdf => assert_eq!(body, FILE),
                Request::Json(value) | Request::Patch(value) => {
                    assert_eq!(serde_json::from_slice::<Value>(body).unwrap(), value)
                }
            }
            socket.write_all(&step.response).await.unwrap();
        }
    });
    (peer, task)
}

#[tokio::test]
async fn scoped_metadata_and_links_validate_mutation_receipts() {
    let revision = NonZeroU64::new(8).unwrap();
    let other = Reference {
        kind: "fixture-record".into(),
        id: id(20),
    };
    let (peer, task) = server(vec![
        Step {
            path: document_path(),
            request: Request::Patch(json!({"expected_revision":8,"description":"","category":""})),
            response: response(409, "", b"untrusted body"),
        },
        Step {
            path: format!("{}/links", document_path()),
            request: Request::Json(json!({"expected_revision":8,"reference":other})),
            response: json_response(200, document()), // Does not contain the added link.
        },
        Step {
            path: format!(
                "{}/links/{}/{}?expected_revision=8",
                document_path(),
                other.kind,
                other.id
            ),
            request: Request::Delete,
            response: json_response(200, document()), // Did not advance the revision.
        },
        Step {
            path: format!("{}/audit?limit=1", document_path()),
            request: Request::Get,
            response: json_response(200, json!({"items":[], "next_cursor":""})),
        },
    ])
    .await;
    let bearer = HeaderValue::from_static(AUTH);
    let client = Client::new(&peer, &bearer, scope(), MAX_FILE).unwrap();
    let patch = DocumentPatch {
        expected_revision: revision,
        title: None,
        description: Some(String::new()),
        category: Some(String::new()),
    };
    assert_eq!(
        client.patch_document(document_id(), &patch).await,
        Err(Error::OwnerStatus(409))
    );
    let invalid = Reference {
        kind: "fixture/record".into(),
        id: other.id,
    };
    assert_eq!(
        client.remove_link(document_id(), revision, &invalid).await,
        Err(Error::InvalidRequest)
    );
    assert_eq!(
        client.add_link(document_id(), revision, &other).await,
        Err(Error::InvalidResponse)
    );
    assert_eq!(
        client.remove_link(document_id(), revision, &other).await,
        Err(Error::InvalidResponse)
    );
    assert_eq!(
        client
            .audit(
                document_id(),
                &AuditQuery {
                    limit: Some(1),
                    cursor: None
                }
            )
            .await,
        Err(Error::InvalidResponse)
    );
    task.await.unwrap();
}

#[tokio::test]
async fn reference_owner_distinguishes_read_attach_denial_and_dependency_failure() {
    let record = Reference {
        kind: "fixture-record".into(),
        id: id(19),
    };
    let read = format!("/v1/records/{}", record.id);
    let attach = format!("{read}/attach");
    let (peer, task) = server(
        [
            (&read, 200),
            (&read, 200),
            (&attach, 403),
            (&read, 404),
            (&read, 200),
            (&attach, 200),
            (&read, 200),
            (&attach, 204),
            (&read, 302),
        ]
        .into_iter()
        .map(|(path, status)| Step {
            path: path.clone(),
            request: Request::Get,
            response: response(status, "", b""),
        })
        .collect(),
    )
    .await;
    let bearer = HeaderValue::from_static(AUTH);
    let read_template = "/v1/records/{id}";
    let attach_template = "/v1/records/{id}/attach";
    let owner =
        ReferenceOwner::new(&peer, &record.kind, read_template, Some(attach_template)).unwrap();
    let read_only = ReferenceOwner::new(&peer, &record.kind, read_template, None).unwrap();
    for bad in [
        read_template,
        "/v1/records/{id}?attach=true",
        "/v1/records/{id}/{id}",
        "/v1/../{id}",
    ] {
        assert!(matches!(
            ReferenceOwner::new(&peer, &record.kind, read_template, Some(bad)),
            Err(Error::InvalidRequest)
        ));
    }
    assert_eq!(
        read_only.check_attach(&bearer, scope(), &record).await,
        OwnerDecision::Hidden
    );
    assert_eq!(
        owner.check_read(&bearer, scope(), &reference()).await,
        OwnerDecision::Hidden
    );
    assert_eq!(
        read_only.check_read(&bearer, scope(), &record).await,
        OwnerDecision::Allowed
    );
    for decision in [
        OwnerDecision::Hidden,
        OwnerDecision::Hidden,
        OwnerDecision::Unavailable,
        OwnerDecision::Allowed,
    ] {
        assert_eq!(
            owner.check_attach(&bearer, scope(), &record).await,
            decision
        );
    }
    assert_eq!(
        owner.check_read(&bearer, scope(), &record).await,
        OwnerDecision::Unavailable
    );
    task.await.unwrap();
}

#[tokio::test]
async fn lost_stage_put_and_finalize_responses_require_explicit_recovery() {
    let stage = declaration();
    let body = serde_json::to_value(&stage).unwrap();
    assert_eq!(
        body["document"]["references"],
        json!([{"id": reference().id, "kind": "article"}])
    );
    assert_eq!(body["sha256"], Sha256::digest(FILE).as_str());
    assert!(body.get("expected_version").is_none());
    let mut current = document();
    current["current"]["version"] = json!(2); // replay still returns version 1
    let (peer, task) = server(vec![
        Step {
            path: format!("{ROOT}/uploads"),
            request: Request::Json(body.clone()),
            response: vec![],
        },
        Step {
            path: format!("{ROOT}/uploads"),
            request: Request::Json(body),
            response: json_response(200, upload("staged")),
        },
        Step {
            path: format!("{}/content", upload_path()),
            request: Request::Pdf,
            response: vec![],
        },
        Step {
            path: upload_path(),
            request: Request::Get,
            response: json_response(200, upload("stored")),
        },
        Step {
            path: format!("{}/finalize", upload_path()),
            request: Request::EmptyPost,
            response: vec![],
        },
        Step {
            path: upload_path(),
            request: Request::Get,
            response: json_response(200, upload("released")),
        },
        Step {
            path: format!("{}/finalize", upload_path()),
            request: Request::EmptyPost,
            response: json_response(200, json!({"document": current, "version": version()})),
        },
    ])
    .await;
    let bearer = HeaderValue::from_static(AUTH);
    let client = Client::new(&peer, &bearer, scope(), MAX_FILE).unwrap();
    assert!(matches!(
        client.stage(&stage).await,
        Err(Error::Transport(_))
    ));
    let Write::Replayed(staged) = client.stage(&stage).await.unwrap() else {
        panic!("expected stage replay")
    };
    assert_eq!(staged.evidence().state, UploadState::Staged);

    let wrong = Client::new(
        &peer,
        &bearer,
        Scope {
            organization_id: id(70),
            ..scope()
        },
        MAX_FILE,
    )
    .unwrap();
    assert_eq!(wrong.finalize(&staged).await, Err(Error::ScopeMismatch));
    assert_eq!(
        client
            .put_content(&staged, Bytes::from(vec![0; FILE.len()]))
            .await,
        Err(Error::ContentMismatch)
    );
    assert!(matches!(
        client.put_content(&staged, Bytes::from_static(FILE)).await,
        Err(Error::Transport(_))
    ));
    let stored = client.get_upload(upload_id()).await.unwrap();
    assert_eq!(stored.evidence().state, UploadState::Stored);
    assert!(matches!(
        client.finalize(&stored).await,
        Err(Error::Transport(_))
    ));
    let released = client.get_upload(upload_id()).await.unwrap();
    assert_eq!(released.evidence().version.unwrap().get(), 1);
    let Write::Replayed(result) = client.finalize(&released).await.unwrap() else {
        panic!("expected release replay")
    };
    assert_eq!(result.document.current.version.get(), 2);
    assert_eq!(result.version.evidence().sha256, stage.sha256);
    task.await.unwrap();
}

#[tokio::test]
async fn rejects_invalid_request_and_strict_response_shapes() {
    let mut missing = upload("staged");
    missing.as_object_mut().unwrap().remove("reason");
    let mut malicious_path = upload("staged");
    malicious_path["content_path"] = json!("https://other.invalid/private");
    let mut foreign_id = upload("staged");
    foreign_id["upload_id"] = json!(id(9));
    let mut unknown = upload("staged");
    unknown["storage_key"] = json!("synthetic");
    let mut invalid_digest = upload("staged");
    invalid_digest["sha256"] = json!("F".repeat(64));
    let mut invalid_time = upload("staged");
    invalid_time["expires_at"] = json!("tomorrow");
    let mut invalid_state = upload("unknown");
    invalid_state["version"] = json!(1);
    let bodies = [
        missing,
        malicious_path,
        foreign_id,
        unknown,
        invalid_digest,
        invalid_time,
        invalid_state,
    ];
    let count = bodies.len();
    let (peer, task) = server(
        bodies
            .into_iter()
            .map(|body| Step {
                path: upload_path(),
                request: Request::Get,
                response: json_response(200, body),
            })
            .collect(),
    )
    .await;
    let bearer = HeaderValue::from_static(AUTH);
    let client = Client::new(&peer, &bearer, scope(), MAX_FILE).unwrap();
    let small_client = Client::new(&peer, &bearer, scope(), 1).unwrap();
    let mut bad = declaration();
    bad.command_id = "bad / key".into();
    assert_eq!(client.stage(&bad).await, Err(Error::InvalidRequest));
    assert_eq!(
        small_client.stage(&declaration()).await,
        Err(Error::ContentLimit)
    );
    assert_eq!(
        client.get_upload(Uuid::nil()).await,
        Err(Error::InvalidRequest)
    );
    for _ in 0..count {
        assert_eq!(
            client.get_upload(upload_id()).await,
            Err(Error::InvalidResponse)
        );
    }
    task.await.unwrap();
}

#[tokio::test]
async fn linked_directory_encodes_filters_and_preserves_empty_page_cursor() {
    let query = DirectoryQuery {
        q: Some("motor + %".into()),
        reference: Some(reference()),
        ..DirectoryQuery::default()
    };
    let path = format!(
        "{ROOT}?entity_id={}&entity_kind=article&limit=25&q=motor+%2B+%25",
        reference().id
    );
    let mut unrelated = document();
    unrelated["references"][0]["id"] = json!(id(9));
    let (peer, task) = server(vec![
        Step {
            path: path.clone(),
            request: Request::Get,
            response: json_response(200, json!({"items":[], "next_cursor":"opaque"})),
        },
        Step {
            path: path.clone(),
            request: Request::Get,
            response: json_response(200, json!({"items":[unrelated],"next_cursor":null})),
        },
        Step {
            path,
            request: Request::Get,
            response: json_response(403, json!({"status":403,"detail":"synthetic"})),
        },
    ])
    .await;
    let bearer = HeaderValue::from_static(AUTH);
    let client = Client::new(&peer, &bearer, scope(), MAX_FILE).unwrap();
    let page = client.directory(&query).await.unwrap();
    assert!(page.items.is_empty());
    assert_eq!(page.next_cursor.as_deref(), Some("opaque"));
    assert_eq!(client.directory(&query).await, Err(Error::InvalidResponse));
    assert_eq!(client.directory(&query).await, Err(Error::OwnerStatus(403)));
    task.await.unwrap();
}

#[tokio::test]
async fn grant_redemption_checks_relative_target_headers_and_exact_content() {
    let version_path = format!("{}/versions/1", document_path());
    let grant_path = format!("{version_path}/download-grants");
    let redeem_path = format!("{ROOT}/downloads/{}", download_id());
    let mut external = grant();
    external["redeem_path"] = json!(format!("//other.invalid{redeem_path}"));
    let headers = format!(
        "Content-Type: application/pdf\r\nCache-Control: no-store\r\n\
        X-Content-Type-Options: nosniff\r\nContent-Disposition: attachment; filename=\"datasheet.pdf\"\r\n\
        X-Document-Sha256: {}\r\n",
        Sha256::digest(FILE).as_str()
    );
    let mut corrupt = FILE.to_vec();
    corrupt[4] ^= 0x80;
    let oversized = vec![0; FILE.len() + 1];
    let mut steps = vec![
        Step {
            path: version_path,
            request: Request::Get,
            response: json_response(200, version()),
        },
        Step {
            path: grant_path.clone(),
            request: Request::EmptyPost,
            response: json_response(201, external),
        },
        Step {
            path: grant_path,
            request: Request::EmptyPost,
            response: json_response(201, grant()),
        },
    ];
    for wire in [
        response(200, &headers, FILE),
        response(
            200,
            &(headers.clone() + "X-Content-Type-Options: nosniff\r\n"),
            FILE,
        ),
        response(200, &headers.replace("application/pdf", "text/plain"), FILE),
        response(200, &headers, &corrupt),
        response(200, &headers, &oversized),
        response(200, &headers, &FILE[..FILE.len() - 1]),
        response(410, "", b""),
    ] {
        steps.push(Step {
            path: redeem_path.clone(),
            request: Request::Json(json!({"grant":GRANT})),
            response: wire,
        });
    }
    let (peer, task) = server(steps).await;
    let bearer = HeaderValue::from_static(AUTH);
    let client = Client::new(&peer, &bearer, scope(), MAX_FILE).unwrap();
    let historical = client
        .version(document_id(), NonZeroU64::MIN)
        .await
        .unwrap();
    let foreign_tenant = Client::new(
        &peer,
        &bearer,
        Scope {
            tenant_id: id(42),
            ..scope()
        },
        MAX_FILE,
    )
    .unwrap();
    assert!(matches!(
        foreign_tenant.create_download_grant(&historical).await,
        Err(Error::ScopeMismatch)
    ));
    assert!(matches!(
        client.create_download_grant(&historical).await,
        Err(Error::InvalidResponse)
    ));
    let grant = client.create_download_grant(&historical).await.unwrap();
    assert!(!format!("{grant:?}").contains(GRANT));
    assert_eq!(grant.redeem().await.unwrap(), FILE);
    assert_eq!(grant.redeem().await, Err(Error::InvalidResponse));
    assert_eq!(grant.redeem().await, Err(Error::ContentMismatch));
    assert_eq!(grant.redeem().await, Err(Error::ContentMismatch));
    assert!(matches!(grant.redeem().await, Err(Error::Transport(_))));
    assert_eq!(grant.redeem().await, Err(Error::ContentMismatch));
    assert_eq!(grant.redeem().await, Err(Error::OwnerStatus(410)));
    task.await.unwrap();
}
