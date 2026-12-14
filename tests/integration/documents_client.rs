//! Built outside the SDK by documents_client.py against its exact Git revision.

mod documents_confirmation;

use documents_confirmation::Fixture as ConfirmationFixture;
use erp4us_documents::{
    AuditQuery, Bytes, Client, CreateCategory, DirectoryQuery, DirectorySort, Document,
    DocumentPatch, Error, HeaderValue, MediaType, NewDocument, OwnerDecision, Peer, Reference,
    ReferenceOwner, Released, Scope, Sha256, StageUpload, Upload, UploadState, UploadTarget,
    Version, Write,
};
use erp4us_procurement::PurchaseLineKey;
use std::{
    env, fs,
    io::{self, BufRead},
    num::NonZeroU64,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn pdf_declaration(command: &str, target: UploadTarget, bytes: &[u8]) -> StageUpload {
    StageUpload {
        command_id: command.into(),
        target,
        file_name: format!("{command}.pdf"),
        media_type: MediaType::Pdf,
        size_bytes: NonZeroU64::new(bytes.len() as u64).unwrap(),
        sha256: Sha256::digest(bytes),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(probe())
}

async fn probe() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [
        owner,
        dropping,
        master_data,
        tenant,
        org,
        other_tenant,
        other_org,
        max_bytes,
        article,
        other_article,
        first,
        second,
        eml,
        msg,
        buying,
        plan,
        purchase,
        line,
        commercial @ ..,
    ] = args.as_slice()
    else {
        return Err("expected fixture arguments".into());
    };
    let mut tokens = io::stdin().lock().lines();
    let author_token = HeaderValue::from_str(&tokens.next().ok_or("missing fixture author")??)?;
    let reader_token = HeaderValue::from_str(&tokens.next().ok_or("missing fixture reader")??)?;
    let auditor_token = HeaderValue::from_str(&tokens.next().ok_or("missing fixture auditor")??)?;
    let blind_token = HeaderValue::from_str(&tokens.next().ok_or("missing restricted reader")??)?;
    let scope = Scope {
        tenant_id: tenant.parse()?,
        organization_id: org.parse()?,
    };
    let peer = Peer::new(owner, owner, Duration::from_secs(8))?;
    let relay = Peer::new(dropping, dropping, Duration::from_secs(8))?;
    let master_data = Peer::new(master_data, master_data, Duration::from_secs(8))?;
    let max_content_bytes = max_bytes.parse()?;
    let author = Client::new(&peer, &author_token, scope, max_content_bytes)?;
    let interrupted = Client::new(&relay, &author_token, scope, max_content_bytes)?;
    let reader = Client::new(&peer, &reader_token, scope, max_content_bytes)?;
    let auditor = Client::new(&peer, &auditor_token, scope, max_content_bytes)?;
    let blind = Client::new(&peer, &blind_token, scope, max_content_bytes)?;
    let reference = Reference {
        kind: "article".into(),
        id: article.parse()?,
    };
    let other_reference = Reference {
        kind: reference.kind.clone(),
        id: other_article.parse()?,
    };
    let article_owner = ReferenceOwner::new(
        &master_data,
        "article",
        "/v1/articles/{id}",
        Some("/v1/articles/{id}/document-attach-check"),
    )?;
    assert_eq!(
        article_owner
            .check_read(&reader_token, scope, &reference)
            .await,
        OwnerDecision::Allowed
    );
    assert_eq!(
        article_owner
            .check_attach(&reader_token, scope, &reference)
            .await,
        OwnerDecision::Hidden
    );
    assert_eq!(
        article_owner
            .check_attach(&author_token, scope, &reference)
            .await,
        OwnerDecision::Allowed
    );
    assert_eq!(
        article_owner
            .check_attach(
                &author_token,
                Scope {
                    organization_id: other_org.parse()?,
                    ..scope
                },
                &reference
            )
            .await,
        OwnerDecision::Hidden
    );
    let first = Bytes::from(fs::read(first)?);
    let second = Bytes::from(fs::read(second)?);
    let initial = pdf_declaration(
        "motor-rev-a",
        UploadTarget::NewDocument {
            document: NewDocument {
                title: "Synthetic motor datasheet".into(),
                description: None,
                category: None,
                references: vec![reference.clone()],
            },
        },
        &first,
    );
    assert!(matches!(
        auditor.stage(&initial).await,
        Err(Error::OwnerStatus(403))
    ));
    let (released, first_release) =
        recover_release(&author, &interrupted, &initial, &first).await?;
    let upload_id = released.evidence().upload_id;
    let first_number = released
        .evidence()
        .version
        .ok_or("missing released version")?;
    let document_id = first_release.document.document_id;
    assert_eq!(first_number.get(), 1);
    assert_eq!(first_release.version.evidence().sha256, initial.sha256);
    assert_eq!(
        reader.version(document_id, first_number).await?,
        first_release.version
    );

    let revised = pdf_declaration(
        "motor-rev-b",
        UploadTarget::NewVersion {
            document_id,
            expected_version: first_number,
        },
        &second,
    );
    let Write::Created(staged_second) = author.stage(&revised).await? else {
        return Err("expected a fresh upload for the new version".into());
    };
    let stored_second = author.put_content(&staged_second, second.clone()).await?;
    let Write::Created(second_release) = author.finalize(&stored_second).await? else {
        return Err("expected a fresh immutable version".into());
    };
    assert_eq!(second_release.version.evidence().version.get(), 2);
    assert_eq!(second_release.version.evidence().sha256, revised.sha256);
    let current = reader.document(document_id).await?;
    assert_eq!(current, second_release.document);
    assert_eq!(
        author.finalize(&released).await?,
        Write::Replayed(erp4us_documents::Released {
            document: current.clone(),
            version: first_release.version.clone(),
        })
    );
    let directory = reader
        .directory(&DirectoryQuery {
            reference: Some(reference.clone()),
            ..DirectoryQuery::default()
        })
        .await?;
    assert_eq!(directory.items.as_slice(), std::slice::from_ref(&current));
    assert!(directory.next_cursor.is_none());
    assert!(matches!(
        reader.directory(&DirectoryQuery::default()).await,
        Err(Error::OwnerStatus(403))
    ));
    check_metadata_and_links(
        &author,
        &reader,
        &current,
        &reference,
        &other_reference,
        &second,
    )
    .await?;
    check_audit(&auditor, &reader, &current).await?;
    let mut references = Vec::new();
    for pair in commercial {
        let (kind, id) = pair
            .split_once('=')
            .ok_or("expected commercial kind=UUID")?;
        references.push(Reference {
            kind: kind.into(),
            id: id.parse()?,
        });
    }
    let mail = check_mail(
        &author,
        &interrupted,
        &reader,
        &blind,
        references,
        Bytes::from(fs::read(eml)?),
        Bytes::from(fs::read(msg)?),
    )
    .await?;
    let foreign_scopes = [
        Scope {
            tenant_id: other_tenant.parse()?,
            ..scope
        },
        Scope {
            organization_id: other_org.parse()?,
            ..scope
        },
    ];
    let buying = Peer::new(buying, buying, Duration::from_secs(8))?;
    let confirmation = ConfirmationFixture {
        plan_id: plan.parse()?,
        line: PurchaseLineKey {
            purchase_order_id: purchase.parse()?,
            purchase_line_id: line.parse()?,
        },
        scope,
        foreign_scopes,
        buying: &buying,
        author: &author_token,
        reader: &reader_token,
    };
    confirmation.check(&reader, &blind, &mail).await?;
    for selected in foreign_scopes {
        let foreign = Client::new(&peer, &author_token, selected, max_content_bytes)?;
        assert_eq!(
            foreign.document(document_id).await,
            Err(Error::OwnerStatus(404))
        );
        assert_eq!(
            foreign.get_upload(upload_id).await,
            Err(Error::OwnerStatus(404))
        );
        assert_eq!(
            foreign.document(mail[0].evidence().document_id).await,
            Err(Error::OwnerStatus(404))
        );
        assert!(foreign.categories().await?.is_empty());
    }
    let history = reader.versions(document_id).await?;
    assert_eq!(history, [first_release.version, second_release.version]);
    for (version, bytes) in history.iter().zip([first, second]) {
        let grant = reader.create_download_grant(version).await?;
        assert_eq!(grant.redeem().await?, bytes.as_ref());
    }
    let expiring = reader.create_download_grant(&history[0]).await?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos() as i128;
    let remaining = (expiring.expires_at().unix_timestamp_nanos() - now).max(0);
    assert!(remaining <= 5_000_000_000, "unexpected fixture expiry");
    tokio::time::sleep(Duration::from_nanos(remaining as u64) + Duration::from_millis(50)).await;
    assert_eq!(expiring.redeem().await, Err(Error::OwnerStatus(410)));
    println!(
        "Typed PDF and native mail lifecycle, real Article and commercial authorization, and immutable byte readback passed"
    );
    Ok(())
}

async fn recover_release(
    author: &Client<'_>,
    interrupted: &Client<'_>,
    declaration: &StageUpload,
    bytes: &Bytes,
) -> Result<(Upload, Released), Box<dyn std::error::Error>> {
    assert!(matches!(
        interrupted.stage(declaration).await,
        Err(Error::Transport(_))
    ));
    let Write::Replayed(staged) = author.stage(declaration).await? else {
        return Err("stage did not replay the committed upload".into());
    };
    let upload_id = staged.evidence().upload_id;
    assert_eq!(staged.evidence().state, UploadState::Staged);
    assert_eq!(author.get_upload(upload_id).await?, staged);
    assert_eq!(author.finalize(&staged).await, Err(Error::OwnerStatus(409)));
    let mut conflicting = declaration.clone();
    conflicting.file_name = format!("other-{}", declaration.file_name);
    assert_eq!(
        author.stage(&conflicting).await,
        Err(Error::OwnerStatus(409))
    );
    assert!(matches!(
        interrupted.put_content(&staged, bytes.clone()).await,
        Err(Error::Transport(_))
    ));
    let stored = author.get_upload(upload_id).await?;
    assert_eq!(stored.evidence().state, UploadState::Stored);
    assert_eq!(author.put_content(&stored, bytes.clone()).await?, stored);
    assert!(matches!(
        interrupted.finalize(&stored).await,
        Err(Error::Transport(_))
    ));
    let released = author.get_upload(upload_id).await?;
    assert_eq!(released.evidence().state, UploadState::Released);
    let Write::Replayed(release) = author.finalize(&released).await? else {
        return Err("finalize did not replay the committed version".into());
    };
    Ok((released, release))
}

async fn check_mail(
    author: &Client<'_>,
    interrupted: &Client<'_>,
    reader: &Client<'_>,
    blind: &Client<'_>,
    references: Vec<Reference>,
    eml: Bytes,
    msg: Bytes,
) -> Result<[Version; 2], Box<dyn std::error::Error>> {
    let initial = StageUpload {
        command_id: "supplier-email".into(),
        target: UploadTarget::NewDocument {
            document: NewDocument {
                title: "Original supplier confirmation".into(),
                description: None,
                category: None,
                references: references.clone(),
            },
        },
        file_name: "quote.eml".into(),
        media_type: MediaType::Eml,
        size_bytes: NonZeroU64::new(eml.len() as u64).unwrap(),
        sha256: Sha256::digest(&eml),
    };
    // This reader has documents.upload and can see the references but cannot attach.
    assert_eq!(reader.stage(&initial).await, Err(Error::OwnerStatus(404)));
    let (released_eml, first) = recover_release(author, interrupted, &initial, &eml).await?;
    let document_id = first.document.document_id;
    assert_eq!(first.version.evidence().version.get(), 1);
    assert_eq!(first.document.references.len(), references.len());

    let replacement = StageUpload {
        command_id: "supplier-outlook".into(),
        target: UploadTarget::NewVersion {
            document_id,
            expected_version: first.version.evidence().version,
        },
        file_name: "quote.msg".into(),
        media_type: MediaType::Msg,
        size_bytes: NonZeroU64::new(msg.len() as u64).unwrap(),
        sha256: Sha256::digest(&msg),
    };
    let oversized_msg = StageUpload {
        command_id: "oversized-supplier-outlook".into(),
        size_bytes: NonZeroU64::new(4 * 1024 * 1024 + 1).unwrap(),
        ..replacement.clone()
    };
    assert_eq!(
        author.stage(&oversized_msg).await,
        Err(Error::OwnerStatus(413))
    );
    for (command_id, declaration, invalid) in [
        (
            "bad-eml",
            &initial,
            Bytes::from_static(b"From: supplier@example.invalid\r\n\r\n"),
        ),
        ("bad-msg", &replacement, msg.slice(..8)),
    ] {
        let invalid_declaration = StageUpload {
            command_id: command_id.into(),
            size_bytes: NonZeroU64::new(invalid.len() as u64).unwrap(),
            sha256: Sha256::digest(&invalid),
            ..declaration.clone()
        };
        let Write::Created(staged) = author.stage(&invalid_declaration).await? else {
            return Err("expected a fresh upload for the invalid file".into());
        };
        assert_eq!(
            author.put_content(&staged, invalid).await,
            Err(Error::OwnerStatus(422))
        );
        assert_eq!(author.finalize(&staged).await, Err(Error::OwnerStatus(409)));
    }
    let Write::Created(staged_msg) = author.stage(&replacement).await? else {
        return Err("expected a fresh upload for the MSG version".into());
    };
    let stored_msg = author.put_content(&staged_msg, msg.clone()).await?;
    let Write::Created(second) = author.finalize(&stored_msg).await? else {
        return Err("expected a fresh release for the MSG version".into());
    };
    assert_eq!(second.version.evidence().version.get(), 2);
    let stale = StageUpload {
        command_id: "stale-supplier-outlook".into(),
        ..replacement
    };
    assert_eq!(author.stage(&stale).await, Err(Error::OwnerStatus(409)));
    assert_eq!(
        author.finalize(&released_eml).await?,
        Write::Replayed(Released {
            document: second.document.clone(),
            version: first.version.clone(),
        })
    );
    for reference in references {
        let query = DirectoryQuery {
            reference: Some(reference.clone()),
            media_type: Some(MediaType::Msg),
            ..DirectoryQuery::default()
        };
        assert_eq!(
            reader.directory(&query).await?.items,
            [second.document.clone()]
        );
        if reference.kind == "supplier-quotation" {
            assert!(blind.directory(&query).await?.items.is_empty());
        }
    }
    assert_eq!(
        blind.document(document_id).await,
        Err(Error::OwnerStatus(404))
    );
    assert!(matches!(
        blind.create_download_grant(&first.version).await,
        Err(Error::OwnerStatus(404))
    ));
    let history = reader.versions(document_id).await?;
    let versions = [first.version, second.version];
    assert_eq!(history, versions);
    for (version, (bytes, media)) in history
        .iter()
        .zip([(eml, MediaType::Eml), (msg, MediaType::Msg)])
    {
        let evidence = version.evidence();
        assert_eq!(evidence.media_type, media);
        assert_eq!(evidence.sha256, Sha256::digest(&bytes));
        assert_eq!(
            reader.version(document_id, evidence.version).await?,
            *version
        );
        let grant = reader.create_download_grant(version).await?;
        assert_eq!(grant.redeem().await?, bytes.as_ref());
    }
    Ok(versions)
}

async fn check_metadata_and_links(
    author: &Client<'_>,
    reader: &Client<'_>,
    original: &Document,
    reference: &Reference,
    other_reference: &Reference,
    bytes: &Bytes,
) -> Result<(), Box<dyn std::error::Error>> {
    let id = original.document_id;
    let category_request = CreateCategory {
        code: "datasheet".into(),
        name: "  Datasheet  ".into(),
        description: None,
    };
    assert_eq!(
        reader.create_category(&category_request).await,
        Err(Error::OwnerStatus(403))
    );
    let category = author.create_category(&category_request).await?;
    assert_eq!(category.name, "Datasheet");
    assert_eq!(
        author.create_category(&category_request).await,
        Err(Error::OwnerStatus(409))
    );
    assert_eq!(reader.categories().await?, [category.clone()]);

    let patch = DocumentPatch {
        expected_revision: original.revision,
        title: Some("A motor datasheet".into()),
        description: Some("Reference PDF".into()),
        category: Some(category.code.clone()),
    };
    let updated = author.patch_document(id, &patch).await?;
    assert_eq!(updated.current, original.current);
    assert_eq!(updated.description.as_deref(), Some("Reference PDF"));
    assert_eq!(updated.category.as_deref(), Some(category.code.as_str()));
    assert_eq!(
        author.patch_document(id, &patch).await,
        Err(Error::OwnerStatus(409))
    );
    assert_eq!(
        reader.add_link(id, updated.revision, other_reference).await,
        Err(Error::OwnerStatus(403))
    );
    let unsupported = Reference {
        kind: "unconfigured-fixture-kind".into(),
        id: other_reference.id,
    };
    assert_eq!(
        author.add_link(id, updated.revision, &unsupported).await,
        Err(Error::OwnerStatus(422))
    );
    let linked = author
        .add_link(id, updated.revision, other_reference)
        .await?;
    assert_eq!(linked.references.len(), 2);
    assert_eq!(
        author.add_link(id, updated.revision, other_reference).await,
        Err(Error::OwnerStatus(409))
    );
    assert_eq!(
        author
            .add_link(id, linked.revision, other_reference)
            .await?,
        linked
    );
    assert_eq!(
        reader
            .directory(&DirectoryQuery {
                reference: Some(other_reference.clone()),
                ..DirectoryQuery::default()
            })
            .await?
            .items,
        [linked.clone()]
    );

    let second_declaration = pdf_declaration(
        "other-motor",
        UploadTarget::NewDocument {
            document: NewDocument {
                title: "B motor datasheet".into(),
                description: None,
                category: Some(category.code.clone()),
                references: vec![reference.clone(), other_reference.clone()],
            },
        },
        bytes,
    );
    let Write::Created(staged) = author.stage(&second_declaration).await? else {
        return Err("expected a fresh document upload".into());
    };
    let stored = author.put_content(&staged, bytes.clone()).await?;
    let Write::Created(other) = author.finalize(&stored).await? else {
        return Err("expected second document release".into());
    };
    assert_eq!(other.document.references.len(), 2);
    let mut query = DirectoryQuery {
        category: Some(category.code),
        reference: Some(reference.clone()),
        media_type: Some(MediaType::Pdf),
        sort: Some(DirectorySort::TitleAsc),
        limit: Some(1),
        ..DirectoryQuery::default()
    };
    let page = reader.directory(&query).await?;
    assert_eq!(page.items, [linked.clone()]);
    query.cursor = Some(page.next_cursor.ok_or("missing next directory cursor")?);
    let page = reader.directory(&query).await?;
    assert_eq!(page.items, [other.document]);
    assert!(page.next_cursor.is_none());
    query.category = None;
    assert_eq!(reader.directory(&query).await, Err(Error::OwnerStatus(400)));

    let removed = author
        .remove_link(id, linked.revision, other_reference)
        .await?;
    assert_eq!(removed.references, original.references);
    assert_eq!(
        author.remove_link(id, removed.revision, reference).await,
        Err(Error::OwnerStatus(409))
    );
    let cleared = author
        .patch_document(
            id,
            &DocumentPatch {
                expected_revision: removed.revision,
                title: None,
                description: Some(String::new()),
                category: Some(String::new()),
            },
        )
        .await?;
    assert_eq!(cleared.title, updated.title);
    assert_eq!(cleared.description, None);
    assert_eq!(cleared.category, None);
    assert_eq!(cleared.current, original.current);
    Ok(())
}

async fn check_audit(
    auditor: &Client<'_>,
    reader: &Client<'_>,
    document: &Document,
) -> Result<(), Box<dyn std::error::Error>> {
    let id = document.document_id;
    let mut query = AuditQuery {
        limit: Some(2),
        cursor: None,
    };
    assert_eq!(reader.audit(id, &query).await, Err(Error::OwnerStatus(403)));
    let first = auditor.audit(id, &query).await?;
    assert_eq!(first.items.len(), 2);
    query.cursor = Some(first.next_cursor.ok_or("missing next audit cursor")?);
    let second = auditor.audit(id, &query).await?;
    assert_eq!(second.items.len(), 2);
    assert!(first.items[1].at >= second.items[0].at);
    let mut actions: Vec<_> = first
        .items
        .iter()
        .chain(&second.items)
        .map(|row| row.action.as_str())
        .collect();
    actions.sort_unstable();
    assert_eq!(
        actions,
        [
            "document.update",
            "document.update",
            "link.add",
            "link.remove"
        ]
    );
    assert!(second.next_cursor.is_some());
    Ok(())
}
