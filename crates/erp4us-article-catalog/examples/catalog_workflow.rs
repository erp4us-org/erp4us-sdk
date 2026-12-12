//! Catalog navigation with transport supplied by a caller (one JSON line each way).

use erp4us_article_catalog::{
    Browse, BrowseOptions, BrowseSort, ClassRevision, ClassifiedSearch, Client, Criterion,
    Predicate, RegisterArticle, RenameArticle, Request, Response, Scope, SearchPageRequest,
    SearchSort,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    error::Error,
    io::{self, BufRead, Write},
};

#[derive(Deserialize)]
struct Reply {
    status: u16,
    location: Option<String>,
    body: Value,
}

fn main() -> Result<(), Box<dyn Error>> {
    if let Err(error) = run() {
        writeln!(io::stderr().lock(), "{error}")?;
        std::process::exit(1);
    }
    Ok(())
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [
        class,
        revision,
        query,
        text_id,
        text,
        enum_id,
        choice,
        edit @ ..,
    ] = args.as_slice()
    else {
        return Err(
            "Usage: catalog_workflow CLASS REVISION QUERY TEXT_ATTRIBUTE TEXT_VALUE \
                    ENUM_ATTRIBUTE ENUM_VALUE [SKU NEW_ARTICLE_NAME RENAMED_NAME]"
                .into(),
        );
    };
    let edit = match edit {
        [] => None,
        [sku, name, renamed] => Some((RegisterArticle::new(sku.clone(), name.clone())?, renamed)),
        _ => return Err("supply all three registration and rename arguments".into()),
    };
    let class = ClassRevision::new(class.parse()?, revision.parse()?)?;
    let criteria = vec![
        Criterion {
            attribute_id: text_id.parse()?,
            predicate: Predicate::Text {
                value: text.clone(),
            },
        },
        Criterion {
            attribute_id: enum_id.parse()?,
            predicate: Predicate::Enum {
                value: choice.clone(),
            },
        },
    ];
    let browse = Browse::new(BrowseOptions {
        sort: BrowseSort::Name,
        ..BrowseOptions::default()
    })?;
    let mut search = SearchPageRequest::new(query.clone(), SearchSort::Name, Some(50))?;
    let mut combined =
        ClassifiedSearch::new(class, query.clone(), criteria, SearchSort::Name, Some(50))?;
    let mut input = io::stdin().lock().lines();
    let scope: Scope = serde_json::from_str(&input.next().ok_or("missing scope")??)
        .map_err(|_| "invalid scope")?;
    let mut output = io::stdout().lock();
    let mut client = Client::new(scope, |scope: Scope, request: Request| {
        writeln!(
            output,
            "{}",
            json!({"headers": scope.headers(), "request": request})
        )?;
        output.flush()?;
        let line = input.next().ok_or("missing owner response")??;
        let reply: Reply = serde_json::from_str(&line)?;
        Ok::<_, Box<dyn Error>>(Response {
            status: reply.status,
            location: reply.location,
            body: serde_json::to_vec(&reply.body)?,
        })
    });
    let mut display = io::stderr().lock();

    let page = client.browse(&browse)?;
    for row in &page.page.items {
        writeln!(display, "Browse: {}\t{}", row.sku, row.name)?;
    }

    let mut first_text = None;
    loop {
        let page = client.search_page(&search)?;
        first_text = first_text.or_else(|| page.page.items.first().map(|row| row.id));
        for row in &page.page.items {
            writeln!(display, "Text: {}\t{}", row.sku, row.name)?;
        }
        let Some(next) = page.next else {
            break;
        };
        search = next;
    }
    if first_text.is_none() {
        writeln!(display, "No text matches.")?;
    }

    let mut first_classified = None;
    let mut incomplete = false;
    loop {
        let page = client.classified_search(&combined)?;
        incomplete |= page.page.truncated;
        first_classified =
            first_classified.or_else(|| page.page.items.first().map(|row| row.article.id));
        for row in &page.page.items {
            writeln!(display, "Facets: {}\t{}", row.article.sku, row.article.name)?;
        }
        let Some(next) = page.next else {
            break;
        };
        combined = next;
    }
    if incomplete {
        writeln!(display, "Results may be incomplete; refine the facets.")?;
    } else if first_classified.is_none() {
        writeln!(display, "No combined facet matches.")?;
    }
    if let Some(id) = first_classified.or(first_text) {
        let detail = client.detail(id)?;
        writeln!(
            display,
            "Detail: {} r{}",
            detail.article.sku, detail.article.revision
        )?;
    }

    // The operator explicitly opts into writes for a new Article. The owner
    // controls authorization and revisions. Failures never trigger a blind retry.
    if let Some((register, name)) = edit {
        let created = client.register(&register)?;
        let detail = client
            .readback(&created.detail)
            .map_err(|error| format!("Registration acknowledged; readback failed: {error}"))?;
        let rename = RenameArticle::new(&detail, name.clone())?;
        let updated = client.rename(&rename)?;
        let readback = client
            .readback(&updated)
            .map_err(|error| format!("Rename acknowledged; readback failed: {error}"))?;
        if readback.article.revision > updated.article.revision {
            writeln!(display, "The Article changed again before readback.")?;
        }
        writeln!(
            display,
            "Readback: {} r{}\t{}",
            readback.article.sku, readback.article.revision, readback.article.name
        )?;
    }
    Ok(())
}
