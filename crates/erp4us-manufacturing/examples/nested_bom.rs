use erp4us_manufacturing::{
    Client, ExplosionQuery, ExplosionView, Method, Request, Response, Scope, StructureNode,
    WhereUsedItem, WhereUsedMode, WhereUsedQuery, WholeEa,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("../../../contracts/examples/manufacturing-bom-structure.json");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let scope = Scope {
        tenant_id: "10000000-0000-4000-8000-000000000001".parse()?,
        organization_id: "20000000-0000-4000-8000-000000000001".parse()?,
    };

    // Replace this adapter with scoped HTTP to use the same calls against an owner.
    let mut client = Client::new(scope, |scope: Scope, request: Request| {
        let name = match (request.method, request.path.as_str()) {
            (Method::Get, "/v1/manufacturing/explosions") => "explode",
            (Method::Get, "/v1/manufacturing/where-used/SCREW-M8") => "paths",
            _ => return Err("unsupported fixture route"),
        };
        let exchange = &fixture["exchanges"][name];
        if scope
            .headers()
            .iter()
            .any(|(key, value)| fixture["headers"][key] != value.as_str())
            || serde_json::to_value(request).map_err(|_| "invalid request")? != exchange["request"]
        {
            return Err("request does not match fixture");
        }
        Ok(Response {
            status: 200,
            location: None,
            body: serde_json::to_vec(&exchange["response"]).map_err(|_| "invalid fixture")?,
        })
    });

    let explosion = client.explode(&ExplosionQuery {
        sku: "MACHINE-A".into(),
        revision: Some("A".into()),
        quantity: Some(WholeEa::new(10.try_into()?)),
        view: Some(ExplosionView::Full),
        as_of: None,
    })?;
    println!(
        "{} × {} (gross)",
        explosion.quantity, explosion.root.assembly.identifier
    );
    if let Some(tree) = explosion.tree {
        print_tree(&tree, 1);
    }
    if let Some(materials) = explosion.materials {
        for material in materials {
            println!("Total: {} EA {}", material.quantity, material.sku);
        }
    }

    let usage = client.where_used(
        "SCREW-M8",
        &WhereUsedQuery {
            mode: Some(WhereUsedMode::Paths),
            limit: Some(1),
            ..WhereUsedQuery::default()
        },
    )?;
    for item in usage.items {
        if let WhereUsedItem::Path {
            cursor,
            quantity_per_top_level_piece,
            ..
        } = item
        {
            println!("Usage: {cursor}>SCREW-M8 ({quantity_per_top_level_piece} EA per root)");
        }
    }
    if !usage.complete {
        println!("Traversal incomplete: {:?}", usage.incomplete_reason);
    }
    if let Some(after) = usage.next_after {
        println!("More results: continue with after={after}");
    }
    Ok(())
}

fn print_tree(tree: &[StructureNode], depth: usize) {
    for node in tree {
        let item = node
            .revision
            .as_ref()
            .map_or_else(|| node.sku.clone(), |rev| format!("{}/{rev}", node.sku));
        println!(
            "{:width$}{} EA {item}",
            "",
            node.quantity,
            width = depth * 2
        );
        print_tree(&node.children, depth + 1);
    }
}
