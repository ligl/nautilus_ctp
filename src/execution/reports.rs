//! Standard Nautilus order, fill, position and mass reports from native facts.
//! Missing economic history and unsupported position identities fail closed.

mod fills;
mod mass;
mod orders;
mod positions;
#[cfg(test)]
mod tests;

use nautilus_common::cache::Cache;
use nautilus_core::UnixNanos;
use nautilus_model::identifiers::{AccountId, ClientId, VenueOrderId};
use std::collections::HashMap;

pub(super) use fills::{FillScope, independent_fill_reports};
pub(super) use mass::{
    MassBatches, MassScope, compose_read_only_mass, ensure_active_order_coverage,
    project_mass_status,
};
pub(super) use orders::{
    blocks_external_order, check_report_terms, project_known_order_terms, expected_market_depth, independent_order_reports, order_report_for_venue,
    order_report_with_cancel_witness, project_targeted_report, reconciliation_created_order,
    resolve_query_identity, targeted_order_report,
};
pub(super) use positions::{PositionReportScope, independent_position_reports};

/// The Core cache and route/account identity used for a report projection.
pub(super) struct ReportContext<'a> {
    pub(super) cache: &'a Cache,
    pub(super) client: ClientId,
    pub(super) account: AccountId,
}

/// Only the cancellation observations needed by one worker response.
pub(super) type CancelTimes = HashMap<VenueOrderId, (i32, UnixNanos)>;
