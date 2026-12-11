//! A paged consumer with transport supplied by a caller (one JSON line each way).

use erp4us_article_catalog::{
    ClassRevision, ClassifiedSearch, ClassifiedSearchPage, ClassifiedSort, Criterion, Predicate,
};
use serde_json::json;
use std::{
    error::Error,
    io::{self, BufRead, Write},
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [class, revision, query, attribute, value] = args.as_slice() else {
        return Err("Usage: classified_search CLASS REVISION QUERY ATTRIBUTE ENUM_VALUE".into());
    };
    let mut request = ClassifiedSearch::new(
        ClassRevision::new(class.parse()?, revision.parse()?)?,
        query.clone(),
        vec![Criterion {
            attribute_id: attribute.parse()?,
            predicate: Predicate::Enum {
                value: value.clone(),
            },
        }],
        ClassifiedSort::Name,
        Some(1),
    )?;
    let mut input = io::stdin().lock().lines();
    let mut output = io::stdout().lock();
    let mut display = io::stderr().lock();

    loop {
        // The driver sends this body to the owner's path with its selected scope.
        // Only a successful owner response is delivered to the consumer.
        writeln!(
            output,
            "{}",
            json!({"path": request.path(), "request": request})
        )?;
        output.flush()?;
        let line = input.next().ok_or("missing successful owner response")??;
        let page: ClassifiedSearchPage = serde_json::from_str(&line)?;
        for row in &page.items {
            writeln!(display, "{}\t{}", row.article.sku, row.article.name)?;
        }
        if page.truncated {
            writeln!(display, "Results may be incomplete; refine the facets.")?;
        }
        let Some(next) = request.next(&page)? else {
            return Ok(());
        };
        request = next;
    }
}
