//! What the pipeline and the sender tell each other while the stream runs.

use super::aux_queue::AuxQueue;
use super::latency::CaptureTimes;

#[derive(Default)]
pub(crate) struct Link {
    pub(crate) captures: CaptureTimes,
    pub(crate) aux: AuxQueue,
}
