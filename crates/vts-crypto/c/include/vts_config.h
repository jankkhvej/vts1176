/*
 * Settings for the vendored HACL* code, included before every file.
 *
 * 128-bit numbers: always the verified code in FStar_UInt128_Verified.h
 * (pairs of 64-bit numbers). It is what a 32-bit ARM gets anyway; with this
 * the tests on the Mac run the same source as the Pi.
 */
#ifndef VTS_CONFIG_H
#define VTS_CONFIG_H

#define KRML_VERIFIED_UINT128

/*
 * The hash and MAC files also have an interface that allocates its state. We
 * do not use it: an allocation always fails, and paths that would print and
 * exit stop at once.
 */
#define KRML_HOST_PRINTF(...) ((void)0)
#define KRML_HOST_EPRINTF(...) ((void)0)
#define KRML_HOST_EXIT(code) __builtin_trap()
#define KRML_HOST_MALLOC(size) ((void *)0)
#define KRML_HOST_CALLOC(count, size) ((void *)0)
#define KRML_HOST_FREE(p) ((void)(p))
/* Only named by functions that nothing calls. */
#define KRML_HOST_TIME() 0

#endif
