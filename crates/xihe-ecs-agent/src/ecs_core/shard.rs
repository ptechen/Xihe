//! 实体槽位映射到固定的组件分片。分片键与实体世代无关，取值仍按完整句柄校验。
use super::Entity;

/// 一个组件类型的存储分片。分片共享实体索引，各自拥有组件数据。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Shard(u8);

impl Shard {
    /// 每种组件的逻辑分片数量，与访问掩码位宽一致。
    pub const COUNT: usize = u16::BITS as usize;

    /// 返回实体所在的分片。实体槽位复用不会改变分片。
    pub const fn of(entity: Entity) -> Self {
        Self::for_slot(entity.index())
    }

    pub(crate) const fn for_slot(index: u32) -> Self {
        Self((index % Self::COUNT as u32) as u8)
    }

    /// 依次枚举分片，用于为每个分片创建一个系统。
    pub fn all() -> impl ExactSizeIterator<Item = Self> + Clone {
        (0..Self::COUNT as u8).map(Self)
    }

    /// 从零开始的分片序号。
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    pub(crate) fn single(mask: u16) -> Option<Self> {
        mask.is_power_of_two()
            .then(|| Self(mask.trailing_zeros() as u8))
    }

    pub(crate) const fn bit(self) -> u16 {
        1 << self.0
    }
}
