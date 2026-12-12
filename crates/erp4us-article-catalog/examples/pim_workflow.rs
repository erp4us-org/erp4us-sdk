//! Synthetic client for the pinned loopback rehearsal. The driver owns identity
//! and HTTP. Only disposable fixture image bytes cross this JSON line protocol.

use erp4us_article_catalog::{
    CatalogClassification, CatalogFilters, CatalogOptions, CatalogRequest, ClassRevision, Client,
    ClientError, Criterion, ImageContentType, ImageDescription, ImageHttp, ImageVariant,
    InitialLifecycle, Lifecycle, LifecycleChange, ManagementHistoryRequest, Method, NewDocumentUse,
    OwnerError, PolicyChange, Predicate, RegisterArticle, Request, Response, Scope, StandardKind,
    SubstitutionChange, SubstitutionQuery, SubstitutionStatus, WriteError,
};
use serde::Deserialize;
use serde_json::json;
use std::{error::Error, io, io::Write, num::NonZeroUsize};
use uuid::Uuid;

const SKU: &str = "SDK-PIM-OLD";
const DOWNLOAD_LIMIT: NonZeroUsize = NonZeroUsize::new(1024 * 1024).unwrap();
type DriverError = Box<dyn Error>;
type Driver = fn(Scope, Request) -> Result<Response, DriverError>;

#[derive(Deserialize)]
struct Inputs {
    #[serde(flatten)]
    scope: Scope,
    #[serde(flatten)]
    fixture: Fixture,
}

#[derive(Deserialize)]
#[serde(tag = "scenario", rename_all = "snake_case")]
enum Fixture {
    Write {
        class_id: Uuid,
        attribute_id: Uuid,
        png: Vec<u8>,
    },
    NoStorage {
        png: Vec<u8>,
    },
    Denied {
        article: Uuid,
        image: Uuid,
        foreign: bool,
        policy_only: bool,
    },
}

fn send(scope: Scope, request: Request) -> Result<Response, DriverError> {
    let http = request.http();
    let mut method = match http.method {
        Method::Get => "GET",
        Method::Put => "PUT",
        Method::Post => "POST",
    };
    let transfer = match request.image_http() {
        Some(ImageHttp::Upload {
            content_type,
            bytes,
        }) => {
            json!({"content_type":content_type.as_str(),"bytes":bytes})
        }
        Some(ImageHttp::Download { variant, max_bytes }) => {
            json!({"accept":variant.accepted_content_types(),"max_bytes":max_bytes})
        }
        Some(ImageHttp::Delete) => {
            method = "DELETE";
            json!(null)
        }
        None => json!(null),
        _ => return Err("unsupported image adapter instruction".into()),
    };
    println!(
        "{}",
        json!({
            "headers":scope.headers(),
            "method":method, "path":http.path, "query":http.query, "json":http.body,
            "opt_in":request.opt_in_header(), "transfer":transfer,
        })
    );
    io::stdout().flush()?;
    #[derive(Deserialize)]
    struct Reply {
        status: u16,
        location: Option<String>,
        bytes: Vec<u8>,
    }
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let reply: Reply = serde_json::from_str(&line)?;
    Ok(Response {
        status: reply.status,
        location: reply.location,
        body: reply.bytes,
    })
}

fn policy() -> PolicyChange {
    PolicyChange {
        standard_kind: StandardKind::StandardPart,
        standard_references: vec!["din  933".into()],
        preferred: true,
        reason: Some("Approved fixture stock part".into()),
    }
}

fn write(
    client: &mut Client<Driver>,
    class_id: Uuid,
    attribute_id: Uuid,
    png: Vec<u8>,
) -> Result<(), DriverError> {
    let old = client
        .register_with_lifecycle(
            &RegisterArticle::new(SKU.into(), "Synthetic discontinued motor".into())?,
            InitialLifecycle::Draft,
        )?
        .detail
        .article
        .id;
    let replacement = client
        .register(&RegisterArticle::new(
            "SDK-PIM-NEW".into(),
            "Synthetic replacement motor".into(),
        )?)?
        .detail
        .article
        .id;

    let draft = client.management(old)?;
    assert_eq!(draft.facts.lifecycle, Lifecycle::Draft);
    let activate = LifecycleChange {
        lifecycle: Lifecycle::Active,
        reason: None,
    };
    let active = client.change_lifecycle(&draft, &activate)?;
    assert!(matches!(
        client.change_lifecycle(&draft, &activate),
        Err(WriteError::Rejected(OwnerError::Conflict))
    ));
    let preferred = client.set_policy(&active, &policy())?;
    assert_eq!(preferred.facts.standard_references, ["DIN 933"]);
    let phased = client.change_lifecycle(
        &preferred,
        &LifecycleChange {
            lifecycle: Lifecycle::PhaseOut,
            reason: Some("Replacement now available".into()),
        },
    )?;
    assert!(!phased.facts.preferred);
    assert_eq!(phased.new_document_use, NewDocumentUse::Discouraged);
    let first = client.management_history(&ManagementHistoryRequest::new(old, Some(1))?)?;
    assert_eq!(first.page.items[0].article_revision, 4);
    assert!(first.page.items[0].preference_cleared);
    let second = client.management_history(&first.next.ok_or("missing history cursor")?)?;
    assert_eq!(second.page.items[0].article_revision, 3);

    let approval = SubstitutionChange {
        status: SubstitutionStatus::Approved,
        preferred: true,
        reason: "Synthetic approved replacement".into(),
        applicability: Some("Only for fixture drives".into()),
        valid_from: Some("2020-02-29".into()),
        valid_until: None,
    };
    let relation = client.create_substitution(old, replacement, &approval)?;
    assert_eq!(relation.valid_from.as_deref(), Some("2020-02-29"));
    assert!(matches!(
        client.create_substitution(old, replacement, &approval),
        Err(WriteError::Rejected(OwnerError::Conflict))
    ));
    let outgoing = client.substitutions(old, SubstitutionQuery::default())?;
    assert_eq!(
        outgoing.recommendation.as_ref().map(|item| item.article_id),
        Some(replacement)
    );
    let incoming = client.substitutions(replacement, SubstitutionQuery::default())?;
    assert_eq!(incoming.replaces[0].article.id, old);

    let blank = client.images(old)?;
    assert!(blank.storage.configured);
    assert_eq!(blank.images_revision, 0);
    let mut description = ImageDescription {
        alt_text: "Left & right / α".into(),
        description: None,
    };
    let front = client.upload_image(
        &blank,
        &description,
        false,
        ImageContentType::Png,
        png.clone(),
    )?;
    let front_id = front.created_image_id.ok_or("missing front image id")?;
    assert_eq!(front.items[0].alt_text, description.alt_text);
    let both = client.upload_image(
        &front,
        &description,
        false,
        ImageContentType::Png,
        png.clone(),
    )?;
    let back_id = both.created_image_id.ok_or("missing back image id")?;
    assert_eq!(
        client.image_bytes(old, front_id, ImageVariant::Original, DOWNLOAD_LIMIT)?,
        png
    );
    assert!(
        !client
            .image_bytes(old, front_id, ImageVariant::Thumbnail, DOWNLOAD_LIMIT)?
            .is_empty()
    );
    assert!(matches!(
        client.reorder_images(&front, &[front_id]),
        Err(WriteError::Rejected(OwnerError::Conflict))
    ));
    let ordered = client.reorder_images(&both, &[back_id, front_id])?;
    assert_eq!(ordered.primary_image_id, Some(back_id));
    let primary = client.make_image_primary(&ordered, front_id)?;
    description.alt_text = "Updated side view".into();
    let described = client.describe_image(&primary, front_id, &description)?;
    assert_eq!(described.items[0].alt_text, description.alt_text);
    let removed = client.remove_image(&described, back_id)?;
    assert_eq!(removed.items.len(), 1);
    assert!(matches!(
        client.image_bytes(old, back_id, ImageVariant::Original, DOWNLOAD_LIMIT),
        Err(ClientError::Owner(OwnerError::NotFound))
    ));
    assert_eq!(
        client.detail(old)?.article.revision,
        phased.article_revision
    );

    let catalog = client.catalog(&CatalogRequest::new(CatalogOptions {
        query: Some(SKU.into()),
        filters: CatalogFilters {
            lifecycle: vec![Lifecycle::PhaseOut],
            standard_kind: vec![StandardKind::StandardPart],
            standard_reference: Some("DIN 933".into()),
            preferred: Some(false),
            has_image: Some(true),
            has_replacement: Some(true),
        },
        ..Default::default()
    })?)?;
    let preview = catalog.page.items[0]
        .primary_image
        .as_ref()
        .ok_or("missing primary image")?;
    assert_eq!(preview.id, front_id);
    assert!(preview.thumbnail.is_some());
    assert_eq!(catalog.page.items[0].management.replacement_count, 1);

    let classified = client.catalog(&CatalogRequest::new(CatalogOptions {
        query: Some("hexagon".into()),
        filters: CatalogFilters {
            lifecycle: vec![Lifecycle::Active],
            standard_kind: vec![StandardKind::StandardPart],
            ..Default::default()
        },
        classification: Some(CatalogClassification::new(
            ClassRevision::new(class_id, 1)?,
            vec![Criterion {
                attribute_id,
                predicate: Predicate::Text { value: "M8".into() },
            }],
        )?),
        ..Default::default()
    })?)?;
    assert_eq!(classified.page.items.len(), 1);
    assert_eq!(classified.page.items[0].article.sku, "PIM-M8-DIN");
    let edit = outgoing
        .substitution(relation.id)
        .ok_or("missing outgoing relation")?;
    let withdrawal = SubstitutionChange {
        status: SubstitutionStatus::Withdrawn,
        preferred: false,
        reason: "Fixture withdrawn".into(),
        ..approval
    };
    assert_eq!(client.revise_substitution(&edit, &withdrawal)?.revision, 2);
    assert!(matches!(
        client.revise_substitution(&edit, &withdrawal),
        Err(WriteError::Rejected(OwnerError::Conflict))
    ));
    Ok(())
}

fn no_storage(client: &mut Client<Driver>, png: Vec<u8>) -> Result<(), DriverError> {
    let article = client.find_by_sku(SKU)?.article.id;
    let images = client.images(article)?;
    assert!(!images.storage.configured);
    assert_eq!(images.images_revision, 6);
    let image = &images.items[0];
    assert!(image.thumbnail.is_none());
    assert!(matches!(
        client.image_bytes(article, image.id, ImageVariant::Thumbnail, DOWNLOAD_LIMIT),
        Err(ClientError::Owner(OwnerError::NotFound))
    ));
    assert!(matches!(
        client.image_bytes(article, image.id, ImageVariant::Original, DOWNLOAD_LIMIT),
        Err(ClientError::Owner(OwnerError::Unavailable))
    ));
    let description = ImageDescription {
        alt_text: "Metadata only after restart".into(),
        description: None,
    };
    assert!(matches!(
        client.upload_image(&images, &description, false, ImageContentType::Png, png),
        Err(WriteError::Uncertain(ClientError::Owner(
            OwnerError::Unavailable
        )))
    ));
    assert_eq!(client.images(article)?.images_revision, 6);
    assert_eq!(
        client
            .describe_image(&images, image.id, &description)?
            .items[0]
            .alt_text,
        description.alt_text
    );
    assert_eq!(
        client.management(article)?.facts.lifecycle,
        Lifecycle::PhaseOut
    );
    let history = client.management_history(&ManagementHistoryRequest::new(article, None)?)?;
    assert_eq!(history.page.items.len(), 3);
    let relations = client.substitutions(
        article,
        SubstitutionQuery {
            include_withdrawn: true,
        },
    )?;
    assert_eq!(
        relations.replaced_by[0].substitution.status,
        SubstitutionStatus::Withdrawn
    );
    assert!(relations.recommendation.is_none());
    Ok(())
}

fn denied(
    client: &mut Client<Driver>,
    article: Uuid,
    image: Uuid,
    foreign: bool,
    policy_only: bool,
) -> Result<(), DriverError> {
    let expected = if foreign {
        OwnerError::NotFound
    } else {
        OwnerError::Forbidden
    };
    assert!(
        matches!(client.image_bytes(article, image, ImageVariant::Thumbnail, DOWNLOAD_LIMIT), Err(ClientError::Owner(owner)) if owner == expected)
    );
    if policy_only {
        let current = client.management(article)?;
        assert!(matches!(
            client.set_policy(&current, &policy()),
            Err(WriteError::Rejected(OwnerError::Forbidden))
        ));
    } else {
        assert!(
            matches!(client.management(article), Err(ClientError::Owner(owner)) if owner == expected)
        );
    }
    Ok(())
}

fn main() -> Result<(), DriverError> {
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let Inputs { scope, fixture } = serde_json::from_str(&line)?;
    let mut client = Client::new(scope, send as Driver).with_image_http();
    match fixture {
        Fixture::Write {
            class_id,
            attribute_id,
            png,
        } => write(&mut client, class_id, attribute_id, png),
        Fixture::NoStorage { png } => no_storage(&mut client, png),
        Fixture::Denied {
            article,
            image,
            foreign,
            policy_only,
        } => denied(&mut client, article, image, foreign, policy_only),
    }
}
