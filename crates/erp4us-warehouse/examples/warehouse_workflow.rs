//! JSON-lines bridge to an application's authenticated HTTP adapter.
//! See the crate README and the live Inventory workflow for the exchange protocol.

use erp4us_owner_http::{Response, Scope, ScopedTransport};
use erp4us_warehouse::{
    AdmitOrderLine, Browse, Client, ConfirmPurchaseReceipt, CreateLocation, CreateWarehouse,
    CrossWarehouseTransfer, JournalBrowse, OrderLine, OrderSettlementRequest, Placement,
    PreparePurchaseReceipt, PurchaseReceiptLine, ReconcileStockCount, RecordStockCount, Request,
    ReserveStock, ReverseTransfer, SettleReservation, StockCountBrowse, StockCountPosition,
    StockDirectoryBrowse, StockDirectoryQuery, StockSelection, Transfer, UpdateLocation,
    UpdateWarehouse,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use uuid::Uuid;

#[derive(Deserialize)]
struct Operation {
    scope: Scope,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Warehouses {
        prefix: Option<String>,
        limit: Option<u8>,
    },
    Warehouse {
        warehouse_id: Uuid,
    },
    CreateWarehouse {
        command: CreateWarehouse,
    },
    UpdateWarehouse {
        warehouse_id: Uuid,
        command: UpdateWarehouse,
    },
    Locations {
        warehouse_id: Uuid,
        prefix: Option<String>,
        limit: Option<u8>,
    },
    Location {
        warehouse_id: Uuid,
        location_id: Uuid,
    },
    CreateLocation {
        warehouse_id: Uuid,
        command: CreateLocation,
    },
    UpdateLocation {
        warehouse_id: Uuid,
        location_id: Uuid,
        command: UpdateLocation,
    },
    Stock {
        warehouse_id: Uuid,
        selection: StockSelection,
    },
    StockDirectory {
        query: StockDirectoryQuery,
    },
    StockForCount {
        warehouse_id: Uuid,
        position: StockCountPosition,
    },
    RecordStockCount {
        warehouse_id: Uuid,
        command: RecordStockCount,
    },
    StockCounts {
        warehouse_id: Uuid,
        position: Option<StockCountPosition>,
        limit: Option<u8>,
    },
    StockCount {
        warehouse_id: Uuid,
        count_id: Uuid,
    },
    ReconcileStockCount {
        warehouse_id: Uuid,
        count_id: Uuid,
        command: ReconcileStockCount,
    },
    StockCountReconciliation {
        warehouse_id: Uuid,
        count_id: Uuid,
    },
    Place {
        warehouse_id: Uuid,
        command: Placement,
    },
    Reserve {
        warehouse_id: Uuid,
        command: ReserveStock,
    },
    AdmitOrderLine {
        line: OrderLine,
        command: AdmitOrderLine,
    },
    OrderAdmission {
        line: OrderLine,
    },
    OrderSettlement {
        line: OrderLine,
    },
    PreparePurchaseReceipt {
        line: PurchaseReceiptLine,
        command: PreparePurchaseReceipt,
    },
    ReopenPurchaseReceipt {
        line: PurchaseReceiptLine,
    },
    ConfirmPurchaseReceipt {
        line: PurchaseReceiptLine,
        command: ConfirmPurchaseReceipt,
    },
    PurchaseReceiptAllocation {
        line: PurchaseReceiptLine,
    },
    SettleOrderLine {
        request: OrderSettlementRequest,
    },
    Reservation {
        warehouse_id: Uuid,
        reservation_id: Uuid,
    },
    Settle {
        warehouse_id: Uuid,
        reservation_id: Uuid,
        command: SettleReservation,
    },
    Journal {
        warehouse_id: Uuid,
        limit: Option<u8>,
    },
    ExtendedJournal {
        warehouse_id: Uuid,
        limit: Option<u8>,
    },
    Transfer {
        warehouse_id: Uuid,
        command: Transfer,
    },
    TransferBetweenWarehouses {
        warehouse_id: Uuid,
        command: CrossWarehouseTransfer,
    },
    PostInterWarehouseTransfer {
        warehouse_id: Uuid,
        command: CrossWarehouseTransfer,
        reason: Option<String>,
    },
    InterWarehouseTransfer {
        warehouse_id: Uuid,
        transfer_id: Uuid,
    },
    ReverseTransfer {
        warehouse_id: Uuid,
        transfer_id: Uuid,
        command: ReverseTransfer,
    },
}

#[derive(Deserialize)]
struct Reply {
    status: u16,
    body: Value,
}

fn run(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut line = String::new();
    input.read_line(&mut line)?;
    let operation: Operation = serde_json::from_str(&line)?;
    let mut transport = ScopedTransport::new(operation.scope, |scope: Scope, request: Request| {
        writeln!(
            output,
            "{}",
            json!({"headers": scope.headers(), "request": request})
        )?;
        output.flush()?;
        line.clear();
        input.read_line(&mut line)?;
        let reply: Reply = serde_json::from_str(&line)?;
        Ok::<_, io::Error>(Response {
            status: reply.status,
            location: None,
            body: match reply.body {
                Value::String(raw) => raw.into_bytes(),
                value => serde_json::to_vec(&value)?,
            },
        })
    });
    let mut client = Client::with_transport(&mut transport)?;
    let result = match operation.action {
        Action::Warehouses { prefix, limit } => {
            let mut rows = Vec::new();
            let mut next = Some(Browse::new(prefix, limit)?);
            while let Some(browse) = next {
                let page = client.warehouses(&browse)?;
                rows.extend(page.rows);
                next = page.next;
            }
            json!(rows)
        }
        Action::Locations {
            warehouse_id,
            prefix,
            limit,
        } => {
            let mut rows = Vec::new();
            let mut next = Some(Browse::new(prefix, limit)?);
            let mut revision = None;
            while let Some(browse) = next {
                let page = client.locations(warehouse_id, &browse)?;
                revision = Some(page.warehouse_revision);
                rows.extend(page.page.rows);
                next = page.page.next;
            }
            json!({"warehouse_revision": revision, "rows": rows})
        }
        Action::Warehouse { warehouse_id } => json!(client.warehouse(warehouse_id)?),
        Action::CreateWarehouse { command } => json!(client.create_warehouse(&command)?),
        Action::UpdateWarehouse {
            warehouse_id,
            command,
        } => json!(client.update_warehouse(warehouse_id, &command)?),
        Action::Location {
            warehouse_id,
            location_id,
        } => json!(client.location(warehouse_id, location_id)?),
        Action::CreateLocation {
            warehouse_id,
            command,
        } => json!(client.create_location(warehouse_id, &command)?),
        Action::UpdateLocation {
            warehouse_id,
            location_id,
            command,
        } => json!(client.update_location(warehouse_id, location_id, &command)?),
        Action::Stock {
            warehouse_id,
            selection,
        } => json!(client.stock(warehouse_id, &selection)?),
        Action::StockForCount {
            warehouse_id,
            position,
        } => json!(client.stock_for_count(warehouse_id, &position)?),
        Action::RecordStockCount {
            warehouse_id,
            command,
        } => json!(client.record_stock_count(warehouse_id, &command)?),
        Action::StockCounts {
            warehouse_id,
            position,
            limit,
        } => {
            let mut rows = Vec::new();
            let mut next = Some(StockCountBrowse::new(position, limit)?);
            while let Some(browse) = next {
                let page = client.stock_counts(warehouse_id, &browse)?;
                rows.extend(page.rows);
                next = page.next;
            }
            json!(rows)
        }
        Action::StockCount {
            warehouse_id,
            count_id,
        } => json!(client.stock_count(warehouse_id, count_id)?),
        Action::ReconcileStockCount {
            warehouse_id,
            count_id,
            command,
        } => json!(client.reconcile_stock_count(warehouse_id, count_id, &command)?),
        Action::StockCountReconciliation {
            warehouse_id,
            count_id,
        } => json!(client.stock_count_reconciliation(warehouse_id, count_id)?),
        Action::StockDirectory { query } => {
            let mut rows = Vec::new();
            let mut next = Some(StockDirectoryBrowse::new(query)?);
            while let Some(browse) = next {
                let page = client.stock_directory(&browse)?;
                rows.extend(page.rows);
                next = page.next;
            }
            json!(rows)
        }
        Action::Place {
            warehouse_id,
            command,
        } => json!(client.place(warehouse_id, &command)?),
        Action::Reserve {
            warehouse_id,
            command,
        } => json!(client.reserve(warehouse_id, &command)?),
        Action::AdmitOrderLine { line, command } => json!(client.admit_order_line(line, &command)?),
        Action::OrderAdmission { line } => json!(client.order_admission(line)?),
        Action::OrderSettlement { line } => json!(client.order_settlement(line)?),
        Action::PreparePurchaseReceipt { line, command } => {
            json!(client.prepare_purchase_receipt(line, &command)?)
        }
        Action::ReopenPurchaseReceipt { line } => json!(client.reopen_purchase_receipt(line)?),
        Action::ConfirmPurchaseReceipt { line, command } => {
            json!(client.confirm_purchase_receipt(line, &command)?)
        }
        Action::PurchaseReceiptAllocation { line } => {
            json!(client.purchase_receipt_allocation(line)?)
        }
        Action::SettleOrderLine { request } => json!(client.settle_order_line(&request)?),
        Action::Reservation {
            warehouse_id,
            reservation_id,
        } => json!(client.reservation(warehouse_id, reservation_id)?),
        Action::Settle {
            warehouse_id,
            reservation_id,
            command,
        } => json!(client.settle(warehouse_id, reservation_id, &command)?),
        Action::Journal {
            warehouse_id,
            limit,
        } => {
            let mut rows = Vec::new();
            let mut next = Some(JournalBrowse::new(limit)?);
            while let Some(browse) = next {
                let page = client.journal(warehouse_id, &browse)?;
                rows.extend(page.rows);
                next = page.next;
            }
            json!(rows)
        }
        Action::ExtendedJournal {
            warehouse_id,
            limit,
        } => {
            let mut rows = Vec::new();
            let mut next = Some(JournalBrowse::new(limit)?);
            while let Some(browse) = next {
                let page = client.extended_journal(warehouse_id, &browse)?;
                rows.extend(page.rows);
                next = page.next;
            }
            json!(rows)
        }
        Action::Transfer {
            warehouse_id,
            command,
        } => json!(client.transfer(warehouse_id, &command)?),
        Action::TransferBetweenWarehouses {
            warehouse_id,
            command,
        } => json!(client.transfer_between_warehouses(warehouse_id, &command)?),
        Action::PostInterWarehouseTransfer {
            warehouse_id,
            command,
            reason,
        } => json!(client.post_inter_warehouse_transfer(
            warehouse_id,
            &command,
            reason.as_deref()
        )?),
        Action::InterWarehouseTransfer {
            warehouse_id,
            transfer_id,
        } => json!(client.inter_warehouse_transfer(warehouse_id, transfer_id)?),
        Action::ReverseTransfer {
            warehouse_id,
            transfer_id,
            command,
        } => json!(client.reverse_transfer(warehouse_id, transfer_id, &command)?),
    };
    Ok(result)
}

fn main() -> io::Result<()> {
    let mut output = io::stdout().lock();
    match run(&mut io::stdin().lock(), &mut output) {
        Ok(value) => writeln!(output, "{}", json!({"result": value})),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
