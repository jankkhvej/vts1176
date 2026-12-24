/* ChaCha20 as one function; OpenBSD has it as static functions in a header. */
#include <stdint.h>
#include "sys/crypto/chacha_private.h"
#include "shim.h"

/* The nonce and counter as in RFC 8439. Here the counter has 64 bits, and its
 * upper half is where the RFC has the first word of the nonce. */
void
check_chacha20(const uint8_t key[32], const uint8_t nonce[12],
    const uint8_t counter[4], uint8_t *data, uint32_t len)
{
	uint8_t counter64[8];
	chacha_ctx ctx;

	memcpy(counter64, counter, 4);
	memcpy(counter64 + 4, nonce, 4);
	chacha_keysetup(&ctx, key, 256);
	chacha_ivsetup(&ctx, nonce + 4, counter64);
	chacha_encrypt_bytes(&ctx, data, data, len);
}
