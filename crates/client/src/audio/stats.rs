use std::{collections::HashMap, time::Duration};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SourceStats {
    pub(crate) packets_received: u64,
    pub(crate) sequence_gaps: u64,
    pub(crate) fec_recoveries: u64,
    pub(crate) dred_recoveries: u64,
    pub(crate) plc_concealments: u64,
    pub(crate) resets: u64,
    pub(crate) buffer_delay: Duration,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AudioStats {
    pub(crate) sources: HashMap<u32, SourceStats>,
    pub(crate) input_overflows: u64,
    pub(crate) output_overflows: u64,
    pub(crate) output_underruns: u64,
}
