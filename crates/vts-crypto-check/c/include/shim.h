#pragma once
#include <stdint.h>
/* See shim.c. */
void check_chacha20(const uint8_t key[32], const uint8_t nonce[12],
    const uint8_t counter[4], uint8_t *data, uint32_t len);
