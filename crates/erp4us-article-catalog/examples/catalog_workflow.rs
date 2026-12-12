//! Catalog navigation with transport supplied by a caller (one JSON line each way).

use erp4us_article_catalog::{
    ArticleDetail, BROWSE_PATH, Browse, BrowseOptions, BrowsePage, BrowseSort, ClassRevision,
    ClassifiedSearch, ClassifiedSearchPage, Criterion, OwnerError, Predicate, REGISTER_PATH,
    RegisterArticle, RenameArticle, SEARCH_PAGE_PATH, SearchPage, SearchPageRequest, SearchSort,
    article_path,
};
use erp4us_owner_http::{ExchangeError, Method, Request, Response, exchange};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    error::Error,
    io::{self, BufRead, Write},
};

#[derive(Deserialize)]
struct Reply {
    status: u16,
    body: Value,
}

#[derive(Serialize)]
struct Outgoing<'a> {
    #[serde(flatten)]
    request: Request,
    #[serde(skip_serializing_if = "Option::is_none")]
    opt_in_header: Option<Option<(&'a str, &'a str)>>,
}

struct Transport<R, W> {
    input: io::Lines<R>,
    output: W,
}

impl<R: BufRead, W: Write> Transport<R, W> {
    fn exchange<T: DeserializeOwned>(
        &mut self,
        request: Request,
        header: Option<(&str, &str)>,
        success: u16,
    ) -> Result<T, Box<dyn Error>> {
        let outgoing = Outgoing {
            opt_in_header: (request.method == Method::Post).then_some(header),
            request,
        };
        let response =
            exchange(|| self.send(outgoing), &[success]).map_err(|error| -> Box<dyn Error> {
                match error {
                    ExchangeError::Status(status) => OwnerError::from_status(status).into(),
                    error => error.into(),
                }
            })?;
        Ok(response.decode()?)
    }

    fn send(&mut self, outgoing: Outgoing<'_>) -> Result<Response, Box<dyn Error>> {
        serde_json::to_writer(&mut self.output, &outgoing)?;
        writeln!(self.output)?;
        self.output.flush()?;
        let line = self.input.next().ok_or("missing owner response")??;
        let reply: Reply = serde_json::from_str(&line)?;
        Ok(Response {
            status: reply.status,
            location: None,
            body: serde_json::to_vec(&reply.body)?,
        })
    }

    fn get<T: DeserializeOwned>(
        &mut self,
        path: String,
        query: Option<&impl Serialize>,
    ) -> Result<T, Box<dyn Error>> {
        self.exchange(Request::encode(Method::Get, path, query)?, None, 200)
    }

    fn detail(&mut self, article_path: String) -> Result<ArticleDetail, Box<dyn Error>> {
        self.get(article_path, None::<&()>)
    }

    fn post<T: DeserializeOwned>(
        &mut self,
        path: &str,
        body: &impl Serialize,
        header: Option<(&str, &str)>,
        success: u16,
    ) -> Result<T, Box<dyn Error>> {
        self.exchange(
            Request::encode(Method::Post, path.into(), Some(body))?,
            header,
            success,
        )
    }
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
    let mut transport = Transport {
        input: io::stdin().lock().lines(),
        output: io::stdout().lock(),
    };
    let mut display = io::stderr().lock();

    let page: BrowsePage = transport.get(BROWSE_PATH.into(), Some(&browse))?;
    for row in &page.items {
        writeln!(display, "Browse: {}\t{}", row.sku, row.name)?;
    }

    let mut first_text = None;
    loop {
        let page: SearchPage = transport.post(SEARCH_PAGE_PATH, &search, None, 200)?;
        first_text = first_text.or_else(|| page.items.first().map(|row| row.id));
        for row in &page.items {
            writeln!(display, "Text: {}\t{}", row.sku, row.name)?;
        }
        let Some(next) = search.next(&page)? else {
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
        let page: ClassifiedSearchPage =
            transport.post(&combined.path(), &combined, combined.opt_in_header(), 200)?;
        incomplete |= page.truncated;
        first_classified =
            first_classified.or_else(|| page.items.first().map(|row| row.article.id));
        for row in &page.items {
            writeln!(display, "Facets: {}\t{}", row.article.sku, row.article.name)?;
        }
        let Some(next) = combined.next(&page)? else {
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
        let detail = transport.detail(article_path(id))?;
        writeln!(
            display,
            "Detail: {} r{}",
            detail.article.sku, detail.article.revision
        )?;
    }

    // The operator explicitly opts into writes for a new Article. The owner
    // controls authorization and revisions. Failures never trigger a blind retry.
    if let Some((register, name)) = edit {
        let created: ArticleDetail = transport.post(REGISTER_PATH, &register, None, 201)?;
        let path = article_path(created.article.id);
        let detail = transport.detail(path.clone())?;
        let rename = RenameArticle::new(&detail, name.clone())?;
        let updated: ArticleDetail = transport.post(&rename.path(), &rename, None, 200)?;
        let readback = transport.detail(path)?;
        if readback.article != updated.article {
            return Err("the Article changed again before readback".into());
        }
        writeln!(
            display,
            "Readback: {} r{}\t{}",
            readback.article.sku, readback.article.revision, readback.article.name
        )?;
    }
    Ok(())
}
