// Linkage of the runtime functions, and checks of the target.
#ifndef RECS_API
#define RECS_API static
#endif
// Clang does not define the macro for WebAssembly, whose floats are IEEE.
#if !(defined(__STDC_IEC_559__) || defined(__wasm__)) || defined(__FAST_MATH__)
#error "RECS requires IEEE floating-point semantics"
#endif

_Static_assert(CHAR_BIT == 8 && sizeof(void *) == 8 && sizeof(size_t) == 8,
    "64-bit ABI required");
_Static_assert(sizeof(bool) == 1 && _Alignof(bool) == 1, "bool layout");
_Static_assert(sizeof(int8_t) == 1 && _Alignof(int8_t) == 1
    && sizeof(uint8_t) == 1 && _Alignof(uint8_t) == 1, "8-bit integer layout");
_Static_assert(sizeof(int16_t) == 2 && _Alignof(int16_t) == 2
    && sizeof(uint16_t) == 2 && _Alignof(uint16_t) == 2, "16-bit integer layout");
_Static_assert(sizeof(int32_t) == 4 && _Alignof(int32_t) == 4
    && sizeof(uint32_t) == 4 && _Alignof(uint32_t) == 4, "32-bit integer layout");
_Static_assert(sizeof(int64_t) == 8 && _Alignof(int64_t) == 8
    && sizeof(uint64_t) == 8 && _Alignof(uint64_t) == 8, "64-bit integer layout");
_Static_assert(sizeof(float) == 4 && _Alignof(float) == 4 && FLT_MANT_DIG == 24
    && FLT_RADIX == 2 && FLT_MAX_EXP == 128, "binary32 layout");
_Static_assert(sizeof(double) == 8 && _Alignof(double) == 8 && DBL_MANT_DIG == 53
    && DBL_MAX_EXP == 1024, "binary64 layout");
