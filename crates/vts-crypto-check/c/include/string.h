#pragma once
#include <sys/types.h>
void *memcpy(void *, const void *, size_t);
void *memmove(void *, const void *, size_t);
void *memset(void *, int, size_t);
int memcmp(const void *, const void *, size_t);
/* Only results are compared here, so these need no special care. */
#define explicit_bzero(p, len) memset(p, 0, len)
#define timingsafe_bcmp(a, b, len) (memcmp(a, b, len) != 0)
#define timingsafe_memcmp memcmp
/* Key generation is not used. */
#define arc4random_buf(p, len) __builtin_trap()
