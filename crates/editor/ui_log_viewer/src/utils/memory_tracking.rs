//! The categories the allocator counters charge memory to.

/// Category of memory allocation
#[derive(Debug, Clone, Copy, Hash, Eq, PartialEq)]
#[repr(usize)]
pub enum MemoryCategory {
    Unknown = 0,
    Engine = 1,
    Renderer = 2,
    UI = 3,
    Physics = 4,
    Audio = 5,
    Assets = 6,
    Scripts = 7,
    Network = 8,
}

impl MemoryCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryCategory::Unknown => "Unknown",
            MemoryCategory::Engine => "Engine",
            MemoryCategory::Renderer => "Renderer",
            MemoryCategory::UI => "UI",
            MemoryCategory::Physics => "Physics",
            MemoryCategory::Audio => "Audio",
            MemoryCategory::Assets => "Assets",
            MemoryCategory::Scripts => "Scripts",
            MemoryCategory::Network => "Network",
        }
    }
}
