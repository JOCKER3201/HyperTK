//! HyperTK, no upstream counterpart: a simple device memory suballocator.
//!
//! Small resources share large `VkDeviceMemory` blocks, one pool per memory
//! type and resource kind (linear resources, buffers and linear images, never
//! share a block with optimal-tiling images, so `bufferImageGranularity`
//! never applies). Each block keeps a free list sorted by offset (first fit,
//! neighbours merged on free). Allocations larger than half a block get
//! their own memory. Host-visible blocks are mapped once, for their whole
//! lifetime.

use std::ffi::c_void;
use std::ptr::NonNull;

use ash::vk;

use crate::error::{Error, Result};

/// Block size of device-local pools.
const DEVICE_BLOCK_SIZE: u64 = 64 << 20;
/// Block size of host-visible pools.
const HOST_BLOCK_SIZE: u64 = 16 << 20;

/// A pointer into mapped device memory. Only dereferenced by the owner of
/// the allocation, which synchronises access itself.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MappedPtr(pub(crate) NonNull<u8>);

// SAFETY: the pointer refers to persistently mapped device memory that
// lives as long as its block; the allocation's owner (`Image`, `Buffer`) is
// the only user of its range, and the mapping itself is thread-agnostic.
unsafe impl Send for MappedPtr {}
// SAFETY: as above; shared access only reads or writes through the owner's
// `&self` methods, which document their synchronisation.
unsafe impl Sync for MappedPtr {}

/// Which pool an allocation came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    /// A block of a pool.
    Block { pool: usize, block: usize },
    /// Its own `VkDeviceMemory`.
    Own,
}

/// A range of device memory.
#[derive(Debug)]
pub(crate) struct Allocation {
    /// The memory object.
    pub(crate) memory: vk::DeviceMemory,
    /// Offset of the range in `memory`.
    pub(crate) offset: u64,
    /// Size of the range.
    pub(crate) size: u64,
    /// The mapped range, for host-visible memory.
    pub(crate) mapped: Option<MappedPtr>,
    origin: Origin,
}

/// What kind of resource is bound (pools never mix the two).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ResourceKind {
    /// Buffers and linear images.
    Linear,
    /// Optimal-tiling images.
    Optimal,
}

struct Block {
    memory: vk::DeviceMemory,
    mapped: Option<MappedPtr>,
    /// Free ranges `(offset, size)`, sorted by offset, never adjacent.
    free: Vec<(u64, u64)>,
    /// Live allocations in the block.
    used: usize,
}

struct Pool {
    type_index: u32,
    kind: ResourceKind,
    blocks: Vec<Option<Block>>,
}

/// The suballocator of a [`crate::Context`].
pub(crate) struct Allocator {
    properties: vk::PhysicalDeviceMemoryProperties,
    pools: Vec<Pool>,
    /// `VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT` on every allocation
    /// (`bufferDeviceAddress` is enabled).
    device_address: bool,
}

impl Allocator {
    pub(crate) fn new(
        properties: vk::PhysicalDeviceMemoryProperties,
        device_address: bool,
    ) -> Self {
        Allocator {
            properties,
            pools: Vec::new(),
            device_address,
        }
    }

    /// A memory type in `type_bits` with all of `required`; among those, the
    /// first with all of `preferred` too.
    pub(crate) fn find_type(
        &self,
        type_bits: u32,
        required: vk::MemoryPropertyFlags,
        preferred: vk::MemoryPropertyFlags,
    ) -> Option<u32> {
        let count = self.properties.memory_type_count as usize;
        let types = &self.properties.memory_types[..count];
        let matches = |i: usize, flags: vk::MemoryPropertyFlags| {
            type_bits & (1 << i) != 0 && types[i].property_flags.contains(flags)
        };
        (0..count)
            .find(|&i| matches(i, required | preferred))
            .or_else(|| (0..count).find(|&i| matches(i, required)))
            .map(|i| i as u32)
    }

    fn is_host_visible(&self, type_index: u32) -> bool {
        self.properties.memory_types[type_index as usize]
            .property_flags
            .contains(vk::MemoryPropertyFlags::HOST_VISIBLE)
    }

    /// Allocates `requirements` from a memory type with `required` (and,
    /// when possible, `preferred`) properties.
    pub(crate) fn allocate(
        &mut self,
        device: &ash::Device,
        requirements: vk::MemoryRequirements,
        required: vk::MemoryPropertyFlags,
        preferred: vk::MemoryPropertyFlags,
        kind: ResourceKind,
    ) -> Result<Allocation> {
        let type_index = self
            .find_type(requirements.memory_type_bits, required, preferred)
            .ok_or_else(|| {
                Error::Unsupported(format!(
                    "no memory type with {required:?} in bits {:#x}",
                    requirements.memory_type_bits
                ))
            })?;
        let host_visible = self.is_host_visible(type_index);
        let block_size = if host_visible {
            HOST_BLOCK_SIZE
        } else {
            DEVICE_BLOCK_SIZE
        };
        if requirements.size > block_size / 2 {
            let (memory, mapped) =
                self.allocate_memory(device, requirements.size, type_index, host_visible)?;
            return Ok(Allocation {
                memory,
                offset: 0,
                size: requirements.size,
                mapped,
                origin: Origin::Own,
            });
        }

        let pool_index = match self
            .pools
            .iter()
            .position(|p| p.type_index == type_index && p.kind == kind)
        {
            Some(i) => i,
            None => {
                self.pools.push(Pool {
                    type_index,
                    kind,
                    blocks: Vec::new(),
                });
                self.pools.len() - 1
            }
        };
        let alignment = requirements.alignment.max(1);

        // First fit in an existing block.
        for (block_index, slot) in self.pools[pool_index].blocks.iter_mut().enumerate() {
            let Some(block) = slot else { continue };
            if let Some(offset) = take_range(&mut block.free, requirements.size, alignment) {
                block.used += 1;
                return Ok(Allocation {
                    memory: block.memory,
                    offset,
                    size: requirements.size,
                    mapped: block.mapped.map(|p| offset_ptr(p, offset)),
                    origin: Origin::Block {
                        pool: pool_index,
                        block: block_index,
                    },
                });
            }
        }

        // A new block.
        let (memory, mapped) =
            self.allocate_memory(device, block_size, type_index, host_visible)?;
        let mut block = Block {
            memory,
            mapped,
            free: vec![(0, block_size)],
            used: 1,
        };
        let offset = take_range(&mut block.free, requirements.size, alignment)
            .expect("a fresh block holds half its size");
        let allocation_mapped = block.mapped.map(|p| offset_ptr(p, offset));
        let blocks = &mut self.pools[pool_index].blocks;
        let block_index = match blocks.iter().position(Option::is_none) {
            Some(i) => {
                blocks[i] = Some(block);
                i
            }
            None => {
                blocks.push(Some(block));
                blocks.len() - 1
            }
        };
        Ok(Allocation {
            memory,
            offset,
            size: requirements.size,
            mapped: allocation_mapped,
            origin: Origin::Block {
                pool: pool_index,
                block: block_index,
            },
        })
    }

    fn allocate_memory(
        &self,
        device: &ash::Device,
        size: u64,
        type_index: u32,
        map: bool,
    ) -> Result<(vk::DeviceMemory, Option<MappedPtr>)> {
        let mut flags_info =
            vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut info = vk::MemoryAllocateInfo::default()
            .allocation_size(size)
            .memory_type_index(type_index);
        if self.device_address {
            info = info.push_next(&mut flags_info);
        }
        // SAFETY: `info` is a valid allocation description for this device.
        let memory = unsafe { device.allocate_memory(&info, None)? };
        let mapped = if map {
            // SAFETY: the memory is host-visible, unmapped, and the range is
            // the whole allocation.
            match unsafe {
                device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
            } {
                Ok(p) => NonNull::new(p.cast::<u8>()).map(MappedPtr),
                Err(e) => {
                    // SAFETY: the memory was just allocated and is unused.
                    unsafe { device.free_memory(memory, None) };
                    return Err(e.into());
                }
            }
        } else {
            None
        };
        Ok((memory, mapped))
    }

    /// Returns an allocation's range.
    pub(crate) fn free(&mut self, device: &ash::Device, allocation: Allocation) {
        match allocation.origin {
            Origin::Own => {
                // SAFETY: the memory belongs to this allocation alone, and its
                // owner no longer uses it (freeing unmaps it).
                unsafe { device.free_memory(allocation.memory, None) };
            }
            Origin::Block { pool, block } => {
                let slot = &mut self.pools[pool].blocks[block];
                let b = slot.as_mut().expect("allocation of a live block");
                give_range(&mut b.free, allocation.offset, allocation.size);
                b.used -= 1;
                if b.used == 0 {
                    let memory = b.memory;
                    *slot = None;
                    // SAFETY: no allocation of the block is alive any more.
                    unsafe { device.free_memory(memory, None) };
                }
            }
        }
    }

    /// Frees every block (the device is idle and every resource destroyed).
    pub(crate) fn destroy(&mut self, device: &ash::Device) {
        for pool in self.pools.drain(..) {
            for block in pool.blocks.into_iter().flatten() {
                // SAFETY: called while the device is destroyed; nothing uses
                // the memory any more.
                unsafe { device.free_memory(block.memory, None) };
            }
        }
    }

    /// Blocks and live allocations in them (tests).
    #[cfg(test)]
    fn stats(&self) -> (usize, usize) {
        let mut blocks = 0;
        let mut live = 0;
        for pool in &self.pools {
            for block in pool.blocks.iter().flatten() {
                blocks += 1;
                live += block.used;
            }
        }
        (blocks, live)
    }
}

fn offset_ptr(p: MappedPtr, offset: u64) -> MappedPtr {
    // SAFETY: `offset` lies inside the mapped block.
    MappedPtr(unsafe { NonNull::new_unchecked(p.0.as_ptr().add(offset as usize)) })
}

/// Raw pointer of a mapping (for `mapped` slices).
pub(crate) fn ptr(p: MappedPtr) -> *mut c_void {
    p.0.as_ptr().cast()
}

/// Takes `size` bytes aligned to `alignment` from a sorted free list.
fn take_range(free: &mut Vec<(u64, u64)>, size: u64, alignment: u64) -> Option<u64> {
    for i in 0..free.len() {
        let (start, len) = free[i];
        let aligned = start.div_ceil(alignment) * alignment;
        let end = start + len;
        if aligned + size > end {
            continue;
        }
        let mut replacement = Vec::with_capacity(2);
        if aligned > start {
            replacement.push((start, aligned - start));
        }
        if aligned + size < end {
            replacement.push((aligned + size, end - aligned - size));
        }
        free.splice(i..=i, replacement);
        return Some(aligned);
    }
    None
}

/// Returns a range to a sorted free list, merging with its neighbours.
fn give_range(free: &mut Vec<(u64, u64)>, offset: u64, size: u64) {
    let i = free.partition_point(|&(start, _)| start < offset);
    free.insert(i, (offset, size));
    // Merge with the next range.
    if i + 1 < free.len() && free[i].0 + free[i].1 == free[i + 1].0 {
        free[i].1 += free[i + 1].1;
        free.remove(i + 1);
    }
    // Merge with the previous range.
    if i > 0 && free[i - 1].0 + free[i - 1].1 == free[i].0 {
        free[i - 1].1 += free[i].1;
        free.remove(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_fit_with_alignment() {
        let mut free = vec![(0, 1000)];
        assert_eq!(take_range(&mut free, 10, 1), Some(0));
        assert_eq!(free, vec![(10, 990)]);
        assert_eq!(take_range(&mut free, 100, 64), Some(64));
        assert_eq!(free, vec![(10, 54), (164, 836)]);
        // Fits into the gap before the aligned range.
        assert_eq!(take_range(&mut free, 50, 2), Some(10));
        assert_eq!(free, vec![(60, 4), (164, 836)]);
        assert_eq!(take_range(&mut free, 2000, 1), None);
    }

    #[test]
    fn free_merges_neighbours() {
        let mut free = vec![(0, 1000)];
        let a = take_range(&mut free, 100, 1).unwrap();
        let b = take_range(&mut free, 100, 1).unwrap();
        let c = take_range(&mut free, 100, 1).unwrap();
        assert_eq!((a, b, c), (0, 100, 200));
        give_range(&mut free, b, 100);
        assert_eq!(free, vec![(100, 100), (300, 700)]);
        give_range(&mut free, a, 100);
        assert_eq!(free, vec![(0, 200), (300, 700)]);
        give_range(&mut free, c, 100);
        assert_eq!(free, vec![(0, 1000)]);
    }

    #[test]
    fn find_type_prefers_then_requires() {
        let mut properties = vk::PhysicalDeviceMemoryProperties {
            memory_type_count: 3,
            ..Default::default()
        };
        properties.memory_types[0].property_flags = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        properties.memory_types[1].property_flags =
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        properties.memory_types[2].property_flags = vk::MemoryPropertyFlags::HOST_VISIBLE
            | vk::MemoryPropertyFlags::HOST_COHERENT
            | vk::MemoryPropertyFlags::HOST_CACHED;
        let allocator = Allocator::new(properties, false);
        let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        assert_eq!(
            allocator.find_type(0b111, host, vk::MemoryPropertyFlags::HOST_CACHED),
            Some(2)
        );
        assert_eq!(
            allocator.find_type(0b011, host, vk::MemoryPropertyFlags::HOST_CACHED),
            Some(1)
        );
        assert_eq!(
            allocator.find_type(0b001, host, vk::MemoryPropertyFlags::empty()),
            None
        );
        assert_eq!(allocator.stats(), (0, 0));
    }
}
