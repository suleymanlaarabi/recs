pub(super) struct Target {
    pub name: &'static str,
    pub c_flags: &'static [&'static str],
}

pub(super) const LINUX_X86_64: Target = Target {
    name: "Linux x86-64",
    c_flags: &[
        "-std=c11",
        "-march=x86-64",
        "-mtune=generic",
        "-fno-fast-math",
        "-ffp-contract=off",
        "-fexcess-precision=standard",
        "-fno-math-errno",
    ],
};
