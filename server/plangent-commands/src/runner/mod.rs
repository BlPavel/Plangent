//! Command execution: heavy-slot queue, output trimming, temporary logs and
//! the process executor.

pub mod executor;
pub mod logs;
pub mod output_trim;
pub mod slots;

pub use slots::{auto_slot_limit, resolve_slot_limit, SlotLease, SlotQueue, SlotWaitError};
