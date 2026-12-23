#pragma once
/* LibreSSL's names for SHA-512, on top of OpenBSD's libc code. */
#include <sha2.h>
#include <string.h>
#define SHA512_CTX SHA2_CTX
#define SHA512_Init SHA512Init
#define SHA512_Update(ctx, data, len) SHA512Update(ctx, data, len)
#define SHA512_Final SHA512Final
#define SHA512(data, len, out)                                                \
	do {                                                                  \
		SHA2_CTX ctx_;                                                \
		SHA512Init(&ctx_);                                            \
		SHA512Update(&ctx_, data, len);                               \
		SHA512Final(out, &ctx_);                                      \
	} while (0)
