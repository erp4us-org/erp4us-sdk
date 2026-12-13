//! Inventory's opt-in v1 receiving proof for a verified purchase line.

use crate::{
    Client, ClientError, Each, Item, LocatedBalance, Method, OrderLine, OwnerError,
    ReservationOutcome, Response, Scope, Unit, ValidationError, check, check_id, id, nullable_id,
    reconciliation::valid_recorded_at,
};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};
use uuid::Uuid;

const RECEIPT_RESPONSE_BYTES: usize = 16 * 1024;
const PROBLEM_BYTES: usize = 1024;
const MAX_PIECES: u64 = 1_000_000;

/// The Sales order and line with a saved material plan, and the issued purchase
/// order and line. Inventory resolves the plan and verifies the purchase source.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PurchaseReceiptLine {
    #[serde(flatten)]
    pub sales_line: OrderLine,
    #[serde(deserialize_with = "id")]
    pub purchase_order_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub purchase_line_id: Uuid,
}

impl PurchaseReceiptLine {
    fn path(self) -> Result<String, ValidationError> {
        let OrderLine { order_id, line_id } = self.sales_line;
        check_id(order_id)?;
        check_id(line_id)?;
        check_id(self.purchase_order_id)?;
        check_id(self.purchase_line_id)?;
        Ok(format!(
            "/v1/inventory/reservations/{order_id}/{line_id}/material-plan/purchase-orders/{}/lines/{}/receipts",
            self.purchase_order_id, self.purchase_line_id
        ))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PurchaseReceiptDestination {
    /// The warehouse already pinned by the saved Inventory plan.
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
}

fn validate_lot(
    pieces: Each,
    destination: Option<PurchaseReceiptDestination>,
) -> Result<(), ValidationError> {
    check(
        (1..=MAX_PIECES).contains(&pieces.get()),
        ValidationError::Quantity,
    )?;
    if let Some(bin) = destination {
        check_id(bin.warehouse_id)?;
        check_id(bin.location_id)?;
    }
    Ok(())
}

fn present<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
    parser: D,
) -> Result<Option<V>, D::Error> {
    V::deserialize(parser).map(Some)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparePurchaseReceipt {
    pub pieces: Each,
    /// `None` sends explicit null for the first lot. For a distinct later lot,
    /// acknowledge the exact confirmed receipt currently in the slot.
    #[serde(deserialize_with = "nullable_id")]
    pub acknowledged_receipt_id: Option<Uuid>,
    /// `None` omits destination and selects legacy unlocated receiving.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub destination: Option<PurchaseReceiptDestination>,
}

/// Receiver-attested instant with an explicit RFC 3339 offset and at most
/// millisecond precision. Inventory checks whether the instant is in the future.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct ReceiptAcceptanceTime(String);

impl ReceiptAcceptanceTime {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ReceiptAcceptanceTime {
    type Error = ValidationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let error = ValidationError::ReceiptAcceptanceTime;
        let instant = OffsetDateTime::parse(&value, &Rfc3339).map_err(|_| error)?;
        let utc = instant.checked_to_offset(UtcOffset::UTC).ok_or(error)?;
        check(
            (0..=9999).contains(&utc.year())
                && instant.nanosecond().is_multiple_of(1_000_000)
                && value.split_once('.').is_none_or(|(_, fraction)| {
                    fraction.bytes().take_while(u8::is_ascii_digit).count() <= 3
                }),
            error,
        )?;
        Ok(Self(value))
    }
}

impl From<ReceiptAcceptanceTime> for String {
    fn from(value: ReceiptAcceptanceTime) -> Self {
        value.0
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmPurchaseReceipt {
    #[serde(deserialize_with = "id")]
    pub receipt_id: Uuid,
    pub pieces: Each,
    /// Echo the exact prepared destination or omit it for an unlocated lot.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub destination: Option<PurchaseReceiptDestination>,
    /// `None` records an unknown acceptance time. Posting time is separate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_accepted_at: Option<ReceiptAcceptanceTime>,
}

/// A new preparation or posting (201), or a deliberate replay (200).
/// Committing a preparation records an intent only and does not change stock.
pub use crate::reservation::ReservationOutcome as PurchaseReceiptOutcome;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PurchaseReceiptConflict {
    ReceiptIntentNotCurrent,
    ReceiptIntentChanged,
    OverReceipt,
    PlanIneligible,
    ReceiptDestinationUnavailable,
}

/// The verified actor's current slot for the selected Sales and purchase line.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum PurchaseReceiptIntent {
    Prepared {
        #[serde(deserialize_with = "id")]
        receipt_id: Uuid,
        pieces: Each,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        destination: Option<PurchaseReceiptDestination>,
    },
    Confirmed {
        receipt: Box<PurchaseReceipt>,
    },
}

impl PurchaseReceiptIntent {
    fn valid(&self, line: PurchaseReceiptLine) -> bool {
        match self {
            Self::Prepared {
                pieces,
                destination,
                ..
            } => validate_lot(*pieces, *destination).is_ok(),
            Self::Confirmed { receipt } => receipt.valid(line),
        }
    }

    fn matches(&self, command: &PreparePurchaseReceipt) -> bool {
        let (receipt_id, pieces, destination) = match self {
            Self::Prepared {
                receipt_id,
                pieces,
                destination,
            } => (*receipt_id, *pieces, *destination),
            Self::Confirmed { receipt } => {
                (receipt.receipt_id, receipt.pieces, receipt.destination)
            }
        };
        Some(receipt_id) != command.acknowledged_receipt_id
            && pieces == command.pieces
            && destination == command.destination
    }
}

/// Immutable Inventory evidence from the posting transaction. This is neither
/// a live balance nor a Procurement observation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PurchaseReceipt {
    #[serde(deserialize_with = "id")]
    pub receipt_id: Uuid,
    pub pieces: Each,
    /// ERP posting time. Does not establish when physical acceptance occurred.
    pub posted_at: String,
    pub allocation_after: PurchaseReceiptAllocation,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub destination: Option<PurchaseReceiptDestination>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub bin_stock: Option<PurchaseReceiptBinStock>,
}

impl PurchaseReceipt {
    fn valid(&self, line: PurchaseReceiptLine) -> bool {
        let allocation = &self.allocation_after;
        let pieces = self.pieces.get();
        let allocated = allocation.receipt_allocated_pieces.get();
        let sequence = u64::from(allocation.through_receipt_sequence);
        validate_lot(self.pieces, self.destination).is_ok()
            && valid_recorded_at(&self.posted_at)
            && allocation.valid(line)
            && pieces + sequence - 1 <= allocated
            && (sequence != 1 || pieces == allocated)
            && self.destination.is_some() == self.bin_stock.is_some()
            && self.bin_stock.is_none_or(|stock| stock.valid(pieces))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PurchaseReceiptBinStock {
    /// Explicit null when the exact item had no previous balance in this bin.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub before: Option<LocatedBalance>,
    pub after: LocatedBalance,
}

impl PurchaseReceiptBinStock {
    fn valid(self, pieces: u64) -> bool {
        let after = self.after;
        let Some(before) = self.before else {
            return after.stock_revision.get() == 1
                && after.quantities.physical.get() == pieces
                && after.quantities.reserved.get() == pieces
                && after.quantities.available.get() == 0;
        };
        let previous = before.quantities;
        let current = after.quantities;
        previous.valid()
            && current.valid()
            && after.stock_revision.follows(before.stock_revision)
            && previous.physical.get() + pieces == current.physical.get()
            && previous.reserved.get() + pieces == current.reserved.get()
            && previous.available == current.available
    }
}

/// Local allocation for the specified purchase line, with exact catalog identity.
/// A receipt embeds the snapshot at commit; the standalone read is current.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PurchaseReceiptAllocation {
    #[serde(deserialize_with = "id")]
    pub plan_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub purchase_order_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub purchase_line_id: Uuid,
    pub sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub revision: Option<String>,
    pub unit: Unit,
    pub through_receipt_sequence: u32,
    pub receipt_allocated_pieces: Each,
    pub line_open_pieces: Each,
    pub plan_held_pieces: Each,
    pub plan_remaining_shortage_pieces: Each,
}

impl PurchaseReceiptAllocation {
    fn valid(&self, line: PurchaseReceiptLine) -> bool {
        let allocated = self.receipt_allocated_pieces.get();
        let open = self.line_open_pieces.get();
        let held = self.plan_held_pieces.get();
        self.purchase_order_id == line.purchase_order_id
            && self.purchase_line_id == line.purchase_line_id
            && Item::validate_identity(&self.sku, self.revision.as_deref()).is_ok()
            && (1..=allocated).contains(&u64::from(self.through_receipt_sequence))
            && allocated + open <= MAX_PIECES
            && held >= allocated
            && self.plan_remaining_shortage_pieces.get() == open
            && held + open <= MAX_PIECES
    }
}

impl<T, E> Client<T>
where
    T: FnMut(Scope, crate::Request) -> Result<Response, E>,
{
    /// Prepare a whole-EA lot with the receiver's current post grant. On an
    /// uncertain result, reopen or deliberately replay the identical preparation
    /// with the original line, scope and verified actor. No automatic retry.
    pub fn prepare_purchase_receipt(
        &mut self,
        line: PurchaseReceiptLine,
        command: &PreparePurchaseReceipt,
    ) -> Result<PurchaseReceiptOutcome<PurchaseReceiptIntent>, ClientError<E>> {
        validate_lot(command.pieces, command.destination)?;
        if let Some(ack) = command.acknowledged_receipt_id {
            check_id(ack)?;
        }
        let (status, intent): (_, PurchaseReceiptIntent) = self.receipt_exchange(
            Method::Post,
            format!("{}/intent", line.path()?),
            Some(command),
            &[200, 201, 409],
        )?;
        self.checked(
            intent.valid(line)
                && intent.matches(command)
                && (status == 200 || matches!(intent, PurchaseReceiptIntent::Prepared { .. })),
            ReservationOutcome::from_response(status, intent),
        )
    }

    /// Reopen the current intent with the post grant and original verified actor.
    /// A confirmed intent contains the immutable receipt for that lot.
    pub fn reopen_purchase_receipt(
        &mut self,
        line: PurchaseReceiptLine,
    ) -> Result<PurchaseReceiptIntent, ClientError<E>> {
        let (_, intent): (_, PurchaseReceiptIntent) = self.receipt_exchange(
            Method::Get,
            format!("{}/intent", line.path()?),
            None::<&()>,
            &[200],
        )?;
        self.checked(intent.valid(line), intent)
    }

    /// Confirm only a physically accepted lot, using the owner-assigned ID,
    /// exact prepared pieces and destination. Retry only deliberately with the
    /// same actor, scope, command and effective acceptance time (or unknown).
    /// Once the slot advances, the acknowledged receipt cannot be confirmed again.
    pub fn confirm_purchase_receipt(
        &mut self,
        line: PurchaseReceiptLine,
        command: &ConfirmPurchaseReceipt,
    ) -> Result<PurchaseReceiptOutcome<PurchaseReceipt>, ClientError<E>> {
        check_id(command.receipt_id)?;
        validate_lot(command.pieces, command.destination)?;
        let (status, receipt): (_, PurchaseReceipt) =
            self.receipt_exchange(Method::Post, line.path()?, Some(command), &[200, 201, 409])?;
        self.checked(
            receipt.valid(line)
                && receipt.receipt_id == command.receipt_id
                && receipt.pieces == command.pieces
                && receipt.destination == command.destination,
            ReservationOutcome::from_response(status, receipt),
        )
    }

    /// Read the current allocation with the independent receipt-read grant.
    /// Use the receipt itself for the immutable allocation at its posting.
    pub fn purchase_receipt_allocation(
        &mut self,
        line: PurchaseReceiptLine,
    ) -> Result<PurchaseReceiptAllocation, ClientError<E>> {
        let (_, allocation): (_, PurchaseReceiptAllocation) =
            self.receipt_exchange(Method::Get, line.path()?, None::<&()>, &[200, 409])?;
        self.checked(allocation.valid(line), allocation)
    }

    fn receipt_exchange<R: DeserializeOwned>(
        &mut self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        expected: &[u16],
    ) -> Result<(u16, R), ClientError<E>> {
        #[derive(Deserialize)]
        struct Problem {
            code: PurchaseReceiptConflict,
        }

        let response =
            self.request(method, path, payload, expected)
                .map_err(|error| match error {
                    ClientError::Owner(OwnerError::NotFound) => {
                        ClientError::Owner(OwnerError::PurchaseReceiptNotFoundOrUnavailable)
                    }
                    other => other,
                })?;
        if response.status == 409 {
            let problem: Problem = response
                .decode_bounded(PROBLEM_BYTES)
                .map_err(|_| ClientError::InvalidResponse)?;
            return Err(ClientError::Owner(OwnerError::PurchaseReceiptConflict(
                problem.code,
            )));
        }
        let result = response
            .decode_bounded(RECEIPT_RESPONSE_BYTES)
            .map_err(|_| ClientError::InvalidResponse)?;
        Ok((response.status, result))
    }
}
