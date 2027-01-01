//! Memory management.

pub mod espfix;
pub mod fault;
pub mod heap;
pub mod mmio;
pub mod paging;
pub mod tlm;
pub mod phys;
pub mod usershared;

pub fn init(info: &bootinfo::BootInfo) {
    phys::init(info);
    paging::init();
    espfix::init();
    if !info.cmdline().split_whitespace().any(|w| w == "nowc") {
        paging::write_combine(info.framebuffer.base, info.framebuffer.size);
    }
}
