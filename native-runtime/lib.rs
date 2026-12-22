//! Embed the installation archives so a relocated compiler needs no source tree.
pub const CORE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/librecs.a"));

pub const AUDIO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libaudio.a"));

/// Engine archives indexed by variant: bit 0 selects the bloom item layout,
/// bit 1 the compact motion layout and bit 2 the UI. An empty archive marks
/// a variant whose system libraries were missing when the compiler was built.
pub const ENGINE: [&[u8]; 8] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine0.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine1.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine2.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine3.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine4.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine5.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine6.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine7.a")),
];

/// Only used by the compiler's instrumented runtime tests.
#[doc(hidden)]
pub const PROBE_DIRECTORY: &str = env!("OUT_DIR");
