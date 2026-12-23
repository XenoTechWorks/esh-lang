#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
/* str: a view of bytes with its length (no NUL needed). */
typedef struct { const uint8_t *ptr; int64_t len; } EshStr;
#define ESH_STR(literal, length) ((EshStr){ (const uint8_t *)(literal), (length) })
