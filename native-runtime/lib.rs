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

/// The same archives as machine code, for fast builds.
pub const NATIVE_CORE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/librecs.native.a"));

pub const NATIVE_AUDIO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libaudio.native.a"));

pub const NATIVE_ENGINE: [&[u8]; 8] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine0.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine1.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine2.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine3.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine4.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine5.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine6.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine7.native.a")),
];

/// The engine functions left out of `NATIVE_ENGINE`, as bitcode.
pub const HOT_ENGINE: [&[u8]; 8] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine0.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine1.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine2.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine3.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine4.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine5.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine6.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/libengine7.hot.bc")),
];

/// Only used by the compiler's instrumented runtime tests.
#[doc(hidden)]
pub const PROBE_DIRECTORY: &str = env!("OUT_DIR");

/// The core for web programs, as bitcode and as machine code. Both are empty
/// when Emscripten was missing.
pub const WEB_CORE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/web/librecs.a"));

pub const WEB_NATIVE_CORE: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/web/librecs.native.a"));

/// The web engine, as `ENGINE`, `NATIVE_ENGINE` and `HOT_ENGINE`. Variants with
/// UI are empty.
pub const WEB_ENGINE: [&[u8]; 8] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine0.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine1.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine2.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine3.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine4.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine5.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine6.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine7.a")),
];

pub const WEB_NATIVE_ENGINE: [&[u8]; 8] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine0.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine1.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine2.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine3.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine4.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine5.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine6.native.a")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine7.native.a")),
];

pub const WEB_HOT_ENGINE: [&[u8]; 8] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine0.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine1.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine2.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine3.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine4.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine5.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine6.hot.bc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/web/libengine7.hot.bc")),
];
