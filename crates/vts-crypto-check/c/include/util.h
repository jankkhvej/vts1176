#pragma once
#include <sys/types.h>
/* From OpenBSD's util.h; the rest of it is not used. */
int bcrypt_pbkdf(const char *, size_t, const uint8_t *, size_t,
    uint8_t *, size_t, unsigned int);
