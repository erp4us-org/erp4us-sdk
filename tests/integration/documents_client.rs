//! Built outside the SDK by documents_client.py against its exact Git revision.

use erp4us_documents::{
    Bytes, Client, DirectoryQuery, Error, HeaderValue, MediaType, NewDocument, Peer, Reference,
    Scope, Sha256, StageUpload, UploadState, UploadTarget, Write,
};
use std::{
    env, fs,
    io::{self, BufRead},
    num::NonZeroU64,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn declaration(command: &str, target: UploadTarget, bytes: &[u8]) -> StageUpload {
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
        tenant,
        org,
        other_tenant,
        other_org,
        article,
        first,
        second,
    ] = args.as_slice()
    else {
        return Err("expected fixture arguments".into());
    };
    let mut tokens = io::stdin().lock().lines();
    let author_token = HeaderValue::from_str(&tokens.next().ok_or("missing fixture author")??)?;
    let reader_token = HeaderValue::from_str(&tokens.next().ok_or("missing fixture reader")??)?;
    let scope = Scope {
        tenant_id: tenant.parse()?,
        organization_id: org.parse()?,
    };
    let peer = Peer::new(owner, owner, Duration::from_secs(8))?;
    let relay = Peer::new(dropping, dropping, Duration::from_secs(8))?;
    let max_content_bytes = 1024 * 1024;
    let author = Client::new(&peer, &author_token, scope, max_content_bytes)?;
    let interrupted = Client::new(&relay, &author_token, scope, max_content_bytes)?;
    let reader = Client::new(&peer, &reader_token, scope, max_content_bytes)?;
    let reference = Reference {
        kind: "article".into(),
        id: article.parse()?,
    };
    let first = Bytes::from(fs::read(first)?);
    let second = Bytes::from(fs::read(second)?);
    let initial = declaration(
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
        reader.stage(&initial).await,
        Err(Error::OwnerStatus(403))
    ));
    assert!(matches!(
        interrupted.stage(&initial).await,
        Err(Error::Transport(_))
    ));
    let Write::Replayed(staged) = author.stage(&initial).await? else {
        return Err("stage did not replay the committed upload".into());
    };
    let upload_id = staged.evidence().upload_id;
    assert_eq!(staged.evidence().state, UploadState::Staged);
    assert_eq!(author.get_upload(upload_id).await?, staged);
    assert_eq!(author.finalize(&staged).await, Err(Error::OwnerStatus(409)));
    let mut conflicting = initial.clone();
    conflicting.file_name = "different.pdf".into();
    assert_eq!(
        author.stage(&conflicting).await,
        Err(Error::OwnerStatus(409))
    );

    assert!(matches!(
        interrupted.put_content(&staged, first.clone()).await,
        Err(Error::Transport(_))
    ));
    let stored = author.get_upload(upload_id).await?;
    assert_eq!(stored.evidence().state, UploadState::Stored);
    assert_eq!(author.put_content(&stored, first.clone()).await?, stored);
    assert!(matches!(
        interrupted.finalize(&stored).await,
        Err(Error::Transport(_))
    ));
    let released = author.get_upload(upload_id).await?;
    assert_eq!(released.evidence().state, UploadState::Released);
    let first_number = released
        .evidence()
        .version
        .ok_or("missing released version")?;
    let Write::Replayed(first_release) = author.finalize(&released).await? else {
        return Err("finalize did not replay the committed version".into());
    };
    let document_id = first_release.document.document_id;
    assert_eq!(first_number.get(), 1);
    assert_eq!(first_release.version.evidence().sha256, initial.sha256);
    assert_eq!(
        reader.version(document_id, first_number).await?,
        first_release.version
    );

    let revised = declaration(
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
            reference: Some(reference),
            ..DirectoryQuery::default()
        })
        .await?;
    assert_eq!(directory.items, [current]);
    assert!(directory.next_cursor.is_none());
    assert!(matches!(
        reader.directory(&DirectoryQuery::default()).await,
        Err(Error::OwnerStatus(403))
    ));
    for selected in [
        Scope {
            tenant_id: other_tenant.parse()?,
            ..scope
        },
        Scope {
            organization_id: other_org.parse()?,
            ..scope
        },
    ] {
        let foreign = Client::new(&peer, &author_token, selected, max_content_bytes)?;
        assert_eq!(
            foreign.document(document_id).await,
            Err(Error::OwnerStatus(404))
        );
        assert_eq!(
            foreign.get_upload(upload_id).await,
            Err(Error::OwnerStatus(404))
        );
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
    println!("Typed Documents recovery, scope and immutable byte readback passed");
    Ok(())
}
