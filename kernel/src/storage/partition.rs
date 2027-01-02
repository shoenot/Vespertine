use alloc::sync::Arc;

use crate::storage::blockdev::{
    AsyncBlockDevice,
    BlockGeometry,
    BlockOp,
    BlockTransfer,
};

/// a range of a disk as a device of its own
#[derive(Debug)]
pub struct Partition {
    pub disk: Arc<dyn AsyncBlockDevice>,
    pub start_sector: u64,
    pub total_sectors: u64,
}

impl AsyncBlockDevice for Partition {
    fn geometry(&self) -> BlockGeometry { BlockGeometry { sectors: self.total_sectors, ..self.disk.geometry() } }

    fn submit(&self, op: BlockOp) -> BlockTransfer {
        if let Err(error) = self.geometry().check(&op) {
            return BlockTransfer::failed(error);
        }
        let start = self.start_sector;
        self.disk.submit(match op {
            BlockOp::Read { sector, segments } => BlockOp::Read { sector: start + sector, segments },
            BlockOp::Write { sector, segments } => BlockOp::Write { sector: start + sector, segments },
            BlockOp::Flush => BlockOp::Flush,
        })
    }
}
